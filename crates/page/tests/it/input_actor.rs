#![forbid(unsafe_code)]
//! Исполнение расписаний `untra_input::Actor` страницей (ADR 016): клик, наведение, набор,
//! заполнение и прокрутка колесом по ссылкам снимка; замкнутый контур (цель сдвинулась —
//! перепланирование, перекрыта — ошибка без нажатия); `WheelEvent`. Профиль windows-x64 (окно
//! 929×861), виртуальные часы, режим `Fast`.

use std::sync::Arc;
use std::time::Duration;
use untra_input::{Button, ClickKind, Mode};
use untra_page::{LoadOptions, Page, RefNode, RunLimits, RunOutcome, WheelInput};

const LOG: &str = "<script>var log = []; function rec(e) { log.push(e.type + '@' + (e.target.id || e.target.nodeName) + (e.isTrusted ? '' : '!')); }\
    for (const t of ['pointerover','pointerdown','pointerup','mouseover','mousedown','mouseup','click','focus',\
    'keydown','keypress','keyup','input','wheel']) addEventListener(t, rec, true);</script>";

fn profile() -> untra_profile::Profile {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut p = untra_profile::load(text).expect("пример профиля");
    p.screen.refresh_rate = Some(60.0);
    p
}

fn load(html: &str) -> Page {
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile())), ..LoadOptions::DEFAULT };
    let doc = format!("<!DOCTYPE html><style>body {{ margin: 8px }}</style>{LOG}{html}");
    let mut p = Page::load_with(doc.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Сочетание через `+` — нажатия с модификаторами: выделить всё и заменить; неизвестное имя — ошибка без ввода.
#[test]
fn press_key_takes_chords() {
    let mut p = load("<input id=i value=abc>");
    let mut a = p.actor(3).unwrap();
    a.mode = Mode::Fast;
    let i = ref_of(&mut p, "i");
    p.click(&mut a, i, Button::Left, ClickKind::Single).unwrap();
    p.press_key(&mut a, "Control+a").unwrap();
    assert_eq!(ev(&mut p, "[i.selectionStart, i.selectionEnd].join()"), "0,3");
    p.press_key(&mut a, "+").unwrap();
    p.press_key(&mut a, "Shift+b").unwrap();
    assert_eq!(ev(&mut p, "i.value"), "+B");
    take_log(&mut p);
    for k in ["Foo", "Ctrl+a", "Control+Foo", "Control+", "\u{436}", "Control+\u{436}"] {
        assert_eq!(p.press_key(&mut a, k).unwrap_err(), format!("unknown key {k:?}"));
    }
    assert_eq!(take_log(&mut p), "");
}

/// Прокрутка у края прекращается, а не крутит колесо впустую; `dx` — по горизонтали.
#[test]
fn scroll_stops_at_the_edge() {
    let mut p = load("<div style='width: 2000px; height: 3000px'></div><script>var wheels = 0; addEventListener('wheel', () => wheels++)</script>");
    let mut a = p.actor(4).unwrap();
    a.mode = Mode::Fast;
    let r = p.scroll(&mut a, 0.0, 300.0).unwrap();
    assert_eq!((r.moved, r.end, ev(&mut p, "scrollY")), (true, false, "300".into()));
    ev(&mut p, "wheels = 0");
    let r = p.scroll(&mut a, 0.0, 1e6).unwrap();
    assert!(r.moved && r.end, "{r:?}");
    assert_eq!(ev(&mut p, "(e => Math.abs(e.scrollHeight - e.clientHeight - scrollY) < 1)(document.documentElement)"), "true");
    let n: u32 = ev(&mut p, "wheels").parse().unwrap();
    assert!((20..60).contains(&n), "{n}");
    ev(&mut p, "wheels = 0");
    let r = p.scroll(&mut a, 0.0, 1e6).unwrap();
    assert_eq!((r.moved, r.end, ev(&mut p, "wheels")), (false, true, "10".into()));
    let r = p.scroll(&mut a, 200.0, 0.0).unwrap();
    assert_eq!((r.moved, ev(&mut p, "scrollX")), (true, "200".into()));
}

/// Страница, обрабатывающая колесо сама, получает его всё: сдвига нет, но DOM меняется.
#[test]
fn scroll_feeds_a_page_that_handles_the_wheel() {
    let mut p = load("<p id=n>0</p><script>addEventListener('wheel', e => { e.preventDefault(); n.textContent = +n.textContent + 1 }, {passive: false})</script>");
    let mut a = p.actor(4).unwrap();
    a.mode = Mode::Fast;
    let r = p.scroll(&mut a, 0.0, 3000.0).unwrap();
    assert!(!r.moved && !r.end, "{r:?}");
    assert_eq!(ev(&mut p, "n.textContent"), "30");
}

/// Состояние по селектору — видимость и наличие; счётчик DOM растёт от изменений, не от чтения и записи прежнего.
#[test]
fn selector_state_and_dom_version() {
    let mut p = load("<div id=a class=x>text</div><div id=b style='display:none'>text</div>");
    let state = |p: &mut Page, s: &str| p.selector_visible(s).unwrap();
    assert_eq!((state(&mut p, "#a"), state(&mut p, "#b"), state(&mut p, "#c")), (Some(true), Some(false), None));
    assert_eq!(p.selector_visible("a[").unwrap_err(), "'a[' is not a valid selector.");
    let was = p.dom_version();
    ev(&mut p, "a.offsetWidth + a.textContent; a.className = 'x'");
    state(&mut p, "#a");
    assert_eq!(p.dom_version(), was);
    let mut last = was;
    for change in ["a.className = 'y'", "a.firstChild.data = 'new'", "a.append('more')", "a.remove()"] {
        ev(&mut p, change);
        assert!(p.dom_version() > last, "{change}");
        last = p.dom_version();
    }
}

/// Журнал без повторов подряд (движения дают много одинаковых записей).
fn take_log(p: &mut Page) -> String {
    let s = ev(p, "(() => { const s = log.join(' '); log = []; return s; })()");
    let mut out: Vec<&str> = Vec::new();
    for w in s.split_whitespace() {
        if out.last() != Some(&w) {
            out.push(w);
        }
    }
    out.join(" ")
}

fn ref_of(p: &mut Page, id: &str) -> u32 {
    fn walk(nodes: &[RefNode], id: &str) -> Option<u32> {
        nodes.iter().find_map(|n| match n {
            RefNode::Element { ref_id, attrs, children, .. } => {
                if attrs.iter().any(|(k, v)| k == "id" && v == id) { Some(*ref_id) } else { walk(children, id) }
            }
            _ => None,
        })
    }
    walk(&p.snapshot_refs().nodes, id).expect("ссылка")
}

fn actor(p: &mut Page) -> untra_input::Actor {
    let mut a = p.actor(7).expect("сессия");
    a.mode = Mode::Fast;
    a
}

const BUTTON: &str = "<button id=b style='position:absolute; left:200px; top:150px; width:120px; height:40px'>B</button>";

/// Клик: указатель входит в окно, подводится к кнопке и нажимает внутри неё; вся цепочка
/// доверенная, фокус — кнопке.
#[test]
fn click_button() {
    let mut p = load(BUTTON);
    let mut a = actor(&mut p);
    assert!(a.pointer().y < 0.0, "указатель начинается вне окна");
    let b = ref_of(&mut p, "b");
    let out = p.click(&mut a, b, Button::Left, ClickKind::Single).expect("клик");
    assert!(!out.navigated);
    let log = take_log(&mut p);
    assert!(log.ends_with("pointerdown@b mousedown@b focus@b pointerup@b mouseup@b click@b"), "{log}");
    assert!(!log.contains('!'), "{log}");
    let pt = a.pointer();
    assert!((200.0..320.0).contains(&pt.x) && (150.0..190.0).contains(&pt.y), "{pt:?}");
    assert_eq!(ev(&mut p, "document.activeElement.id"), "b");
}

/// Перекрытая цель: указатель подведён, нажатия не получает никто; ошибка называет верхний элемент.
#[test]
fn click_occluded() {
    let mut p = load(&format!(
        "{BUTTON}<div id=cover class='x y' style='position:absolute; left:0; top:0; width:600px; height:400px'></div>"
    ));
    let mut a = actor(&mut p);
    let b = ref_of(&mut p, "b");
    let e = p.click(&mut a, b, Button::Left, ClickKind::Single).unwrap_err();
    assert!(e.contains("is covered: div#cover.x.y"), "{e}");
    let log = take_log(&mut p);
    assert!(log.ends_with("pointerover@cover mouseover@cover"), "{log}");
    assert!(!log.contains("@b"), "{log}");
}

/// Цель сдвинулась во время подвода: расписание перестраивается, нажатие — по новой цели.
#[test]
fn click_moving_target() {
    let mut p = load(&format!(
        "{BUTTON}<script>addEventListener('mousemove', () => {{ b.style.left = '700px'; b.style.top = '400px'; }}, {{ once: true }});</script>"
    ));
    let mut a = actor(&mut p);
    let b = ref_of(&mut p, "b");
    p.click(&mut a, b, Button::Left, ClickKind::Single).expect("клик");
    let log = take_log(&mut p);
    assert!(log.ends_with("mousedown@b focus@b pointerup@b mouseup@b click@b"), "{log}");
    let pt = a.pointer();
    assert!((700.0..820.0).contains(&pt.x) && (400.0..440.0).contains(&pt.y), "{pt:?}");
}

/// Цель ниже окна: прокрутка колесом (`wheel` доверенное), затем клик.
#[test]
fn click_after_wheel_scroll() {
    let mut p = load("<div style='height:3000px'></div><button id=far>F</button>");
    let mut a = actor(&mut p);
    let far = ref_of(&mut p, "far");
    p.click(&mut a, far, Button::Left, ClickKind::Single).expect("клик");
    let log = take_log(&mut p);
    assert!(log.contains("wheel@"), "{log}");
    assert!(log.ends_with("click@far"), "{log}");
    assert_ne!(ev(&mut p, "scrollY"), "0");
}

/// Очень длинная страница и встроенная ссылка в абзаце (как якорь сноски на длинной статье и
/// «More» внизу таблицы): серия тиков колеса доводит цель до окна, клик попадает в ссылку.
#[test]
fn click_inline_link_far_below() {
    let mut p = load("<div style='height:40000px'></div><table><tr><td>x</td></tr></table><p>text <sup><a id=far href='#t' style='display:inline-block; width:20px; height:14px'>[1]</a></sup> tail</p><div style='height:2000px' id=t></div>");
    let mut a = actor(&mut p);
    let far = ref_of(&mut p, "far");
    p.click(&mut a, far, Button::Left, ClickKind::Single).expect("клик");
    let log = take_log(&mut p);
    assert!(log.ends_with("click@far"), "{log}");
    assert_eq!(ev(&mut p, "location.hash"), "#t");
}

/// Цель внутри прокручиваемого блока ниже окна документа: колесо уходит сначала в документ
/// (указатель вне блока), затем в блок, когда он под указателем.
#[test]
fn click_inside_scroll_container_below_fold() {
    let mut p = load("<div style='height:2500px'></div><div id=box style='width:400px; height:200px; overflow:auto'><div style='height:1500px'></div><button id=in>I</button></div><div style='height:2000px'></div>");
    let mut a = actor(&mut p);
    let b = ref_of(&mut p, "in");
    p.click(&mut a, b, Button::Left, ClickKind::Single).expect("клик");
    let log = take_log(&mut p);
    assert!(log.ends_with("click@in"), "{log}");
}

/// Обрезка по одной оси (`overflow-x: clip` при `overflow-y: visible`): ось без края не даёт
/// NaN в центре области, цель ниже окна всё равно доводится колесом.
#[test]
fn click_below_fold_in_single_axis_clip() {
    let mut p = load("<div style='overflow-x:clip; width:400px'><div style='height:3000px'></div><button id=cl>C</button></div>");
    let mut a = actor(&mut p);
    let b = ref_of(&mut p, "cl");
    p.click(&mut a, b, Button::Left, ClickKind::Single).expect("клик");
    assert!(take_log(&mut p).ends_with("click@cl"));
}

/// Абсолютно позиционированная цель, чей содержащий блок — не обрезающий предок: `overflow:
/// hidden` у статичного родителя её не обрезает, лишняя прокрутка не нужна.
#[test]
fn click_absolute_escapes_overflow_clip() {
    let mut p = load("<div style='overflow:hidden; width:100px; height:20px'><button id=esc style='position:absolute; left:300px; top:200px; width:80px; height:30px'>E</button></div>");
    let mut a = actor(&mut p);
    let b = ref_of(&mut p, "esc");
    p.click(&mut a, b, Button::Left, ClickKind::Single).expect("клик");
    assert!(take_log(&mut p).ends_with("click@esc"));
    assert_eq!(ev(&mut p, "scrollY"), "0");
}

/// Наведение: подвод без нажатия.
#[test]
fn hover_button() {
    let mut p = load(BUTTON);
    let mut a = actor(&mut p);
    let b = ref_of(&mut p, "b");
    p.hover(&mut a, b).expect("наведение");
    let log = take_log(&mut p);
    assert!(log.contains("pointerover@b mouseover@b"), "{log}");
    assert!(!log.contains("mousedown"), "{log}");
}

/// Набор и заполнение поля: `keyCode` по раскладке US, текст поля.
#[test]
fn type_and_fill() {
    let mut p = load("<input id=t value=old><script>var codes = []; t.addEventListener('keydown', e => codes.push(e.keyCode));</script>");
    let mut a = actor(&mut p);
    let t = ref_of(&mut p, "t");
    p.click(&mut a, t, Button::Left, ClickKind::Single).expect("клик");
    p.press_key(&mut a, "End").expect("End");
    p.type_text(&mut a, "Hi").expect("набор");
    assert_eq!(ev(&mut p, "t.value"), "oldHi");
    assert_eq!(ev(&mut p, "codes.join()"), "35,16,72,73");
    p.fill(&mut a, t, "new").expect("заполнение");
    assert_eq!(ev(&mut p, "t.value"), "new");
}

/// Не текстовое поле: `fill` отвечает ошибкой до ввода — страница не видит ни одного события, форма не уходит.
#[test]
fn fill_refuses_other_controls_before_any_input() {
    let mut p = load(
        "<form onsubmit='log.push(\"submit\"); return false'><select id=s><option>a<option>b</select><input type=checkbox id=c><input type=file id=f>\
         <button id=b>Send</button><input type=submit id=i><input type=date id=d><input id=ro readonly value=x><input id=di disabled><div id=v>text</div></form>\
         <label id=l>Name <input id=t></label><textarea id=a></textarea><div id=e contenteditable style='height:20px'><b id=in>bold</b></div>",
    );
    let mut a = actor(&mut p);
    take_log(&mut p);
    for (id, why) in [
        ("s", "is a <select>, not a text field"),
        ("c", "is an <input type=checkbox>, not a text field"),
        ("f", "is an <input type=file>, not a text field"),
        ("b", "is a <button>, not a text field"),
        ("i", "is an <input type=submit>, not a text field"),
        ("d", "is an <input type=date>, not a text field"),
        ("ro", "is read-only"),
        ("di", "is disabled"),
        ("v", "is a <div>, not a text field"),
    ] {
        let r = ref_of(&mut p, id);
        assert_eq!(p.fill(&mut a, r, "2026-01-02").unwrap_err(), format!("node {r} {why}"), "{id}");
        idle(&mut p);
        assert_eq!(take_log(&mut p), "", "{id}");
    }
    assert_eq!(ev(&mut p, "[c.checked, ro.value, di.value, d.value].join()"), "false,x,,");
    for (id, value) in [("l", "t.value"), ("a", "a.value"), ("e", "e.textContent")] {
        let r = ref_of(&mut p, id);
        p.fill(&mut a, r, "hello").unwrap_or_else(|e| panic!("{id}: {e}"));
        assert_eq!(ev(&mut p, value), "hello", "{id}");
    }
}

/// Колесо: `WheelEvent` с полями Blink; у слушателей документа (пассивных по умолчанию)
/// событие неотменяемое; окно прокручено, `scroll` — в кадре.
#[test]
fn wheel_event_fields() {
    let mut p = load(
        "<div style='height:3000px'></div><script>var w = []; document.addEventListener('wheel', e => \
         w.push([e.deltaY, e.deltaMode, e.wheelDeltaY, e.wheelDelta, e.cancelable, e.bubbles, e.composed, e.button, e.clientX].join()));\
         var sc = 0; addEventListener('scroll', () => sc++);</script>",
    );
    let moved = p.dispatch_wheel(&WheelInput {
        x: 100.0,
        y: 120.0,
        delta_x: 0.0,
        delta_y: 100.0,
        ticks_x: 0.0,
        ticks_y: -1.0,
        modifiers: 0,
        buttons: 0,
    });
    assert!(moved);
    idle(&mut p);
    assert_eq!(ev(&mut p, "w.join(';')"), "100,0,-120,-120,false,true,true,0,100");
    assert_eq!(ev(&mut p, "scrollY + ',' + sc"), "100,1");
    // Непассивный слушатель на пути — событие отменяемое, отмена — без прокрутки.
    ev(&mut p, "addEventListener('wheel', e => e.preventDefault(), { passive: false })");
    let moved = p.dispatch_wheel(&WheelInput {
        x: 100.0,
        y: 120.0,
        delta_x: 0.0,
        delta_y: 100.0,
        ticks_x: 0.0,
        ticks_y: -1.0,
        modifiers: 0,
        buttons: 0,
    });
    assert!(!moved);
    assert_eq!(ev(&mut p, "w[1].split(',')[4]"), "true");
}

fn wheel_at(p: &mut Page, x: f64, y: f64, delta: (f64, f64), modifiers: u16) -> bool {
    let tick = |d: f64| if d == 0.0 { 0.0 } else { -d.signum() };
    let input = WheelInput { x, y, delta_x: delta.0, delta_y: delta.1, ticks_x: tick(delta.0), ticks_y: tick(delta.1), modifiers, buttons: 0 };
    let moved = p.dispatch_wheel(&input);
    idle(p);
    moved
}

/// Пассивные слушатели получают событие после прокрутки (смещение цели уже с ней), при не
/// пассивном — до неё. Chrome 157 linux по CDP (`mouseWheel` 100,380, deltaY 100): `offsetY`
/// 140 и `cancelable` false; со слушателем окна `{passive:false}` — 40, true, scrollTop 0.
#[test]
fn wheel_passive_after_scroll() {
    const SC: &str = "<div id=sc style='position:absolute;left:20px;top:340px;width:200px;height:100px;overflow:auto'>\
        <div id=in style='height:1000px'></div></div><script>var w = []; addEventListener('wheel', e => \
        w.push([e.target.id, e.offsetX, e.offsetY, e.cancelable, sc.scrollTop].join()));</script>";
    let mut p = load(SC);
    assert!(wheel_at(&mut p, 100.0, 380.0, (0.0, 100.0), 0));
    assert_eq!(ev(&mut p, "w.join(';') + '|' + sc.scrollTop"), "in,80,140,false,100|100");
    drop(p);
    let mut p = load(SC);
    ev(&mut p, "addEventListener('wheel', e => {}, { passive: false })");
    assert!(wheel_at(&mut p, 100.0, 380.0, (0.0, 100.0), 0));
    assert_eq!(ev(&mut p, "w.join(';') + '|' + sc.scrollTop"), "in,80,40,true,0|100");
}

/// Shift без горизонтального сдвига прокручивает по горизонтали, поля события
/// прежние. Chrome 157 linux по CDP: Shift + deltaY 100 — scrollX 100; Shift + (30, 100) — без
/// перестановки.
#[test]
fn wheel_shift_scrolls_horizontally() {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut prof = untra_profile::load(text).expect("пример профиля");
    prof.screen.refresh_rate = Some(60.0);
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(prof)), ..LoadOptions::DEFAULT };
    let doc = format!("<!DOCTYPE html><style>body {{ margin: 0 }}</style>{LOG}<div style='height:3000px;width:5000px'></div>\
        <script>var w = []; addEventListener('wheel', e => w.push([e.deltaX, e.deltaY, e.shiftKey].join()));</script>");
    let mut p = Page::load_with(doc.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    let shift = untra_dom::MOD_SHIFT;
    assert!(wheel_at(&mut p, 100.0, 200.0, (0.0, 100.0), shift));
    assert_eq!(ev(&mut p, "w.join(';') + '|' + scrollX + ',' + scrollY"), "0,100,true|100,0");
    assert!(wheel_at(&mut p, 100.0, 200.0, (30.0, 100.0), shift));
    assert_eq!(ev(&mut p, "scrollX + ',' + scrollY"), "130,100");
}

/// Цепочка прокрутки колеса — по боксам раскладки (Blink `ScrollManager::RecomputeScrollChain`,
/// `LayoutBox::ContainingBlock`), не по DOM-родителям: из открытой тени без своей прокрутки
/// крутится документ; absolute-потомок, чей содержащий блок вне `overflow:auto`-предка, и
/// `fixed`-потомок такого предка крутят окно, а не предка.
#[test]
fn wheel_scroll_chain_by_containing_block() {
    // Все три случая — в одной строке: падение показывает каждый.
    let mut got = Vec::new();
    let mut p = load(
        "<div id=host></div><script>host.attachShadow({ mode: 'open' }).innerHTML = \
         \"<div id=inner style='height:3000px'></div>\";</script>",
    );
    let hit = ev(&mut p, "document.elementFromPoint(100, 100).id");
    let moved = wheel_at(&mut p, 100.0, 100.0, (0.0, 100.0), 0);
    got.push(format!("{hit} {moved} {}", ev(&mut p, "scrollY")));
    drop(p);
    for (id, pos) in [("abs", "absolute"), ("fx", "fixed")] {
        let mut p = load(&format!(
            "<div id=sc style='height:100px;overflow:auto'><div style='height:1000px'></div>\
             <div id={id} style='position:{pos};left:20px;top:300px;width:100px;height:100px'></div></div>\
             <div style='height:3000px'></div>"
        ));
        let hit = ev(&mut p, "document.elementFromPoint(50, 350).id");
        let moved = wheel_at(&mut p, 50.0, 350.0, (0.0, 100.0), 0);
        got.push(format!("{hit} {moved} {}", ev(&mut p, "sc.scrollTop + ',' + scrollY")));
    }
    assert_eq!(got.join("; "), "host true 100; abs true 0,100; fx true 0,100");
}

/// Колесо над классической полосой прокрутки корня (вне `clientWidth`, в окне): цель — корневой
/// элемент, событие приходит, документ прокручен. Chrome 157 linux по CDP (окно 800×600,
/// `clientWidth` 785): `mouseWheel` в x=795 — `wheel` у HTML, `clientX` 795, scrollY 0 → 300.
#[test]
fn wheel_over_root_scrollbar() {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let mut prof = untra_profile::load(text).expect("пример профиля");
    prof.screen.refresh_rate = Some(60.0);
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(prof)), ..LoadOptions::DEFAULT };
    let doc = "<!DOCTYPE html><style>body { margin: 0 }</style><div id=d style='height:3000px'></div>\
        <script>var w = []; document.addEventListener('wheel', e => w.push([e.target.nodeName, e.clientX].join()));</script>";
    let mut p = Page::load_with(doc.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    let cw: f64 = ev(&mut p, "document.documentElement.clientWidth").parse().expect("clientWidth");
    let iw: f64 = ev(&mut p, "innerWidth").parse().expect("innerWidth");
    assert!(cw + 5.0 < iw, "полоса занимает место: {cw} < {iw}");
    assert!(wheel_at(&mut p, cw + 5.0, 200.0, (0.0, 100.0), 0));
    assert!(wheel_at(&mut p, 100.0, 200.0, (0.0, 100.0), 0));
    assert_eq!(ev(&mut p, "w.join(';') + '|' + scrollY"), format!("HTML,{};DIV,100|200", cw + 5.0));
}

/// Конструктор `WheelEvent` (Blink crbug.com/1173525): нулевые поля восполняются друг из друга.
#[test]
fn wheel_event_constructor() {
    let mut p = load("");
    let got = ev(
        &mut p,
        "[new WheelEvent('wheel', { wheelDeltaY: 120 }), new WheelEvent('wheel', { deltaY: -3.7, deltaMode: 1 })]\
         .map(e => [e.deltaY, e.wheelDeltaY, e.wheelDelta, e.deltaMode, e instanceof MouseEvent, WheelEvent.DOM_DELTA_PAGE].join()).join(';')",
    );
    assert_eq!(got, "-120,120,120,0,true,2;-3.7,-3,-3,1,true,2");
}

/// Видимая часть элемента под точкой (сдвиг точки нажатия в пределах того же элемента, ADR 016
/// п. 7): кнопка целиком, у края окна — обрезанная окном; вне окна — нет.
#[test]
fn hit_rect_of_point() {
    let mut p = load(&format!("{BUTTON}<div id=edge style='position:absolute; left:879px; top:804px; width:200px; height:200px'></div>"));
    let r = p.hit_rect(250.0, 170.0).expect("кнопка");
    assert_eq!((r.x, r.y, r.w, r.h), (200.0, 150.0, 120.0, 40.0));
    // Край — клиентская область без полос прокрутки (`edge` выходит за окно, полосы есть).
    let cw: f64 = ev(&mut p, "document.documentElement.clientWidth").parse().expect("clientWidth");
    let ch: f64 = ev(&mut p, "document.documentElement.clientHeight").parse().expect("clientHeight");
    let r = p.hit_rect(889.0, 814.0).expect("край");
    assert_eq!((r.x, r.y, r.w, r.h), (879.0, 804.0, cw - 879.0, ch - 804.0));
    assert!(cw < 929.0 && ch < 861.0, "{cw}×{ch}");
    assert!(p.hit_rect(-5.0, 10.0).is_none());
}

/// Направление выделения поля (Blink `ShouldConsiderSelectionAsDirectional`): `none` не бывает —
/// `forward` (и после щелчка и клавиш); `select` — один, от `setSelectionRange`
/// (`setSelectionRangeForBinding`), пустое выделение щелчком и клавишей его не шлёт.
#[test]
fn field_selection_direction_is_forward() {
    const SRC: &str = "<input id=t value=abc><script>var sel = 0; t.addEventListener('select', () => sel++);</script>";
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let linux = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(linux)), ..LoadOptions::DEFAULT };
    let doc = format!("<!DOCTYPE html>{SRC}");
    let mut p = Page::load_with(doc.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    assert_eq!(ev(&mut p, "[t.selectionDirection, (t.setSelectionRange(1, 2), t.selectionDirection)].join()"), "forward,forward");
    let mut a = actor(&mut p);
    let t = ref_of(&mut p, "t");
    p.click(&mut a, t, Button::Left, ClickKind::Single).expect("клик");
    p.press_key(&mut a, "Home").expect("Home");
    idle(&mut p);
    assert_eq!(ev(&mut p, "[t.selectionStart, t.selectionEnd, t.selectionDirection, sel].join()"), "0,0,forward,1");
}

/// Журнал событий границ и движения (`enter`/`leave` без слушателей у узлов не шлются).
const BOUNDS: &str = "<script>var b = []; for (const t of ['pointerover','pointerout','mouseover','mouseout',\
    'pointermove','mousemove']) addEventListener(t, e => b.push(t + '@' + (e.target.id || e.target.nodeName) \
    + (e.isTrusted ? '' : '!')), true);</script>";

fn take_bounds(p: &mut Page) -> String {
    ev(p, "(() => { const s = b.join(' '); b = []; return s; })()")
}

fn mouse_to(p: &mut Page, x: f64, y: f64) {
    use untra_page::{MouseAction, MouseButton, MouseInput};
    p.dispatch_mouse(&MouseInput { action: MouseAction::Move, x, y, button: MouseButton::None, buttons: 0, click_count: 0, modifiers: 0, force: None });
    idle(p);
}

/// Поддельное движение мыши в начале кадра после прокрутки и раскладки (Blink `MouseEventManager::
/// RecomputeMouseHoverStateIfNeeded`): под неподвижным указателем A сменился на B — события границ
/// B и A без `pointermove`/`mousemove`; `:hover` — у B. Колесо, переход по `#якорю`, смена
/// раскладки; без известной точки указателя — ничего.
#[test]
fn fake_mouse_move_boundary() {
    const AB: &str = "<style>body { margin: 0 }</style><div id=A style='height:300px'></div>\
        <div id=B style='height:3000px'></div>";
    const SWAP: &str = "pointerout@A pointerover@B mouseout@A mouseover@B";
    let mut got = Vec::new();
    for (name, act) in [("wheel", ""), ("anchor", "location.hash = '#B'"), ("layout", "A.style.height = '100px'")] {
        let mut p = load(&format!("{BOUNDS}{AB}"));
        mouse_to(&mut p, 100.0, 250.0);
        assert_eq!(take_bounds(&mut p), "pointerover@A mouseover@A pointermove@A mousemove@A", "{name}");
        if act.is_empty() {
            assert!(wheel_at(&mut p, 100.0, 250.0, (0.0, 100.0), 0));
        } else {
            ev(&mut p, act);
            idle(&mut p);
        }
        got.push(format!("{name}: {} | {}", take_bounds(&mut p), ev(&mut p, "B.matches(':hover') + ',' + A.matches(':hover')")));
    }
    assert_eq!(got, ["wheel", "anchor", "layout"].map(|n| format!("{n}: {SWAP} | true,false")));
    // Указатель не задан: колесо точку мыши не ставит (Blink `SetLastKnownMousePosition` — только у
    // событий мыши), поддельного движения нет.
    let mut p = load(&format!("{BOUNDS}{AB}"));
    assert!(wheel_at(&mut p, 100.0, 250.0, (0.0, 100.0), 0));
    ev(&mut p, "A.style.height = '100px'");
    idle(&mut p);
    assert_eq!(take_bounds(&mut p), "");
}

/// Клик по ссылке `#cite` прокручивает документ под указателем: кроме цепочки щелчка — только
/// события границ (ни `pointermove`, ни `mousemove`).
#[test]
fn fake_mouse_move_after_fragment_click() {
    use untra_page::{MouseAction, MouseButton, MouseInput};
    let mut p = load(&format!(
        "{BOUNDS}<style>body {{ margin: 0 }}</style><a id=L href=#cite style='display:block;height:50px'>c</a>\
         <div id=A style='height:300px'></div><div id=cite style='height:3000px'></div>"
    ));
    mouse_to(&mut p, 100.0, 30.0);
    take_bounds(&mut p);
    let press = |action, buttons| MouseInput { action, x: 100.0, y: 30.0, button: MouseButton::Left, buttons, click_count: 1, modifiers: 0, force: None };
    p.dispatch_mouse(&press(MouseAction::Down, 1));
    p.dispatch_mouse(&press(MouseAction::Up, 0));
    idle(&mut p);
    assert_eq!(ev(&mut p, "scrollY + location.hash"), "350#cite");
    assert_eq!(take_bounds(&mut p), "pointerout@L pointerover@cite mouseout@L mouseover@cite");
}

/// Цель колеса снята блокирующим слушателем: прокрутку начинает составитель после неотменённого
/// `wheel` и цель ищет заново в той же точке (cc `InputHandler::ScrollBegin` →
/// `HitTestScrollNode` → `FindNodeToLatch`, cc/input/input_handler.cc:242,263); контейнера под
/// точкой больше нет — крутится окно.
#[test]
fn wheel_removed_target_scrolls_window() {
    let mut p = load(
        "<div id=sc style='height:100px;overflow:auto'><div id=in style='height:1000px'></div></div>\
         <div style='height:3000px'></div><script>addEventListener('wheel', e => e.target.remove(), { passive: false })</script>",
    );
    assert!(wheel_at(&mut p, 50.0, 50.0, (0.0, 100.0), 0));
    assert_eq!(ev(&mut p, "sc.scrollTop + ',' + scrollY"), "0,100");
}

/// `overscroll-behavior` не `auto` обрывает цепочку прокрутки колеса по своей оси (cc
/// `InputHandler::FindNodeToLatch`/`CanPropagate`): докрученный до конца контейнер с
/// `overscroll-behavior-y: contain` окно по вертикали не отдаёт, по горизонтали — отдаёт.
#[test]
fn wheel_overscroll_behavior_stops_chain() {
    let mut p = load(
        "<div id=sc style='height:100px;overflow:auto;overscroll-behavior-y:contain'><div style='height:1000px'></div></div>\
         <div style='height:3000px;width:5000px'></div>",
    );
    ev(&mut p, "sc.scrollTop = 1000");
    idle(&mut p);
    let v = wheel_at(&mut p, 50.0, 50.0, (0.0, 100.0), 0);
    let h = wheel_at(&mut p, 50.0, 50.0, (100.0, 0.0), 0);
    assert_eq!(format!("{v} {h} {}", ev(&mut p, "sc.scrollTop + ',' + scrollX + ',' + scrollY")), "false true 900,100,0");
}

/// Накладные полосы (`scrollbar_thickness` 0): у правого края окна цель — элемент под точкой, не
/// корневой. Chrome 157 `--hide-scrollbars` (`clientWidth` 800): x=795 — `wheel` у DIV.
#[test]
fn wheel_near_edge_with_overlay_scrollbars() {
    let mut prof = profile();
    prof.screen.scrollbar_thickness = 0;
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(prof)), ..LoadOptions::DEFAULT };
    let doc = "<!DOCTYPE html><style>body { margin: 0 }</style><div id=d style='height:3000px'></div>\
        <script>var w = []; document.addEventListener('wheel', e => w.push(e.target.nodeName));</script>";
    let mut p = Page::load_with(doc.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    let cw: f64 = ev(&mut p, "document.documentElement.clientWidth").parse().expect("clientWidth");
    assert_eq!(ev(&mut p, "innerWidth"), cw.to_string(), "полоса не занимает места");
    assert!(wheel_at(&mut p, cw - 5.0, 200.0, (0.0, 100.0), 0));
    assert_eq!(ev(&mut p, "w.join() + '|' + scrollY"), "DIV|100");
}

/// Блокирующий слушатель `wheel` даёт отменяемость только у узла с объектом раскладки (Blink:
/// область блокирующих слушателей — по `LayoutObject`, pre_paint_tree_walk.cc): у корня тени,
/// `slot` и `display: contents` — событие пассивное, прокрутка до него.
#[test]
fn wheel_blocking_listener_needs_box() {
    let mut got = Vec::new();
    for (name, setup) in [
        ("shadow", "r"),
        ("slot", "r.querySelector('slot')"),
        ("contents", "c"),
        ("host", "h"),
    ] {
        let mut p = load(&format!(
            "<style>body {{ margin: 0 }}</style><div id=h><div id=c style='display:contents'><div id=in style='height:3000px'>x</div></div></div>\
             <script>var r = h.attachShadow({{ mode: 'open' }}); r.innerHTML = '<slot></slot>'; var w = [];\
             {setup}.addEventListener('wheel', e => w.push(e.cancelable + ',' + scrollY), {{ passive: false }});</script>"
        ));
        assert!(wheel_at(&mut p, 100.0, 100.0, (0.0, 100.0), 0));
        got.push(format!("{name}: {}", ev(&mut p, "w.join(';')")));
    }
    assert_eq!(got.join("; "), "shadow: false,100; slot: false,100; contents: false,100; host: true,0");
}

/// Страница на профиле из текста `text` (тело без полей).
fn load_on(text: &str, html: &str) -> Page {
    let mut prof = untra_profile::load(text).expect("пример профиля");
    prof.screen.refresh_rate = Some(60.0);
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(prof)), ..LoadOptions::DEFAULT };
    let doc = format!("<!DOCTYPE html><style>body {{ margin: 0 }}</style>{LOG}{html}");
    let mut p = Page::load_with(doc.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

const LINUX: &str = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");

/// Окно ввода — клиентская область без классической полосы прокрутки (Blink
/// `VisibleContentRect(kExcludeScrollbars)`): видимая часть цели у правого края кончается на
/// `clientWidth`, а не на `innerWidth`; окно `Actor` — тоже.
#[test]
fn input_window_excludes_scrollbar() {
    let mut p = load_on(LINUX, "<div style='height:3000px'></div><div id=e style='position:absolute; top:100px; right:-40px; width:80px; height:30px'></div>");
    let cw: f64 = ev(&mut p, "document.documentElement.clientWidth").parse().expect("clientWidth");
    let iw: f64 = ev(&mut p, "innerWidth").parse().expect("innerWidth");
    assert!(cw + 5.0 < iw, "полоса занимает место: {cw} < {iw}");
    let e = ref_of(&mut p, "e");
    let r = p.visible_rect(e).expect("узел").expect("видна");
    assert_eq!(r.x + r.w, cw, "{r:?}");
    assert!(p.hit_rect(cw + 5.0, 200.0).is_none_or(|r| r.x + r.w <= cw));
}

/// Невидимая цель (Playwright `isElementVisible`): `visibility: hidden`, пустой бокс, обрезка
/// не прокручиваемым контейнером — сразу ошибка «цель невидима», ни одного события.
#[test]
fn click_invisible_target_fails_without_events() {
    let mut p = load(
        "<button id=v style='visibility:hidden'>V</button>\
         <button id=z style='width:0; height:0; padding:0; border:0'></button>\
         <div id=clip style='overflow:hidden; height:40px'><div style='height:400px'></div><button id=h>H</button></div>\
         <div style='height:3000px'></div>",
    );
    let mut a = actor(&mut p);
    let mut got = Vec::new();
    for id in ["v", "z", "h"] {
        let r = ref_of(&mut p, id);
        let e = p.click(&mut a, r, Button::Left, ClickKind::Single).unwrap_err();
        got.push(format!("{id}: {}", e.contains("target is not visible")));
    }
    assert_eq!(got.join("; "), "v: true; z: true; h: true");
    assert_eq!(take_log(&mut p), "");
    assert_eq!(ev(&mut p, "scrollY + ',' + clip.scrollTop"), "0,0");
}

/// Цель под закреплённой шапкой (`position: fixed`): серия колеса уводит её в свободную часть
/// окна, клик доходит до цели; не убираемое колесом перекрытие — прежняя ошибка «перекрыт».
#[test]
fn click_under_fixed_header() {
    let mut p = load(
        "<div id=hdr style='position:fixed; top:0; left:0; right:0; height:400px; background:#eee; z-index:1'></div>\
         <div style='height:2000px'></div><button id=t style='height:40px'>T</button><div style='height:4000px'></div>\
         <script>scrollTo(0, 3000);</script>",
    );
    idle(&mut p);
    let mut a = actor(&mut p);
    let t = ref_of(&mut p, "t");
    p.click(&mut a, t, Button::Left, ClickKind::Single).expect("клик");
    let log = take_log(&mut p);
    assert!(log.ends_with("click@t"), "{log}");
    assert!(!log.contains("down@hdr") && !log.contains("click@hdr"), "{log}");
}

/// Горизонталь на Linux: Shift и колесо (Blink: колесо с Shift без сдвига по x — по
/// горизонтали), затем клик.
#[test]
fn click_far_right_shift_wheel() {
    let html = "<div style='width:6000px; height:10px'></div><button id=r style='margin-left:4000px'>R</button>";
    let mut p = load_on(LINUX, html);
    let mut a = actor(&mut p);
    let r = ref_of(&mut p, "r");
    p.click(&mut a, r, Button::Left, ClickKind::Single).expect("клик");
    let log = take_log(&mut p);
    assert!(log.contains("keydown@") && log.contains("wheel@"), "{log}");
    assert!(log.ends_with("click@r"), "{log}");
    assert_ne!(ev(&mut p, "scrollX"), "0");
}

/// Не перекрыта: верхний элемент — потомок цели в плоском дереве (содержимое тени хозяина) или
/// подпись, чей элемент управления — цель; подпись с кнопкой внутри — перекрытие.
#[test]
fn click_hit_through_shadow_and_label() {
    let mut p = load(
        "<div id=host style='position:absolute; left:100px; top:100px; width:100px; height:40px'></div>\
         <script>host.attachShadow({ mode: 'open' }).innerHTML = \"<div style='height:40px'>in</div>\";</script>\
         <input type=checkbox id=cb style='position:absolute; left:300px; top:100px; margin:0'>\
         <label for=cb style='position:absolute; left:290px; top:90px; width:40px; height:40px'></label>\
         <input type=checkbox id=cb2 style='position:absolute; left:500px; top:100px; margin:0'>\
         <label for=cb2 style='position:absolute; left:490px; top:90px; width:40px; height:40px'><button id=inner style='width:40px; height:40px'></button></label>",
    );
    idle(&mut p);
    let mut a = actor(&mut p);
    let host = ref_of(&mut p, "host");
    p.click(&mut a, host, Button::Left, ClickKind::Single).expect("хозяин тени");
    let cb = ref_of(&mut p, "cb");
    p.click(&mut a, cb, Button::Left, ClickKind::Single).expect("подпись");
    assert_eq!(ev(&mut p, "cb.checked"), "true");
    let cb2 = ref_of(&mut p, "cb2");
    let e = p.click(&mut a, cb2, Button::Left, ClickKind::Single).unwrap_err();
    assert!(e.contains("is covered: button#inner"), "{e}");
    assert!(!take_log(&mut p).contains("down@inner"));
}

/// Колесо над посторонним прокручиваемым блоком досталось бы ему, а не окну (cc
/// `InputHandler::FindNodeToLatch`): серия идёт из точки окна вне блока, блок не сдвигается.
#[test]
fn reveal_wheel_avoids_foreign_scroller() {
    let mut p = load(
        "<div id=box style='overflow:auto; height:400px'><div style='height:5000px'></div></div>\
         <div style='height:3000px'></div><button id=t>T</button><div style='height:1000px'></div>",
    );
    let mut a = actor(&mut p);
    let t = ref_of(&mut p, "t");
    p.click(&mut a, t, Button::Left, ClickKind::Single).expect("клик");
    assert!(take_log(&mut p).ends_with("click@t"));
    assert_eq!(ev(&mut p, "box.scrollTop"), "0");
}

/// `position: fixed` внутри преобразованного блока: содержащий блок — он (Blink
/// `ComputeIsFixedContainer`), его `overflow: hidden` обрезает цель — «цель невидима», без событий.
#[test]
fn fixed_in_transformed_clip_is_invisible() {
    let mut p = load(
        "<div id=tr style='transform:translateX(0); overflow:hidden; width:100px; height:20px'>\
         <button id=f style='position:fixed; left:300px; top:200px'>F</button></div>",
    );
    let mut a = actor(&mut p);
    let f = ref_of(&mut p, "f");
    let e = p.click(&mut a, f, Button::Left, ClickKind::Single).unwrap_err();
    assert!(e.contains("target is not visible (clipped by div#tr)"), "{e}");
    assert_eq!(take_log(&mut p), "");
}

/// Корень с `overflow: hidden` задаёт окно сам (Blink `Document::ViewportDefiningElement`):
/// `overflow: auto` у `body` к окну не уходит, `body` — обычный контейнер прокрутки; колесо
/// крутит его, окно остаётся на месте.
#[test]
fn click_in_body_scroller_when_root_hidden() {
    let mut p = load(
        "<style>html { overflow: hidden; height: 100% } body { overflow: auto; height: 100%; margin: 0 }</style>\
         <div style='height:3000px'></div><button id=t>T</button><div style='height:500px'></div>",
    );
    let mut a = actor(&mut p);
    let t = ref_of(&mut p, "t");
    p.click(&mut a, t, Button::Left, ClickKind::Single).expect("клик");
    let log = take_log(&mut p);
    assert!(log.ends_with("click@t"), "{log}");
    assert_eq!(ev(&mut p, "scrollY"), "0");
    assert_ne!(ev(&mut p, "document.body.scrollTop"), "0");
}

/// Окно задаёт только первый `body` корня (`FirstBodyElement`; Blink document_test.cc
/// `DocumentDefiningElementWithMultipleBodies`: у второго `body` своя область прокрутки).
#[test]
fn click_in_second_body_scroller() {
    let mut p = load(
        "<div style='height:100px'></div>\
         <script>const b2 = document.createElement('body'); b2.id = 'b2';\
         b2.style.cssText = 'overflow:auto; height:200px; margin:0';\
         b2.innerHTML = \"<div style='height:1000px'></div><button id=t>T</button>\";\
         document.documentElement.appendChild(b2);</script>",
    );
    let mut a = actor(&mut p);
    let t = ref_of(&mut p, "t");
    p.click(&mut a, t, Button::Left, ClickKind::Single).expect("клик");
    let log = take_log(&mut p);
    assert!(log.ends_with("click@t"), "{log}");
    assert_ne!(ev(&mut p, "b2.scrollTop"), "0");
}

/// `body` без бокса (`display: contents`) свой `overflow` окну не отдаёт (Blink
/// `StyleResolver::ShouldStopBodyPropagation`; WPT css-overflow/overflow-body-propagation-003):
/// окно прокручивается, хотя у `body` `overflow: hidden`.
#[test]
fn contents_body_does_not_lock_window() {
    let mut p = load(
        "<style>body { display: contents; overflow: hidden }</style>\
         <div style='height:3000px'></div><button id=t>T</button><div style='height:500px'></div>",
    );
    let mut a = actor(&mut p);
    let t = ref_of(&mut p, "t");
    p.click(&mut a, t, Button::Left, ClickKind::Single).expect("клик");
    let log = take_log(&mut p);
    assert!(log.ends_with("click@t"), "{log}");
    assert_ne!(ev(&mut p, "scrollY"), "0");
}

/// Цель под залипшей шапкой (`position: sticky`): серия колеса уводит её из-под шапки, клик
/// доходит до цели.
#[test]
fn click_under_sticky_header() {
    let mut p = load(
        "<div id=hdr style='position:sticky; top:0; height:400px; background:#eee; z-index:1'></div>\
         <div style='height:2000px'></div><button id=t style='height:40px'>T</button><div style='height:4000px'></div>\
         <script>scrollTo(0, 2200);</script>",
    );
    idle(&mut p);
    let mut a = actor(&mut p);
    let t = ref_of(&mut p, "t");
    p.click(&mut a, t, Button::Left, ClickKind::Single).expect("клик");
    let log = take_log(&mut p);
    assert!(log.ends_with("click@t"), "{log}");
    assert!(!log.contains("down@hdr") && !log.contains("click@hdr"), "{log}");
}

/// Перекрытие, которое колесо не уберёт — сразу «перекрыт» без нажатия и без серий колеса (их
/// видит страница): перекрывший внутри того же закреплённого элемента, что и цель; цель
/// закреплена относительно окна (`position: fixed`), перекрывший — другой закреплённый.
#[test]
fn pinned_target_no_useless_wheel() {
    let mut p = load(
        "<div id=panel style='position:fixed; top:100px; left:100px; width:200px; height:100px'>\
         <button id=a style='width:100px; height:40px'>A</button>\
         <div id=ca style='position:absolute; left:0; top:0; width:200px; height:100px; z-index:1'></div></div>\
         <button id=b style='position:fixed; top:300px; left:100px; width:100px; height:40px'>B</button>\
         <div id=cb style='position:fixed; top:250px; left:0; right:0; height:200px; z-index:1'></div>\
         <div style='height:5000px'></div><script>scrollTo(0, 1000);</script>",
    );
    idle(&mut p);
    let mut a = actor(&mut p);
    for (id, over) in [("a", "div#ca"), ("b", "div#cb")] {
        let r = ref_of(&mut p, id);
        let e = p.click(&mut a, r, Button::Left, ClickKind::Single).unwrap_err();
        assert!(e.contains(&format!("is covered: {over}")), "{id}: {e}");
        let log = take_log(&mut p);
        assert!(!log.contains("wheel@") && !log.contains("down@"), "{id}: {log}");
    }
    assert_eq!(ev(&mut p, "scrollY"), "1000");
}

/// Цель видна только под классической полосой прокрутки (нижние 15 px окна при горизонтальном
/// переполнении): вне клиентской области её нет (Blink `VisibleContentRect(kExcludeScrollbars)`),
/// колесо доводит её в клиентскую область, клик доходит до цели.
#[test]
fn click_target_under_scrollbar() {
    let mut p = load_on(
        LINUX,
        "<div style='width:5000px; height:4000px'></div><button id=t style='position:absolute; left:100px; height:10px; padding:0'>T</button>\
         <script>t.style.top = (document.documentElement.clientHeight + 2) + 'px';</script>",
    );
    let ch: f64 = ev(&mut p, "document.documentElement.clientHeight").parse().expect("clientHeight");
    let ih: f64 = ev(&mut p, "innerHeight").parse().expect("innerHeight");
    assert!(ch + 12.0 <= ih, "нижняя полоса занимает место: {ch} < {ih}");
    let t = ref_of(&mut p, "t");
    assert_eq!(p.visible_rect(t).expect("узел"), None);
    let mut a = actor(&mut p);
    p.click(&mut a, t, Button::Left, ClickKind::Single).expect("клик");
    let log = take_log(&mut p);
    assert!(log.contains("wheel@") && log.ends_with("click@t"), "{log}");
    assert_ne!(ev(&mut p, "scrollY"), "0");
}

/// Кнопка 2×2 px, которая по `shift()` уходит на 2 px через 1 мс — до нажатия: решающая точка вне цели, новая — в радиусе
/// двойного щелчка. Указатель уже у кнопки.
fn shifting() -> (Page, untra_input::Actor, u32) {
    let mut p = load(
        "<button id=b style='position:absolute;left:100px;top:100px;width:2px;height:2px;padding:0;border:0'></button><script>\
         var det = []; for (const t of ['mousedown', 'click', 'dblclick']) addEventListener(t, e => det.push(t + e.detail));\
         function shift() { setTimeout(() => { b.style.left = b.offsetLeft + 2 + 'px'; }, 1); }</script>",
    );
    let mut a = p.actor(5).unwrap();
    a.mode = Mode::Fast;
    let b = ref_of(&mut p, "b");
    p.hover(&mut a, b).unwrap();
    (p, a, b)
}

/// Цель ушла до нажатия: расписание перестроено, несостоявшееся нажатие в счёт не идёт.
#[test]
fn a_press_that_did_not_happen_is_not_counted() {
    let (mut p, mut a, b) = shifting();
    ev(&mut p, "shift()");
    p.click(&mut a, b, Button::Left, ClickKind::Single).unwrap();
    assert_eq!(ev(&mut p, "b.offsetLeft + ' ' + det.join(' ')"), "102 mousedown1 click1");
}

/// То же у второго щелчка двойного: состоявшееся первое нажатие остаётся в счёте.
#[test]
fn a_press_before_the_one_that_did_not_happen_is_counted() {
    let (mut p, mut a, b) = shifting();
    p.click(&mut a, b, Button::Left, ClickKind::Single).unwrap();
    ev(&mut p, "shift()");
    p.click(&mut a, b, Button::Left, ClickKind::Single).unwrap();
    assert_eq!(ev(&mut p, "b.offsetLeft + ' ' + det.join(' ')"), "102 mousedown1 click1 mousedown2 click2 dblclick2");
}
