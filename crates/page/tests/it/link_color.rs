#![forbid(unsafe_code)]
//! Цвета слов документа `-webkit-link`, `-webkit-activelink`, `-internal-quirk-inherit`,
//! `-webkit-focus-ring-color` (Blink `ResolveQuirkOrLinkOrFocusRingColor`,
//! style_builder_converter.cc:163; `TextLinkColors`): вычисленное значение, атрибуты `<body link
//! alink>`, рисование текста ссылки на снимке и в PDF. Ожидания — Chrome 157 linux headless на той
//! же разметке.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{DeviceMetrics, LoadOptions, Page, PrintParams, RunLimits, ScreenshotParams};

const LINUX: &str = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");

const LINK: &str = "<a id=a href=http://x.test/n>t<b id=b>u</b>\
    <i id=c style='color:currentcolor;border:1px solid;outline:1px solid'>v</i></a><a id=n>w</a>";

/// Запись значений: `g(элемент, свойство, псевдоэлемент)`, `L(метка, значения…)`.
const HELPERS: &str = "const $=i=>document.getElementById(i),\
    g=(i,p='color',q)=>getComputedStyle(typeof i=='string'?$(i):i,q).getPropertyValue(p),\
    out=[],L=(n,...v)=>out.push(n+'='+v.join('|'));";

fn load(html: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(untra_profile::load(LINUX).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
    p
}

fn check(html: &str, script: &str, want: &[&str]) {
    let got = load(html)
        .evaluate(&format!("{{{HELPERS}{script};out.join('\\n')}}"))
        .expect("сценарий");
    assert_eq!(got.lines().collect::<Vec<_>>(), want, "{html}");
}

/// Ссылка, её наследник, `currentcolor` и свойства с начальным `currentcolor`.
#[test]
fn link_and_descendants() {
    let html = format!("<!DOCTYPE html>{LINK}<p id=k style='color:-webkit-activelink'>q</p>");
    check(
        &html,
        "L('color',g('a'),g('b'),g('c'),g('n'),g('k'));\
        L('c',g('c','border-top-color'),g('c','outline-color'));\
        L('a',...['text-decoration-color','border-left-color','outline-color','caret-color',\
        '-webkit-text-fill-color','column-rule-color','text-emphasis-color'].map(p=>g('a',p)))",
        &[
            "color=rgb(0, 0, 238)|rgb(0, 0, 238)|rgb(0, 0, 238)|rgb(0, 0, 0)|rgb(255, 0, 0)",
            "c=rgb(0, 0, 238)|rgb(0, 0, 238)",
            "a=rgb(0, 0, 238)|rgb(0, 0, 238)|rgb(0, 0, 238)|rgb(0, 0, 238)|rgb(0, 0, 238)|rgb(0, 0, 238)|rgb(0, 0, 238)",
        ],
    );
}

/// Слово внутри значений других свойств, в псевдоэлементе, тени, анимации и `@property`.
#[test]
fn words_inside_values() {
    let html = "<!DOCTYPE html><style>@property --r{syntax:'<color>';inherits:true;initial-value:black}\
        #f{--r:-webkit-link;--u:-webkit-link;color:var(--u);background-image:linear-gradient(-webkit-link,red);\
        border-color:-webkit-activelink}a::before{content:'x'}</style><div id=f></div>\
        <a id=a href=n>t</a><p id=w>q</p><div id=h></div>";
    check(
        html,
        "for(const p of['--r','--u','color','background-image','border-top-color'])L(p,g('f',p));L('before',g('a','color','::before'));\
        $('w').animate([{color:'-webkit-link'},{color:'-webkit-link'}],1e6);L('anim',g('w'));\
        const r=$('h').attachShadow({mode:'open'});r.innerHTML='<a href=n>q</a>';L('shadow',g(r.firstChild))",
        &[
            "--r=rgb(0, 0, 238)",
            "--u=-webkit-link",
            "color=rgb(0, 0, 238)",
            "background-image=linear-gradient(rgb(0, 0, 238), rgb(255, 0, 0))",
            "border-top-color=rgb(255, 0, 0)",
            "before=rgb(0, 0, 238)",
            "anim=rgb(0, 0, 238)",
            "shadow=rgb(0, 0, 238)",
        ],
    );
}

/// `:visited` странице не раскрывается: ссылка на сам документ — как непосещённая.
#[test]
fn visited_is_not_exposed() {
    check(
        "<!DOCTYPE html><style>#v:visited{color:red}#v:link{background:lime}</style><body vlink=red><a id=v href=''>me</a>",
        "L('v',g('v'),g('v','background-color'))",
        &["v=rgb(0, 0, 238)|rgb(0, 255, 0)"],
    );
}

/// `<body link alink>`, в том числе цвет по старым правилам.
#[test]
fn body_attributes() {
    let html = format!(
        "<!DOCTYPE html><body link=#010203 vlink=#040506 alink=#070809 text=#0a0b0c>{LINK}\
        <p id=k style='color:-webkit-activelink'>q</p>"
    );
    check(
        &html,
        "L('v',g('a'),g('b'),g('c'),g('n'),g('k'))",
        &["v=rgb(1, 2, 3)|rgb(1, 2, 3)|rgb(1, 2, 3)|rgb(10, 11, 12)|rgb(7, 8, 9)"],
    );
}

/// Смена `document.linkColor` и `<body link>`: готовый цвет ссылки и наследника Chrome не меняет
/// (`MatchedPropertiesCache`) — ни сразу, ни через кадр; новый виден после пересчёта ссылки.
#[test]
fn change_applies_on_restyle() {
    let html = format!("<!DOCTYPE html><body>{LINK}");
    check(
        &html,
        "L('0',g('a'),g('b'));document.linkColor='#112233';L('set',g('a'),g('b'));\
        $('a').style.margin='1px';L('restyled',g('a'),g('b'))",
        &[
            "0=rgb(0, 0, 238)|rgb(0, 0, 238)",
            "set=rgb(0, 0, 238)|rgb(0, 0, 238)",
            "restyled=rgb(17, 34, 51)|rgb(17, 34, 51)",
        ],
    );
    let html = format!("<!DOCTYPE html><body link=red>{LINK}");
    check(
        &html,
        "L('0',g('a'),g('b'));document.body.setAttribute('link','lime');L('set',g('a'),g('b'));\
        document.body.removeAttribute('link');L('rm',g('a'),g('b'));\
        $('a').style.margin='1px';L('restyled',g('a'),g('b'))",
        &[
            "0=rgb(255, 0, 0)|rgb(255, 0, 0)",
            "set=rgb(255, 0, 0)|rgb(255, 0, 0)",
            "rm=rgb(255, 0, 0)|rgb(255, 0, 0)",
            "restyled=rgb(0, 0, 238)|rgb(0, 0, 238)",
        ],
    );
    check(
        "<!DOCTYPE html><body alink=#010203><p id=k style='color:-webkit-activelink'>q</p>",
        "L('0',g('k'));document.alinkColor='#445566';$('k').style.margin='1px';L('1',g('k'));\
        document.body.removeAttribute('alink');$('k').style.margin='2px';L('rm',g('k'))",
        &["0=rgb(1, 2, 3)", "1=rgb(68, 85, 102)", "rm=rgb(255, 0, 0)"],
    );
}

/// Значения без цвета оставляют прежний, снятие атрибута возвращает цвет по умолчанию.
#[test]
fn legacy_values_on_restyle() {
    let html = format!("<!DOCTYPE html><body link=chucknorris>{LINK}");
    check(
        &html,
        "let i=0;L('0',g('a'));for(const v of['','transparent',' ','red','','#abc','rgb(1,2,3)',null,'']){\
        v===null?document.body.removeAttribute('link'):document.body.setAttribute('link',v);\
        $('a').style.margin=++i+'px';L('['+v+']',g('a'),g('b'))}",
        &[
            "0=rgb(192, 0, 0)",
            "[]=rgb(192, 0, 0)|rgb(192, 0, 0)",
            "[transparent]=rgb(192, 0, 0)|rgb(192, 0, 0)",
            "[ ]=rgb(0, 0, 0)|rgb(0, 0, 0)",
            "[red]=rgb(255, 0, 0)|rgb(255, 0, 0)",
            "[]=rgb(255, 0, 0)|rgb(255, 0, 0)",
            "[#abc]=rgb(170, 187, 204)|rgb(170, 187, 204)",
            "[rgb(1,2,3)]=rgb(0, 16, 48)|rgb(0, 16, 48)",
            "[null]=rgb(0, 0, 238)|rgb(0, 0, 238)",
            "[]=rgb(0, 0, 238)|rgb(0, 0, 238)",
        ],
    );
}

/// Цвет задаёт любой `body` документа: не вставленный, разобранный во фрагменте, скопированный; `body`
/// другого документа — нет.
#[test]
fn any_body_of_the_document() {
    let html = format!("<!DOCTYPE html><body>{LINK}");
    check(
        &html,
        "L('0',g('a'));const t=document.createElement('html');t.innerHTML='<body link=#123456>';\
        $('a').style.margin='1px';L('innerHTML',g('a'));\
        const q=document.implementation.createHTMLDocument('');q.body.setAttribute('link','red');\
        $('a').style.margin='2px';L('other',g('a'));\
        const b=document.createElement('body');b.setAttribute('link','#000001');\
        $('a').style.margin='3px';L('detached',g('a'));\
        b.setAttribute('link','#0000ff');const c=b.cloneNode();b.setAttribute('link','#000001');c.cloneNode();\
        $('a').style.margin='4px';L('clone',g('a'))",
        &[
            "0=rgb(0, 0, 238)",
            "innerHTML=rgb(18, 52, 86)",
            "other=rgb(18, 52, 86)",
            "detached=rgb(0, 0, 1)",
            "clone=rgb(0, 0, 255)",
        ],
    );
}

/// `-internal-quirk-inherit` таблиц в режиме причуд — цвет `body`, а не родителя.
#[test]
fn quirks_table_takes_body_color() {
    let table = "<div style='color:blue'><table id=t><tr><td id=d>q</table></div>";
    let read = "L('t',g('t'),g('d'))";
    check(table, read, &["t=rgb(0, 0, 0)|rgb(0, 0, 0)"]);
    check(&format!("<body text=#0a0b0c>{table}"), read, &["t=rgb(10, 11, 12)|rgb(10, 11, 12)"]);
    check(&format!("<style>html{{color:#111213}}</style>{table}"), read, &["t=rgb(17, 18, 19)|rgb(17, 18, 19)"]);
    check(&format!("<style>body{{color:LinkText}}</style>{table}"), read, &["t=rgb(0, 0, 238)|rgb(0, 0, 238)"]);
    check(
        &format!("<body>{table}"),
        "L('0',g('t'),g('d'));document.body.style.color='red';L('body',g('t'),g('d'));\
        $('t').style.margin='1px';L('restyled',g('t'),g('d'))",
        &[
            "0=rgb(0, 0, 0)|rgb(0, 0, 0)",
            "body=rgb(0, 0, 0)|rgb(0, 0, 0)",
            "restyled=rgb(255, 0, 0)|rgb(255, 0, 0)",
        ],
    );
}

/// Цвет фокусной рамки у linux.
#[test]
fn focus_ring_color() {
    let html = "<!DOCTYPE html><a id=a href=n>t</a><input id=i>";
    let script = "for(const i of['a','i']){$(i).focus();L(i,g(i,'outline-color'),g(i,'outline-style'),g(i,'outline-width'))}";
    check(html, script, &["a=rgb(16, 16, 16)|auto|1px", "i=rgb(16, 16, 16)|auto|1px"]);
}

/// Анимация от цвета ссылки: промежуточное значение считается от готового цвета, а не от слова.
#[test]
fn animation_starts_from_link_color() {
    let link = "<a id=a href=http://x.test/n>t<b id=b>u</b></a>";
    let run = "animation:k 1s -.5s linear paused both";
    let read = "L('v',g('a'),g('b'),g('a','border-top-color'))";
    for (html, want) in [
        (format!("<style>@keyframes k{{to{{color:red}}}}a{{{run}}}</style>{link}"), ["rgb(128, 0, 119)"; 3]),
        (format!("<style>@keyframes k{{from{{color:lime}}}}a{{{run}}}</style>{link}"), ["rgb(0, 128, 119)"; 3]),
        (
            format!("<style>@keyframes k{{from{{color:-webkit-link}}to{{color:red}}}}p{{{run}}}</style><p id=a>t<b id=b>u</b></p>"),
            ["rgb(128, 0, 119)"; 3],
        ),
        (
            format!("<style>@keyframes k{{to{{color:red}}}}a{{{run}}}</style><body link=#010203>{link}"),
            ["rgb(128, 1, 2)"; 3],
        ),
    ] {
        check(&format!("<!DOCTYPE html>{html}"), read, &[&format!("v={}", want.join("|"))]);
    }
}

const BIG_LINK: &str = "<!DOCTYPE html><body style='margin:0'>\
    <a href=n style='font-size:60px;font-weight:bold;text-decoration:none'>Hello</a>";

/// Текст ссылки рисуется непрозрачным цветом ссылки.
#[test]
fn link_text_is_painted() {
    let mut p = load(BIG_LINK);
    p.set_device_metrics_override(DeviceMetrics { width: 200, height: 100, device_scale_factor: 1.0, ..DeviceMetrics::default() })
        .expect("метрики");
    let img = p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок");
    let solid = (0..100)
        .flat_map(|y| (0..200).map(move |x| (x, y)))
        .filter(|&(x, y)| img.pixel(x, y) == Some([0, 0, 238, 255]))
        .count();
    assert!(solid > 200, "сплошных пикселей цвета ссылки: {solid}");
}

/// Распакованные потоки PDF: разбирает `DecompressionStream` пустой страницы, поток другого вида пропускается.
pub(super) fn streams(pdf: &[u8]) -> String {
    let find = |from: usize, what: &[u8]| pdf[from..].windows(what.len()).position(|w| w == what).map(|i| from + i);
    let (mut packed, mut at) = (Vec::new(), 0);
    while let Some(start) = find(at, b"stream\n") {
        let start = start + b"stream\n".len();
        let end = find(start, b"endstream").expect("конец потока");
        let data = pdf[start..end].strip_suffix(b"\n").unwrap_or(&pdf[start..end]);
        packed.push(format!("'{}'", data.iter().map(|b| format!("{b:02x}")).collect::<String>()));
        at = end + b"endstream".len();
    }
    let mut p = load("");
    p.evaluate(&format!(
        "globalThis.out='нет итога';(async()=>{{let all='';for(const s of [{}])try{{\
        const d=new DecompressionStream('deflate'),w=d.writable.getWriter();\
        w.write(new Uint8Array(s.match(/../g).map(x=>parseInt(x,16)))).catch(()=>{{}});w.close().catch(()=>{{}});\
        all+=await new Response(d.readable).text()+'\\n'}}catch{{}}out=all}})();0",
        packed.join(",")
    ))
    .expect("распаковка");
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
    p.evaluate("out").expect("потоки")
}

/// В PDF текст ссылки — её цветом (238/255) и непрозрачный.
#[test]
fn link_text_is_printed() {
    let pdf = load(BIG_LINK).print_to_pdf(PrintParams::default()).expect("PDF");
    let text = streams(&pdf);
    let words: Vec<&str> = text.split_whitespace().collect();
    let blue = words.windows(4).any(|w| w[..2] == ["0", "0"] && w[2].starts_with(".9333") && w[3] == "rg");
    assert!(blue && words.contains(&"Tj"), "нет текста цветом ссылки, слов в потоках: {}", words.len());
    let raw = String::from_utf8_lossy(&pdf);
    let alphas: Vec<&str> = raw.split("/ca ").skip(1).filter_map(|r| r.split(|c: char| c != '.' && !c.is_ascii_digit()).next()).collect();
    assert!(!alphas.is_empty() && alphas.iter().all(|a| *a == "1"), "непрозрачность заливки: {alphas:?}");
}
