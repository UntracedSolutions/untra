#![forbid(unsafe_code)]
//! Инертность (Blink `ApplyInertness`, `ComputedStyle::IsInert`): атрибут `inert`,
//! `interactivity` и модальный диалог в фокусе, попадании, правке и выделении. Ожидаемое снято
//! с Chrome for Testing 157.0.8103.78 linux (не Windows) на этой же странице: сценарий — `run()`, щелчки и Tab — CDP `Input`.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{DeviceMetrics, KeyAction, KeyInput, LoadOptions, MouseAction, MouseButton, MouseInput, Page, RunLimits, RunOutcome, Url};

const PAGE: &str = r####"<!DOCTYPE html><meta charset=utf-8><style>
body { margin: 0 } div, button { display: block; box-sizing: border-box; width: 100px; height: 20px; padding: 0; border: 0 }
.two { height: 40px } #w { position: relative } #cover { position: absolute; top: 0 } dialog { padding: 0; border: 0; margin: 0; top: 300px }
</style><body id=b><button id=a>a</button><div id=i class=two inert tabindex=0>one<button id=ib>ib</button></div>
<div id=w><button id=under>under</button><div id=cover inert><button id=cover2 style="pointer-events: auto">cover</button></div></div>
<div id=c class=two style="interactivity: inert"><button id=ca style="interactivity: auto">ca</button><button id=ci>ci</button></div>
<div id=e class=two contenteditable>ed<div id=ei inert>ei</div></div>
<div id=dyn><button id=y>y</button></div><button id=z>z</button>
<div id=box inert><dialog id=d class=two><button id=db>db</button><button id=dn inert>dn</button></dialog></div>
<dialog id=own inert><button id=ob>ob</button></dialog>
<div id=sv inert><svg id=rc width=100 height=20 style="display: block"><rect width=40 height=20 /></svg></div>
<label id=l1 for=z></label><label id=l2 for=z inert></label><label id=l3 for=ib></label>
<script>
const $ = x => document.getElementById(x), log = [];
const name = n => n ? n.id || n.nodeName : 'null';
const focus = (...ids) => ids.map(i => { document.activeElement.blur(); $(i).focus(); return i + '>' + name(document.activeElement) }).join(' ');
const at = (...ids) => ids.map(i => { const r = $(i).getBoundingClientRect(); return i + '>' + name(document.elementFromPoint(r.x + 90, r.y + r.height / 2)) }).join(' ');
const all = () => { getSelection().selectAllChildren(b); const s = String(getSelection()); getSelection().removeAllRanges(); return s.trim().replace(/\s+/g, ' ') };
addEventListener('click', e => log.push('click@' + name(e.target)), true);
addEventListener('selectstart', e => log.push('selectstart@' + name(e.target)), true);
function run() {
  const R = [], P = (n, f) => { let r; try { r = f() } catch (e) { r = '!' + e.name } R.push(n + ': ' + r) };
  const F = () => focus('a', 'i', 'ib', 'under', 'cover2', 'c', 'ca', 'ci', 'e', 'y', 'z', 'db', 'dn', 'ob');
  P('focus', F);
  P('hit', () => at('a', 'i', 'ib', 'under', 'ca', 'ci', 'e', 'ei', 'y'));
  P('hit all', () => document.elementsFromPoint(90, 70).map(name).join());
  P('interactivity', () => ['a', 'i', 'ib', 'c', 'ca', 'ci', 'd'].map(x => getComputedStyle($(x)).interactivity).join());
  P('used', () => ['pointerEvents', 'userSelect', 'webkitUserModify'].map(p => getComputedStyle(ib)[p]).join());
  P('editable', () => [e, ei].map(x => x.isContentEditable).join());
  P('text', all);
  P('dyn on', () => { dyn.inert = true; return focus('y') + ' ' + at('y') });
  P('dyn off', () => { dyn.inert = false; return focus('y') + ' ' + at('y') });
  P('modal', () => { d.showModal(); return name(document.activeElement) + ' ' + F() });
  P('modal hit', () => at('db', 'dn'));
  P('modal text', all);
  P('closed', () => { d.close(); return F() + ' ' + at('a', 'i', 'y') });
  P('own', () => { own.showModal(); const r = name(document.activeElement) + ' ' + focus('a', 'ob'); own.close(); return r });
  P('two', () => { d.showModal(); own.inert = false; own.showModal(); const r = focus('db', 'ob', 'a'); own.close(); const q = focus('db', 'ob', 'a'); d.close(); own.inert = true; return r + ' | ' + q });
  P('svg', () => { const r = at('rc'); sv.inert = false; const q = at('rc'); sv.inert = true; return r + ' ' + q + ' ' + at('rc') });
  P('label', () => focus('l1', 'l2', 'l3'));
  document.activeElement.blur();
  return R.join('\n');
}
</script>"####;

const TEXT: &str = r####"<!DOCTYPE html><meta charset=utf-8><style>
body { margin: 0 } body > div { width: 300px; height: 20px; font: 16px/20px monospace }
</style><body id=b><div id=s><span id=si inert>word</span> tail</div><div id=p><span id=pi>word</span> tail</div>
<div id=e contenteditable>ed<span id=ei inert>in</span></div><div id=t inert>only</div><div id=o contenteditable inert>own</div>
<section id=m inert><dialog id=md style="margin: 0; border: 0; padding: 0; top: 200px; font: 16px/20px monospace">modal text</dialog></section>
<script>
const $ = x => document.getElementById(x), log = [];
const name = n => n ? n.id || n.nodeName : 'null';
addEventListener('selectstart', e => log.push('selectstart@' + name(e.target.nodeType == 3 ? e.target.parentNode : e.target)), true);
const sel = () => { const g = getSelection(), r = log.splice(0).join(' ') + ' | ' + g.type + ' ' + JSON.stringify(String(g)); g.removeAllRanges(); return r };
const caret = host => { $(host).focus(); getSelection().collapse($(host).firstChild, 1); return name(document.activeElement) };
</script>"####;

const LIMITS: RunLimits = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    assert_eq!(p.run_until_idle(LIMITS), RunOutcome::Idle);
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn mouse(p: &mut Page, action: MouseAction, (x, y): (f64, f64), click_count: i32) {
    let button = if click_count == 0 { MouseButton::None } else { MouseButton::Left };
    let buttons = u16::from(click_count != 0 && action != MouseAction::Up);
    p.dispatch_mouse(&MouseInput { action, x, y, button, buttons, click_count, modifiers: 0, force: None });
}

fn click(p: &mut Page, y: f64) -> String {
    for (action, count) in [(MouseAction::Move, 0), (MouseAction::Down, 1), (MouseAction::Up, 1)] {
        mouse(p, action, (90.0, y), count);
    }
    idle(p);
    ev(p, "log.splice(0).join(' ') + ' | ' + name(document.activeElement)")
}

fn press(p: &mut Page, key: &str, code: &str, key_code: u32, text: &str) {
    let down = if text.is_empty() { KeyAction::RawKeyDown } else { KeyAction::KeyDown };
    for (action, text) in [(down, text), (KeyAction::KeyUp, "")] {
        p.dispatch_key(&KeyInput {
            action,
            key: key.into(),
            code: code.into(),
            key_code,
            text: text.into(),
            location: 0,
            repeat: false,
            modifiers: 0,
            commands: Vec::new(),
        });
    }
    idle(p);
}

fn tab(p: &mut Page) -> String {
    press(p, "Tab", "Tab", 9, "");
    ev(p, "name(document.activeElement)")
}

/// Фокус, попадание, вычисленные значения, текст выделения; `inert` меняется, диалог открыт.
#[test]
fn inert_script() {
    assert_eq!(ev(&mut load(PAGE), "run()"), "\
focus: a>a i>b ib>b under>under cover2>b c>b ca>b ci>b e>e y>y z>z db>b dn>b ob>b
hit: a>a i>b ib>b under>under ca>b ci>b e>e ei>e y>y
hit all: under,w,b,HTML
interactivity: auto,inert,inert,inert,auto,inert,inert
used: auto,auto,read-only
editable: true,true
text: a under ed y z
dyn on: y>b y>b
dyn off: y>y y>y
modal: db a>b i>b ib>b under>b cover2>b c>b ca>b ci>b e>b y>b z>b db>db dn>b ob>b
modal hit: db>db dn>d
modal text: db
closed: a>a i>b ib>b under>under cover2>b c>b ca>b ci>b e>e y>y z>z db>b dn>b ob>b a>a i>b y>y
own: b a>b ob>b
two: db>b ob>ob a>b | db>db ob>b a>b
svg: rc>b rc>rc rc>b
label: l1>z l2>z l3>b");
}

/// Щелчок сквозь инертный — тому, что под ним; Tab инертные пропускает, фокус со ставшего
/// инертным уходит.
#[test]
fn inert_input() {
    let mut p = load(PAGE);
    let clicks = [10.0, 30.0, 50.0, 70.0, 90.0, 110.0].map(|y| click(&mut p, y));
    let body = "selectstart@b click@b | b";
    assert_eq!(clicks, ["click@a | a", body, body, "click@under | under", body, body]);
    ev(&mut p, "a.focus()");
    assert_eq!([(); 5].map(|()| tab(&mut p)), ["under", "e", "y", "z", "b"]);
    ev(&mut p, "y.focus(); dyn.inert = true");
    idle(&mut p);
    assert_eq!(ev(&mut p, "name(document.activeElement)"), "b");
    ev(&mut p, "dyn.inert = false; d.showModal()");
    assert_eq!([(); 3].map(|()| tab(&mut p)), ["b", "db", "b"]);
}

/// Вне модального диалога цель — он сам: попадание в его `::backdrop`. Подложка без попадания
/// (`pointer-events`, `display`) точку не берёт; у немодального подложки нет.
#[test]
fn modal_backdrop_hit() {
    let mut p = load(PAGE);
    let hit = |p: &mut Page| ev(p, "[name(document.elementFromPoint(90, 10)), document.elementsFromPoint(90, 10).map(name)].join()");
    ev(&mut p, "d.showModal()");
    assert_eq!(click(&mut p, 10.0).split(" | ").next(), Some("selectstart@d click@d"));
    assert_eq!(hit(&mut p), "d,d,HTML");
    assert_eq!(ev(&mut p, "document.elementsFromPoint(90, 310).map(name).join()"), "db,d,HTML");
    // Протяжка по подложке текста диалога не выделяет.
    for (action, x, y, count) in [(MouseAction::Move, 5.0, 30.0, 0), (MouseAction::Down, 5.0, 30.0, 1), (MouseAction::Move, 60.0, 130.0, 1), (MouseAction::Up, 60.0, 130.0, 1)] {
        mouse(&mut p, action, (x, y), count);
    }
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.splice(0).join(' ') + ' | ' + getSelection().type + ' ' + String(getSelection())"), "selectstart@d click@d | Caret ");
    for off in ["pointer-events: none", "display: none", "visibility: hidden"] {
        ev(&mut p, &format!("document.head.append(Object.assign(document.createElement('style'), {{id: 'st', textContent: '#d::backdrop {{ {off} }}'}}))"));
        assert_eq!(hit(&mut p), "HTML,HTML", "{off}");
        ev(&mut p, "$('st').remove()");
    }
    ev(&mut p, "d.close(); d.show()");
    assert_eq!(hit(&mut p), "a,a,b,HTML");
}

/// Рамка `::backdrop` со стилем автора: точка вне её диалогу не отдаётся. Столбцы — точки `AT`,
/// `+` — под ней `d`, `-` — `HTML`; окно 800×600, снято в Chrome 157 (cft-win64).
#[test]
fn modal_backdrop_box() {
    const AT: &str = "[[5, 5], [90, 10], [60, 60], [90, 150], [400, 300]]";
    const CASES: &[(&str, &str)] = &[
        ("", "+++++"),
        ("opacity: 0", "+++++"),
        ("inset: 50px", "--+++"),
        ("top: 100px", "---++"),
        ("width: 70px; height: 70px", "+-+--"),
        ("height: 100px", "+++--"),
        ("bottom: auto; right: auto", "-----"),
        ("margin: 50px", "--+++"),
        ("inset: 0 auto auto 0; width: 100vw; height: 100vh", "+++++"),
        ("inset: -10px", "+++++"),
        ("inset: 10%", "---++"),
        ("inset: calc(10% + 5px)", "---++"),
        ("width: 50%; height: 50%; margin: auto", "----+"),
        ("max-width: 70px; max-height: 70px", "+-+--"),
        ("inset: auto", "-----"),
        ("inset: auto; width: 70px; height: 70px", "+-+--"),
        ("left: auto; width: 750px", "-++++"),
        ("inset: 0 auto auto 0; width: 50px; height: 50px; padding: 10px; border: 5px solid red", "+-+--"),
        ("position: absolute; width: 70px; height: 70px", "+-+--"),
        ("position: static", "+++++"),
        ("position: relative; width: 80px; height: 80px", "+-+--"),
        ("transform: translate(80px, 0)", "-+-++"),
        ("translate: 0 100px", "---++"),
        ("scale: .1", "----+"),
    ];
    const SCROLLED: &[(&str, &str)] = &[
        ("", "+++++"),
        ("position: absolute", "+++++"),
        ("position: absolute; inset: 50px", "-++++"),
        ("position: absolute; width: 70px; height: 70px", "+----"),
        ("position: relative; width: 80px; height: 80px", "+----"),
    ];
    let mut p = load(PAGE);
    p.set_device_metrics_override(DeviceMetrics { width: 800, height: 600, device_scale_factor: 1.0, ..DeviceMetrics::default() }).expect("параметры");
    ev(&mut p, "document.head.append(Object.assign(document.createElement('style'), {id: 'st'})); d.showModal()");
    for (scroll, cases) in [(0, CASES), (40, SCROLLED)] {
        ev(&mut p, &format!("document.body.style.height = '2000px'; scrollTo(0, {scroll})"));
        for (css, want) in cases {
            ev(&mut p, &format!("$('st').textContent = '#d::backdrop {{ {css} }}'"));
            let got = ev(&mut p, &format!("{AT}.map(a => ({{d: '+', HTML: '-'}})[name(document.elementFromPoint(...a))]).join('')"));
            assert_eq!(&got, want, "{scroll} {css}");
        }
    }
    ev(&mut p, "$('st').textContent = ''; d.inert = true");
    assert_eq!(ev(&mut p, "name(document.elementFromPoint(90, 10))"), "HTML");
}

/// Над подложкой `:hover` нет ни у кого, хотя цель событий — диалог.
#[test]
fn modal_backdrop_hover() {
    let mut p = load(PAGE);
    ev(&mut p, "d.showModal(); on = []; addEventListener('mouseover', e => on.push(name(e.target)), true)");
    let hover = |p: &mut Page, y: f64| {
        mouse(p, MouseAction::Move, (90.0, y), 0);
        idle(p);
        ev(p, "on.splice(0).join() + ' | ' + [...document.querySelectorAll(':hover')].map(name).join()")
    };
    let got = [310.0, 10.0, 310.0].map(|y| hover(&mut p, y));
    assert_eq!(got, ["db | d,db", "d | ", "db | d,db"]);
    ev(&mut p, "document.head.append(Object.assign(document.createElement('style'), {textContent: '#d::backdrop { display: none }'}))");
    assert_eq!(hover(&mut p, 10.0), "HTML | HTML");
}

fn double_click(p: &mut Page, y: f64) -> String {
    for (action, count) in [
        (MouseAction::Move, 0),
        (MouseAction::Down, 1),
        (MouseAction::Up, 1),
        (MouseAction::Down, 2),
        (MouseAction::Up, 2),
    ] {
        mouse(p, action, (12.0, y), count);
    }
    idle(p);
    ev(p, "sel()")
}

fn drag(p: &mut Page, y: f64) -> String {
    for (action, x, count) in [
        (MouseAction::Move, 5.0, 0),
        (MouseAction::Down, 5.0, 1),
        (MouseAction::Move, 30.0, 1),
        (MouseAction::Move, 70.0, 1),
        (MouseAction::Up, 70.0, 1),
    ] {
        mouse(p, action, (x, y), count);
    }
    idle(p);
    ev(p, "sel()")
}

/// Правка и выделение мышью: инертный текст не правится, протяжка его не берёт.
#[test]
fn inert_text() {
    let mut p = load(TEXT);
    let typed = ["e", "o"].map(|host| {
        let active = ev(&mut p, &format!("caret('{host}')"));
        press(&mut p, "X", "KeyX", 88, "X");
        let html = ev(&mut p, &format!("document.activeElement.blur(); $('{host}').innerHTML"));
        format!("{active} {html}")
    });
    assert_eq!(typed, ["e eXd<span id=\"ei\" inert=\"\">in</span>", "b own"]);
    assert_eq!(ev(&mut p, "['e', 'ei', 'o'].map(i => $(i).matches(':read-write')).join()"), "true,true,true");
    ev(&mut p, "getSelection().removeAllRanges()");
    assert_eq!(double_click(&mut p, 30.0), "selectstart@pi selectstart@pi | Range \"word\"");
    assert_eq!(double_click(&mut p, 50.0), "selectstart@e selectstart@e | Range \"eXd\"");
    assert_eq!(drag(&mut p, 10.0), "selectstart@s | Range \" ta\"");
    assert_eq!(drag(&mut p, 30.0), "selectstart@pi | Range \"ord ta\"");
    assert_eq!(drag(&mut p, 50.0), "selectstart@e | Range \"\"");
}

/// Выделение в модальном диалоге разрешает `user-select: text` таблицы агента; без него подъём
/// (Blink `Node::CanStartSelection`) упирается в инертного предка.
#[test]
fn inert_ancestor_of_modal() {
    let mut p = load(TEXT);
    ev(&mut p, "md.showModal(); getSelection().removeAllRanges()");
    assert_eq!(drag(&mut p, 210.0), "selectstart@md | Range \"odal t\"");
    ev(&mut p, "md.style.userSelect = 'auto'");
    assert_eq!(drag(&mut p, 210.0), " | None \"\"");
}

/// Точка в инертном тексте приводится к ближайшей допустимой (Blink `CanonicalPosition`:
/// `IsSelectable` у кандидата): двойной щелчок берёт соседа или ничего, печать идёт в начало корня.
#[test]
#[ignore = "долг dom: нет CanonicalPosition в печати и единицах слова (то же у user-select: none); на pc/main 5d9b6425b так же; ожидание снято на Chrome 157 (cft-win64)"]
fn inert_canonical_position() {
    let mut p = load(TEXT);
    let got = [10.0, 70.0, 90.0].map(|y| double_click(&mut p, y));
    let nothing = "selectstart@b | Caret \"\"";
    assert_eq!(got, ["selectstart@s selectstart@s | Range \" \"", nothing, nothing]);
    assert_eq!([70.0, 90.0].map(|y| drag(&mut p, y)), [nothing; 2]);
    ev(&mut p, "$('e').focus(); getSelection().collapse($('ei').firstChild, 1)");
    press(&mut p, "X", "KeyX", 88, "X");
    assert_eq!(ev(&mut p, "$('e').innerHTML"), "Xed<span id=\"ei\" inert=\"\">in</span>");
}
