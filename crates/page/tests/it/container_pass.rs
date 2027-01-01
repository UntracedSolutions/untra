#![forbid(unsafe_code)]
//! Раскладка страниц с запросами контейнеров после правок: частичная первым проходом даёт ту же
//! геометрию и тот же снимок, что и полная.

use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, ScreenshotParams, Tainting, Url};

/// Шрифт страниц: ширина текста не зависит от шрифтов машины.
const AHEM: &[u8] = include_bytes!("../data/Ahem.ttf");

struct Server;

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        let (status, ty, body) = if request.url.path() == "/Ahem.ttf" {
            (200, "font/ttf", AHEM.to_vec())
        } else {
            (404, "text/plain", Vec::new())
        };
        reply.send(Ok(Response {
            nav: None,
            status,
            headers: vec![("content-type".into(), ty.into())],
            body,
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
        }));
    }
}

/// Полная пересборка стилей и раскладка без смены дерева: правка `<meta>` — вне точечной.
const FULL: &str = "document.querySelector('meta').toggleAttribute('data-full'); 0";

/// Геометрия каждого элемента и текста документа, полосы и стили, зависящие от контейнера.
const SNAP: &str = "(() => { const out = [], n = v => Math.round(v * 1000) / 1000, \
    rects = l => [...l].map(r => [r.x, r.y, r.width, r.height].map(n)).join('|'); \
    const walk = r => { for (const e of r.childNodes) { \
        if (e.nodeType === 3) { const g = document.createRange(); g.selectNodeContents(e); out.push('текст ' + rects(g.getClientRects())); } \
        if (e.nodeType !== 1) continue; const s = getComputedStyle(e); \
        out.push([e.tagName + '#' + e.id, rects(e.getClientRects()), e.clientWidth, e.clientHeight, e.scrollWidth, e.scrollHeight, \
            s.width, s.paddingLeft, s.color].join(' ')); walk(e); } }; \
    walk(document.body); return out.join('\\n'); })()";

const HEAD: &str = "<!DOCTYPE html><meta charset=utf-8><style>@font-face { font-family: Ahem; src: url(/Ahem.ttf) } \
    body { margin: 0; font: 16px/20px Ahem }</style>";

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn load_from(html: &str, loader: Arc<dyn ResourceLoader>) -> Page {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("адрес")),
        loader: Some(loader),
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    Page::load_with(html.as_bytes(), opts).expect("загрузка")
}

fn load(html: &str) -> Page {
    let mut p = load_from(html, Arc::new(Server));
    idle(&mut p);
    p
}

/// Геометрия (и снимок окна при `shot`) после загрузки и каждой правки; `full` — с полной
/// раскладкой перед чтением. В своём потоке: на потоке — одна страница.
fn run(html: &str, steps: &[String], full: bool, shot: bool) -> Vec<(String, Vec<u8>)> {
    std::thread::scope(|s| {
        s.spawn(|| {
            let mut p = load(html);
            std::iter::once("0")
                .chain(steps.iter().map(String::as_str))
                .map(|step| {
                    assert_eq!(ev(&mut p, &format!("{{ {step} }}; 0")), "0", "{step}");
                    if full {
                        assert_eq!(ev(&mut p, FULL), "0");
                    }
                    let geometry = ev(&mut p, SNAP);
                    assert!(!geometry.starts_with("ошибка"), "{geometry}");
                    let png = if shot { p.capture_screenshot(ScreenshotParams::default()).expect("снимок") } else { Vec::new() };
                    (geometry, png)
                })
                .collect()
        })
        .join()
        .expect("поток страницы")
    })
}

/// Живая серия правок против полной раскладки после каждой; правки, которых не видно.
fn compare(name: &str, html: &str, steps: &[String], shot: bool) -> Vec<String> {
    let (live, full) = (run(html, steps, false, shot), run(html, steps, true, shot));
    for k in 0..live.len() {
        let step = if k == 0 { "загрузка" } else { &steps[k - 1] };
        let line = live[k].0.lines().zip(full[k].0.lines()).find(|(a, b)| a != b);
        assert_eq!(line, None, "{name}, правка {k}: {step}\n{html}\n{steps:#?}");
        assert!(live[k].0 == full[k].0, "{name}, {step}: разное число строк");
        assert!(live[k].1 == full[k].1, "{name}, {step}: снимки разные");
    }
    steps.iter().zip(full.windows(2)).filter(|(_, w)| w[0] == w[1]).map(|(s, _)| s.clone()).collect()
}

/// Правки внутри контейнеров, самих контейнеров и рядом с ними; каждая видна.
#[test]
fn edits_around_containers() {
    let html = format!(
        "{HEAD}<style>.k {{ container-type: inline-size }} .z {{ container-type: size }} .x {{ height: 10px; background: teal }} \
         @container (min-width: 200px) {{ .x {{ height: 30px }} .p::before {{ content: 'ab'; display: block }} }} \
         @container (min-width: 300px) {{ .x {{ color: red; background: blue }} }} @container (min-height: 60px) {{ .y {{ width: 50px }} }} \
         .y {{ width: 20px; height: 5px; background: red }} .u {{ width: 50cqw; padding-left: 5cqw; background: silver }}</style>\
         <div id=out class=u>out</div><div id=w style='width:400px'><div id=k class=k><div id=x class=x>x</div><div id=in class=k style='width:50%'>\
         <div id=x2 class='x p'>q</div><div id=u class=u>u</div></div></div><div id=s>s</div></div>\
         <div id=g style='display:grid;grid-template-columns:1fr 1fr;width:500px'><div id=gk class=k><div id=gx class=x></div></div><div id=gz class=z><div id=gy class=y></div></div></div>\
         <div id=f style='display:flex;align-items:baseline;width:500px'><div id=fk class=k style='width:240px'><div id=fx class='x p'>f</div></div><div>b</div></div>\
         <div id=o style='position:relative;width:300px;height:80px;overflow:auto'><div id=ok class=k><div id=ox class=x style='position:absolute;right:0;width:40px'></div><div id=ol>l</div></div></div>"
    );
    let steps: Vec<String> = [
        "x.firstChild.data = 'xx xx'",
        "x.append(' tail')",
        "u.textContent = 'uu'",
        "u.style.height = '33px'",
        "const e = document.createElement('div'); e.id = 'n'; e.className = 'u'; e.textContent = 'n'; document.getElementById('in').append(e)",
        "w.style.width = '390px'",
        "w.style.width = '250px'",
        "w.style.width = '640px'",
        "k.style.containerType = 'normal'",
        "k.style.containerType = ''",
        "k.style.width = '180px'",
        "document.getElementById('in').style.width = '90%'",
        "x2.remove()",
        "out.textContent = 'other'",
        "gx.style.marginTop = '40px'",
        "g.style.width = '320px'",
        "gk.append('row')",
        "fk.style.width = '120px'",
        "f.style.width = '100px'",
        "fx.textContent = 'baseline'",
        "ol.style.height = '300px'",
        "ol.style.height = '10px'",
        "o.style.width = '190px'",
        "ok.style.display = 'none'",
        "ok.style.display = ''",
        "s.before(document.createElement('hr'))",
        "const c = document.createElement('div'); c.className = 'k'; c.style.width = '210px'; c.innerHTML = '<div class=\"x p\">new</div><div class=u>u</div>'; s.after(c)",
    ]
    .map(String::from)
    .to_vec();
    assert_eq!(compare("правки", &html, &steps, true), Vec::<String>::new(), "правки не видны");
}

/// Сервер, который держит ответ, пока его не отпустит тест.
#[derive(Default)]
struct Late(Mutex<Vec<(Url, Reply)>>);

impl ResourceLoader for Late {
    fn start(&self, request: Request, reply: Reply) {
        self.0.lock().expect("очередь").push((request.url, reply));
    }
}

/// Размер изображения стиля приходит после частичной раскладки в другом месте страницы.
#[test]
fn late_style_image_after_edit() {
    let late = Arc::new(Late::default());
    let html = "<!DOCTYPE html><style>#k { container-type: inline-size } @container (min-width: 100px) { #x { height: 9px } } \
         #s::before { content: url(/late.svg) }</style><div id=k><div id=x></div></div><span id=s></span><p id=p>p</p>";
    let mut p = load_from(html, late.clone());
    let lim = || RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(1) };
    p.run_until_idle(lim());
    assert_eq!(ev(&mut p, "x.offsetHeight + ',' + s.getBoundingClientRect().width"), "9,0");
    assert_eq!(ev(&mut p, "p.style.height = '40px'; p.offsetHeight"), "40");
    let held = std::mem::take(&mut *late.0.lock().expect("очередь"));
    assert_eq!(held.len(), 1, "запрос изображения");
    for (url, reply) in held {
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            headers: vec![("content-type".into(), "image/svg+xml".into())],
            body: b"<svg xmlns='http://www.w3.org/2000/svg' width='19' height='18'/>".to_vec(),
            url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
        }));
    }
    p.run_until_idle(lim());
    assert_eq!(ev(&mut p, "s.getBoundingClientRect().width"), "19");
}

/// Первая `cq*` документа — у нового бокса: размеры контейнеров ещё не снимались.
#[test]
fn first_unit_in_new_box() {
    let mut p = load("<!DOCTYPE html><style>body { margin: 0 } #k { container-type: inline-size; width: 300px }</style><div id=k><p id=x>x</p></div>");
    assert_eq!(ev(&mut p, "k.offsetWidth"), "300");
    let add = "const e = document.createElement('div'); e.id = 'n'; e.style.width = '50cqw'; k.append(e); 0";
    assert_eq!(ev(&mut p, &format!("{{ {add} }}")), "0");
    assert_eq!(ev(&mut p, "n.offsetWidth"), "150");
    assert_eq!(ev(&mut p, "k.style.width = '200px'; n.offsetWidth"), "100");
}

/// Линейный конгруэнтный генератор: зерно задаёт страницу и серию правок целиком.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % n
    }

    fn of<'a>(&mut self, all: &[&'a str]) -> &'a str {
        all[self.below(all.len())]
    }
}

const WIDTHS: [&str; 8] = ["40px", "95px", "150px", "205px", "310px", "60%", "100%", "50cqw"];

/// Стиль случайного бокса.
fn look(r: &mut Rng) -> String {
    let kind = r.of(&[
        "",
        "",
        "container-type:inline-size;",
        "container-type:inline-size;",
        "container-type:size;height:70px;",
        "display:grid;grid-template-columns:1fr 1fr;",
        "display:flex;align-items:baseline;",
        "position:relative;",
        "overflow:auto;height:60px;",
        "position:absolute;right:0;top:5px;",
        "padding:3px;border:1px solid;",
    ]);
    format!("{kind}width:{};min-width:0", r.of(&WIDTHS))
}

fn subtree(r: &mut Rng, depth: usize, next: &mut usize) -> String {
    let id = *next;
    *next += 1;
    let mut inner = r.of(&["", "a", "bb cc", "ddd eee f"]).to_string();
    if depth > 0 {
        for _ in 0..1 + r.below(3) {
            inner += &subtree(r, depth - 1, next);
        }
    }
    format!("<div id=e{id} class={} style='{}'>{inner}</div>", r.of(&["a", "b", "c", "n"]), look(r))
}

/// Случайное дерево с вложенными и соседними контейнерами в потоке, сетке, flex, прокрутке и вне
/// потока и серия правок к нему.
fn random_page(seed: u64) -> (String, Vec<String>) {
    let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x5DEE_CE66);
    let mut n = 0;
    let body: String = (0..2).map(|_| subtree(&mut r, 3, &mut n)).collect();
    let html = format!(
        "{HEAD}<style>.a {{ padding-left: 1px }} @container (min-width: 100px) {{ .a {{ padding-left: 7px }} .n::after {{ content: 'z' }} }} \
         @container (min-width: 200px) {{ .b {{ margin-top: 9px; color: red }} .a {{ color: blue }} }} \
         @container (max-width: 90px) {{ .c {{ display: none }} }} @container (min-height: 65px) {{ .c {{ padding-top: 4px }} }}</style>{body}"
    );
    let mut added = 0;
    let steps = (0..12)
        .map(|_| {
            let e = format!("const e = document.getElementById('e{}'); if (e) ", r.below(n));
            match r.below(8) {
                0..=2 => format!("{e} e.style.width = '{}'", r.of(&WIDTHS)),
                3 => format!("{e} e.append('{}')", r.of(&["t", " tt tt", "u v w"])),
                4 => format!("{e} e.remove()"),
                5 => format!("{e} e.className = '{}'", r.of(&["a", "b", "c", "n"])),
                6 => format!("{e} e.style.containerType = '{}'", r.of(&["normal", "inline-size"])),
                _ => {
                    added += 1;
                    let at = 1000 * added;
                    let new = subtree(&mut r, 1, &mut { at });
                    format!("{e} e.insertAdjacentHTML('beforeend', {new:?})")
                }
            }
        })
        .collect();
    (html, steps)
}

/// После каждой из серии случайных правок геометрия — как у полной раскладки.
fn random_pages(seeds: std::ops::Range<u64>) {
    let (mut seen, count) = (0, seeds.end - seeds.start);
    for seed in seeds {
        let (html, steps) = random_page(seed);
        seen += steps.len() - compare(&format!("зерно {seed}"), &html, &steps, false).len();
    }
    assert!(seen as u64 > 4 * count, "видимых правок {seen}");
}

#[test]
fn random_pages_a() {
    random_pages(0..8);
}

#[test]
fn random_pages_b() {
    random_pages(8..16);
}

#[test]
fn random_pages_c() {
    random_pages(16..24);
}

/// Рамки Chrome for Testing 157.0.8103.78 linux64 (`--headless --window-size=945,1117
/// --dump-dom`): название, страница, `id:x,y,ширина,высота`.
const CHROME: [(&str, &str, &str); 12] = [
    (
        "01 высота предка и сосед",
        "<style>body{margin:0}#w{width:400px}#k{container-type:inline-size}#x{height:20px}@container (min-width:300px){#x{height:70px}}</style><div id=w><div id=k><div id=x></div></div><div id=s style='height:10px'></div></div>",
        "w:0,0,400,80 k:0,0,400,70 x:0,0,400,70 s:0,70,400,10",
    ),
    (
        "02 строка сетки тянет соседа",
        "<style>body{margin:0}#w{display:grid;grid-template-columns:1fr 1fr;width:600px}#k{container-type:inline-size}#x{height:20px}@container (min-width:300px){#x{height:90px}}</style><div id=w><div id=k><div id=x></div></div><div id=s>a</div></div>",
        "w:0,0,600,90 k:0,0,300,90 x:0,0,300,90 s:300,0,300,90",
    ),
    (
        "03 flex: вклад ширины нулевой",
        "<style>body{margin:0}#w{display:flex;width:500px}#k{container-type:inline-size;flex:1}#x{width:50px;height:20px}@container (min-width:200px){#x{width:350px}}</style><div id=w><div id=k><div id=x></div></div><div id=s style='width:200px'></div></div>",
        "w:0,0,500,20 k:0,0,300,20 x:0,0,350,20 s:300,0,200,20",
    ),
    (
        "04 вложенные",
        "<style>body{margin:0}.k{container-type:inline-size}#a{width:500px}@container (min-width:400px){#b{width:50%}}@container (max-width:300px){#x{height:33px}}#x{height:5px}</style><div id=a class=k><div id=b class=k><div id=x></div></div></div><div id=s style='height:4px'></div>",
        "a:0,0,500,5 b:0,0,250,5 x:0,0,250,5 s:0,5,945,4",
    ),
    (
        "05 size без высоты",
        "<style>body{margin:0}#k{container-type:size;width:300px}#x{height:20px}@container (max-height:0px){#x{height:44px}}</style><div id=k><div id=x></div></div><div id=s style='height:4px'></div>",
        "k:0,0,300,0 x:0,0,300,44 s:0,0,945,4",
    ),
    (
        "06 полоса прокрутки предка сужает контейнер",
        "<style>body{margin:0}#w{width:300px;height:100px;overflow:auto}#k{container-type:inline-size}#x{height:50px}@container (min-width:290px){#x{height:200px}}</style><div id=w><div id=k><div id=x></div></div></div>",
        "w:0,0,300,100 k:0,0,285,50 x:0,0,285,50",
    ),
    (
        "07 контейнер влияет на соседний через строку",
        "<style>body{margin:0}#w{display:grid;grid-template-columns:200px 200px}#k{container-type:inline-size}#x{height:20px}#m{container-type:size}#y{height:5px;width:5px}@container (min-width:200px){#x{height:120px}}@container (min-height:100px){#y{width:77px}}</style><div id=w><div id=k><div id=x></div></div><div id=m><div id=y></div></div></div>",
        "w:0,0,945,120 k:0,0,200,120 x:0,0,200,120 m:200,0,200,120 y:200,0,77,5",
    ),
    (
        "08 absolute выходит из контейнера",
        "<style>body{margin:0}#w{position:relative;width:400px;height:200px}#k{container-type:inline-size;margin:10px;width:300px}#x{position:absolute;right:0;bottom:0;width:10px;height:10px}@container (min-width:300px){#x{width:40px;height:30px}}</style><div id=w><div id=k><div id=x></div></div></div>",
        "w:0,10,400,200 k:10,10,300,0 x:360,180,40,30",
    ),
    (
        "09 базовая линия контейнера",
        "<style>body{margin:0}#w{display:flex;align-items:baseline;width:500px;font:20px/20px Arial}#k{container-type:inline-size;width:200px}#x{padding-top:0}@container (min-width:200px){#x{padding-top:30px}}</style><div id=w><div id=k><div id=x>a</div></div><div id=s>b</div></div>",
        "w:0,0,500,50 k:0,0,200,50 x:0,0,200,50 s:200,30,12.703125,20",
    ),
    (
        "10 корень — контейнер, фон и overflow у body",
        "<style>body{margin:0}html{container-type:inline-size}body{height:10px}@container (min-width:300px){body{overflow:hidden;margin:7px}}</style><div id=s style='height:3000px'></div>",
        "s:7,7,931,3000",
    ),
    (
        "11 появление боксов",
        "<style>body{margin:0}#k{container-type:inline-size;width:300px}#x{display:none;height:20px}@container (min-width:300px){#x{display:block}#k2::before{content:'';display:block;height:15px}}</style><div id=k><div id=x></div><div id=k2></div></div><div id=s style='height:4px'></div>",
        "k:0,0,300,35 x:0,0,300,20 k2:0,20,300,15 s:0,35,945,4",
    ),
    (
        "12 сужение окна контейнера правкой",
        "<style>body{margin:0}#k{container-type:inline-size;width:500px}#x{height:20px}@container (min-width:400px){#x{height:80px}}</style><div id=k><div id=x></div></div><div id=s style='height:4px'></div><script>s.offsetTop;k.style.width='300px';</script>",
        "k:0,0,300,20 x:0,0,300,20 s:0,20,945,4",
    ),
];

/// Страницы, где раскладка расходится с Chrome и без частичной: содержимое контейнера не должно
/// влиять на его размеры (3, 5), полоса появляется после стилей контейнера (6).
/// Название и наши рамки: перемена любой из них видна.
const DIFFERENT: [(&str, &str); 3] = [
    ("03", "w:0,0,500,20 k:0,0,350,20 x:0,0,350,20 s:350,0,150,20"),
    ("05", "k:0,0,300,20 x:0,0,300,20 s:0,20,945,4"),
    ("06", "w:0,0,300,100 k:0,0,300,50 x:0,0,300,50"),
];

const RECTS: &str = "[...document.querySelectorAll('[id]')].map(e => { let r = e.getBoundingClientRect(); \
    return e.id + ':' + [r.x, r.y, r.width, r.height].join() }).join(' ')";

#[test]
fn chrome_rects() {
    let bad: Vec<String> = CHROME
        .iter()
        .filter_map(|(name, html, want)| {
            let mut p = load(&format!("<!DOCTYPE html><meta charset=utf-8>{html}"));
            let got = ev(&mut p, RECTS);
            let known = DIFFERENT.iter().find(|d| d.0 == &name[..2]).map(|d| d.1);
            (got != known.unwrap_or(want)).then(|| format!("{name}: Chrome {want}, здесь {got}, известное расхождение: {known:?}"))
        })
        .collect();
    assert!(bad.is_empty(), "{bad:#?}");
}

/// След раскладок (`UNTRA_STYLE_TRACE`) теста `name` этого файла в дочернем процессе.
fn trace_of(name: &str) -> String {
    let file = std::env::temp_dir().join(format!("untra-container-pass-{name}-{}", std::process::id()));
    let out = Command::new(std::env::current_exe().expect("путь теста"))
        .args(["--exact", &format!("container_pass::{name}"), "--ignored", "--test-threads=1"])
        .env("UNTRA_STYLE_TRACE", &file)
        .output()
        .expect("дочерний процесс");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    let trace = std::fs::read_to_string(&file).expect("след");
    let _ = std::fs::remove_file(&file);
    trace
}

/// Страницы для [`random_pages_reuse_boxes`]: живые серии правок без полных раскладок сверки.
#[test]
#[ignore = "запускает random_pages_reuse_boxes"]
fn traced_random_pages() {
    for seed in 0..24 {
        let (html, steps) = random_page(seed);
        run(&html, &steps, false, false);
    }
}

/// Сколько частичных раскладок требуется от 24 случайных страниц. Измерено 222 из 270: 24 — первые
/// раскладки, 24 — загрузка шрифта, отказов нет. Запаса нет: шрифт загружен до правок (`idle`),
/// страницы заданы зёрнами, от времени число не зависит, и меньшее — новый отказ.
const PARTIAL: usize = 222;

/// Случайные страницы и правда идут через частичную раскладку: при сплошных отказах
/// `random_pages_*` сравнивали бы полную с полной.
#[test]
fn random_pages_reuse_boxes() {
    let trace = trace_of("traced_random_pages");
    let mut starts = std::collections::BTreeMap::<&str, usize>::new();
    for l in trace.lines() {
        let event = l.trim_start().split_once(' ').and_then(|(_, e)| e.strip_prefix("layout "));
        for kind in ["partial, containers", "refused:", "full:"] {
            if event.is_some_and(|e| e.starts_with(kind)) {
                *starts.entry(kind).or_default() += 1;
            }
        }
    }
    let partial = starts.get("partial, containers").copied().unwrap_or(0);
    assert!(partial >= PARTIAL, "{starts:?}");
}

/// Страница для [`edits_reuse_boxes`]: след раскладок пишет дочерний процесс.
#[test]
#[ignore = "запускает edits_reuse_boxes"]
fn traced_page() {
    let mut p = load(&format!(
        "{HEAD}<style>.k {{ container-type: inline-size }} @container (min-width: 200px) {{ .x {{ height: 30px }} }}</style>\
         <div id=a class=k style='width:300px'><div id=x class=x>x</div></div><div id=b class=k style='width:300px'><div class=x>y</div></div>"
    ));
    for (step, top) in [("0", "30"), ("x.textContent = 'xx'", "30"), ("a.style.width = '150px'", "20")] {
        assert_eq!(ev(&mut p, &format!("{step}; b.offsetTop")), top, "{step}");
    }
}

/// Правка на странице с запросами контейнеров раскладывается частично; второй проход — только
/// когда размеры контейнера сменились.
#[test]
fn edits_reuse_boxes() {
    let trace = trace_of("traced_page");
    // Вид каждой раскладки: «частичная» — её начало, число — проходы.
    let kinds: Vec<&str> = trace
        .lines()
        .filter_map(|l| {
            let event = l.trim_start().split_once(' ')?.1.strip_prefix("layout ")?;
            if event.starts_with("partial") {
                return Some("частичная");
            }
            event.split_once("passes:")?.1.split(' ').next()
        })
        .collect();
    // Последние две раскладки — от двух правок страницы.
    assert!(kinds.ends_with(&["частичная", "1", "частичная", "2"]), "{kinds:?}\n{trace}");
}
