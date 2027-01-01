#![forbid(unsafe_code)]
//! `getBoundingClientRect`/`getClientRects` SVG-фигур (Blink 157 `Element::ClientQuads`: рамка
//! `ObjectBoundingBox` без обводки; `LayoutSVGShape` и его наследники). Готовые ожидания — из WPT 157
//! (`svg/geometry/svg-get-bounding-client-rect-in-non-rendered-elements.html`), остальные посчитаны по
//! геометрии: `body` без отступов, внешний `svg` — блок в начале окна.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Url};

fn load(body: &str) -> Page {
    let html = format!("<!DOCTYPE html><style>body{{margin:0}}svg{{display:block}}</style>{body}");
    idle(Page::load_with(html.as_bytes(), opts(None)).expect("загрузка"))
}

fn opts(loader: Option<Arc<dyn ResourceLoader>>) -> LoadOptions {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    LoadOptions { virtual_time: true, loader, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT }
}

fn idle(mut p: Page) -> Page {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p
}

/// Ответ на любой запрос — документ `image/svg+xml`.
struct SvgDocument(&'static str);

impl ResourceLoader for SvgDocument {
    fn start(&self, request: Request, reply: Reply) {
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            status_text: String::new(),
            headers: vec![("content-type".into(), "image/svg+xml".into())],
            body: self.0.as_bytes().to_vec(),
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        }));
    }
}

/// Рамка `#id` строкой `x y w h` (до 1/1000) и число рамок `getClientRects`; единственная рамка
/// списка совпадает с `getBoundingClientRect`.
fn rect(p: &mut Page, id: &str) -> (String, usize) {
    let src = format!(
        "(() => {{ const e = document.getElementById('{id}');\
         const f = r => [r.x, r.y, r.width, r.height].map(v => Math.round(v * 1000) / 1000).join(' ');\
         const l = [...e.getClientRects()].map(f), b = f(e.getBoundingClientRect());\
         if (l.length > 1 || (l.length && l[0] !== b)) throw new Error(l + ' | ' + b);\
         return b + '|' + l.length; }})()"
    );
    let s = p.evaluate(&src).unwrap_or_else(|e| panic!("{id}: {e}"));
    let (b, n) = s.split_once('|').unwrap_or_else(|| panic!("{id}: {s}"));
    (b.to_string(), n.parse().expect("число"))
}

/// Для каждой пары — бокс есть и рамка равна ожидаемой.
fn check(p: &mut Page, want: &[(&str, &str)]) {
    let got: Vec<_> = want.iter().map(|(id, _)| (*id, rect(p, id))).collect();
    let want: Vec<_> = want.iter().map(|(id, r)| (*id, (r.to_string(), 1))).collect();
    assert_eq!(got, want);
}

/// Для каждого id — бокса нет: нули и пустой список.
fn check_no_box(p: &mut Page, ids: &[&str]) {
    for id in ids {
        assert_eq!(rect(p, id), ("0 0 0 0".to_string(), 0), "{id}");
    }
}

#[test]
fn basic_shapes() {
    let mut p = load(
        "<svg width=300 height=200>\
         <rect id=r x=10 y=20 width=30 height=40 />\
         <rect id=pct x=10% y=10% width=50% height=25% />\
         <circle id=c cx=100 cy=50 r=20 />\
         <ellipse id=e cx=150 cy=80 rx=30 ry=10 />\
         <ellipse id=auto cx=150 cy=80 ry=10 />\
         <line id=l x1=90 y1=10 x2=20 y2=60 />\
         <polyline id=pl points='10,10 50,30 20,70' />\
         <polygon id=pg points='100 100, 140 110 120 160 999' />\
         </svg>",
    );
    check(
        &mut p,
        &[
            ("r", "10 20 30 40"),
            ("pct", "30 20 150 50"),
            ("c", "80 30 40 40"),
            ("e", "120 70 60 20"),
            ("auto", "140 70 20 20"),
            ("l", "20 10 70 50"),
            ("pl", "10 10 40 60"),
            ("pg", "100 100 40 60"),
        ],
    );
}

/// Пустая фигура бокс имеет (`fill_bounding_box_` нулевого размера): отрицательную длину отвергает
/// разбор свойства, ошибка в `points` очищает список, рамка пустого контура — начало координат svg.
#[test]
fn empty_shapes_keep_position() {
    let mut p = load(
        "<div style='height:5px'></div><svg width=100 height=100>\
         <rect id=neg x=10 y=20 width=-5 height=30 />\
         <circle id=c cx=40 cy=50 r=-1 />\
         <ellipse id=e cx=40 cy=50 rx=-1 ry=4 />\
         <polyline id=bad points='10,10 oops' />\
         <polygon id=none />\
         </svg>",
    );
    check(
        &mut p,
        &[("neg", "10 25 0 30"), ("c", "40 55 0 0"), ("e", "36 51 8 8"), ("bad", "0 5 0 0"), ("none", "0 5 0 0")],
    );
}

#[test]
fn transforms_of_shape_and_ancestors() {
    let mut p = load(
        "<svg width=300 height=300>\
         <rect id=own x=1 y=2 width=10 height=20 transform='translate(5,7) scale(2)' />\
         <g transform='translate(100 50)'><a transform='scale(3)'>\
         <rect id=nested x=1 y=2 width=10 height=20 transform='translate(4)' /></a></g>\
         <rect id=rot x=10 y=0 width=20 height=10 transform='rotate(90)' />\
         <circle id=m cx=0 cy=0 r=10 transform='matrix(1 0 0 2 50 60)' />\
         </svg>",
    );
    check(&mut p, &[("own", "7 11 20 40"), ("nested", "115 56 30 60"), ("rot", "-10 10 10 20"), ("m", "40 40 20 40")]);
}

/// `viewBox` внешнего `svg` и `preserveAspectRatio` (SVG 1.1 §7.8): область 200×100, viewBox 50×50,
/// масштаб meet — 2, slice — 4, none — 4×2.
#[test]
fn view_box_and_preserve_aspect_ratio() {
    let svg = |id: &str, par: &str| {
        format!(
            "<svg width=200 height=100 viewBox='10 10 50 50' {par}><rect id={id} x=20 y=20 width=10 height=10 /></svg>"
        )
    };
    let body = [
        svg("mid", ""),
        svg("min", "preserveAspectRatio='xMinYMin meet'"),
        svg("max", "preserveAspectRatio='xMaxYMax'"),
        svg("slice", "preserveAspectRatio='xMidYMid slice'"),
        svg("none", "preserveAspectRatio='none'"),
    ]
    .concat();
    check(
        &mut load(&body),
        &[
            ("mid", "70 20 20 20"),
            ("min", "20 120 20 20"),
            ("max", "120 220 20 20"),
            // Масштаб 4, по y лишние 100 делятся пополам: 4·10 − 50 = −10 от верха своего svg (300).
            ("slice", "40 290 40 40"),
            ("none", "40 420 40 20"),
        ],
    );
}

#[test]
fn nested_svg() {
    let mut p = load(
        "<svg width=400 height=300>\
         <svg x=10 y=20 width=100 height=100><rect id=a x=5 y=6 width=50% height=10 /></svg>\
         <g transform='translate(100 0)'><svg x=10 y=10 width=100 height=50 viewBox='0 0 50 50'>\
         <rect id=vb width=10 height=20 /></svg></g>\
         <svg x=10 y=10 transform='scale(2)' width=50 height=50><rect id=t width=5 height=5 /></svg>\
         <svg x=200 y=200><rect id=full width=50% height=50% /></svg>\
         </svg>",
    );
    check(&mut p, &[("a", "15 26 50 10"), ("vb", "135 10 10 20"), ("t", "20 20 10 10"), ("full", "200 200 200 150")]);
}

/// Рамка и padding внешнего `svg` сдвигают начало координат в область содержимого.
#[test]
fn outer_svg_border_and_padding() {
    let mut p = load(
        "<div style='height:10px'></div>\
         <svg width=100 height=100 viewBox='0 0 50 50' style='margin-left:7px;border:solid 3px;border-top-width:4px;\
         padding:5px 0 0 11px'><rect id=r x=1 y=2 width=10 height=10 /></svg>",
    );
    check(&mut p, &[("r", "23 23 20 20")]);
}

/// Обводка в рамку не входит (`Element::ClientQuads` берёт `ObjectBoundingBox`, element.cc:3447).
#[test]
fn stroke_is_not_included() {
    let mut p = load(
        "<svg width=100 height=100 stroke=black stroke-width=8>\
         <rect id=r x=10 y=10 width=20 height=20 /><line id=l x1=10 y1=50 x2=60 y2=50 /></svg>",
    );
    check(&mut p, &[("r", "10 10 20 20"), ("l", "10 50 50 0")]);
}

/// `display:none` у фигуры, предка SVG и предка HTML; случаи WPT
/// `svg-get-bounding-client-rect-in-non-rendered-elements.html` и прочие скрытые контейнеры.
#[test]
fn shapes_without_box() {
    let mut p = load(
        "<svg width=100 height=20>\
         <g display=none><rect id=rect1 width=10 height=10 /></g>\
         <symbol><rect id=rect2 display=none width=10 height=10 /></symbol>\
         <symbol><rect id=sym width=10 height=10 /></symbol>\
         <g><rect id=rect3 display=none width=10 height=10 /></g>\
         <defs><rect id=rect4 width=10 height=10 /></defs>\
         <pattern><rect id=rect5 width=10 height=10 /></pattern>\
         <g><rect id=rect6 width=10 height=10 /></g>\
         <clipPath><rect id=clip width=10 height=10 /></clipPath>\
         <mask><rect id=mask width=10 height=10 /></mask>\
         <marker><g><rect id=marker width=10 height=10 /></g></marker>\
         <linearGradient><rect id=gradient width=10 height=10 /></linearGradient>\
         <filter><rect id=filter width=10 height=10 /></filter>\
         <rect width=10 height=10><circle id=inshape r=5 /></rect>\
         <rect id=css style='display:none' width=10 height=10 />\
         </svg>\
         <div style='display:none'><svg width=100 height=20><rect id=html width=10 height=10 /></svg></div>",
    );
    check(&mut p, &[("rect6", "0 0 10 10")]);
    check_no_box(
        &mut p,
        &[
            "rect1", "rect2", "sym", "rect3", "rect4", "rect5", "clip", "mask", "marker", "gradient", "filter",
            "inshape", "css", "html",
        ],
    );
}

// Ожидания тестов ниже сняты Chrome 157.0.8103.78 linux (headless, окно 800×600).

/// Пустая область просмотра: матрица `viewBox` единичная (svg_fit_to_view_box.cc:73), бокс есть,
/// проценты — от `viewBox`, а без него от самой нулевой области.
#[test]
fn empty_viewport_keeps_boxes() {
    let mut p = load(
        "<svg width=0 height=0 viewBox='0 0 24 24'><rect id=zero width=24 height=24 /></svg>\
         <svg width=0 height=0 viewBox='0 0 24 24'><rect id=pct width=50% height=50% /></svg>\
         <svg width=100 height=100>\
         <svg x=3 y=4 width=0 viewBox='0 0 24 24'><rect id=n width=24 height=24 /></svg>\
         <svg x=3 y=4 height=0><rect id=nh width=24 height=50% /></svg>\
         <svg x=3 y=4 width=0><rect id=nw width=50% height=5 /></svg>\
         <svg width=-5 height=10><rect id=neg width=50% height=50% /></svg></svg>",
    );
    check(
        &mut p,
        &[
            ("zero", "0 0 24 24"),
            ("pct", "0 0 12 12"),
            ("n", "3 4 24 24"),
            ("nh", "3 4 24 0"),
            ("nw", "3 4 0 5"),
            ("neg", "0 0 0 5"),
        ],
    );
}

/// Корень .svg-документа: масштаб и проценты — от размера самого `svg`, не окна.
#[test]
fn svg_document_root() {
    let loader = SvgDocument(
        "<svg xmlns='http://www.w3.org/2000/svg' width='100' height='100' viewBox='0 0 50 50'>\
         <rect id='r' x='5' y='5' width='10' height='10'/><rect id='p' width='50%' height='10%'/></svg>",
    );
    let url = Url::parse("https://a.test/d.svg").expect("адрес");
    let mut p = idle(Page::load_url(url, opts(Some(Arc::new(loader)))).expect("загрузка"));
    check(&mut p, &[("r", "10 10 20 20"), ("p", "0 0 50 10")]);
}

/// Синтаксис `points` и чисел (`SVGPointList::Parse`, `GenericParseNumber`).
#[test]
fn points_syntax() {
    let mut p = load(
        "<svg width=100 height=100><polygon id=dc points='10,,10 5 5'/><polygon id=lead points=',10 10 5 5'/>\
         <polygon id=trail points='10 10 20 20,'/><polygon id=odd points='10 10 20 20 30'/>\
         <polygon id=dot points='1. 1 5 5'/><polygon id=glued points='1.5.5 4-2'/>\
         <polygon id=huge points='1e39 1 5 5'/></svg>",
    );
    check(
        &mut p,
        &[
            ("dc", "0 0 0 0"),
            ("lead", "0 0 0 0"),
            ("trail", "10 10 10 10"),
            ("odd", "10 10 10 10"),
            ("dot", "0 0 0 0"),
            ("glued", "1.5 -2 2.5 2.5"),
            ("huge", "0 0 0 0"),
        ],
    );
}

/// Огромные длины ограничены, а не бесконечны; преобразование с числом вне `float` неверно целиком.
#[test]
fn huge_numbers() {
    let mut p = load(
        "<svg width=100 height=100><rect id=x x=1e999 width=10 height=10 /><rect id=w width=1e999 height=10 />\
         <circle id=r r=1e999 /><rect id=t width=10 height=10 transform='translate(1e999) rotate(45)'/>\
         <rect id=dot width='10.' height=10 /></svg>",
    );
    check(
        &mut p,
        &[
            ("x", "33554428 0 10 10"),
            ("w", "0 0 33554428 10"),
            ("r", "-33554428 -33554428 67108856 67108856"),
            ("t", "0 0 10 10"),
            ("dot", "0 0 0 10"),
        ],
    );
}

#[test]
fn page_scroll() {
    let mut p = load(
        "<div style='height:30px'></div><svg width=100 height=100><rect id=r x=10 y=20 width=30 height=40 /></svg>\
         <div style='height:2000px;width:2000px'></div>",
    );
    p.evaluate("scrollTo(15, 70)").expect("прокрутка");
    check(&mut p, &[("r", "-5 -20 30 40")]);
}
