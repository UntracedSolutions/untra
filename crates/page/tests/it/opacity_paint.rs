#![forbid(unsafe_code)]
//! Смена `opacity` (Blink `StyleDifference::opacity_changed` без `NeedsFullLayout`): раскладку
//! повторяет только переход через 1 (контекст наложения), а порядок наложения, попадание по точке
//! и отрисовка — те же, что у страницы, загруженной сразу с новым значением.

use std::sync::Arc;
use std::time::Duration;
use untra_dom::layout_count_for_testing as layouts;
use untra_page::{ClipRect, LoadOptions, Page, RunLimits, RunOutcome, ScreenshotImage, ScreenshotParams};

/// Каждый образец перекрыт следующим за ним блоком: без контекста наложения сверху блок, с ним —
/// образец. У `z` и `x` контекст есть и без `opacity`, у `c` бокса нет.
const HTML: &str = "<!DOCTYPE html><style>body { margin: 0; font: 16px/20px sans-serif } section { height: 30px; width: 200px } \
    section > div, section > p { height: 20px; margin: 0; background: rgb(0, 0, 200) } \
    .n { position: static; margin-top: -10px !important; background: rgb(0, 200, 0) !important } \
    #z { position: relative; z-index: 0 } #x { position: fixed; top: 60px; width: 200px } #x + .n { margin-top: 10px !important } \
    #c { display: contents !important } #c > div { height: 20px; background: rgb(200, 0, 0) } \
    #p::before { content: 'abc'; display: block; height: 20px; background: rgb(200, 0, 200); opacity: var(--o) } \
    #i, #u { background: rgb(200, 200, 0) } #u { opacity: .9 } @keyframes a { from { opacity: 0 } to { opacity: 1 } }</style>\
    <body><section><div id=b>блок</div><div class=n></div></section>\
    <section><div id=z>контекст</div><div class=n></div></section>\
    <section><div id=x>контекст</div><div class=n></div></section>\
    <section><div id=c><div>без бокса</div></div><div class=n></div></section>\
    <section><p id=p></p><div class=n></div></section>\
    <section><div>текст <span id=i>строчный <b>текст</b></span></div><div class=n>следующий текст строки</div></section>\
    <section><div id=o>внешний <span id=u>внутренний</span></div><div class=n></div></section><div id=v tabindex=0>виден</div></body>";

const IDS: [&str; 7] = ["b", "z", "x", "c", "p", "i", "o"];

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let mut profile = untra_profile::load(text).expect("пример профиля");
    profile.screen.refresh_rate = Some(60.0);
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    ev(
        &mut p,
        "set = (id, v) => { const e = document.getElementById(id); id === 'p' ? e.style.setProperty('--o', v) : e.style.opacity = v }; \
         hits = () => { const r = []; for (const x of [30, 90, 190]) for (let y = 2; y < 212; y += 4) \
           r.push(document.elementsFromPoint(x, y).map(e => e.id || e.className || e.localName).join('>')); return r.join() }; 0",
    );
    p
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn shot(p: &mut Page) -> Vec<u8> {
    let clip = Some(ClipRect { x: 0.0, y: 0.0, width: 210.0, height: 212.0 });
    p.capture_screenshot_pixels(ScreenshotParams { clip, ..ScreenshotParams::default() }).expect("снимок").rgba
}

/// Образец, точка, верхний в ней элемент и пиксель при `opacity` 1, 0.8, 0.2 и 0.
type Sample = (&'static str, u32, u32, [&'static str; 4], Option<[[u8; 3]; 4]>);

/// Снято в Chrome 157 (Linux, окно 1200×900, все образцы сразу): точка в перекрытии с соседом, затем
/// выше него. У `i` в перекрытии буквы — пикселя нет.
const CHROME: [Sample; 13] = [
    ("b", 190, 14, ["n", "b", "b", "b"], Some([[0, 200, 0], [0, 39, 160], [0, 159, 40], [0, 200, 0]])),
    ("z", 190, 44, ["z", "z", "z", "z"], Some([[0, 0, 200], [0, 39, 160], [0, 159, 40], [0, 200, 0]])),
    ("x", 190, 74, ["x", "x", "x", "x"], Some([[0, 0, 200], [0, 40, 160], [0, 160, 40], [0, 200, 0]])),
    ("c", 190, 114, ["n", "n", "n", "n"], Some([[0, 200, 0], [0, 200, 0], [0, 200, 0], [0, 200, 0]])),
    ("p", 190, 144, ["n", "p", "p", "p"], Some([[0, 200, 0], [160, 39, 160], [40, 159, 40], [0, 200, 0]])),
    ("i", 90, 173, ["n", "i", "i", "i"], None),
    ("o", 190, 204, ["n", "o", "o", "o"], Some([[0, 200, 0], [0, 39, 160], [0, 159, 40], [0, 200, 0]])),
    ("b", 190, 4, ["b", "b", "b", "b"], Some([[0, 0, 200], [50, 50, 210], [203, 203, 243], [255, 255, 255]])),
    ("z", 190, 34, ["z", "z", "z", "z"], Some([[0, 0, 200], [50, 50, 210], [203, 203, 243], [255, 255, 255]])),
    ("c", 190, 104, ["div", "div", "div", "div"], Some([[200, 0, 0], [200, 0, 0], [200, 0, 0], [200, 0, 0]])),
    ("p", 190, 134, ["p", "p", "p", "p"], Some([[200, 0, 200], [160, 0, 200], [40, 0, 200], [0, 0, 200]])),
    ("i", 90, 162, ["i", "i", "i", "i"], Some([[200, 200, 0], [160, 160, 39], [40, 40, 159], [0, 0, 200]])),
    ("o", 190, 194, ["o", "o", "o", "o"], Some([[0, 0, 200], [50, 50, 210], [203, 203, 243], [255, 255, 255]])),
];

fn screen(p: &mut Page) -> ScreenshotImage {
    p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок")
}

/// Пиксель `(x, y)` (у профиля `devicePixelRatio` 1) с точностью до округления смешения.
fn near(img: &ScreenshotImage, x: u32, y: u32, want: [u8; 3], what: &str) {
    let got = img.pixel(x, y).expect("пиксель");
    assert!(got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 1), "{what} ({x}, {y}): {got:?}, ждали {want:?}");
}

/// Непрозрачный канал `c` слоя с альфой `o` на белом в N32: `SkBlendARGB32` (SkColorData.h). CfT 157 при
/// .5 — 126 и 227 для 0 и 200, при .3 — 177 и 238.
fn over_white(c: u32, o: f64) -> u8 {
    let src = (o * 255.0).round() as u32 + 1;
    let prod = 0xFFFF - 255 * src;
    let dst = (prod + (prod >> 8)) >> 8;
    ((c * src + 255 * dst) >> 8) as u8
}

/// Попадание до и после отрисовки и сама отрисовка.
fn probe(p: &mut Page) -> (String, Vec<u8>) {
    let hits = ev(p, "hits()");
    let px = shot(p);
    assert_eq!(ev(p, "hits()"), hits, "попадание после снимка");
    (hits, px)
}

/// Все переходы между значениями у каждого образца — как у страницы с этим значением сразу. Что меняет
/// само значение у `p` и `i`: [`pseudo_opacity_matches_chrome`], [`inline_order_matches_chrome`].
#[test]
fn opacity_changes_match_fresh_page() {
    const VALUES: [&str; 5] = ["1", "0.8", "0.2", "0", "1"];
    for id in IDS {
        let fresh: Vec<_> = VALUES
            .iter()
            .map(|v| {
                let mut p = load(HTML);
                ev(&mut p, &format!("set('{id}', '{v}')"));
                probe(&mut p)
            })
            .collect();
        if !matches!(id, "p" | "i") {
            assert_ne!(fresh[1].1 == fresh[2].1, id != "c", "{id}: отрисовка");
            assert_eq!(fresh[0].0 == fresh[1].0, matches!(id, "z" | "x" | "c"), "{id}: порядок");
        }
        let mut p = load(HTML);
        ev(&mut p, &format!("set('{id}', '1')"));
        assert!(probe(&mut p) == fresh[0], "{id}: 1");
        let mut old = "1";
        for i in [1, 2, 3, 4, 3, 2, 0, 2, 1, 3, 1, 4] {
            let v = VALUES[i];
            let before = layouts();
            ev(&mut p, &format!("set('{id}', '{v}'); document.body.offsetHeight"));
            let n = layouts() - before;
            assert_eq!(n, u64::from((old == "1") != (v == "1")), "{id}: {old} → {v}, раскладок");
            let got = probe(&mut p);
            assert_eq!(got.0, fresh[i].0, "{id}: {old} → {v}, попадание");
            assert!(got.1 == fresh[i].1, "{id}: {old} → {v}, отрисовка");
            old = v;
        }
    }
}

/// Все образцы на одном документе проходят все значения подряд: попадание и цвет у отобранных `f` —
/// [`CHROME`].
fn matches_chrome(f: impl Fn(&Sample) -> bool) {
    let mut p = load(HTML);
    for v in [0, 1, 2, 3, 2, 1, 0] {
        for id in IDS {
            ev(&mut p, &format!("set('{id}', '{}')", ["1", "0.8", "0.2", "0"][v]));
        }
        let px = screen(&mut p);
        for (id, x, y, top, color) in CHROME.into_iter().filter(&f) {
            let hit = ev(&mut p, &format!("(e => e.id || e.className || e.localName)(document.elementFromPoint({x}, {y}))"));
            assert_eq!(hit, top[v], "{id} ({x}, {y}), значение {v}: попадание");
            if let Some(color) = color {
                near(&px, x, y, color[v], &format!("{id}, значение {v}"));
            }
        }
    }
}

#[test]
fn stacking_and_pixels_match_chrome() {
    matches_chrome(|s| s.0 != "p" && !in_text(s));
}

/// Точка `i` внутри текста соседа.
fn in_text(s: &Sample) -> bool {
    (s.0, s.2) == ("i", 173)
}

#[test]
#[ignore = "долг layout: попадание в текст отдельно от бокса родителя (SPEC, «Проверка попадания»)"]
fn inline_order_matches_chrome() {
    matches_chrome(in_text);
    changes_match_chrome("i", 3);
}

/// Уход `opacity` от 1 к 0.8 меняет ответ `points` точек `hits()` (снято в Chrome 157), а 0.8 и 0.2
/// рисуются по-разному.
fn changes_match_chrome(id: &str, points: usize) {
    let [one, most, few] = ["1", "0.8", "0.2"].map(|v| {
        let mut p = load(HTML);
        ev(&mut p, &format!("set('{id}', '{v}')"));
        probe(&mut p)
    });
    let moved = one.0.split(',').zip(most.0.split(',')).filter(|(a, b)| a != b).count();
    assert_eq!(moved, points, "{id}: порядок");
    assert!(most.1 != few.1, "{id}: отрисовка");
}

/// Бокс `::before` своих фона, контекста наложения и `opacity` в `Layout` не имеет
/// (`crates/layout/SPEC.md`, «Псевдоэлементы»): у нас в (190, 134) при любом значении фон хозяина.
#[test]
#[ignore = "долг layout: у псевдобокса нет своих фона и opacity"]
fn pseudo_opacity_matches_chrome() {
    matches_chrome(|s| s.0 == "p");
    changes_match_chrome("p", 6);
}

/// Снимок сразу после правки, которой раскладка не нужна, без чтения геометрии между ними.
#[test]
fn shot_right_after_paint_edit() {
    let edits = ["set('b', '.5')", "set('b', '.3')", "c.firstChild.style.backgroundColor = 'rgb(1, 2, 3)'", "o.style.color = 'red'", "set('b', '.6')"];
    // На потоке один `Runtime`: новые страницы — до проверяемой.
    let fresh = |n: usize| {
        let mut p = load(HTML);
        ev(&mut p, &format!("{}; 0", edits[..n].join("; ")));
        shot(&mut p)
    };
    let want: Vec<_> = (0..=edits.len()).map(fresh).collect();
    let mut p = load(HTML);
    ev(&mut p, "set('b', '.7'); 0");
    shot(&mut p);
    let before = layouts();
    for (n, edit) in edits.iter().enumerate() {
        ev(&mut p, &format!("{edit}; 0"));
        assert!(shot(&mut p) == want[n + 1], "{edit}");
        assert!(want[n] != want[n + 1], "{edit}: правка видна");
    }
    assert!(layouts() > before);
}

/// Снимок на каждом кадре анимации, геометрию страница не читает: цвет — по значению этого кадра.
#[test]
fn every_animation_frame_is_painted() {
    let mut p = load(HTML);
    shot(&mut p);
    ev(&mut p, "k = 0; f = () => { if (++k < 40) requestAnimationFrame(f) }; b.animate([{ opacity: .2 }, { opacity: .8 }], 1000); requestAnimationFrame(f); 0");
    let mut seen = std::collections::BTreeSet::new();
    let mut runs = 0;
    while p.run_until_idle(RunLimits { max_tasks: 1, max_time: Duration::from_secs(10) }) != RunOutcome::Idle && runs < 500 {
        runs += 1;
        let px = screen(&mut p);
        let o: f64 = ev(&mut p, "getComputedStyle(b).opacity").parse().expect("число");
        near(&px, 190, 4, [0, 0, 200].map(|c| over_white(c, o)), &format!("opacity {o}"));
        seen.insert((o * 1000.0) as u32);
    }
    assert!(seen.len() > 10, "разных кадров {}", seen.len());
}

/// Новый собственный размер картинки после смены `opacity`: перераскладка сохранённого дерева
/// прежние стили в отрисовку не отдаёт.
#[test]
fn image_resize_after_opacity_paints_new_value() {
    let svg = |w: u32, h: u32| format!("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='{w}' height='{h}'/%3E");
    let html = HTML.replace("</body>", &format!("<img id=g src=\"{}\"><img id=h src=\"{}\"></body>", svg(40, 30), svg(20, 10)));
    let mut p = load(&html);
    ev(&mut p, "set('b', '.5')");
    shot(&mut p);
    // Новый адрес раскладка уже учла, размера ещё нет; затем правка только для отрисовки.
    ev(&mut p, &format!("g.src = \"{}\"; document.body.offsetHeight; set('b', '.3'); document.body.offsetHeight", svg(60, 50)));
    idle(&mut p);
    let px = screen(&mut p);
    assert_eq!(ev(&mut p, "g.offsetWidth"), "60");
    // Цвет — из CfT 157.
    near(&px, 190, 4, [177, 177, 238], "opacity .3");
}

/// Раскладка другого элемента после смены `opacity` берёт новое значение.
#[test]
fn later_layout_reads_new_opacity() {
    let edit = "document.querySelector('.n').style.width = '150px'";
    let want = {
        let mut p = load(HTML);
        ev(&mut p, &format!("set('b', '.7'); set('p', '.7'); set('i', '.7'); {edit}"));
        probe(&mut p)
    };
    let mut p = load(HTML);
    ev(&mut p, "set('b', '.2'); set('p', '.2'); set('i', '.2')");
    probe(&mut p);
    ev(&mut p, "set('b', '.7'); set('p', '.7'); set('i', '.7'); document.body.offsetHeight");
    ev(&mut p, &format!("{edit}; document.body.offsetHeight"));
    assert!(probe(&mut p) == want);
}

/// Смена `opacity` (по одну сторону от 1), цвета, фона и `box-shadow` через `style`: раскладок 0 — и на странице с
/// правилом `::before`, элементам не подошедшим.
#[test]
fn paint_only_edits_do_not_lay_out() {
    const PLAIN: &str = "<!DOCTYPE html><style>#a { opacity: .5 }</style><body><div id=a>текст <span>внутри</span></div><p>рядом</p>";
    for html in [PLAIN.to_owned(), PLAIN.replace("</style>", " .no::before { content: 'x' }</style>")] {
        let mut p = load(&html);
        shot(&mut p);
        ev(&mut p, "a.offsetWidth");
        let before = layouts();
        for (prop, v, want) in [
            ("opacity", ".3", "0.3"),
            ("color", "rgb(1, 2, 3)", "rgb(1, 2, 3)"),
            ("backgroundColor", "rgb(4, 5, 6)", "rgb(4, 5, 6)"),
            ("boxShadow", "rgb(7, 8, 9) 1px 2px 3px 4px", "rgb(7, 8, 9) 1px 2px 3px 4px"),
            ("boxShadow", "none", "none"),
            ("opacity", "0", "0"),
            ("opacity", ".9", "0.9"),
        ] {
            ev(&mut p, &format!("a.style.{prop} = '{v}'; document.body.offsetHeight"));
            assert_eq!(ev(&mut p, &format!("getComputedStyle(a).{prop}")), want);
            assert_eq!(layouts(), before, "{prop}: {v}, {html}");
        }
        ev(&mut p, "a.style.width = '50px'; document.body.offsetHeight");
        assert_eq!(layouts(), before + 1, "ширина");
    }
}

/// Кадры анимации `opacity` раскладку не запускают.
#[test]
fn opacity_frames_do_not_lay_out() {
    const ANIMATE: &str = "e => e.animate([{ opacity: .2 }, { opacity: .8 }], 1000)";
    frames_do_not_lay_out(&[("b", ANIMATE), ("i", ANIMATE)]);
}

/// То же у перехода; значения и пиксели остановленного — из Chrome 157 (раскладок за 40 кадров там 0).
#[test]
#[ignore = "долг dom: переходы CSS не запускаются"]
fn transition_frames_do_not_lay_out() {
    frames_do_not_lay_out(&[("i", "e => { e.style.transition = 'opacity 1s'; e.style.opacity = '.8' }")]);
    let mut p = load(HTML);
    ev(&mut p, "set('i', '.2'); i.offsetWidth; i.style.transition = 'opacity 1s'; i.style.opacity = '.8'; an = i.getAnimations()[0]; an.pause(); 0");
    for (time, opacity, color) in [(250, "0.445106", [89, 89, 110]), (500, "0.681442", [135, 135, 64]), (750, "0.776275", [154, 154, 45])] {
        assert_eq!(ev(&mut p, &format!("an.currentTime = {time}; getComputedStyle(i).opacity")), opacity, "{time}");
        near(&screen(&mut p), 90, 162, color, &format!("переход, {time}"));
    }
}

fn frames_do_not_lay_out(cases: &[(&str, &str)]) {
    let mut p = load(HTML);
    ev(
        &mut p,
        "run = (id, f) => { seen = new Set; set(id, '.2'); const e = document.getElementById(id); e.offsetWidth; f(e); e.offsetWidth; let n = 0; \
           const step = () => { seen.add(getComputedStyle(e).opacity + e.offsetWidth); if (++n < 10) requestAnimationFrame(step); else e.getAnimations().forEach(a => a.pause()) }; \
           requestAnimationFrame(step) }; 0",
    );
    for (id, start) in cases {
        ev(&mut p, &format!("run('{id}', {start}); 0"));
        let before = layouts();
        idle(&mut p);
        let n = layouts() - before;
        let seen: u64 = ev(&mut p, "seen.size").parse().expect("число");
        assert!(seen > 5, "{id}: кадров {seen}");
        assert_eq!(n, 0, "{id}: раскладок");
    }
}

/// `opacity: 0` → `0.5` → `1`: фокус, `checkVisibility` и записи `IntersectionObserver` (с
/// `trackVisibility` — `isVisible` только при 1) следуют за значением без лишних записей; строки
/// сняты в Chrome 157.
#[test]
fn opacity_visibility_and_observers() {
    let mut p = load(HTML);
    ev(
        &mut p,
        "log = []; set('v', '0'); v.focus(); \
         new IntersectionObserver(r => r.forEach(e => log.push('io' + e.isIntersecting))).observe(v); \
         new IntersectionObserver(r => r.forEach(e => log.push('v' + e.isIntersecting + e.isVisible)), { trackVisibility: true, delay: 100 }).observe(v); \
         state = () => { const r = [document.activeElement.id, v.checkVisibility(), v.checkVisibility({ opacityProperty: true }), \
           v.checkVisibility({ checkOpacity: true }), getComputedStyle(v).visibility, ...log].join(); log = []; return r }; 0",
    );
    for (v, want) in [
        ("0", "v,true,false,false,visible,iotrue,vtruefalse"),
        ("0.5", "v,true,true,true,visible"),
        ("0", "v,true,false,false,visible"),
        ("1", "v,true,true,true,visible,vtruetrue"),
        ("0.5", "v,true,true,true,visible,vtruefalse"),
    ] {
        ev(&mut p, &format!("set('v', '{v}'); setTimeout(() => requestAnimationFrame(() => {{}}), 300); 0"));
        idle(&mut p);
        assert_eq!(ev(&mut p, "state()"), want, "{v}");
    }
}

/// Шаги страницы по одной задаче, пока есть работа; `f` — после каждой.
fn steps(p: &mut Page, mut f: impl FnMut(&mut Page)) {
    let one = RunLimits { max_tasks: 1, max_time: Duration::from_secs(10) };
    for _ in 0..500 {
        let done = p.run_until_idle(one) == RunOutcome::Idle;
        f(p);
        if done {
            break;
        }
    }
}

/// Кадры на время анимации `start` (в секунду длиной).
fn play(p: &mut Page, start: &str) {
    ev(p, &format!("k_ = 0; f_ = () => {{ if (++k_ < 58) requestAnimationFrame(f_) }}; an = {start}; requestAnimationFrame(f_); 0"));
}

const PAGE: &str = "<!DOCTYPE html><style>@property --x { syntax: '<length>'; inherits: false; initial-value: 0px } body { margin: 0 } #w { width: 400px } #a { position: relative; height: 20px } #a > i { display: block; width: 30px; height: 5px } \
    #v { width: var(--w); height: 5px } #f { float: left } #f::before { content: ''; display: block; width: 10px; height: 5px } \
    #q { container-type: inline-size; width: 400px } #r { height: 3px } @container (min-width: 300px) { #r { height: 7px } } \
    .no::before { content: 'x' }</style>\
    <body><div id=w><div id=a><i></i></div></div><div id=v></div><div id=f></div><div id=q><div id=r></div></div><div id=h></div></body>";

/// Анимация того, что читает раскладка: геометрия — по значению каждого кадра.
#[test]
fn animated_geometry_is_fresh_every_frame() {
    geometry_is_fresh(&[
        ("a.animate([{ width: '10px' }, { width: '110px' }], 1000)", "a.offsetWidth", "10 + 100 * t", 20),
        ("a.animate([{ display: 'block' }, { display: 'inline-block' }], 1000)", "a.offsetWidth", "t < .5 ? 400 : 30", 2),
        ("(a.style.transform = 'translateX(var(--x))', a.animate([{ '--x': '0px' }, { '--x': '100px' }], 1000))", "a.getBoundingClientRect().x", "100 * t", 20),
        ("a.animate([{ top: '0px' }, { top: '100px' }], 1000)", "a.getBoundingClientRect().y", "100 * t", 20),
        ("v.animate([{ '--w': '10px' }, { '--w': '110px' }], 1000)", "v.offsetWidth", "t < .5 ? 10 : 110", 2),
        ("e_.animate([{ width: '10px' }, { width: '110px' }], { duration: 1000, pseudoElement: '::before' })", "e_.offsetWidth", "10 + 100 * t", 20),
        ("r.animate([{ width: '10px' }, { width: '110px' }], 1000)", "r.offsetWidth", "10 + 100 * t", 20),
        ("q.animate([{ width: '200px' }, { width: '400px' }], 1000)", "r.offsetHeight", "200 + 200 * t < 300 ? 3 : 7", 2),
        ("s.animate([{ height: '10px' }, { height: '110px' }], 1000)", "h.offsetHeight", "10 + 100 * t", 20),
    ]);
}

/// То же у самого `transform`; положения остановленной анимации — из Chrome 157.
#[test]
#[ignore = "долг style: transform в анимации переключается на доле 0.5"]
fn animated_transform_is_interpolated() {
    geometry_is_fresh(&[("a.animate([{ transform: 'none' }, { transform: 'translateX(100px)' }], 1000)", "a.getBoundingClientRect().x", "100 * t", 20)]);
    paused_matches_chrome(PAGE, "[{ transform: 'none' }, { transform: 'translateX(100px)' }]", "a.getBoundingClientRect().x", ["25", "50", "75"]);
}

/// Значение `read` у остановленной анимации элемента `a` на 250, 500 и 750 мс из 1000.
fn paused_matches_chrome(html: &str, frames: &str, read: &str, want: [&str; 3]) {
    let mut p = load(html);
    ev(&mut p, &format!("an = a.animate({frames}, 1000); an.pause(); 0"));
    for (time, want) in [250, 500, 750].into_iter().zip(want) {
        assert_eq!(ev(&mut p, &format!("an.currentTime = {time}; {read}")), want, "{frames}, {time}");
    }
}

/// Случай: анимация, прочитанное, ожидание по доле `t`, наименьшее число разных значений.
fn geometry_is_fresh(cases: &[(&str, &str, &str, usize)]) {
    for &(start, got, want, distinct) in cases {
        let mut p = load(PAGE);
        ev(&mut p, "e_ = document.getElementById('f'); s = document.createElement('div'); h.attachShadow({ mode: 'open' }).append(s); document.body.offsetHeight; 0");
        shot(&mut p);
        play(&mut p, start);
        let mut seen = std::collections::BTreeSet::new();
        steps(&mut p, |p| {
            let both = ev(p, &format!("(t => t === null ? '' : [{got}, {want}].join())(an.effect.getComputedTiming().progress)"));
            let Some((got, want)) = both.split_once(',') else { return };
            let (got, want): (f64, f64) = (got.parse().expect("число"), want.parse().expect("число"));
            assert!((got - want).abs() <= 0.51, "{start}: {got}, ждали {want}");
            seen.insert(got as i64);
        });
        assert!(seen.len() >= distinct, "{start}: разных значений {}", seen.len());
    }
}

const PAINTED: &str = "<!DOCTYPE html><style>@property --x { syntax: '<length>'; inherits: false; initial-value: 0px } body { margin: 0 } #a { box-sizing: border-box; width: 200px; height: 60px; border: 10px solid rgb(0, 0, 0) } \
    #a > i { display: block; width: 20px; height: 20px; background: currentcolor } .no::before { content: 'x' }</style><body><div id=a><i></i></div></body>";

/// Анимации, которых раскладка не читает: на кадрах раскладок нет.
#[test]
fn painted_animations_do_not_lay_out() {
    painted_frames_do_not_lay_out(&[
        "[{ opacity: .2 }, { opacity: .8 }]",
        "[{ color: 'rgb(0, 0, 0)' }, { color: 'rgb(200, 100, 0)' }]",
        "[{ backgroundColor: 'rgb(0, 0, 0)' }, { backgroundColor: 'rgb(200, 100, 0)' }]",
        "[{ borderColor: 'rgb(0, 0, 0)' }, { borderColor: 'rgb(200, 100, 0)' }]",
        "[{ '--x': '0px' }, { '--x': '100px' }]",
    ]);
}

/// То же у самого `background-position`; значения остановленной анимации — из Chrome 157 (раскладок за
/// 40 кадров там 0).
#[test]
#[ignore = "долг style: background-position в анимации переключается на доле 0.5"]
fn animated_background_position_does_not_lay_out() {
    painted_frames_do_not_lay_out(&["[{ backgroundPosition: '0 0' }, { backgroundPosition: '100px 0' }]"]);
    paused_matches_chrome(PAINTED, "[{ backgroundPosition: '0 0' }, { backgroundPosition: '100px 0' }]", "getComputedStyle(a).backgroundPosition", ["25px 0px", "50px 0px", "75px 0px"]);
}

fn painted_frames_do_not_lay_out(cases: &[&str]) {
    for frames in cases {
        let mut p = load(PAINTED);
        ev(&mut p, "a.style.backgroundPosition = 'var(--x) 0'; 0");
        play(&mut p, &format!("a.animate({frames}, 1000)"));
        // Первый кадр: `opacity` ниже 1 заводит контекст наложения.
        ev(&mut p, "a.offsetWidth");
        let before = layouts();
        let mut values = std::collections::BTreeSet::new();
        steps(&mut p, |p| {
            if ev(p, "an.playState") == "running" {
                values.insert(ev(p, "a.offsetWidth; (c => [c.opacity, c.color, c.backgroundColor, c.borderTopColor, c.backgroundPosition].join())(getComputedStyle(a))"));
                assert_eq!(layouts(), before, "{frames}");
            }
        });
        assert!(values.len() > 10, "{frames}: разных значений {}", values.len());
    }
}

/// Снимок каждого кадра после чтения геометрии — с цветом и положением фона этого кадра.
#[test]
fn painted_animations_are_fresh_every_frame() {
    // Анимация, точка, вычисленное значение цвета в ней.
    for (frames, x, y, value) in [
        ("[{ color: 'rgb(0, 0, 0)' }, { color: 'rgb(200, 100, 0)' }]", 15, 15, "getComputedStyle(a).color"),
        ("[{ backgroundColor: 'rgb(0, 0, 0)' }, { backgroundColor: 'rgb(200, 100, 0)' }]", 100, 40, "getComputedStyle(a).backgroundColor"),
        ("[{ borderColor: 'rgb(0, 0, 0)' }, { borderColor: 'rgb(200, 100, 0)' }]", 100, 5, "getComputedStyle(a).borderTopColor"),
    ] {
        let mut p = load(PAINTED);
        play(&mut p, &format!("a.animate({frames}, 1000)"));
        let mut seen = std::collections::BTreeSet::new();
        steps(&mut p, |p| {
            if ev(p, "an.playState") != "running" {
                return;
            }
            ev(p, "a.offsetWidth");
            let px = screen(p);
            let c = ev(p, value);
            let c: Vec<u8> = c.trim_start_matches("rgb(").trim_end_matches(')').split(", ").map(|v| v.parse().expect("канал")).collect();
            near(&px, x, y, [c[0], c[1], c[2]], frames);
            seen.insert(c);
        });
        assert!(seen.len() > 10, "{frames}: разных кадров {}", seen.len());
    }
    // Граница двух цветов едет вместе с фоном: 100px + положение.
    let mut p = load(PAINTED);
    ev(&mut p, "a.style.background = `url(\"data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='200' height='60'%3E%3Crect width='100' height='60' fill='rgb(200,0,0)'/%3E%3Crect x='100' width='100' height='60' fill='rgb(0,0,200)'/%3E%3C/svg%3E\") var(--x) 0 no-repeat`; a.style.border = 'none'; 0");
    idle(&mut p);
    play(&mut p, "a.animate([{ '--x': '0px' }, { '--x': '100px' }], 1000)");
    let mut sides = [0, 0];
    steps(&mut p, |p| {
        ev(p, "a.offsetWidth");
        let px = screen(p);
        let Ok(at) = ev(p, "an.playState == 'running' ? 100 + parseFloat(getComputedStyle(a).backgroundPositionX) : ''").parse::<f64>() else { return };
        if (at - 150.5).abs() > 2.0 {
            let red = at > 150.5;
            near(&px, 150, 50, if red { [200, 0, 0] } else { [0, 0, 200] }, &format!("граница {at}"));
            sides[usize::from(red)] += 1;
        }
    });
    assert!(sides[0] > 5 && sides[1] > 5, "{sides:?}");
}

/// Правка дерева, класса или текста в одном кадре с анимацией `opacity` раскладку не теряет.
#[test]
fn edits_next_to_opacity_frames_lay_out() {
    let mut p = load("<!DOCTYPE html><style>body { margin: 0 } #a { height: 5px; width: 50px } #a.w { width: 80px } #t { float: left; font: 10px/10px monospace }</style>\
        <body><div id=o>o</div><div id=a></div><div id=t></div><div id=k></div></body>");
    ev(
        &mut p,
        "bad = []; n = 0; o.animate([{ opacity: .2 }, { opacity: .8 }], 1000); let last = 0; \
         const step = () => { n++; \
           if (n % 3 == 0) { a.classList.toggle('w'); if (a.offsetWidth != (a.className ? 80 : 50)) bad.push('класс' + n) } \
           if (n % 3 == 1) { const c = document.createElement('p'); c.style.cssText = 'margin: 0; height: 5px'; k.append(c); if (k.offsetHeight != 5 * k.childNodes.length) bad.push('дерево' + n) } \
           if (n % 3 == 2) { t.textContent += 'x'; if (t.offsetWidth <= last) bad.push('текст' + n); last = t.offsetWidth } \
           if (n < 40) requestAnimationFrame(step) }; requestAnimationFrame(step); 0",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "[n, bad].join()"), "40,");
}

/// Правка текста, после которой прочитан только стиль, раскладки ждёт: смена выборки анимации
/// `opacity` до чтения геометрии её не отменяет.
#[test]
fn unread_edit_survives_opacity_sample() {
    let mut p = load("<!DOCTYPE html><style>#t { float: left; font: 10px/10px monospace }</style><body><div id=o>o</div><div id=t>x</div></body>");
    ev(&mut p, "an = o.animate([{ opacity: .2 }, { opacity: .8 }], 1000); an.pause(); t.offsetWidth");
    for time in [100, 200, 300] {
        let got = ev(
            &mut p,
            &format!(
                "(() => {{ const w = t.offsetWidth; t.firstChild.data += 'xx'; getComputedStyle(t).color; \
                 an.currentTime = {time}; getComputedStyle(o).opacity; return t.offsetWidth > w }})()"
            ),
        );
        assert_eq!(got, "true", "{time}");
    }
}

/// Конец анимации: снимок сразу после него — с последним значением при `fill: 'forwards'` и с
/// собственным стилем без `fill`; цвета — из CfT 157.
#[test]
fn shot_right_after_animation_end() {
    for (fill, want) in [("forwards", [50, 50, 210]), ("none", [126, 126, 227])] {
        let mut p = load(HTML);
        ev(&mut p, "set('b', '.5'); 0");
        shot(&mut p);
        play(&mut p, &format!("b.animate([{{ opacity: .2 }}, {{ opacity: .8 }}], {{ duration: 500, fill: '{fill}' }})"));
        let mut ended = false;
        steps(&mut p, |p| {
            let px = screen(p);
            if !ended && ev(p, "an.playState") == "finished" {
                ended = true;
                near(&px, 190, 4, want, fill);
            }
        });
        assert!(ended, "{fill}");
        near(&screen(&mut p), 190, 4, want, fill);
    }
}

const FRAME: &str = "<!DOCTYPE html><style>body { margin: 0 } iframe { border: 0; display: block; width: 200px; height: 60px }</style><body>\
    <iframe id=f srcdoc=\"<!DOCTYPE html><style>body { margin: 0 } #o { height: 20px; background: rgb(0, 0, 200) } #w { height: 5px }</style><div id=o></div><div id=w></div>\"></iframe></body>";

/// Анимации документа во фрейме: геометрия — по значению кадра.
#[test]
fn animation_inside_iframe_is_fresh_every_frame() {
    iframe_frames(false);
}

/// То же и снимок; ширина и пиксели остановленных анимаций — из Chrome 157.
#[test]
#[ignore = "долг dom: содержимое iframe в снимок не попадает"]
fn animation_inside_iframe_is_painted() {
    iframe_frames(true);
    let mut p = load(FRAME);
    ev(
        &mut p,
        "d = f.contentDocument; o = d.getElementById('o'); w = d.getElementById('w'); \
         an = [w.animate([{ width: '10px' }, { width: '110px' }], 1000), o.animate([{ opacity: .2 }, { opacity: .8 }], 1000)]; an.forEach(a => a.pause()); 0",
    );
    for (time, want, color) in [(250, "0.35,35", [166, 166, 236]), (500, "0.5,60", [127, 127, 227]), (750, "0.65,85", [89, 89, 219])] {
        let got = ev(&mut p, &format!("an.forEach(a => a.currentTime = {time}); [f.contentWindow.getComputedStyle(o).opacity, w.offsetWidth].join()"));
        assert_eq!(got, want, "{time}");
        near(&screen(&mut p), 100, 10, color, &format!("фрейм, {time}"));
    }
}

fn iframe_frames(paint: bool) {
    let mut p = load(FRAME);
    ev(&mut p, "d = f.contentDocument; o = d.getElementById('o'); w = d.getElementById('w'); 0");
    shot(&mut p);
    play(&mut p, "(w.animate([{ width: '10px' }, { width: '110px' }], 1000), o.animate([{ opacity: .2 }, { opacity: .8 }], 1000))");
    let mut seen = std::collections::BTreeSet::new();
    steps(&mut p, |p| {
        let px = screen(p);
        let all = ev(p, "an.playState == 'running' ? [f.contentWindow.getComputedStyle(o).opacity, w.offsetWidth, 10 + 100 * an.effect.getComputedTiming().progress].join() : ''");
        let v: Vec<f64> = all.split(',').filter_map(|x| x.parse().ok()).collect();
        let [opacity, width, want] = v[..] else { return };
        let c = |v: f64| (255.0 + (v - 255.0) * opacity).round() as u8;
        if paint {
            near(&px, 100, 10, [c(0.0), c(0.0), c(200.0)], &format!("opacity {opacity}"));
        }
        assert!((width - want).abs() <= 0.51, "ширина {width}, ждали {want}");
        seen.insert(width as i64);
    });
    assert!(seen.len() > 20, "разных кадров {}", seen.len());
}
