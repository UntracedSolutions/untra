#![forbid(unsafe_code)]
//! Смещение прокрутки — свойство элемента (Blink `PaintLayerScrollableArea::scroll_offset_`, без бокса —
//! `Element::SavedLayerScrollOffset`): правка дерева и смена боксов его не трогают, сбрасывает только
//! снятие элемента (`Element::RemovedFrom`). Ожидания сняты в Chrome 157.0.8103.78.

use std::sync::Arc;
use std::time::Duration;
use untra_dom::{CaptureLayout, FrameShots, layout_count_for_testing as layouts, partial_layout_count_for_testing as partial, style_rebuild_count_for_testing as rebuilds};
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome};

/// Прокручены `a` (11, 100), `b` (22, 300), `n` внутри `b` (33, 200) и `s` в тени `host` (44, 150).
const HTML: &str = "<!DOCTYPE html><meta charset=utf-8><style>.b{width:200px;height:60px;overflow:auto}\
    .c{width:900px;height:1000px}.h{display:none}#n{width:180px;height:100px;overflow:auto}#n div{width:700px;height:900px}</style>\
    <body><div id=p>before</div><div id=q class=h><i>hidden</i></div>\
    <div id=a class=b><div class=c>one</div></div><div id=g>gap</div>\
    <div id=b class=b><div id=n><div>inner</div></div><div class=c>two</div></div><div id=m>mover</div><div id=host></div><div id=z>after</div></body>";

const SETUP: &str = "var [a,b,p,q,g,z,m,n,host]=['a','b','p','q','g','z','m','n','host'].map(i=>document.getElementById(i));\
    var sh=host.attachShadow({mode:'open'});sh.innerHTML='<style>div{width:150px;height:50px;overflow:auto}</style><p>t</p><div><section style=\"width:600px;height:700px\">s</section></div>';\
    var s=sh.querySelector('div'),L=[a,b,n,s],R=()=>L.map(x=>[x.scrollLeft,x.scrollTop].join()).join(' ');\
    a.scrollTo(11,100);b.scrollTo(22,300);n.scrollTo(33,200);s.scrollTo(44,150);var log=[];\
    L.forEach((x,i)=>['scroll','scrollend'].forEach(t=>x.addEventListener(t,()=>log.push('abns'[i]+t))));\
    ['scroll','scrollend'].forEach(t=>document.addEventListener(t,e=>{if(e.target==document)log.push('d'+t)}));var div=()=>document.createElement('div');R()";

/// Содержимое сдвинуто на то же смещение, что отдаёт `scrollTop`.
const DRAWN: &str = "L.filter(x=>x.isConnected&&x.getClientRects().length).every(x=>Math.round(x.firstElementChild.getBoundingClientRect().y-x.getBoundingClientRect().y)==-x.scrollTop-0)";

const ALL: &str = "11,100 22,300 33,200 44,150";
/// Снят `b` вместе с `n` внутри него.
const NO_B: &str = "11,100 0,0 0,0 44,150";

/// Каким путём правка доходит до раскладки.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Path {
    /// Стили — по месту правки, все раскладки частичные.
    Partial,
    /// Стили — по месту правки, раскладка полная.
    Full,
    /// Стили документа пересобраны целиком.
    Rebuilt,
    /// Раскладка осталась годной.
    Unchanged,
}
use Path::*;

/// Правка, смещения после неё, путь.
const CASES: &[(&str, &str, Path)] = &[
    ("p.before('text')", ALL, Partial),
    ("z.after(div())", ALL, Partial),
    ("p.before(div())", ALL, Partial),
    ("p.before(div(),div(),div())", ALL, Partial),
    ("var x=div();x.hidden=true;p.before(x)", ALL, Partial),
    ("document.head.append(document.createElement('script'))", ALL, Partial),
    ("g.before(div())", ALL, Partial),
    ("p.before(document.createElement('select'))", ALL, Rebuilt),
    ("document.querySelector('meta').toggleAttribute('data-full');p.before(div())", ALL, Rebuilt),
    ("document.querySelector('meta').toggleAttribute('data-full');p.remove()", ALL, Rebuilt),
    ("document.querySelector('meta').toggleAttribute('data-full');p.before(m)", ALL, Rebuilt),
    ("p.remove()", ALL, Partial),
    ("q.remove()", ALL, Partial),
    ("q.textContent=''", ALL, Partial),
    ("p.innerHTML='<b>1</b><b>2</b><b>3</b><b>4</b><b>5</b>'", ALL, Partial),
    ("a.remove()", "0,0 22,300 33,200 44,150", Partial),
    ("document.querySelector('meta').toggleAttribute('data-full');a.remove()", "0,0 22,300 33,200 44,150", Rebuilt),
    // Новому элементу под прежним номером чужое смещение не достаётся.
    ("a.replaceWith(L[0]=a.cloneNode(true))", "0,0 22,300 33,200 44,150", Partial),
    ("a.firstElementChild.before(div())", ALL, Partial),
    ("var x=div();p.before(x);b.scrollTop;x.remove()", ALL, Partial),
    // Перенос другого элемента.
    ("p.before(m)", ALL, Partial),
    ("z.after(p)", ALL, Partial),
    ("p.remove();b.scrollTop;z.after(p)", ALL, Partial),
    ("var y=document.createElement('p');y.innerHTML='<i>1</i><i>2</i>';p.before(y);b.scrollTop;y.remove();m.before(y);b.scrollTop", ALL, Partial),
    ("p.replaceWith(div())", ALL, Partial),
    ("p.before(host)", "11,100 22,300 33,200 0,0", Partial),
    // Перенос самого блока, в том числе на прежнее место и вместе с предком.
    ("document.body.append(b)", NO_B, Partial),
    ("document.body.insertBefore(b,p)", NO_B, Partial),
    ("document.querySelector('meta').toggleAttribute('data-full');document.body.insertBefore(b,p)", NO_B, Rebuilt),
    ("g.after(b)", NO_B, Partial),
    ("b.remove();a.scrollTop;g.after(b)", NO_B, Partial),
    ("var x=div();b.replaceWith(x);x.append(b)", NO_B, Partial),
    ("b.replaceWith(b.cloneNode(true))", NO_B, Partial),
    ("q.append(b);b.scrollTop", NO_B, Partial),
    ("document.body.replaceChildren(...document.body.children)", "0,0 0,0 0,0 0,0", Partial),
    ("b.innerHTML='<div class=c>new</div>'", "11,100 22,300 0,0 44,150", Partial),
    // Не назначен слоту — в документе остался, смещение ждёт.
    ("var r=document.body.attachShadow({mode:'open'});b.scrollTop;r.innerHTML='<slot></slot>'", ALL, Rebuilt),
    ("var r=document.body.attachShadow({mode:'open'});b.scrollTop;b.scrollTop=50;r.innerHTML='<slot></slot>'", ALL, Rebuilt),
    ("var r=document.body.attachShadow({mode:'open'});b.scrollTop;document.body.append(b);b.scrollTop;r.innerHTML='<slot></slot>'", NO_B, Rebuilt),
    ("var r=document.body.attachShadow({mode:'open'});b.scrollTop;n.remove();b.append(n);r.innerHTML='<slot></slot>'", "11,100 22,300 0,0 44,150", Rebuilt),
    ("var r=document.body.attachShadow({mode:'open'});b.scrollTop;p.before(div());a.scrollTop;r.innerHTML='<slot></slot>'", ALL, Rebuilt),
    ("var r=document.body.attachShadow({mode:'open'});b.scrollTop;b.remove();a.scrollTop;r.innerHTML='<slot></slot>';document.body.append(b)", NO_B, Rebuilt),
    ("var r=document.body.attachShadow({mode:'open'});r.innerHTML='<slot></slot>';b.scrollTop;b.slot='x';b.scrollTop;p.before(div());b.scrollTop;b.slot=''", ALL, Rebuilt),
    ("var r=document.body.attachShadow({mode:'open'});b.scrollTop;document.querySelector('meta').toggleAttribute('data-full');p.before(document.createElement('select'));b.scrollTop;r.innerHTML='<slot></slot>'", ALL, Rebuilt),
    ("var r=document.body.attachShadow({mode:'open'});r.innerHTML='<slot></slot>';a.scrollTop;r.firstChild.remove();a.scrollTop;r.innerHTML='<slot></slot>'", ALL, Rebuilt),
    // Бокса нет — смещение ждёт его возвращения.
    ("b.style.display='none';b.style.display=''", ALL, Unchanged),
    ("b.style.display='none';b.scrollTop;b.style.display=''", ALL, Full),
    ("b.style.display='none';b.scrollTop;p.before(div());b.scrollTop;b.style.display=''", ALL, Full),
    ("b.style.display='none';b.scrollTop;document.body.append(b);b.scrollTop;b.style.display=''", NO_B, Full),
    ("document.body.style.display='none';b.scrollTop;document.body.style.display=''", ALL, Full),
    ("b.style.display='none'", NO_B, Full),
    ("b.style.overflow='visible';b.scrollTop;b.style.overflow=''", ALL, Partial),
    ("b.style.overflow='visible'", "11,100 0,0 33,200 44,150", Partial),
    ("b.style.overflow='visible';b.scrollTop;p.before(div());b.scrollTop;b.style.overflow=''", ALL, Partial),
    ("b.style.overflow='hidden'", ALL, Partial),
    ("var x=document.createElement('style');x.textContent='#g{color:red}';document.head.append(x)", ALL, Partial),
    ("document.body.className='k';p.before(div())", ALL, Partial),
    // Тень.
    ("s.before(div())", ALL, Partial),
    ("s.before(document.createElement('slot'))", ALL, Rebuilt),
    ("host.append(div())", ALL, Rebuilt),
];

fn options() -> LoadOptions {
    let profile = untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref.json")).expect("пример профиля");
    crate::testfonts::setup();
    LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT }
}

fn load() -> Page {
    let mut p = Page::load_with(HTML.as_bytes(), options()).expect("загрузка");
    idle(&mut p);
    assert_eq!(ev(&mut p, SETUP), ALL);
    // События самой прокрутки.
    idle(&mut p);
    ev(&mut p, "log.length=0");
    p
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Каким путём шла правка.
fn went(edit: &str, (r, l, q): (u64, u64, u64)) -> Path {
    match (rebuilds() > r, layouts() - l, partial() - q) {
        (true, 1.., 0) => Rebuilt,
        (false, 0, 0) => Unchanged,
        (false, all, some) if all == some => Partial,
        (false, ..) => Full,
        mixed => panic!("{edit}: {mixed:?}"),
    }
}

#[test]
fn edits_keep_scroll_offsets() {
    let mut wrong = Vec::new();
    for (edit, want, path) in CASES {
        let mut p = load();
        let was = (rebuilds(), layouts(), partial());
        ev(&mut p, edit);
        let got = ev(&mut p, "R()");
        let went = went(edit, was);
        if got != *want {
            wrong.push(format!("{edit}: {got}, в Chrome {want}"));
        }
        if went != *path {
            wrong.push(format!("{edit}: путь {went:?}, а не {path:?}"));
        }
        idle(&mut p);
        let (later, drawn, log) = (ev(&mut p, "R()"), ev(&mut p, DRAWN), ev(&mut p, "log.join()"));
        if later != *want || drawn != "true" || !log.is_empty() {
            wrong.push(format!("{edit}: позже {later}, нарисовано по смещению: {drawn}, события: {log}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Кадр раньше раскладки страницы раскладывает документ сам: блоки в нём прокручены так же.
#[test]
fn capture_before_layout_is_scrolled() {
    let slot = "var r=document.body.attachShadow({mode:'open'});b.scrollTop;r.innerHTML='<slot></slot>'";
    for edit in ["p.before(div())", "q.remove()", "p.before(m)", "document.body.append(b)", slot] {
        let mut p = load();
        ev(&mut p, edit);
        let n = layouts();
        let shots = FrameShots::default();
        let shoot = |p: &mut Page| p.capture_frame_for_testing(640, 480, CaptureLayout::Allow, &shots).expect("съём").expect("кадр").image.raster().expect("растр").bgra;
        let early = shoot(&mut p);
        assert_eq!(layouts(), n, "{edit}: страница разложена снимком");
        ev(&mut p, "R()");
        assert!(layouts() > n, "{edit}: раскладка не отставала");
        let late = shoot(&mut p);
        assert!(early == late, "{edit}: снимки разные");
    }
}

/// Кадр раньше раскладки, а у блока новый бокс: полосы, что держалась сама собой, нет и в кадре.
#[test]
fn capture_before_layout_drops_bar_of_a_new_box() {
    for edit in ["b.style.display='flow-root'", "document.body.style.display='flow-root'"] {
        let mut p = Page::load_with(BAR.as_bytes(), options()).expect("загрузка");
        idle(&mut p);
        ev(&mut p, "var b=document.getElementById('b');document.getElementById('x').remove();b.scrollTop=15");
        idle(&mut p);
        assert_eq!(ev(&mut p, "b.clientWidth"), "185");
        let shots = FrameShots::default();
        let shoot = |p: &mut Page| p.capture_frame_for_testing(640, 480, CaptureLayout::Allow, &shots).expect("съём").expect("кадр").image.raster().expect("растр").bgra;
        let before = shoot(&mut p);
        ev(&mut p, edit);
        let n = layouts();
        let early = shoot(&mut p);
        assert_eq!(layouts(), n, "{edit}: страница разложена снимком");
        assert_eq!(ev(&mut p, "b.clientWidth"), "200", "{edit}");
        let late = shoot(&mut p);
        assert!(before != late, "{edit}: полосы на снимке не видно");
        assert!(early == late, "{edit}: снимки разные");
    }
}

/// Содержимое стало меньше: смещение прижато, назад не растёт, `scroll` и `scrollend` — раз (Blink
/// `PaintLayerScrollableArea::ClampScrollOffsetAfterOverflowChange`).
#[test]
fn clamped_offset_fires_scroll() {
    let cases = [
        ("b.lastElementChild.style.height='50px'", "11,100 22,105 33,200 44,150", "bscroll,bscrollend"),
        ("b.lastElementChild.style.height='50px';b.scrollTop;b.lastElementChild.style.height=''", "11,100 22,105 33,200 44,150", "bscroll,bscrollend"),
        // Вернулась к смещению, о смене которого страница не узнала, — `scroll` нет.
        ("b.lastElementChild.style.height='50px';b.scrollTop;b.lastElementChild.style.height='';b.scrollTop=300", ALL, "bscrollend"),
        ("b.style.overflow='visible';b.scrollTop;b.lastElementChild.style.height='50px';b.style.overflow=''", "11,100 22,105 33,200 44,150", "bscroll,bscrollend"),
        ("b.style.display='none';b.scrollTop;b.lastElementChild.style.height='50px';b.style.display=''", "11,100 22,105 33,200 44,150", "bscroll,bscrollend"),
        ("var r=document.body.attachShadow({mode:'open'});r.innerHTML='<slot></slot>';b.scrollTop;b.slot='x';b.scrollTop;b.lastElementChild.style.height='50px';b.scrollTop;b.slot=''", "11,100 22,105 33,200 44,150", "bscroll,bscrollend"),
    ];
    for (edit, want, events) in cases {
        let mut p = load();
        ev(&mut p, edit);
        assert_eq!(ev(&mut p, "R()"), want, "{edit}");
        idle(&mut p);
        assert_eq!(ev(&mut p, "R()+' '+log.join()"), format!("{want} {events}"), "{edit}");
    }
    let mut p = load();
    ev(&mut p, "z.style.height='3000px';scrollTo(0,900)");
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.length=0;z.style.height='';scrollY"), "0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "R()+' '+log.join()"), format!("{ALL} dscroll,dscrollend"));
}

/// О прижатии страница узнаёт кадром позже: события ставит обновление отрисовки (Blink
/// `LocalFrameView::ProcessDeferredScrollEvents`), вложенная область раньше внешней, документ — последним;
/// область без бокса молчит. Цифры — кадры, буквы — цель (`d` — документ), прописная — `scrollend`.
#[test]
fn clamp_events_come_a_frame_later() {
    const SHRINK: &str = "b.lastElementChild.style.height='50px';";
    const GROW: &str = "b.scrollTop;b.lastElementChild.style.height='';";
    let tall = |edit: &str| (String::from("z.style.height='3000px';scrollTo(0,900)"), format!("z.style.height='';{edit}"));
    let one = |edit: String| (String::new(), edit);
    let cases = [
        (one(format!("{SHRINK}b.scrollTop")), "1 b B 2 3"),
        (one(SHRINK.into()), "1 b B 2 3"),
        (one("b.scrollTop=250".into()), "b B 1 2 3"),
        (one(format!("{SHRINK}{GROW}b.scrollTop=300")), "B 1 2 3"),
        (one(format!("{SHRINK}{GROW}b.scrollTop=200")), "b B 1 2 3"),
        (one(format!("{SHRINK}{GROW}b.scrollTop;b.scrollTop=300;b.scrollTop=250")), "B b 1 2 3"),
        (one(format!("{SHRINK}b.scrollTop;b.remove()")), "1 2 3"),
        (one(format!("{SHRINK}b.scrollTop;b.style.display='none';b.scrollTop")), "1 2 3"),
        (one(format!("{SHRINK}b.scrollTop;document.body.append(b)")), "1 2 3"),
        (
            one(format!("s.firstElementChild.style.height='60px';n.firstElementChild.style.height='110px';a.firstElementChild.style.height='70px';{SHRINK}b.scrollTop")),
            "1 a A n N b B s S 2 3",
        ),
        (one(format!("requestAnimationFrame(()=>{{{SHRINK}b.scrollTop}})")), "1 b B 2 3"),
        (one(format!("b.scrollTop=400;{SHRINK}b.scrollTop")), "b B 1 b B 2 3"),
        (one(format!("requestAnimationFrame(()=>{{b.scrollTop=250;{SHRINK}}})")), "1 b B 2 3"),
        (one(format!("requestAnimationFrame(()=>{{b.scrollTop=250;{SHRINK}b.scrollTop}})")), "1 b B 2 3"),
        (one("requestAnimationFrame(()=>{z.style.height='3000px';scrollTo(0,500);z.style.height=''})".into()), "1 d D 2 3"),
        (one(format!("{SHRINK}b.scrollTop;b.scrollTop=90")), "b B 1 2 3"),
        (one(format!("n.firstElementChild.style.height='110px';{SHRINK}b.scrollTop;a.scrollTop=50")), "a A 1 n N b B 2 3"),
        (tall("scrollY;z.style.height='3000px';scrollTo(0,900)"), "D 1 2 3"),
        (tall(&format!("{SHRINK}scrollY")), "1 b B d D 2 3"),
    ];
    let mut wrong = Vec::new();
    for ((before, edit), want) in cases {
        let mut p = load();
        ev(&mut p, &before);
        idle(&mut p);
        ev(&mut p, "log.length=0;let k=0;(function t(){requestAnimationFrame(()=>{log.push(++k);k<3&&t()})})()");
        ev(&mut p, &edit);
        idle(&mut p);
        let log = ev(&mut p, "log.map(x=>typeof x=='number'?x:x.endsWith('end')?x[0].toUpperCase():x[0]).join(' ')");
        if log != want {
            wrong.push(format!("{edit}: {log}, в Chrome {want}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Печать возвращает смещения, какими они были на раскладке с носителем `print`, что бы ни сделали
/// слушатели; прижатое самим носителем не возвращается. Порядок возвращённых (`n b`) у Chrome
/// задаёт обход таблицы адресов, поэтому сравнивается без него.
#[test]
fn printing_keeps_scroll_offsets() {
    const CLAMPED: &str = "11,100 22,105 33,200 44,150 0";
    const WAS: &str = "11,100 22,300 33,200 44,150 0";
    const SHORT: &str = "@media print{#b .c{height:50px}}";
    const TALL: &str = "z.style.height='3000px';scrollTo(0,900)";
    const DIV: &str = "p.before(document.createElement('div'))";
    let cases = [
        ("", "", "", "", WAS, "< + > -"),
        ("", "change", DIV, "", WAS, "< + > -"),
        ("", "beforeprint", DIV, "", WAS, "< + > -"),
        ("", "afterprint", DIV, "", WAS, "< + > -"),
        ("", "change", "q.remove()", "", WAS, "< + > -"),
        (SHORT, "", "", "", CLAMPED, "< + > b B -"),
        (SHORT, "change", DIV, "", CLAMPED, "< + > b B -"),
        ("@media print{#b{display:none}}", "", "", "", WAS, "< + > -"),
        ("@media print{#b{overflow:visible;height:auto}}", "", "", "", WAS, "< + > -"),
        ("@media print{#b{height:900px}}", "", "", "", "11,100 22,215 33,200 44,150 0", "< + > b B -"),
        ("", "change", "b.scrollTop=50", "", WAS, "< + > b B -"),
        ("", "change", "document.body.append(b)", "", WAS, "< + > b n -"),
        (SHORT, "change", "log.push('r'+b.scrollTop)", "", CLAMPED, "< + r105 > b B -"),
        ("", "", "", TALL, "11,100 22,300 33,200 44,150 900", "< + > d D -"),
        ("@media print{#z{height:10px!important}}", "", "", TALL, WAS, "< + > d D -"),
        ("@media print{#z{height:10px!important}}", "change", "log.push('r'+scrollY)", TALL, WAS, "< + r0 > d D -"),
        ("", "beforeprint", "b.lastElementChild.style.height='50px'", "", CLAMPED, "< + > b B -"),
        ("", "change", "b.lastElementChild.style.height='50px'", "", CLAMPED, "< + > b B - b B"),
    ];
    let mut wrong = Vec::new();
    for (css, at, edit, before, want, events) in cases {
        let mut p = load();
        let on = |e: &str| if e == at { edit } else { "" };
        ev(&mut p, &format!("document.head.append(Object.assign(document.createElement('style'),{{textContent:'{css}'}}));{before}"));
        idle(&mut p);
        ev(&mut p, &format!("log.length=0;addEventListener('beforeprint',()=>{{log.push('<');{}}});addEventListener('afterprint',()=>{{log.push('>');{}}});window.mq=matchMedia('print');mq.onchange=e=>{{log.push(e.matches?'+':'-');if(e.matches){{{}}}}}", on("beforeprint"), on("afterprint"), on("change")));
        p.print_to_pdf(untra_page::PrintParams::default()).expect("PDF");
        let now = ev(&mut p, "R()+' '+scrollY");
        idle(&mut p);
        let later = ev(&mut p, "R()+' '+scrollY");
        let mut log = ev(&mut p, "log.map(x=>x.endsWith('end')?x[0].toUpperCase():x.length>1&&x[0]!='r'?x[0]:x).join(' ')");
        log = log.replace("n b", "b n");
        if (now.as_str(), later.as_str(), log.as_str()) != (want, want, events) {
            wrong.push(format!("{css} {at} {edit}: {now}; {later}; {log}, в Chrome {want}; {events}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Печать, когда слушатель вернул блок в слот или показал его, и прокрутка внутри рамки: прижатое
/// носителем `print` там возвращается, прокрученная слушателем область — нет, окно рамки — да.
#[test]
fn printing_with_slot_and_frame_offsets() {
    const HTML: &str = "<!DOCTYPE html><meta charset=utf-8><style>.b{width:200px;height:60px;overflow:auto}.c{width:900px;height:1000px}iframe{width:300px;height:150px}</style><body><div id=p>before</div><div id=a class=b><div class=c>one</div></div><div id=host><div id=b class=b><div class=c>two</div></div></div><iframe id=fr srcdoc=\"<!DOCTYPE html><style>#k{width:120px;height:50px;overflow:auto}#k div{width:500px;height:600px}#t{height:900px}</style><div id=p>p</div><div id=k><div>in</div></div><div id=t>tail</div>\"></iframe><div id=z>after</div></body>";
    const SETUP: &str = "var [a,b,host,fr]=['a','b','host','fr'].map(i=>document.getElementById(i));host.attachShadow({mode:'open'}).innerHTML='<slot></slot>';\
        var fd=fr.contentDocument,k=fd.getElementById('k'),u=fd.scrollingElement,L=[a,b,k,u],R=()=>L.map(x=>[x.scrollLeft,x.scrollTop].join()).join(' ')+' '+scrollY;\
        a.scrollTo(11,100);b.scrollTo(22,300);k.scrollTo(33,200);u.scrollTo(0,150);var log=[],css=t=>{var x=fd.createElement('style');x.textContent=t;fd.head.append(x)};\
        L.slice(0,3).forEach((x,i)=>{x.addEventListener('scroll',()=>log.push('abk'[i]));x.addEventListener('scrollend',()=>log.push('ABK'[i]))});\
        fd.addEventListener('scroll',e=>{if(e.target==fd)log.push('u')});fd.addEventListener('scrollend',e=>{if(e.target==fd)log.push('U')});R()";
    const WAS: &str = "11,100 22,300 33,200 0,150 0";
    const OUT: &str = "b.slot='none';b.offsetHeight";
    let cases = [
        ("", "", "", WAS, "< + > -"),
        ("change", "b.slot=''", OUT, WAS, "< + > -"),
        ("change", "b.slot='';log.push('r'+b.scrollTop)", OUT, WAS, "< + r300 > -"),
        ("beforeprint", "b.slot=''", OUT, WAS, "< + > -"),
        ("afterprint", "b.slot=''", OUT, WAS, "< + > -"),
        ("change", "b.style.display=''", "b.style.display='none';b.offsetHeight", WAS, "< + > -"),
        ("change", "b.slot='none'", "", "11,100 0,0 33,200 0,150 0", "< + > -"),
        ("", "", "css('@media print{#k div{height:55px}}')", WAS, "< + > k K -"),
        ("", "", "css('@media print{#t{height:10px}}')", WAS, "< + > u U -"),
        ("change", "fd.getElementById('p').before(fd.createElement('div'))", "", WAS, "< + > -"),
        ("change", "k.scrollTop=50", "", "11,100 22,300 33,50 0,150 0", "< + > k K -"),
        ("change", "u.scrollTop=50", "", WAS, "< + > u U -"),
        ("change", "fd.body.append(k)", "", "11,100 22,300 0,0 0,150 0", "< + > -"),
    ];
    let mut wrong = Vec::new();
    for (at, edit, before, want, events) in cases {
        let mut p = Page::load_with(HTML.as_bytes(), options()).expect("загрузка");
        idle(&mut p);
        assert_eq!(ev(&mut p, SETUP), WAS);
        ev(&mut p, before);
        idle(&mut p);
        let on = |e: &str| if e == at { edit } else { "" };
        ev(&mut p, &format!("log.length=0;addEventListener('beforeprint',()=>{{log.push('<');{}}});addEventListener('afterprint',()=>{{log.push('>');{}}});window.mq=matchMedia('print');mq.onchange=e=>{{log.push(e.matches?'+':'-');if(e.matches){{{}}}}}", on("beforeprint"), on("afterprint"), on("change")));
        p.print_to_pdf(untra_page::PrintParams::default()).expect("PDF");
        let now = ev(&mut p, "R()");
        idle(&mut p);
        let (later, log) = (ev(&mut p, "R()"), ev(&mut p, "log.join(' ')"));
        if (now.as_str(), later.as_str(), log.as_str()) != (want, want, events) {
            wrong.push(format!("{at} {edit} {before}: {now}; {later}; {log}, в Chrome {want}; {events}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Печать раскладывает и рамку без бокса: прижатое в ней возвращается, как в видимой, с теми же
/// событиями. Смещение читается, когда рамка показана; съёмка Chrome 157 (31.12, три повтора). Окно
/// рамки проверено только в видимой: в скрытой Chrome сбрасывает его в 0 при скрытии и при печати о
/// нём молчит, а у нас оно остаётся на 150 и шлёт события — долг «содержимое кадра без бокса».
#[test]
fn printing_with_a_hidden_frame() {
    const NONE: &str = "w.style.display='none';w.offsetHeight";
    const SHOW: &str = "w.style.display='';w.offsetHeight";
    const TOLD: &str = "< + > k K -";
    const WINDOW: &str = "d.body.insertAdjacentHTML('beforeend','<p style=\"height:2000px\"></p>');var u=d.scrollingElement;\
        d.addEventListener('scroll',e=>{if(e.target==d)log.push('u')});d.addEventListener('scrollend',e=>{if(e.target==d)log.push('U')});u.scrollTop=150";
    let cases = [
        ("p{display:none}", false, WINDOW, "", "", "< + > k K u U -"),
        ("p{height:200px}", false, WINDOW, "", "", "< + > -"),
        ("p{display:none}", false, "", "", "", TOLD),
        ("p{display:none}", false, NONE, "", "", TOLD),
        ("p{height:200px}", false, NONE, "", "", "< + > -"),
        ("p{display:none}", false, NONE, SHOW, "", TOLD),
        ("p{display:none}", false, NONE, "", SHOW, TOLD),
        ("p{display:none}", false, NONE, "k.scrollTop=50", "", TOLD),
        ("p{display:none}", false, "", NONE, "", TOLD),
        ("p{display:none}", true, NONE, "", "", TOLD),
        ("p{display:none}", false, "w.style.display='contents';w.offsetHeight", "", "", TOLD),
    ];
    let mut wrong = Vec::new();
    for (css, nested, hide, change, after, events) in cases {
        let mut p = Page::load_with(b"<!DOCTYPE html><body>", options()).expect("загрузка");
        idle(&mut p);
        let inner = if nested { "w.contentDocument.createElement('iframe');w.contentDocument.body.append(f)" } else { "w" };
        let setup = format!(
            "var log=[],w=document.createElement('iframe');document.body.append(w);var f={inner};var d=f.contentDocument;\
             d.head.innerHTML='<style>@media print{{{css}}}</style>';\
             d.body.innerHTML='<div id=k style=\"width:100px;height:50px;overflow:auto\"><p style=\"height:900px;margin:0\"></p></div>';\
             var k=d.getElementById('k');k.addEventListener('scroll',()=>log.push('k'));k.addEventListener('scrollend',()=>log.push('K'));k.scrollTop=300;k.scrollTop"
        );
        assert_eq!(ev(&mut p, &setup), "300");
        idle(&mut p);
        ev(&mut p, hide);
        idle(&mut p);
        ev(&mut p, &format!("log.length=0;addEventListener('beforeprint',()=>log.push('<'));addEventListener('afterprint',()=>{{log.push('>');{after}}});var mq=matchMedia('print');mq.onchange=e=>{{log.push(e.matches?'+':'-');if(e.matches){{{change}}}}}"));
        p.print_to_pdf(untra_page::PrintParams::default()).expect("PDF");
        idle(&mut p);
        let log = ev(&mut p, "log.join(' ')");
        ev(&mut p, &format!("log.length=0;{SHOW}"));
        idle(&mut p);
        let shown = ev(&mut p, "k.scrollTop+','+d.scrollingElement.scrollTop+' '+log.join(' ')");
        let want = if hide == WINDOW { "300,150 " } else { "300,0 " };
        if (log.as_str(), shown.as_str()) != (events, want) {
            wrong.push(format!("{css} {nested} {hide}; {change}; {after}: {log}; {shown}, в Chrome {events}; {want}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Рамка чужого происхождения (песочница): видимую печать прижимает и возвращает с событиями, до
/// скрытой не доходит — смещение цело, событий нет. Съёмка Chrome 157 (31.12, три повтора).
#[test]
fn printing_with_a_foreign_frame() {
    const SETUP: &str = "var got,w=document.createElement('iframe');w.sandbox='allow-scripts';onmessage=e=>got=e.data;\
        w.srcdoc=`<!DOCTYPE html><style>@media print{p{display:none}}</style><div id=k style=\"width:100px;height:50px;overflow:auto\"><p style=\"height:900px;margin:0\"></p></div>\
        <script>var log=[],k=document.getElementById('k');['scroll','scrollend'].forEach(e=>k.addEventListener(e,()=>log.push(e)));k.scrollTop=300;\
        onmessage=e=>parent.postMessage(String(eval(e.data)),'*')</script>`;document.body.append(w)";
    let ask = |p: &mut Page, src: &str| {
        ev(p, &format!("got='нет ответа';w.contentWindow.postMessage(\"{src}\",'*')"));
        idle(p);
        ev(p, "got")
    };
    let mut wrong = Vec::new();
    for (display, events) in [("", "scroll scrollend"), ("none", "")] {
        let mut p = Page::load_with(b"<!DOCTYPE html><body>", options()).expect("загрузка");
        idle(&mut p);
        ev(&mut p, SETUP);
        idle(&mut p);
        assert_eq!(ask(&mut p, "k.scrollTop"), "300");
        ev(&mut p, &format!("w.style.display='{display}';w.offsetHeight"));
        idle(&mut p);
        assert_eq!(ask(&mut p, "log.length=0"), "0");
        p.print_to_pdf(untra_page::PrintParams::default()).expect("PDF");
        idle(&mut p);
        let log = ask(&mut p, "log.join(' ')");
        ev(&mut p, "w.style.display='';w.offsetHeight");
        idle(&mut p);
        let shown = ask(&mut p, "k.scrollTop+' '+log.join(' ')");
        let want = format!("300 {events}");
        if (log.as_str(), shown.as_str()) != (events, want.as_str()) {
            wrong.push(format!("display: '{display}': {log}; {shown}, в Chrome {events}; {want}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Слушатель печати убрал рамку, чьи смещения запомнены: печать доходит до конца, смещения страницы
/// и возвращённая рамка целы.
#[test]
fn frame_removed_while_printing() {
    let html = "<!DOCTYPE html><meta charset=utf-8><style>.b{width:200px;height:60px;overflow:auto}.c{width:900px;height:1000px}</style><body><div id=a class=b><div class=c>one</div></div><iframe id=fr srcdoc='<!DOCTYPE html><style>#k{width:120px;height:50px;overflow:auto}#k div{width:500px;height:600px}</style><div id=k><div>in</div></div><div style=height:900px>tail</div>'></iframe><div id=b class=b><div class=c>two</div></div></body>";
    let state = "[a.scrollLeft,a.scrollTop,b.scrollLeft,b.scrollTop,scrollY].join()";
    for at in ["beforeprint", "+", "-", "afterprint"] {
        for edit in ["fr.remove()", "fr.remove();document.body.append(fr)", "fr.remove();b.offsetHeight"] {
            let mut p = Page::load_with(html.as_bytes(), options()).expect("загрузка");
            idle(&mut p);
            ev(&mut p, "var [a,b,fr]=['a','b','fr'].map(i=>document.getElementById(i)),log=[],fd=fr.contentDocument;a.scrollTo(11,100);b.scrollTo(22,300);fd.getElementById('k').scrollTo(33,200);fd.scrollingElement.scrollTo(0,150)");
            idle(&mut p);
            ev(&mut p, &format!("var at=e=>{{log.push(e[0]);if(e=='{at}'){{{edit}}}}};['beforeprint','afterprint'].forEach(t=>addEventListener(t,()=>at(t)));var mq=matchMedia('print');mq.onchange=e=>at(e.matches?'+':'-')"));
            p.print_to_pdf(untra_page::PrintParams::default()).expect("PDF");
            assert_eq!(ev(&mut p, state), "11,100,22,300,0", "{at}: {edit}");
            idle(&mut p);
            assert_eq!(ev(&mut p, state), "11,100,22,300,0", "{at}: {edit}, позже");
            assert_eq!(ev(&mut p, "log.join('')"), "b+a-", "{at}: {edit}");
            let frame = edit.contains("append").to_string();
            assert_eq!(ev(&mut p, "String(!!fr.contentDocument)"), frame, "{at}: {edit}");
        }
    }
}

const BAR: &str = "<!DOCTYPE html><meta charset=utf-8><style>#b{width:200px;height:60px;overflow:auto;line-height:0}\
    #b i{display:inline-block;width:95px;height:40px}#x{height:50px}</style><body><p id=p>p</p><div id=b><i></i><i></i><div id=x></div></div></body>";
const META: &str = "document.querySelector('meta').toggleAttribute('data-x');";
const SELECT: &str = "p.before(document.createElement('select'));";
const KEPT: (&str, &str) = ("185,80,0,15", "");
const LOST: (&str, &str) = ("200,60,0,0", "scroll,scrollend");
/// Элемент снят и вставлен: бокс и область новые, событий нет.
const ANEW: (&str, &str) = ("200,60,0,0", "");

/// Полоса `b` из [`BAR`] после каждой правки: размеры, смещение и события.
fn bar_after(cases: &[(String, (&str, &str))]) {
    let mut wrong = Vec::new();
    for (edit, want) in cases {
        let mut p = Page::load_with(BAR.as_bytes(), options()).expect("загрузка");
        idle(&mut p);
        ev(&mut p, "var [p,b,x]=['p','b','x'].map(i=>document.getElementById(i)),log=[],R=()=>[b.clientWidth,b.scrollHeight,b.scrollLeft,b.scrollTop].join();x.remove();b.scrollTop=15");
        idle(&mut p);
        assert_eq!(ev(&mut p, "['scroll','scrollend'].forEach(t=>b.addEventListener(t,()=>log.push(t)));R()"), KEPT.0);
        ev(&mut p, edit);
        let now = ev(&mut p, "R()");
        idle(&mut p);
        let (later, log) = (ev(&mut p, "R()"), ev(&mut p, "log.join()"));
        if (now.as_str(), later.as_str(), log.as_str()) != (want.0, want.0, want.1) {
            wrong.push(format!("{edit}: {now}; {later}; события {log}, в Chrome {want:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Полоса, нужная содержимому только из-за неё самой, живёт, пока жив бокс, — и через полную
/// пересборку стилей: область не прижимается, событий нет (Blink `PaintLayerScrollableArea`).
#[test]
fn self_sustained_bar_survives_rebuild() {
    let (meta, select) = (META, SELECT);
    let cases = [
        (String::new(), KEPT),
        ("p.before(document.createElement('div'))".into(), KEPT),
        (select.into(), KEPT),
        (meta.into(), KEPT),
        (format!("{meta}p.remove()"), KEPT),
        (format!("{meta}document.body.append(p)"), KEPT),
        (format!("{select}b.scrollTop;{select}"), KEPT),
        (format!("{select}getComputedStyle(b).color;{select}"), KEPT),
        ("document.body.style.color='red'".into(), KEPT),
        ("b.style.display='none';b.clientWidth;b.style.display=''".into(), LOST),
        ("var r=document.body.attachShadow({mode:'open'});b.scrollTop;r.innerHTML='<slot></slot>'".into(), LOST),
        (format!("{meta}document.body.append(b)"), ANEW),
        (format!("b.remove();{meta}getComputedStyle(p).color;document.body.append(b)"), ANEW),
        ("document.body.append(b)".into(), ANEW),
        ("b.remove();getComputedStyle(p).color;document.body.append(b)".into(), ANEW),
    ];
    bar_after(&cases);
}

/// Сменившийся `display` или `content` — новый бокс, свой или предка: полосы прежнего нет, область
/// прижата с событиями, как бы ни шла правка с полной пересборкой стилей (Blink
/// `ComputedStyle::NeedsReattachLayoutTree`).
#[test]
fn new_box_drops_bar_in_rebuild() {
    let read = "getComputedStyle(b).display;getComputedStyle(b).content;";
    let mut cases = Vec::new();
    for edit in [
        "b.style.display='flow-root';",
        "b.style.display='inline-block';",
        "b.style.content='\"x\"';",
        "document.body.style.display='flow-root';",
        "document.body.style.content='\"x\"';",
        "b.style.display='flow-root';b.style.content='\"x\"';",
    ] {
        cases.extend([edit.into(), format!("{edit}{SELECT}"), format!("{SELECT}{edit}"), format!("{edit}{META}")].map(|e| (e, LOST)));
    }
    cases.extend([
        (format!("b.style.color='red';{SELECT}"), KEPT),
        (format!("b.style.display='flow-root';b.style.display='';{SELECT}"), KEPT),
        (format!("b.style.display='flow-root';{read}{SELECT}"), LOST),
        (format!("b.style.display='flow-root';{read}b.style.display='';{SELECT}"), LOST),
        (format!("{SELECT}{read}b.style.display='flow-root';"), LOST),
        (format!("b.style.display='none';{read}b.style.display='';{SELECT}"), LOST),
        (format!("document.querySelector('style').append('#b{{display:flow-root}}');{SELECT}"), LOST),
    ]);
    bar_after(&cases);
}

/// `content: none` у элемента — тоже смена `content`.
#[test]
fn content_none_drops_bar() {
    let edit = "b.style.content='none';";
    bar_after(&[edit.into(), format!("{edit}{SELECT}"), format!("{SELECT}{edit}"), format!("{edit}{META}")].map(|e| (e, LOST)));
}

/// Полоса `b` появляется заново после первой части правки.
const AGAIN: &str = "b.append(x);b.scrollTop;x.remove();b.scrollTop=15;";

/// `content` не наследуется и по `inherit` (Blink `Content::ApplyInherit` пуст): `inherit` и
/// `normal` под родителем с `content: none` бокса не меняют.
#[test]
fn inherited_content_keeps_bar() {
    let none = format!("document.body.style.content='none';{AGAIN}");
    let cases = ["", "b.style.content='inherit';", &format!("b.style.content='inherit';{META}"), &format!("b.style.content='normal';{META}")]
        .map(|e| (format!("{none}{e}"), KEPT));
    bar_after(&cases);
}

#[test]
#[ignore = "долг style: `content: none` -> `inherit` у нас новый бокс, полоса теряется; ветка шлёт два лишних события (scroll, scrollend), база pc/main 68f6dd440 теряет полосу молча (style/SPEC.md, same_box); ожидание снято на Chrome 157 (cft-win64)"]
fn none_to_inherit_keeps_bar() {
    bar_after(&[(format!("document.body.style.content='none';{AGAIN}b.style.content='none';{AGAIN}b.style.content='inherit';{META}"), KEPT)]);
}

/// Базовое `content: none` под анимацией `content`: пока действует нейтральный кадр, бокс прежний, от
/// вычисленного кадра — новый (снято на Chrome 157, CfT Linux).
#[test]
fn neutral_content_frame_keeps_bar() {
    let mut cases = Vec::new();
    for (frames, delay, want) in [
        ("to{content:\"x\"}", "-2.5s", KEPT),
        ("to{content:\"x\"}", "-7.5s", LOST),
        ("from{content:\"x\"}", "-2.5s", LOST),
        ("from{content:\"x\"}", "-7.5s", KEPT),
        ("from,to{content:var(--no)}", "-2.5s", LOST),
        ("to{width:200px}", "-2.5s", KEPT),
    ] {
        let none = format!("document.querySelector('style').append('@keyframes k{{{frames}}} #b{{content:none}}');{AGAIN}");
        cases.extend(["", META, SELECT].map(|e| (format!("{none}b.style.animation='k 10s {delay} linear paused';{e}"), want)));
    }
    bar_after(&cases);
}

/// Порядок слотов обратен порядку детей: новый бокс соседа полосу не трогает, новый бокс предка по
/// плоскому дереву — снимает, и при правке тени в том же заходе.
#[test]
fn slotted_bar_follows_flat_ancestors() {
    const SLOTS: &str = "var r=document.body.attachShadow({mode:'open'});r.innerHTML='<div id=h2><slot name=two></slot></div><div id=h1><slot name=one></slot></div>';\
        p.slot='one';b.slot='two';var h1=r.getElementById('h1'),h2=r.getElementById('h2');";
    const NESTED: &str = "var q=h2.attachShadow({mode:'open'});q.innerHTML='<section><slot></slot></section>';";
    let (h1, h2) = ("h1.style.display='flow-root';", "h2.style.display='flow-root';");
    let div = "document.createElement('div')";
    let cases = [
        (format!("{SLOTS}{AGAIN}{h1}"), KEPT),
        (format!("{SLOTS}{AGAIN}{h2}"), LOST),
        (format!("{SLOTS}{AGAIN}r.prepend({div});{h1}"), KEPT),
        (format!("{SLOTS}{AGAIN}r.prepend(h1);{h1}"), KEPT),
        (format!("{SLOTS}{AGAIN}r.prepend(h1);{h2}"), LOST),
        (format!("{SLOTS}{AGAIN}document.body.prepend(b);{h1}"), ANEW),
        (format!("{SLOTS}{NESTED}{AGAIN}q.firstChild.style.display='flow-root';"), LOST),
        (format!("{SLOTS}{NESTED}{AGAIN}q.append({div});{h1}"), KEPT),
    ];
    bar_after(&cases);
}

/// Псевдоэлемент, убранный своей анимацией (`content: none`), от правки дерева рядом заново не
/// заводится: лишних `animationstart` нет; вернувшийся в дерево элемент начинает заново.
#[test]
fn cleared_pseudo_stays_cleared() {
    const PAGE: &str = "<!DOCTYPE html><meta charset=utf-8><style>@keyframes k{0%{content:'a'}40%{content:none}100%{content:none}}\
        .t::before{content:'x';animation:k 60ms linear 1 forwards}</style><body><p id=p>p</p><p id=o>o</p><div id=t class=t>t</div><div id=u>u</div></body>";
    let cases = [
        ("", ""),
        ("p.before(document.createElement('div'))", ""),
        ("u.after(document.createElement('div'))", ""),
        ("o.remove()", ""),
        ("p.before(u)", ""),
        ("p.before(document.createElement('select'))", ""),
        ("t.style.color='red'", "start,cancel"),
        ("u.after(t)", "start,cancel"),
    ];
    for (edit, want) in cases {
        let mut p = Page::load_with(PAGE.as_bytes(), options()).expect("загрузка");
        idle(&mut p);
        ev(&mut p, "var log=[];['start','cancel'].forEach(k=>document.addEventListener('animation'+k,()=>log.push(k)));t.className='';t.offsetWidth;t.className='t'");
        idle(&mut p);
        assert_eq!(ev(&mut p, "log.splice(0).join()"), "start,cancel", "{edit}");
        ev(&mut p, edit);
        idle(&mut p);
        assert_eq!(ev(&mut p, "log.join()"), want, "{edit}");
    }
}

/// `box(k)` — прокрученный на `k` блок, `pad(n)` — `n` пустых элементов: снимаемое поддерево больше
/// или меньше числа прокрученных. `shade(w, k)` ставит в `w` хозяина: блок в тени, блок в слоте и
/// блок, слот потерявший; `slot()` возвращает слоты.
const REMOVAL: &str = "<!DOCTYPE html><style>.b{width:100px;height:50px;overflow:auto}.b>p{height:900px}</style><body><main></main><script>\
    var r=document.querySelector('main'),el=(n,...c)=>{let e=document.createElement(n);e.append(...c);return e},pad=n=>Array.from({length:n},()=>el('i')),\
    box=(k,to=r,at=document)=>{let b=at.createElement('div');b.className='b';b.append(at.createElement('p'));to.append(b);b.scrollTop=k;return b},\
    top_=(...l)=>l.map(x=>x.scrollTop).join(' '),off=[],slot=()=>off.forEach(x=>x.slot=''),\
    shade=(w,k)=>{let h=el('div');w.append(h);let t=h.attachShadow({mode:'open'});t.innerHTML='<style>.b{width:100px;height:50px;overflow:auto}p{height:900px}</style><slot></slot>';\
    let l=[box(k,t),box(k+1,h),box(k+2,h)];l[2].slot='no';off.push(l[2]);l[0].scrollTop;return l};</script>";

/// Что снимается и смещения после.
const REMOVALS: &[(&str, &str)] = &[
    ("var f=box(10),w=el('div',...pad(300));r.append(w);var i=box(20,w);w.remove();r.append(w);top_(f,i)", "10 0"),
    ("var f=box(10),w=el('div',...pad(300)),d=w;r.append(w);for(let k=0;k<30;k++){d.append(d=el('div'))}var i=box(20,d);w.remove();r.append(w);top_(f,i)", "10 0"),
    ("var f=box(10),w=el('div',...pad(300));r.append(w);var i=box(20,w);f.remove();r.append(f);top_(f,i)", "0 20"),
    ("var l=Array.from({length:12},(_,k)=>box(k+1));l.filter((_,k)=>k%2).forEach(x=>{x.remove();r.append(x)});top_(...l)", "1 0 3 0 5 0 7 0 9 0 11 0"),
    ("var l=Array.from({length:12},(_,k)=>box(k+1));l.filter((_,k)=>k%2).forEach(x=>{x.remove();r.prepend(x);r.offsetHeight});top_(...l)", "1 0 3 0 5 0 7 0 9 0 11 0"),
    ("var f=box(10),i=box(20);r.prepend(i);top_(f,i)", "10 0"),
    ("var o=box(10),i=box(20,o.firstChild);i.remove();o.firstChild.append(i);top_(o,i)", "10 0"),
    ("var o=box(10),i=box(20,o.firstChild),l=Array.from({length:12},(_,k)=>box(k+1));o.remove();r.append(o);top_(o,i,...l)", "0 0 1 2 3 4 5 6 7 8 9 10 11 12"),
    // Тень, слот и потерявший слот — внутри снятого и рядом.
    ("var w=el('div'),v=el('div');r.append(w,v);var a=shade(w,30),b=shade(v,60);w.remove();r.append(w);slot();top_(...a,...b)", "0 0 0 60 61 62"),
    ("var w=el('div',...pad(300)),v=el('div');r.append(w,v);var a=shade(w,30),b=shade(v,60);w.remove();r.append(w);slot();top_(...a,...b)", "0 0 0 60 61 62"),
    ("var w=el('div');r.append(w);var a=shade(w,30),l=Array.from({length:12},(_,k)=>box(k+1));a[2].remove();a[1].parentNode.append(a[2]);slot();top_(...a,...l)", "30 31 0 1 2 3 4 5 6 7 8 9 10 11 12"),
    ("var w=el('div');r.append(w);var a=shade(w,30),t=a[0].parentNode;a[0].remove();t.append(a[0]);slot();top_(...a)", "0 31 32"),
    ("var w=el('div');r.append(w);var a=shade(w,30),h=a[1].parentNode;h.replaceChildren();h.append(a[1],a[2]);slot();top_(...a)", "30 0 0"),
    // Документ рамки и сама рамка.
    ("var f=box(10),q=el('iframe');r.append(q);var d=q.contentDocument;d.head.append(d.importNode(document.querySelector('style'),true));\
      var i=box(70,d.body,d),j=box(80,d.body,d),e=d.documentElement;i.remove();d.body.append(i);var one=top_(f,i,j);e.remove();d.append(e);one+' | '+top_(f,i,j)", "10 0 80 | 10 0 0"),
    ("var f=box(10),w=el('div',...pad(300)),q=el('iframe');w.append(q);r.append(w);var d=q.contentDocument;box(70,d.body,d);w.remove();r.append(w);top_(f)+' '+q.contentDocument.body.children.length", "10 0"),
    ("var f=box(10),g=box(20),q=el('iframe');r.append(q);q.contentDocument.body.append(g);r.append(g);top_(f,g)", "10 0"),
];

/// Снятое поддерево теряет смещения — своё, детей, теней и слотов, — прочие целы, что бы ни было
/// больше: поддерево или число прокрученных.
#[test]
fn removal_forgets_exactly_inside() {
    let mut wrong = Vec::new();
    for (edit, want) in REMOVALS {
        let mut p = Page::load_with(REMOVAL.as_bytes(), options()).expect("загрузка");
        idle(&mut p);
        let got = ev(&mut p, edit);
        if got != *want {
            wrong.push(format!("{edit}: {got}, в Chrome {want}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Прижаты все `REMOVAL`-блоки разом, до кадра часть снята: молчат только снятые, порядок прочих прежний,
/// прокрученный скриптом сообщает о себе раз.
const CLAMPED: &str = "var l=Array.from({length:12},(_,k)=>box(k+1)),log=[];new Promise(f=>requestAnimationFrame(()=>requestAnimationFrame(f))).then(()=>{\
    l.forEach((x,k)=>['scroll','scrollend'].forEach(t=>x.addEventListener(t,()=>log.push(k+(t=='scroll'?'':'e')))));\
    l.forEach(x=>x.firstChild.style.height='0');r.offsetHeight;\
    l.filter((_,k)=>k%3==1).forEach(x=>{x.remove();r.append(x)});l[3].firstChild.style.height='900px';l[3].scrollTop=7;r.offsetHeight})";

#[test]
fn clamp_events_survive_removals() {
    let mut p = Page::load_with(REMOVAL.as_bytes(), options()).expect("загрузка");
    idle(&mut p);
    ev(&mut p, CLAMPED);
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join(' ')"), "3 3e 0 0e 2 2e 5 5e 6 6e 8 8e 9 9e 11 11e");
}

/// Прижимает `a`, `b` и `n`: события впереди.
const SHRINK: &str = "[a,b].forEach(x=>x.lastElementChild.style.height='70px');n.firstElementChild.style.height='110px';R();log.length=0";

/// Правка до кадра, кто сообщил о прижатии и путь правки до раскладки.
const PENDING: &[(&str, &str, Path)] = &[
    ("", "abn", Unchanged),
    ("a.scrollTop=5;b.scrollTop=3", "abn", Unchanged),
    ("a.style.color='red'", "abn", Unchanged),
    ("a.style.overflow='visible'", "bn", Partial),
    ("a.style.overflow='hidden'", "abn", Partial),
    ("a.style.display='none'", "bn", Full),
    ("a.style.display='contents'", "bn", Full),
    ("a.style.display='inline'", "bn", Full),
    ("b.style.display='none'", "a", Full),
    ("a.className=''", "bn", Partial),
    ("a.remove()", "bn", Partial),
    ("a.style.height='30px'", "abn", Partial),
    ("b.style.width='150px'", "abn", Partial),
    ("p.before(div())", "abn", Partial),
    ("g.textContent='longer'", "abn", Partial),
    // Меняются только дети области: сама она та же.
    ("a.firstElementChild.before(div())", "abn", Partial),
    ("n.firstElementChild.remove()", "abn", Partial),
    ("a.style.overflow='visible';b.firstElementChild.before(div())", "bn", Partial),
    ("p.before(document.createElement('select'))", "abn", Rebuilt),
    ("document.querySelector('meta').toggleAttribute('data-full')", "abn", Rebuilt),
    // Боксов нет ни у кого.
    ("document.documentElement.style.display='none'", "", Full),
    ("var h=document.documentElement;h.style.display='none';R();h.style.display=''", "", Full),
    ("document.body.remove()", "", Rebuilt),
];

const TOLD: &str = "[...new Set(log.filter(x=>x.endsWith('end')).map(x=>x[0]))].sort().join('')";

/// До кадра — правка и повторные чтения: молчат ровно те, кто остался без своей прокрутки. Отладочная
/// сборка при каждом чтении сверяет, что без новой раскладки никто бокса не потерял.
#[test]
fn pending_clamps_follow_the_box() {
    let mut wrong = Vec::new();
    for (edit, want, path) in PENDING {
        let mut p = load();
        ev(&mut p, SHRINK);
        let was = (rebuilds(), layouts(), partial());
        ev(&mut p, &format!("{edit};R()"));
        let path_now = went(edit, was);
        ev(&mut p, "R();R()");
        idle(&mut p);
        let told = ev(&mut p, TOLD);
        if told != *want || path_now != *path {
            wrong.push(format!("{edit}: сообщили {told}, в Chrome {want}; путь {path_now:?}, а не {path:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// То же, а раскладывает заново размер окна или печать.
#[test]
fn pending_clamps_outlive_resize_and_print() {
    let mut wrong = Vec::new();
    for (edit, want) in [("", "abn"), ("a.style.overflow='visible'", "bn"), ("a.style.display='none'", "bn")] {
        for print in [false, true] {
            let mut p = load();
            ev(&mut p, SHRINK);
            ev(&mut p, &format!("{edit};R()"));
            if print {
                p.print_to_pdf(untra_page::PrintParams::default()).expect("PDF");
            } else {
                let m = untra_page::DeviceMetrics { width: 500, height: 400, device_scale_factor: 1.0, ..Default::default() };
                p.set_device_metrics_override(m).expect("размер окна");
            }
            idle(&mut p);
            let told = ev(&mut p, TOLD);
            if told != want {
                wrong.push(format!("{edit}, печать {print}: сообщили {told}, в Chrome {want}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Рамка `f` с прокрученными блоками `k` и `m` в её первом, пустом документе; `K()` читает смещение `k`.
const FRAME: &str = "var f=document.createElement('iframe'),log=[];document.body.append(f);var d=f.contentDocument,\
    fill=()=>{d.body.innerHTML='<div id=k style=\"width:100px;height:50px;overflow:auto\"><p style=\"height:900px\"></p></div>';return d.getElementById('k')},\
    hear=(x,t)=>['scroll','scrollend'].forEach(e=>x.addEventListener(e,()=>log.push(t+e))),k=fill(),K=()=>k.scrollTop;hear(k,'k');k.scrollTop=300;K();\
    var m=k.cloneNode(true);k.after(m);hear(m,'m');m.scrollTop=300;m.scrollTop";

/// Прижатие ждёт кадра, а у документа рамки не остаётся раскладки или самого документа.
const FRAMES: &[(&str, &str)] = &[
    ("", "kscroll,kscrollend"),
    ("f.style.display='none';f.offsetHeight;K()", ""),
    ("f.style.display='none';f.offsetHeight;K();f.style.display='';K()", ""),
    ("f.style.display='none';f.offsetHeight;m.firstChild.style.height='0';m.scrollTop", ""),
    ("d.documentElement.style.display='none';K()", ""),
    ("d.documentElement.remove();K()", ""),
    ("f.remove();K()", ""),
    ("f.remove();document.body.append(f);K()", ""),
    ("d.open();d.write('<body>');d.close();var j=fill();hear(j,'j');j.scrollTop;K()", ""),
    ("f.srcdoc='<div style=\"height:50px;overflow:auto\"><p style=\"height:900px\"></p></div>';K()", ""),
];

#[test]
fn pending_clamps_of_a_frame_without_layout() {
    let mut wrong = Vec::new();
    for (edit, want) in FRAMES {
        let mut p = Page::load_with(b"<!DOCTYPE html><body>", options()).expect("загрузка");
        idle(&mut p);
        ev(&mut p, FRAME);
        idle(&mut p);
        ev(&mut p, &format!("log.length=0;k.firstChild.style.height='0';K();{edit}"));
        idle(&mut p);
        let told = ev(&mut p, "log.join()");
        if told != *want {
            wrong.push(format!("{edit}: {told}, в Chrome {want}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Снятый узел список смещений не держит, хотя в списке остались другие, а кадра не было.
#[test]
fn removed_node_is_collected() {
    let mut wrong = Vec::new();
    for edit in ["", "x.firstChild.style.height=y.firstChild.style.height='0'", "r.attachShadow({mode:'open'})"] {
        let mut p = Page::load_with(REMOVAL.as_bytes(), options()).expect("загрузка");
        idle(&mut p);
        ev(&mut p, "var x=box(10),y=box(20);0");
        idle(&mut p);
        ev(&mut p, &format!("{edit};y.scrollTop;0"));
        ev(&mut p, "var w=new WeakRef(x);x.remove();x=null;y.scrollTop;0");
        p.collect_garbage_precise();
        p.collect_garbage_precise();
        if ev(&mut p, "w.deref()===undefined") != "true" {
            wrong.push(edit);
        }
    }
    assert!(wrong.is_empty(), "держат снятый узел: {wrong:?}");
}
