#![forbid(unsafe_code)]
//! Единицы контейнеров `cqw`, `cqh`, `cqi`, `cqb`, `cqmin`, `cqmax`.
//!
//! Все ожидания сняты в Chrome for Testing 157.0.8103.78 linux64 (`--headless --no-sandbox
//! --disable-gpu --window-size=945,1117 --dump-dom`) на тех же страницах, теми же выражениями.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits};

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

const PAGE: &str = r#"<!DOCTYPE html><meta charset=utf-8><style>
body { margin: 0 } .s { container-type: size } .n { container-type: inline-size }
.u { padding: 1cqw 1cqh 1cqi 1cqb; margin-left: 1cqmin; margin-right: 1cqmax }
#ps::before { content: ''; width: 10cqw; height: 10cqh } #ps::marker { font-size: 10cqw }
#ps::after { content: ''; font-size: 10cqw; width: 1em } #ps::selection { text-decoration-thickness: 10cqw }
#fl::first-line { font-size: 10cqw } #fl::first-letter { font-size: 10cqw }
#in { container-type: size; width: 16px; height: 16px }
@container (width = 50cqw) { #q { --w: 1 } } @container (width = 10cqh) { #q { --h: 1 } }
@container (width = 50cqi) { #q { --i: 1 } } @container (width = 10cqb) { #q { --b: 1 } }
@container (width = 50cqmin) { #q { --mn: 1 } } @container (width = 10cqmax) { #q { --mx: 1 } }
@container (width = calc(25cqw + 5cqh)) { #q { --c: 1 } }
@container (aspect-ratio = calc(50cqw / 16px)) { #q { --r: 1 } } @container (16px <= width <= 50cqw) { #q { --lr: 1 } }
#hid { display: none }</style>
<div id=no class=u></div>
<div class=n style="width:300px;height:120px"><div id=inl class=u></div></div>
<div class=s style="width:500px;height:400px"><div class=n style="width:300px;height:120px"><div id=nest class=u></div>
<div id=vert class=u style="writing-mode:vertical-rl"></div><div id=vf style="writing-mode:vertical-rl;font-size:10cqi"></div></div></div>
<div class=s style="width:500px;height:400px"><div class=n style="width:300px;height:120px;writing-mode:vertical-rl">
<div id=vcont class=u style="writing-mode:horizontal-tb"></div><div id=vcont2 class=u></div></div></div>
<div class=s id=self style="width:200px;height:100px;border:5px solid;padding:10px;margin-left:10cqw"><div id=cbox class=u></div></div>
<div class=s style="width:300px;height:250px"><div id=ps class=s style="width:200px;height:150px;display:list-item"></div></div>
<div class=s style="width:300px;height:250px"><div id=fl class=s style="width:200px;height:150px">text</div></div>
<div class=s style="width:400px;height:200px"><div id=calc style="width:calc(10cqw + 5px);height:max(10cqh,1px);font-size:5cqw;line-height:2cqh;letter-spacing:calc(1cqw*2);margin-top:1em;transform:translate(10cqw,10cqh);padding-left:3cqmin;background:linear-gradient(red 10cqw,blue 20cqh);opacity:calc(10cqw/80px)"><div id=em style="width:2em;height:1lh"></div></div></div>
<div class=s style="width:32px;height:160px"><div id=in><div id=q></div></div></div>
<div id=host class=s style="width:250px;height:150px"><div id=sl class=u slot=a></div><div id=sl2 class=u></div></div>
<div class=s style="width:400px;height:300px"><div id=hid class=s><div id=h1 class=u></div></div>
<div class=s style="width:200px;height:50px;display:none"><div id=h2 class=u></div></div></div>
<div class=n style="width:400px"><div id=v1 style="--a:10cqw;width:var(--a)"><div class=n style="width:100px"><div id=v2 style="width:var(--a)"></div></div></div></div>
<div class=n style="width:200px"><div class=sh style="padding-left:10cqw">a</div></div><div class=n style="width:400px"><div class=sh style="padding-left:10cqw">a</div></div>
<div id=ac class=n style="width:400px"><div id=an style="width:10px"></div></div>"#;

const SETUP: &str = r#"var E = id => document.getElementById(id), G = (e, p, s) => getComputedStyle(typeof e == 'string' ? E(e) : e, s)[p]; var U = e => ['paddingTop', 'paddingRight', 'paddingBottom', 'paddingLeft', 'marginLeft', 'marginRight'].map(p => G(e, p)).join(' '); var Q = () => ['w', 'h', 'i', 'b', 'mn', 'mx', 'c', 'r', 'lr'].filter(k => getComputedStyle(E('q')).getPropertyValue('--' + k)).join(); var r = E('host').attachShadow({ mode: 'open' }); r.innerHTML = '<style>.n { container-type: inline-size; width: 90px } .u { padding: 1cqw 1cqh 1cqi 1cqb; margin-left: 1cqmin; margin-right: 1cqmax } :host { margin-left: 10cqw }</style><div class=n><slot name=a></slot></div><div class=u id=x></div><slot></slot>'"#;

/// Случай, выражение, значение Chrome.
const CASES: [(&str, &str, &str); 17] = [
    ("без контейнера — окно", "[innerWidth, innerHeight, U('no')]",
        "945,917,9.45px 9.17px 9.45px 9.17px 9.17px 9.45px"),
    ("inline-size: высота — от окна", "U('inl')",
        "3px 9.17px 3px 9.17px 3px 9.17px"),
    ("вложенные разных осей", "U('nest')",
        "3px 4px 3px 4px 3px 4px"),
    ("письмо самого элемента", "[U('vert'), G('vf', 'fontSize')]",
        "3px 4px 4px 3px 3px 4px,40px"),
    ("письмо контейнера: своя ось, чужие cqi/cqb", "[U('vcont'), U('vcont2')]",
        "5px 1.2px 5px 1.2px 1.2px 5px,5px 1.2px 1.2px 5px 1.2px 5px"),
    ("область содержимого; сам себе не контейнер", "[U('cbox'), G('self', 'marginLeft')]",
        "2px 1px 2px 1px 1px 2px,94.5px"),
    ("псевдоэлементы — от хозяина", "[G('ps', 'width', '::before'), G('ps', 'height', '::before'), G('ps', 'fontSize', '::marker'), G('ps', 'fontSize', '::after'), G('ps', 'width', '::after'), G('ps', 'textDecorationThickness', '::selection'), G('fl', 'fontSize', '::first-line'), G('fl', 'fontSize', '::first-letter')]",
        "20px,15px,20px,20px,20px,20px,20px,20px"),
    ("calc() и прочие свойства", "['width', 'height', 'fontSize', 'lineHeight', 'letterSpacing', 'marginTop', 'transform', 'paddingLeft', 'backgroundImage', 'opacity'].map(p => G('calc', p)).join(' ')",
        "45px 20px 20px 4px 8px 20px matrix(1, 0, 0, 1, 40, 20) 6px linear-gradient(rgb(255, 0, 0) 40px, rgb(0, 0, 255) 40px) 0.5"),
    ("em и lh потомка", "[G('em', 'width'), G('em', 'height')]",
        "40px,4px"),
    ("условие @container", "Q()",
        "w,h,i,b,mn,mx,c,r,lr"),
    ("условие: письмо контейнера", "(E('in').style.writingMode = 'vertical-rl', Q())",
        "w,h,mn,mx,c,r,lr"),
    ("тень и слоты", "[U('sl'), U('sl2'), U(r.getElementById('x')), G('host', 'marginLeft')]",
        "0.9px 1.5px 0.9px 1.5px 0.9px 1.5px,2.5px 1.5px 2.5px 1.5px 1.5px 2.5px,2.5px 1.5px 2.5px 1.5px 1.5px 2.5px,94.5px"),
    ("контейнер без бокса", "[U('h1'), U('h2')]",
        "4px 3px 4px 3px 3px 4px,4px 3px 4px 3px 3px 4px"),
    ("var()", "[G('v1', 'width'), G('v2', 'width')]",
        "40px,10px"),
    ("один стиль под разными контейнерами", "[...document.querySelectorAll('.sh')].map(e => G(e, 'paddingLeft'))",
        "20px,40px"),
    ("matchMedia — от окна", "['(width >= 100cqw)', '(width: 100cqw)', '(width < 100cqw)'].map(q => matchMedia(q).matches)",
        "true,true,false"),
    ("анимация", "(() => { const x = E('an').animate({ width: ['10cqw', '20cqw'] }, 1000); x.pause(); x.currentTime = 500; return ['400px', '600px', '200px'].map(w => (E('ac').style.width = w, G('an', 'width'))); })()",
        "60px,90px,30px"),
];

const NESTED: &str = r#"<!DOCTYPE html><style>body { margin: 0 } .s { container-type: size } .n { container-type: inline-size }
.u { padding: 1cqw 1cqh 1cqi 1cqb; margin-left: 1cqmin; margin-right: 1cqmax; font-size: 10cqh }</style>
<div class=s style="width:260px;height:140px"><div id=o class=s style="width:160px;height:80px"><div id=i class=n style="width:60px"><div id=d class=u><div id=e style="width:1em;height:10cqw"></div></div></div></div></div>"#;

const NESTED_READ: &str = "(() => { const c = getComputedStyle(d), g = getComputedStyle(e); return [c.paddingTop, c.paddingRight, c.paddingBottom, c.paddingLeft, c.marginLeft, c.marginRight, c.fontSize, g.width, e.offsetHeight, d.getBoundingClientRect().height].join(' '); })()";

/// Правка и значения Chrome после неё.
const NESTED_STEPS: [(&str, &str); 15] = [
    ("0", "0.6px 0.8px 0.6px 0.8px 0.6px 0.8px 8px 8px 6 7.1875"),
    ("o.style.width = '180px'", "0.6px 0.8px 0.6px 0.8px 0.6px 0.8px 8px 8px 6 7.1875"),
    ("o.style.height = '90px'", "0.6px 0.9px 0.6px 0.9px 0.6px 0.9px 9px 9px 6 7.1875"),
    ("i.style.width = '70px'", "0.7px 0.9px 0.7px 0.9px 0.7px 0.9px 9px 9px 7 8.375"),
    ("i.style.height = '33px'", "0.7px 0.9px 0.7px 0.9px 0.7px 0.9px 9px 9px 7 8.375"),
    ("i.style.containerType = 'size'", "0.7px 0.33px 0.7px 0.33px 0.33px 0.7px 3.3px 3.29688px 7 8.375"),
    ("i.style.containerType = 'normal'", "1.8px 0.9px 1.8px 0.9px 0.9px 1.8px 9px 9px 18 21.59375"),
    ("o.style.containerType = 'inline-size'", "1.8px 1.4px 1.8px 1.4px 1.4px 1.8px 14px 14px 18 21.59375"),
    ("o.style.display = 'table'", "2.6px 1.4px 2.6px 1.4px 1.4px 2.6px 14px 14px 26 31.1875"),
    ("o.style.display = 'none'", "2.6px 1.4px 2.6px 1.4px 1.4px 2.6px 14px 14px 0 0"),
    ("o.style.cssText = 'width: 160px; height: 80px'; o.className = ''", "2.6px 1.4px 2.6px 1.4px 1.4px 2.6px 14px 14px 26 31.1875"),
    ("o.className = 's'; i.style.cssText = 'width: 60px'", "0.6px 0.8px 0.6px 0.8px 0.6px 0.8px 8px 8px 6 7.1875"),
    ("d.style.writingMode = 'vertical-rl'", "0.6px 0.8px 0.8px 0.6px 0.6px 0.8px 8px 8px 6 7.390625"),
    ("o.before(i)", "0.6px 1.4px 1.4px 0.6px 0.6px 1.4px 14px 14px 6 7.984375"),
    ("o.append(i)", "0.6px 0.8px 0.8px 0.6px 0.6px 0.8px 8px 8px 6 7.390625"),
];

const FIRST: &str = r#"<!DOCTYPE html><style>body, p { margin: 0 } #c { container-type: inline-size; width: 400px } p { height: 10px }</style><div id=c><p id=x></p></div>"#;

const FIRST_STEPS: [(&str, &str); 9] = [
    ("0", "400"),
    ("x.style.width = '10cqw'", "40"),
    ("c.style.width = '300px'", "30"),
    ("x.style.width = ''", "300"),
    ("c.style.width = '200px'", "200"),
    ("x.style.width = 'calc(10cqi + 1px)'", "21"),
    ("c.style.containerType = 'normal'", "95.5"),
    ("c.style.containerType = 'inline-size'", "21"),
    ("c.style.width = '500px'; x.style.width = '20cqmin'", "100"),
];

#[test]
fn units_match_chrome() {
    let mut p = load(PAGE);
    assert_eq!(ev(&mut p, &format!("{SETUP}; 0")), "0");
    let wrong: Vec<String> = CASES
        .iter()
        .filter_map(|(name, src, want)| {
            let got = ev(&mut p, &format!("String({src})"));
            (got != *want).then(|| format!("{name}\n  у нас {got}\n  Chrome {want}"))
        })
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// После каждой правки значения — как у Chrome и как у новой страницы, где те же правки сделаны
/// до первого чтения стилей.
#[test]
fn changes_match_chrome_and_fresh_page() {
    let mut p = load(NESTED);
    let mut all = String::new();
    for (k, (step, want)) in NESTED_STEPS.iter().enumerate() {
        all += step;
        all += "; ";
        assert_eq!(ev(&mut p, &format!("{step}; 0")), "0", "{step}");
        assert_eq!(ev(&mut p, NESTED_READ), *want, "{k}: {step}");
        // Второй движок на том же потоке не заводится.
        let script = format!("{all}{NESTED_READ}");
        let fresh = std::thread::scope(|s| {
            s.spawn(move || ev(&mut load(NESTED), &script)).join().expect("поток страницы")
        });
        assert_eq!(fresh, *want, "{k}: {step}, новая страница");
    }
}

/// Первая единица документа приходит правкой при готовой раскладке: размеров контейнеров ещё нет.
#[test]
fn first_unit_lays_out() {
    for read in ["parseFloat(getComputedStyle(x).width)", "x.getBoundingClientRect().width"] {
        let mut p = load(FIRST);
        for (k, (step, want)) in FIRST_STEPS.iter().enumerate() {
            assert_eq!(ev(&mut p, &format!("{step}; 0")), "0", "{step}");
            assert_eq!(ev(&mut p, read), *want, "{k}: {step}: {read}");
        }
    }
}

/// Смена размера контейнера пересчитывает стили с его единицами, а не всех потомков.
#[test]
fn resize_skips_styles_without_units() {
    use untra_dom::style_recalc_count_for_testing as recalcs;
    let count = |n: usize| {
        let html = format!(
            "<!DOCTYPE html><style>p {{ margin: 0; height: 10cqw }} #s {{ container-type: inline-size; width: 200px }}</style>\
             <section id=s><p id=t>t</p><div>{}</div></section>",
            "<b>x</b>".repeat(n)
        );
        std::thread::scope(|s| {
            let run = move || {
                let mut p = load(&html);
                assert_eq!(ev(&mut p, "t.offsetHeight"), "20");
                let before = recalcs();
                assert_eq!(ev(&mut p, "s.style.width = '90px'; t.offsetHeight"), "9");
                recalcs() - before
            };
            s.spawn(run).join().expect("поток страницы")
        })
    };
    assert_eq!(count(8), count(64));
}
