#![forbid(unsafe_code)]
//! Доверенное касание (`Page::dispatch_touch`): указатели, `TouchEvent`, тап и прокрутка. Ожидаемое —
//! съёмка Chrome for Testing 157.0.8103.78 той же страницы (`input_touch_chrome.txt`: CDP
//! `Input.dispatchTouchEvent`, окно headless), строка — событие со всеми полями. Из съёмки убрано
//! то, чего у Untra нет: `sourceCapabilities`; экранные координаты — от угла области просмотра.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{Emulation, LoadOptions, MouseAction, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Url};

const CHROME: &str = include_str!("input_touch_chrome.txt");

/// Журнал страницы и кадра: `on` — слушатели (без `all` — только у самой цели), `take` — снять.
const LOG: &str = r#"
window.L = [];
const N = o => o === window ? 'window' : o === document ? 'document' : !o ? 'null' : o.id || o.nodeName;
if (top === window) window.TOP = outerHeight - innerHeight;
const T = l => l ? Array.from(l, t => [t.identifier, N(t.target), t.clientX, t.clientY, t.pageX, t.pageY, t.screenX - screenX, t.screenY - screenY - top.TOP, t.radiusX, t.radiusY, t.rotationAngle, t.force].join('/')).join('+') : '-';
const F = e => {
  let s = e.type + '@' + N(e.target) + (e.cancelable ? ' c' : ' -') + (e.defaultPrevented ? 'P' : '');
  if (e instanceof TouchEvent) return s + ' t[' + T(e.touches) + '] tt[' + T(e.targetTouches) + '] ct[' + T(e.changedTouches) + '] k' + [e.altKey, e.ctrlKey, e.metaKey, e.shiftKey].map(Number).join('') + ' d' + e.detail + ' v' + (e.view === window);
  if (e instanceof PointerEvent) return s + ' id' + e.pointerId + ' ' + e.pointerType + (e.isPrimary ? ' prim' : '') + ' ' + [e.width, e.height, e.pressure, e.tiltX, e.tiltY, e.twist].join('/') + ' b' + e.button + '/' + e.buttons + ' d' + e.detail + ' xy' + e.clientX + ',' + e.clientY + ' m' + e.movementX + ',' + e.movementY + ' r' + N(e.relatedTarget) + ' pd' + e.persistentDeviceId;
  if (e instanceof MouseEvent) return s + ' b' + e.button + '/' + e.buttons + ' d' + e.detail + ' xy' + e.clientX + ',' + e.clientY + ' m' + e.movementX + ',' + e.movementY + ' r' + N(e.relatedTarget);
  return s;
};
const P = ['pointerover','pointerenter','pointerdown','pointermove','pointerup','pointercancel','pointerout','pointerleave','gotpointercapture','lostpointercapture'];
const M = ['mouseover','mouseenter','mousemove','mousedown','mouseup','mouseout','mouseleave','click','dblclick','contextmenu'];
const TT = ['touchstart','touchmove','touchend','touchcancel'];
window.on = (o, ts, opt) => ts.forEach(t => o.addEventListener(t, e => { if (e.target === o || (opt && opt.all)) L.push(F(e)); }, opt || false));
window.take = () => { const r = L.join('\n    '); L = []; return r || '(нет)'; };
"#;

const BODY: &str = r#"<button id=a style="left:0;top:0">a</button><div id=b style="left:150px;top:0;background:#ccc"><div id=b1 style="left:10px;top:10px;width:50px;height:40px;background:#999"></div></div>
<input id=i style="position:absolute;left:300px;top:0;width:100px;height:40px"><iframe id=f style="position:absolute;left:0;top:100px;width:200px;height:150px;border:0" srcdoc="<style>body{margin:0}</style><button id=k style='position:absolute;left:0;top:0;width:100px;height:60px'>k</button>"></iframe>"#;

fn load_with(body: &str) -> Page {
    load_as(body, Emulation::NONE)
}

/// Отдаёт одну и ту же страницу по любому адресу.
struct Same;

impl ResourceLoader for Same {
    fn start(&self, request: Request, reply: Reply) {
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            status_text: String::new(),
            headers: vec![("content-type".into(), "text/html".into())],
            body: b"<!DOCTYPE html><p>q".to_vec(),
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        }));
    }
}

fn load_as(body: &str, emulation: Emulation) -> Page {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        profile: Some(Arc::new(profile)),
        emulation: Some(emulation),
        loader: Some(Arc::new(Same)),
        ..LoadOptions::DEFAULT
    };
    let html = format!(
        "<!DOCTYPE html><meta name=viewport content=\"width=device-width\"><style>body{{margin:0;height:3000px}} \
         div,button{{position:absolute;width:100px;height:60px}}</style>\n{body}\n<script>{LOG}</script>"
    );
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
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

type Point = (i32, [f32; 7], [i32; 3]);

/// Точка номер `id` с полями CDP по умолчанию.
fn at(id: i32, x: f32, y: f32) -> Point {
    (id, [x, y, 1.0, 1.0, 0.0, 1.0, 0.0], [0; 3])
}

/// Шаг сценария: касание (`None` — отмена) или выражение страницы.
enum Step {
    Touch(Option<MouseAction>, Vec<Vec<Point>>, u16),
    Js(&'static str),
    Wait,
}

fn start(points: &[Point]) -> Step {
    Step::Touch(Some(MouseAction::Down), points.iter().map(|&p| vec![p]).collect(), 0)
}

fn shift(points: &[Point]) -> Step {
    Step::Touch(Some(MouseAction::Move), vec![points.to_vec()], 0)
}

fn end(points: &[Point]) -> Step {
    Step::Touch(Some(MouseAction::Up), points.iter().map(|&p| vec![p]).collect(), 0)
}

fn apply(p: &mut Page, step: &Step) -> String {
    match step {
        Step::Touch(action, events, mods) => {
            for points in events {
                p.dispatch_touch(*action, points, *mods);
            }
            idle(p);
            match action {
                Some(MouseAction::Down) => "touchStart",
                Some(MouseAction::Move) => "touchMove",
                Some(MouseAction::Up) => "touchEnd",
                None => "touchCancel",
            }
            .into()
        }
        Step::Js(e) => format!("{e} -> {}", ev(p, &format!("String({e})")).replace("null", "None")),
        Step::Wait => {
            ev(p, "setTimeout(() => 0, 900); 0");
            idle(p);
            "900мс".into()
        }
    }
}

/// Раздел съёмки.
fn recorded(name: &str) -> String {
    let head = format!("== {name}\n");
    let at = CHROME.find(&head).unwrap_or_else(|| panic!("нет раздела {name}"));
    let rest = &CHROME[at + head.len()..];
    rest[..rest.find("== ").unwrap_or(rest.len())].trim_end().into()
}

fn compare(name: &str, got: &str) {
    let want = recorded(name);
    let diff: Vec<String> = want
        .lines()
        .map(Some)
        .chain(std::iter::repeat(None))
        .zip(got.lines().map(Some).chain(std::iter::repeat(None)))
        .take(want.lines().count().max(got.lines().count()))
        .filter(|(w, g)| w != g)
        .map(|(w, g)| format!("Chrome: {}\nUntra:  {}", w.unwrap_or("-"), g.unwrap_or("-")))
        .take(6)
        .collect();
    assert!(diff.is_empty(), "{name}:\n{}", diff.join("\n"));
}

/// Сценарий съёмки `name`: слушатели `who` у кнопки, блоков и поля, подготовка `setup`, шаги.
fn check(name: &str, setup: &str, who: &str, els: &str, steps: &[Step]) {
    let mut p = load_with(BODY);
    ev(&mut p, &format!("for (const n of '{els}'.split(',')) on(document.getElementById(n), {who}, {{all: false}}); (() => {{ {setup} }})(); 0"));
    let mut got = String::new();
    for s in steps {
        let head = apply(&mut p, s);
        got.push_str(&format!("  {head}\n    {}\n", ev(&mut p, "take()")));
    }
    compare(name, got.trim_end());
}

const ALL: &str = "P.concat(TT,M)";
const ELS: &str = "a,b,b1,i";

fn tap() -> Vec<Step> {
    vec![start(&[at(0, 20.0, 20.0)]), end(&[at(0, 20.0, 20.0)])]
}

#[test]
fn tap_fires_pointer_touch_mouse_click() {
    check("тап по кнопке", "", ALL, ELS, &tap());
    check("тап без слушателей touch", "", "P.concat(M)", ELS, &tap());
    let body = "on(document.body, P.concat(TT,M)); on(document.documentElement, P.concat(TT,M))";
    let p = at(0, 600.0, 500.0);
    check("тап мимо элементов (body)", body, ALL, ELS, &[start(&[p]), end(&[p])]);
}

#[test]
fn tap_passes_point_fields_and_modifiers() {
    let p = (7, [20.5, 20.25, 7.0, 3.0, 10.0, 0.3, 0.0], [0; 3]);
    let steps = [Step::Touch(Some(MouseAction::Down), vec![vec![p]], 15), Step::Touch(Some(MouseAction::Up), vec![vec![p]], 15)];
    check("тап, modifiers 15, поля точки", "", ALL, ELS, &steps);
}

#[test]
fn prevent_default_stops_compatibility_events() {
    for (name, setup) in [
        ("preventDefault touchstart", "a.addEventListener('touchstart', e => e.preventDefault(), {passive: false})"),
        ("preventDefault touchend", "a.addEventListener('touchend', e => e.preventDefault())"),
        ("preventDefault pointerdown", "a.addEventListener('pointerdown', e => e.preventDefault())"),
        ("preventDefault mousedown", "a.addEventListener('mousedown', e => e.preventDefault())"),
    ] {
        check(name, setup, ALL, ELS, &tap());
    }
}

#[test]
fn passive_listener_cannot_prevent() {
    let own = "a.addEventListener('touchstart', e => { e.preventDefault(); L.push('prevented=' + e.defaultPrevented); }, {passive: true})";
    check("passive touchstart + preventDefault", own, ALL, ELS, &tap());
    let doc = "document.addEventListener('touchstart', e => { e.preventDefault(); L.push('doc prevented=' + e.defaultPrevented + ' c=' + e.cancelable); })";
    check("слушатель на document (пассивен по умолчанию)", doc, ALL, ELS, &tap());
}

#[test]
fn double_tap_and_long_press() {
    let steps: Vec<Step> = tap().into_iter().chain(tap()).collect();
    check("двойной тап", "", ALL, ELS, &steps);
    let p = at(0, 20.0, 20.0);
    check("долгое нажатие", "", ALL, ELS, &[start(&[p]), Step::Wait, end(&[p])]);
}

#[test]
fn move_is_captured_by_first_target() {
    let last = at(0, 170.0, 20.0);
    let steps = [start(&[at(0, 20.0, 20.0)]), shift(&[at(0, 22.0, 21.0)]), shift(&[last]), end(&[last])];
    check("движение a -> b (неявный захват)", "", ALL, ELS, &steps);
}

#[test]
fn scroll_cancels_pointers() {
    let y = Step::Js("scrollY");
    let to = |y: f32| at(0, 400.0, y);
    let steps = [start(&[to(300.0)]), shift(&[to(280.0)]), shift(&[to(200.0)]), shift(&[to(150.0)]), end(&[to(150.0)]), y];
    check("прокрутка вниз", "on(document, ['scroll'])", ALL, "a", &steps);
    check("прокрутка от кнопки", "", ALL, ELS, &short_drag());
}

fn short_drag() -> Vec<Step> {
    let to = |y: f32| at(0, 20.0, y);
    vec![start(&[to(40.0)]), shift(&[to(20.0)]), shift(&[to(5.0)]), end(&[to(5.0)]), Step::Js("scrollY")]
}

#[test]
fn touch_action_and_prevented_move_block_scroll() {
    check("touch-action none, движение", "a.style.touchAction = 'none'", ALL, ELS, &short_drag());
    let prevent = "a.addEventListener('touchmove', e => e.preventDefault(), {passive: false})";
    check("preventDefault touchmove", prevent, ALL, ELS, &short_drag());
}

#[test]
fn cancel_ends_touch() {
    let p = at(0, 20.0, 20.0);
    check("touchCancel", "", ALL, ELS, &[start(&[p]), Step::Touch(None, vec![vec![p]], 0)]);
}

#[test]
fn several_points() {
    let (a, b) = (at(1, 22.0, 20.0), at(2, 172.0, 20.0));
    // Движения одной команды страница получает склеенными: последняя точка — первая.
    let steps = [start(&[at(1, 20.0, 20.0), at(2, 170.0, 20.0)]), shift(&[b, a]), end(&[a]), end(&[b])];
    check("две точки", "", ALL, ELS, &steps);
    let (a, b) = (at(0, 20.0, 20.0), at(1, 170.0, 20.0));
    check("две точки без id, по одной", "", ALL, ELS, &[start(&[a]), start(&[b]), end(&[a, b])]);
}

#[test]
fn removed_target_keeps_touch_events() {
    let mut steps = tap();
    steps.push(Step::Js("document.getElementById('a')"));
    check("удаление цели в touchstart", "a.addEventListener('touchstart', () => a.remove())", ALL, ELS, &steps);
    check("удаление цели в pointerdown", "a.addEventListener('pointerdown', () => a.remove())", ALL, ELS, &tap());
}

/// Кадр получает события в своих координатах, документ владельца — только границы мыши `iframe`.
#[test]
fn touch_in_subframe() {
    let mut p = load_with(BODY);
    let log = format!("{LOG}; on(k, P.concat(TT,M)); on(window, P.concat(TT,M), {{all: true}})");
    ev(&mut p, &format!("for (const n of '{ELS}'.split(',')) on(document.getElementById(n), {ALL}, {{all: false}}); 0"));
    ev(&mut p, &format!("f.contentWindow.eval(`{}`); on(f, {ALL}); 0", log.replace('\\', "\\\\")));
    let (k, out) = (at(0, 20.0, 120.0), at(0, 20.0, 20.0));
    let mut got = String::new();
    for s in [start(&[k]), end(&[k]), start(&[k]), shift(&[out]), end(&[out])] {
        let head = apply(&mut p, &s);
        let (own, frame) = (ev(&mut p, "take()"), ev(&mut p, "f.contentWindow.take()"));
        got.push_str(&format!("  {head}\n    {own}\n    кадр: {frame}\n"));
    }
    compare("подкадр", got.trim_end());
}

/// Тап ставит фокус полю между `mousedown` и `mouseup`, а мимо него — снимает.
#[test]
fn tap_moves_focus() {
    let mut p = load_with(BODY);
    ev(&mut p, "for (const t of ['touchend', 'mousedown', 'focus', 'blur', 'mouseup', 'click']) addEventListener(t, e => L.push(t), true); 0");
    let i = at(0, 350.0, 20.0);
    p.dispatch_touch(Some(MouseAction::Down), &[i], 0);
    p.dispatch_touch(Some(MouseAction::Up), &[i], 0);
    assert_eq!(ev(&mut p, "L.join() + ' ' + document.activeElement.id"), "touchend,mousedown,focus,mouseup,click i");
    ev(&mut p, "L = []");
    let free = at(0, 600.0, 500.0);
    p.dispatch_touch(Some(MouseAction::Down), &[free], 0);
    p.dispatch_touch(Some(MouseAction::Up), &[free], 0);
    assert_eq!(ev(&mut p, "L.join() + ' ' + document.activeElement.nodeName"), "touchend,mousedown,blur,mouseup,click BODY");
}

/// Прокрутчик под пальцем прокручивается раньше страницы и держит жест до отпускания.
#[test]
fn scroll_latches_to_inner_scroller() {
    let mut p = load_with("<div id=s style='left:0;top:0;width:200px;height:200px;overflow:auto'><p style='height:1000px'></p></div>");
    p.dispatch_touch(Some(MouseAction::Down), &[at(0, 50.0, 150.0)], 0);
    p.dispatch_touch(Some(MouseAction::Move), &[at(0, 50.0, 100.0)], 0);
    p.dispatch_touch(Some(MouseAction::Move), &[at(0, 50.0, 90.0)], 0);
    p.dispatch_touch(Some(MouseAction::Up), &[at(0, 50.0, 90.0)], 0);
    idle(&mut p);
    // 60 px пути без порога в 15.
    assert_eq!(ev(&mut p, "[s.scrollTop, scrollY].join()"), "45,0");
}

/// Конструкторы: значения и тексты ошибок — съёмка того же Chrome.
#[test]
fn constructors() {
    let mut p = load_with(BODY);
    let e = "(() => { const t = new Touch({identifier: 3, target: a, clientX: 1.5, radiusX: 1.1, force: .3}); \
        const e = new TouchEvent('x', {touches: [t], ctrlKey: true, bubbles: true}); \
        return [e.touches === e.touches, e.touches.length, e.touches.item(0) === t, e.touches[0] === t, e.touches[1], e.touches.item(1), \
        t.radiusX, t.force, e.ctrlKey, e.isTrusted, Object.prototype.toString.call(e.touches), Object.keys(e.touches)].join('|'); })()";
    assert_eq!(ev(&mut p, e), "true|1|true|true|||1.100000023841858|0.30000001192092896|true|false|[object TouchList]|0");
    for (e, want) in [
        ("new Touch()", "Failed to construct 'Touch': 1 argument required, but only 0 present."),
        (
            "new Touch({identifier: 1})",
            "Failed to construct 'Touch': Failed to read the 'target' property from 'TouchInit': Required member is undefined.",
        ),
        (
            "new Touch({identifier: 1, target: {}})",
            "Failed to construct 'Touch': Failed to read the 'target' property from 'TouchInit': Failed to convert value to 'EventTarget'.",
        ),
        (
            "new TouchEvent('x', {touches: [1]})",
            "Failed to construct 'TouchEvent': Failed to read the 'touches' property from 'TouchEventInit': Failed to convert value to 'Touch'.",
        ),
        ("new TouchList()", "Failed to construct 'TouchList': Illegal constructor"),
    ] {
        assert_eq!(ev(&mut p, &format!("(() => {{ try {{ {e} }} catch (e) {{ return e.message; }} }})()")), want, "{e}");
    }
}

/// Списки касаний и их цели у слушателей по обе стороны границы тени (Blink
/// `EventPath::AdjustForTouchEvent`): `слушатель isTrusted target touches targetTouches changedTouches`.
/// Сохранённое событие, отправленное страницей в тень, списков по пути не имеет: остаются последние.
#[test]
fn lists_across_shadow_root() {
    let mut p = load_with(BODY);
    ev(
        &mut p,
        "(() => { const h = document.createElement('div'); h.id = 'h'; h.style = 'left:0;top:300px'; document.body.append(h); \
         const r = h.attachShadow({mode: 'open'}); r.innerHTML = '<div id=n style=\"width:100px;height:60px\"></div>'; \
         const n = r.firstChild, ids = l => Array.from(l, t => t.target.id).join('+'); window.R = []; window.n = n; \
         for (const [name, o] of [['n', n], ['r', r], ['h', h], ['d', document], ['w', window]]) o.addEventListener('touchstart', e => { window.E = e; \
           R.push([name, e.isTrusted, e.target.id, ids(e.touches), ids(e.targetTouches), ids(e.changedTouches)].join(' ')); }); })(); 0",
    );
    let read = "R.splice(0).join('|')";
    p.dispatch_touch(Some(MouseAction::Down), &[at(1, 20.0, 320.0)], 0);
    assert_eq!(ev(&mut p, read), "n true n n n n|r true n n n n|h true h h h h|d true h h h h|w true h h h h");
    assert_eq!(ev(&mut p, "[E.touches, E.targetTouches, E.changedTouches].map(l => l[0].target.id).join()"), "h,h,h");
    let again = "n false n h h h|r false n h h h|h false h h h h|d false h h h h|w false h h h h";
    assert_eq!(ev(&mut p, &format!("n.dispatchEvent(E); {read}")), again);
    p.dispatch_touch(Some(MouseAction::Down), &[at(2, 20.0, 20.0)], 0);
    assert_eq!(ev(&mut p, read), "d true a h+a a a|w true a h+a a a");
}

/// `new Touch` помнит цель любого вида `EventTarget`.
#[test]
fn touch_target_of_any_kind() {
    let mut p = load_with(BODY);
    let same = "t => new Touch({identifier: 0, target: t}).target === t";
    let list = "[window, document, a, new XMLHttpRequest, new XMLHttpRequest().upload, new AbortController().signal, new EventTarget, \
        new MessageChannel().port1, new FileReader, performance, screen.orientation, visualViewport, matchMedia('all')]";
    assert_eq!(ev(&mut p, &format!("{list}.map({same}).filter(x => !x).length")), "0");
    // Все цели событий, до которых страница дотягивается свойствами окна, документа и `navigator`.
    let reach = format!(
        "(() => {{ const bad = []; let n = 0; for (const o of [window, document, navigator]) for (const k in o) {{ let v; try {{ v = o[k]; }} catch {{ continue; }} \
         if (v instanceof EventTarget) {{ n++; if (!({same})(v)) bad.push(k); }} }} return bad.join() + ' ' + (n > 10); }})()"
    );
    assert_eq!(ev(&mut p, &reach), " true");
}

/// `createEvent` создаёт `TouchEvent` только у документа, созданного при включённой эмуляции: у живого
/// её включение ничего не меняет (съёмка), выключение — тоже (Blink `DocumentLoader::CommitNavigation`,
/// `TouchEventFeatureDetection`). Имя — без учёта регистра ASCII, в ошибке — как передано.
#[test]
fn create_event_under_touch_emulation() {
    let mut p = load_with(BODY);
    let make = |p: &mut Page, name: &str| {
        let e = format!(
            "(() => {{ try {{ const e = document.createEvent('{name}'); return [e instanceof TouchEvent, e.type === '', e.isTrusted, \
             e.touches, e.targetTouches, e.changedTouches].map(String).join(); }} catch (e) {{ return e.name + ': ' + e.message; }} }})()"
        );
        ev(p, &e)
    };
    let refused = |name: &str| format!("NotSupportedError: Failed to execute 'createEvent' on 'Document': The provided event type ('{name}') is invalid.");
    let names = ["touchevent", "TouchEvent", "TOUCHEVENT"];
    // Документ без окна: решает контекст вызова.
    let detached = "(() => { try { return document.implementation.createHTMLDocument('').createEvent('TouchEvent') instanceof TouchEvent; } \
        catch (e) { return e.name; } })()";
    assert_eq!(ev(&mut p, detached), "NotSupportedError");
    for name in names {
        assert_eq!(make(&mut p, name), refused(name), "без эмуляции");
    }
    p.set_touch_emulation(true, None).expect("включение");
    for name in names {
        assert_eq!(make(&mut p, name), refused(name), "до перезагрузки");
    }
    let on = p.emulation().clone();
    drop(p);
    let mut p = load_as(BODY, on);
    for name in names {
        assert_eq!(make(&mut p, name), "true,true,false,null,null,null", "{name}");
    }
    assert_eq!(ev(&mut p, detached), "true");
    // Множественного имени у `TouchEvent` нет.
    assert_eq!(make(&mut p, "touchevents"), refused("touchevents"));
    // Списков у события нет и при рассылке.
    let sent = "(() => { const e = document.createEvent('TouchEvent'); e.initEvent('touchstart', true, true); let r; \
        a.addEventListener('touchstart', e => { r = [e.target.id, e.touches].map(String).join(); }); a.dispatchEvent(e); return r; })()";
    assert_eq!(ev(&mut p, sent), "a,null");
    p.set_touch_emulation(false, None).expect("выключение");
    assert_eq!(make(&mut p, "touchevent"), "true,true,false,null,null,null", "выключена, документ прежний");
    let off = p.emulation().clone();
    drop(p);
    let mut p = load_as(BODY, off);
    for name in names {
        assert_eq!(make(&mut p, name), refused(name), "после выключения");
    }
}

/// Нажатие осталось в прежнем документе: отпускание, сдвиг и отмена новому ничего не дают, следующий тап —
/// обычный (съёмка: reload, тот же источник, другой сайт).
#[test]
fn touch_ends_after_navigation() {
    for action in [Some(MouseAction::Up), Some(MouseAction::Move), None] {
        let mut p = load_with(BODY);
        apply(&mut p, &start(&[at(0, 20.0, 20.0)]));
        drop(p);
        let mut p = load_with(BODY);
        ev(&mut p, "on(window, P.concat(TT,M), {all: true, capture: true}); 0");
        apply(&mut p, &Step::Touch(action, vec![vec![at(0, 24.0, 22.0)]], 0));
        assert_eq!(ev(&mut p, "take()"), "(нет)", "{action:?}");
        assert_eq!(ev(&mut p, "String(navigator.userActivation.hasBeenActive)"), "false", "{action:?}");
        tap().iter().for_each(|s| drop(apply(&mut p, s)));
        let got = ev(&mut p, "take().split('\\n').map(l => l.trim().split(' ')[0]).filter(l => !/enter|leave|capture/.test(l)).join(' ')");
        assert_eq!(
            got,
            "pointerover@a pointerdown@a touchstart@a pointerup@a pointerout@a touchend@a mouseover@a mousemove@a mousedown@a mouseup@a click@a"
        );
    }
}

/// `createEvent("touchevent")`, `ontouchstart` в `window` и `maxTouchPoints` окна `w`.
const DETECT: &str = "(w => { let r; try { r = w.document.createEvent('touchevent').constructor.name; } catch (e) { r = e.name; } \
    return [r, 'ontouchstart' in w, w.navigator.maxTouchPoints].join('/'); })";

/// Кадр, загруженный после смены эмуляции без перезагрузки страницы, берёт её нынешнее состояние — и новый, и
/// прежний, загруженный заново; живые окна меняют только `maxTouchPoints` (съёмка). В съёмке прежний кадр загружен
/// `location.reload()`, здесь — навигацией: перезагрузку кадра `untra-dom` не поддерживает (`location.rs`).
#[test]
fn frames_take_touch_detection_at_load() {
    const ON: &str = "TouchEvent/true/1";
    const OFF: &str = "NotSupportedError/false/0";
    for (first, before, after, live) in [(false, OFF, ON, "NotSupportedError/false/1"), (true, ON, OFF, "TouchEvent/true/0")] {
        let mut p = load_with("");
        if first {
            p.set_touch_emulation(true, None).expect("включение");
            let on = p.emulation().clone();
            drop(p);
            p = load_as("", on);
        }
        let add = |p: &mut Page, kind: &str| {
            ev(p, &format!("window.FR = document.createElement('iframe'); {kind}; document.body.append(FR); 0"));
            idle(p);
            ev(p, &format!("{DETECT}(FR.contentWindow)"))
        };
        assert_eq!(ev(&mut p, &format!("{DETECT}(window)")), before, "страница");
        assert_eq!(add(&mut p, "FR.src = '/q'"), before, "кадр до смены");
        ev(&mut p, "window.OLD = FR; 0");
        p.set_touch_emulation(!first, None).expect("смена");
        assert_eq!(ev(&mut p, &format!("{DETECT}(window)")), live, "живая страница");
        assert_eq!(ev(&mut p, &format!("{DETECT}(OLD.contentWindow)")), live, "живой кадр");
        for kind in ["0", "FR.srcdoc = '<p>x'", "FR.src = '/q'"] {
            assert_eq!(add(&mut p, kind), after, "новый кадр [{kind}]");
        }
        ev(&mut p, "OLD.contentWindow.location.replace('/q?2'); 0");
        idle(&mut p);
        assert_eq!(ev(&mut p, &format!("{DETECT}(OLD.contentWindow)")), after, "прежний кадр заново");
        assert_eq!(ev(&mut p, "OLD.contentWindow.location.search"), "?2");
    }
}

/// `ontouch*` есть у окна, документа и элементов только при обнаружимом касании (съёмка) и работают как обработчики.
#[test]
fn touch_handlers_under_touch_emulation() {
    let places = "['start', 'move', 'end', 'cancel'].map(n => 'ontouch' + n).map(n => [window, document, document.body, \
        document.createElementNS('http://www.w3.org/2000/svg', 'g')].map(o => Number(n in o)).join('') + \
        [window, Document.prototype, HTMLElement.prototype, SVGElement.prototype, MathMLElement.prototype, Element.prototype].map(o => Number(Object.hasOwn(o, n))).join('')).join()";
    let mut p = load_with(BODY);
    assert_eq!(ev(&mut p, places), ["0000000000"; 4].join(","));
    p.set_touch_emulation(true, None).expect("включение");
    let on = p.emulation().clone();
    drop(p);
    let mut p = load_as(BODY, on);
    assert_eq!(ev(&mut p, places), ["1111111110"; 4].join(","));
    let shape = "(() => { const d = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'ontouchstart'); \
        return [d.get.name, d.set.name, d.enumerable, d.configurable, a.ontouchstart, window.ontouchstart].map(String).join(); })()";
    assert_eq!(ev(&mut p, shape), "get ontouchstart,set ontouchstart,true,true,null,null");
    ev(&mut p, "window.S = []; a.ontouchstart = e => S.push('a ' + e.type); document.ontouchstart = e => S.push('document'); window.ontouchend = e => S.push('window ' + e.type); 0");
    tap().iter().for_each(|s| drop(apply(&mut p, s)));
    assert_eq!(ev(&mut p, "S.join()"), "a touchstart,document,window touchend");
}

/// `pushState` и смена хеша ряд касаний не прерывают (съёмка).
#[test]
fn touch_survives_same_document_navigation() {
    for step in ["location.hash = 'x'", "history.pushState(1, '', '/p')"] {
        let mut p = load_with(BODY);
        ev(&mut p, "on(a, ['touchend', 'click']); 0");
        apply(&mut p, &start(&[at(0, 20.0, 20.0)]));
        ev(&mut p, step);
        idle(&mut p);
        apply(&mut p, &end(&[at(0, 20.0, 20.0)]));
        assert_eq!(ev(&mut p, "take().split('\\n').map(l => l.trim().split(' ')[0]).join(' ')"), "touchend@a click@a", "{step}");
    }
}

/// Неотпущенная точка нажата снова: указатель прежний, без `pointerover`; у `click` номер новый (съёмка:
/// смена сессии между нажатиями).
#[test]
fn repeated_press_keeps_pointer() {
    let mut p = load_with(BODY);
    let log = "window.R = []; for (const t of ['pointerover', 'pointerdown', 'pointerup', 'pointerout', 'click']) \
        a.addEventListener(t, e => R.push(t + e.pointerId)); 0";
    ev(&mut p, log);
    let press = start(&[at(0, 20.0, 20.0)]);
    for s in [&press, &press, &end(&[at(0, 20.0, 20.0)])] {
        apply(&mut p, s);
    }
    assert_eq!(ev(&mut p, "R.join(' ')"), "pointerover2 pointerdown2 pointerdown2 pointerup2 pointerout2 click3");
}
