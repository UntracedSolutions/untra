#![forbid(unsafe_code)]
//! Захват указателя мыши и касания: `setPointerCapture`, `releasePointerCapture`, `hasPointerCapture` (Blink
//! `PointerEventManager::ProcessPendingPointerCapture`, `SendMousePointerEvent`). Порядок событий —
//! из WPT `pointerevents/`, файл назван у теста; где назван Blink — из его кода.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, MouseAction, MouseButton, MouseInput, Page, RunLimits, RunOutcome, Url};

/// `a` и `b` — 40×40 в `p`, точки (20, 20) и (120, 20); `s` — ползунок 20×20 в (0, 100).
const PAGE: &str = "<!DOCTYPE html><style>body { margin: 0; height: 300px } #p { position: relative; height: 40px }\
    #a, #b { position: absolute; top: 0; width: 40px; height: 40px } #a { left: 0 } #b { left: 100px }\
    #s { position: absolute; left: 0; top: 100px; width: 20px; height: 20px }</style>\
    <body id=body><div id=p><div id=a></div><div id=b></div></div><div id=s></div><script>\
    var log = [];\
    const [p, a, b, s] = ['p', 'a', 'b', 's'].map(i => document.getElementById(i));\
    function watch(types, ...nodes) {\
      for (const t of types.split(' ')) for (const n of nodes)\
        n.addEventListener(t, e => { if (e.target == n) log.push(t + '@' + (n.id || 'document')) });\
    }\
    const CAPTURE = 'gotpointercapture lostpointercapture';\
    </script>";

const A: (f64, f64) = (20.0, 20.0);
const B: (f64, f64) = (120.0, 20.0);

fn load() -> Page {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(PAGE.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

/// Страница с кадром 100×100 в (0, 150), в его углу — `k` 40×40 со своим журналом. Прокрутка
/// касанием выключена, как в WPT (`touch-action: none`).
fn load_framed() -> Page {
    let mut p = load();
    ev(
        &mut p,
        "document.documentElement.style.touchAction = 'none'; var id; \
         var f = document.createElement('iframe'); \
         f.style.cssText = 'position:absolute;left:0;top:150px;width:100px;height:100px;border:0'; \
         f.srcdoc = `<!DOCTYPE html><style>html { touch-action: none } body { margin: 0 } \
           #k { width: 40px; height: 40px }</style><div id=k></div><script>var log = []; \
           for (const t of ['pointerdown', 'pointermove', 'pointerup', 'gotpointercapture', 'lostpointercapture']) \
             k.addEventListener(t, e => log.push(t + '@' + e.clientX + ',' + e.clientY))</script>`; \
         document.body.append(f)",
    );
    idle(&mut p);
    p
}

/// Касание одной точкой.
fn touch(p: &mut Page, action: MouseAction, (x, y): (f32, f32)) {
    p.dispatch_touch(Some(action), &[(0, [x, y, 1.0, 1.0, 0.0, 1.0, 0.0], [0; 3])], 0);
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn send(p: &mut Page, action: MouseAction, (x, y): (f64, f64), button: MouseButton, buttons: u16) {
    let click_count = i32::from(action != MouseAction::Move);
    p.dispatch_mouse(&MouseInput { action, x, y, button, buttons, click_count, modifiers: 0, force: None });
}

fn hover(p: &mut Page, at: (f64, f64)) {
    send(p, MouseAction::Move, at, MouseButton::None, 0);
}

fn down(p: &mut Page, at: (f64, f64)) {
    send(p, MouseAction::Down, at, MouseButton::Left, 1);
}

/// Движение с нажатой левой, как его шлёт протяжка.
fn drag(p: &mut Page, at: (f64, f64)) {
    send(p, MouseAction::Move, at, MouseButton::Left, 1);
}

fn up(p: &mut Page, at: (f64, f64)) {
    send(p, MouseAction::Up, at, MouseButton::Left, 0);
}

/// Журнал с прошлого чтения.
fn log(p: &mut Page) -> String {
    ev(p, "log.splice(0).join(' ')")
}

/// Ползунок: движения внутри него и далеко за краем получает он сам. Порядок у отпускания — Blink
/// `SendMousePointerEvent`: `lostpointercapture` до `click`, границы по новой проверке попадания —
/// после.
#[test]
fn slider_follows_pointer() {
    let mut p = load();
    ev(
        &mut p,
        "watch('pointerdown pointermove pointerup pointerout click ' + CAPTURE, s); \
         s.addEventListener('pointerdown', e => s.setPointerCapture(e.pointerId)); \
         s.addEventListener('pointermove', e => { if (s.hasPointerCapture(e.pointerId)) s.style.left = e.clientX - 10 + 'px' })",
    );
    down(&mut p, (10.0, 110.0));
    assert_eq!(ev(&mut p, "s.hasPointerCapture(1)"), "true");
    assert_eq!(log(&mut p), "pointerdown@s");
    drag(&mut p, (15.0, 110.0));
    assert_eq!(ev(&mut p, "s.style.left"), "5px");
    drag(&mut p, (250.0, 200.0));
    assert_eq!(ev(&mut p, "s.style.left"), "240px");
    assert_eq!(log(&mut p), "gotpointercapture@s pointermove@s pointermove@s");
    up(&mut p, (250.0, 200.0));
    assert_eq!(log(&mut p), "pointerup@s lostpointercapture@s click@s pointerout@s");
    assert_eq!(ev(&mut p, "s.hasPointerCapture(1)"), "false");
    hover(&mut p, (250.0, 110.0));
    assert_eq!(ev(&mut p, "s.style.left"), "240px");
}

/// `button`/`buttons` событий захвата — как у события указателя, при котором они идут: у движения −1,
/// у отпускания — отпущенная кнопка. Снято с Chrome 157.
#[test]
fn capture_events_button() {
    const WATCH: &str = "for (const t of ['pointerdown', 'pointermove', 'pointerup', 'gotpointercapture', 'lostpointercapture']) \
         a.addEventListener(t, e => log.push(t + ':' + e.button + '/' + e.buttons)); \
         a.addEventListener('pointerdown', e => a.setPointerCapture(e.pointerId));";
    const RELEASE: &str = "a.addEventListener('pointermove', e => a.releasePointerCapture(e.pointerId))";
    const A2: (f64, f64) = (25.0, 25.0);
    for (extra, moves, want) in [
        ("", &[A2][..], "pointerdown:0/1 gotpointercapture:-1/1 pointermove:-1/1 pointerup:0/0 lostpointercapture:0/0"),
        ("", &[], "pointerdown:0/1 gotpointercapture:0/0 pointerup:0/0 lostpointercapture:0/0"),
        (
            RELEASE,
            &[A2, A],
            "pointerdown:0/1 gotpointercapture:-1/1 pointermove:-1/1 lostpointercapture:-1/1 pointermove:-1/1 pointerup:0/0",
        ),
    ] {
        let mut p = load();
        ev(&mut p, &format!("{WATCH} {extra}"));
        hover(&mut p, A);
        log(&mut p);
        down(&mut p, A);
        for &at in moves {
            drag(&mut p, at);
        }
        up(&mut p, moves.last().copied().unwrap_or(A));
        assert_eq!(log(&mut p), want, "{extra:?} {moves:?}");
    }
}

/// `pointerevent_click_during_capture.html?mouse-click`, все шесть подтестов.
#[test]
fn click_goes_to_captured() {
    for (to, capture, want) in [
        (A, "", "pointerdown@a pointerup@a click@a"),
        (A, "a", "pointerdown@a gotpointercapture@a pointerup@a lostpointercapture@a click@a"),
        (A, "b", "pointerdown@a gotpointercapture@b pointerup@b lostpointercapture@b click@b"),
        (B, "", "pointerdown@a pointerup@b click@p"),
        (B, "a", "pointerdown@a gotpointercapture@a pointerup@a lostpointercapture@a click@a"),
        (B, "b", "pointerdown@a gotpointercapture@b pointerup@b lostpointercapture@b click@b"),
    ] {
        let mut p = load();
        ev(&mut p, "watch('pointerdown pointerup click ' + CAPTURE, p, a, b)");
        if !capture.is_empty() {
            ev(&mut p, &format!("a.addEventListener('pointerdown', e => {capture}.setPointerCapture(e.pointerId))"));
        }
        hover(&mut p, A);
        down(&mut p, A);
        drag(&mut p, to);
        up(&mut p, to);
        assert_eq!(log(&mut p), want, "захват {capture:?}, отпускание {to:?}");
    }
}

/// `pointerevent_mouse_capture_change_hover.html`, первые два подтеста: события границ идут
/// захватившему элементу.
#[test]
fn boundary_events_follow_capture() {
    const TYPES: &str = "'pointerdown pointermove pointerover pointerout pointerenter pointerleave ' + CAPTURE";
    let mut p = load();
    ev(&mut p, &format!("watch({TYPES}, a, b); a.addEventListener('pointerdown', e => a.setPointerCapture(e.pointerId))"));
    hover(&mut p, A);
    down(&mut p, A);
    drag(&mut p, (25.0, 25.0));
    drag(&mut p, B);
    assert_eq!(
        log(&mut p),
        "pointerover@a pointerenter@a pointermove@a pointerdown@a gotpointercapture@a pointermove@a pointermove@a"
    );
    assert_eq!(ev(&mut p, "a.matches(':hover') + ' ' + b.matches(':hover')"), "true false");

    drop(p); // на потоке один Runtime
    let mut p = load();
    ev(&mut p, &format!("watch({TYPES}, a, b); a.addEventListener('pointerdown', e => b.setPointerCapture(e.pointerId))"));
    hover(&mut p, A);
    down(&mut p, A);
    drag(&mut p, (25.0, 25.0));
    drag(&mut p, (26.0, 26.0));
    assert_eq!(
        log(&mut p),
        "pointerover@a pointerenter@a pointermove@a pointerdown@a pointerout@a pointerleave@a \
         pointerover@b pointerenter@b gotpointercapture@b pointermove@b pointermove@b"
    );
}

/// `pointerevent_setpointercapture_inactive_button_mouse.html`: без нажатой кнопки захвата нет.
#[test]
fn inactive_button_does_not_capture() {
    let mut p = load();
    ev(&mut p, "watch('pointerover pointerout ' + CAPTURE, a); a.addEventListener('pointerover', e => a.setPointerCapture(e.pointerId))");
    hover(&mut p, A);
    assert_eq!(ev(&mut p, "a.hasPointerCapture(1)"), "false");
    hover(&mut p, B);
    assert_eq!(log(&mut p), "pointerover@a pointerout@a");
}

/// `pointerevent_releasepointercapture_release_right_after_capture.html`; снятие действующего захвата
/// и чужого — Blink `PointerEventManager::ReleasePointerCapture`: событие — при следующем движении.
#[test]
fn release() {
    let mut p = load();
    ev(
        &mut p,
        "watch('pointermove ' + CAPTURE, a, b); var release = true; a.addEventListener('pointerdown', e => { \
         a.setPointerCapture(e.pointerId); if (release) a.releasePointerCapture(e.pointerId) })",
    );
    down(&mut p, A);
    assert_eq!(ev(&mut p, "a.hasPointerCapture(1)"), "false");
    drag(&mut p, B);
    up(&mut p, B);
    assert_eq!(log(&mut p), "pointermove@b");

    ev(&mut p, "release = false");
    down(&mut p, A);
    drag(&mut p, B);
    ev(&mut p, "b.releasePointerCapture(1)");
    assert_eq!(ev(&mut p, "a.hasPointerCapture(1)"), "true");
    ev(&mut p, "a.releasePointerCapture(1)");
    assert_eq!(ev(&mut p, "a.hasPointerCapture(1)"), "false");
    assert_eq!(log(&mut p), "gotpointercapture@a pointermove@a");
    drag(&mut p, B);
    assert_eq!(log(&mut p), "lostpointercapture@a pointermove@b");
}

/// Blink `HandleMouseMoveOrLeaveEvent`: движение без кнопки (отпустили вне страницы) снимает захват.
#[test]
fn move_without_button_releases() {
    let mut p = load();
    ev(&mut p, "watch('pointermove ' + CAPTURE, a, b); a.addEventListener('pointerdown', e => a.setPointerCapture(e.pointerId))");
    down(&mut p, A);
    drag(&mut p, B);
    hover(&mut p, B);
    assert_eq!(log(&mut p), "gotpointercapture@a pointermove@a lostpointercapture@a pointermove@b");
}

/// `pointerevent_lostpointercapture_for_disconnected_node.html`: снятому элементу событие не идёт, его
/// получает документ — до остальных событий следующего движения (Blink `ElementRemoved`). Снят сам
/// элемент, его предок или он же в своём `gotpointercapture`: цель движения Blink выбрал до этого
/// события (`GetMouseEventTarget`), и `pointermove` ещё идёт снятому элементу.
#[test]
fn captured_element_removed() {
    for (when, change, want) in [
        ("pointermove", "a.remove()", "gotpointercapture@a pointermove@a lostpointercapture@document pointermove@body"),
        ("pointermove", "p.remove()", "gotpointercapture@a pointermove@a lostpointercapture@document pointermove@body"),
        ("gotpointercapture", "a.remove()", "gotpointercapture@a lostpointercapture@document pointermove@a pointermove@body"),
    ] {
        let mut p = load();
        ev(
            &mut p,
            &format!(
                "watch('pointermove ' + CAPTURE, a, document.body, document); \
                 a.addEventListener('pointerdown', e => a.setPointerCapture(e.pointerId)); \
                 a.addEventListener('{when}', () => {{ {change} }}, {{once: true}})"
            ),
        );
        down(&mut p, A);
        drag(&mut p, (200.0, 200.0));
        assert_eq!(ev(&mut p, "a.hasPointerCapture(1)"), "false");
        drag(&mut p, (201.0, 200.0));
        up(&mut p, (201.0, 200.0));
        assert_eq!(log(&mut p), want, "{change} в {when}");
    }
}

/// `pointerevent_setpointercapture_invalid_pointerid.html`, `…_disconnected.html`; тексты — Blink
/// `Element::setPointerCapture`.
#[test]
fn errors() {
    let mut p = load();
    ev(&mut p, "function err(f) { try { return String(f()) } catch (e) { return e.name + ': ' + e.message } }");
    for method in ["setPointerCapture", "releasePointerCapture"] {
        assert_eq!(
            ev(&mut p, &format!("err(() => a.{method}(-7))")),
            format!("NotFoundError: Failed to execute '{method}' on 'Element': No active pointer with the given id is found.")
        );
    }
    assert_eq!(ev(&mut p, "err(() => a.hasPointerCapture(-7))"), "false");
    ev(&mut p, "a.addEventListener('pointerdown', e => { a.remove(); log.push(err(() => a.setPointerCapture(e.pointerId)).split(':')[0]) })");
    down(&mut p, A);
    assert_eq!(log(&mut p), "InvalidStateError");
}

/// `pointerevent_capture_touch_and_release_at_got_capture.html`: захват, снятый в
/// `gotpointercapture`, действует до следующего события, `pointerout` приходит захватившему.
#[test]
fn touch_released_in_got_capture() {
    let mut p = load_framed();
    ev(
        &mut p,
        "watch('pointerdown', a); watch('pointerover pointermove pointerup pointerout ' + CAPTURE, b); \
         a.addEventListener('pointerdown', e => b.setPointerCapture(e.pointerId)); \
         b.addEventListener('gotpointercapture', e => b.releasePointerCapture(e.pointerId))",
    );
    touch(&mut p, MouseAction::Down, (20.0, 20.0));
    touch(&mut p, MouseAction::Move, (21.0, 21.0));
    touch(&mut p, MouseAction::Up, (21.0, 21.0));
    assert_eq!(
        log(&mut p),
        "pointerdown@a pointerover@b gotpointercapture@b pointermove@b lostpointercapture@b pointerout@b"
    );
}

/// Касание захвачено целью нажатия до `pointerdown`; `setPointerCapture` перехватывает сразу, в
/// `pointerup` — уже нет, а после него указателя нет (Blink `PointerEventManager::
/// SendTouchPointerEvent`, `SetPointerCapture`, `RemovePointer`).
#[test]
fn touch_capture() {
    let mut p = load_framed();
    ev(
        &mut p,
        "watch('pointerdown pointermove pointerup ' + CAPTURE, a, b); \
         const has = () => log.push([a, b].map(n => n.hasPointerCapture(id)).join()); \
         a.addEventListener('pointerdown', e => { id = e.pointerId; has(); b.setPointerCapture(id); has(); \
           a.releasePointerCapture(id); has() }); \
         b.addEventListener('pointerup', () => { a.setPointerCapture(id); has() })",
    );
    touch(&mut p, MouseAction::Down, (20.0, 20.0));
    assert_eq!(log(&mut p), "pointerdown@a true,false false,true false,true");
    touch(&mut p, MouseAction::Move, (60.0, 80.0));
    assert_eq!(log(&mut p), "gotpointercapture@b pointermove@b");
    touch(&mut p, MouseAction::Up, (60.0, 80.0));
    assert_eq!(log(&mut p), "pointerup@b false,true lostpointercapture@b");
    let after = ev(&mut p, "try { a.setPointerCapture(id) } catch (e) { e.name + ' ' + a.hasPointerCapture(id) }");
    assert_eq!(after, "NotFoundError false");
}

/// Снятый и возвращённый элемент захвата касания не сохраняет (Blink `PointerEventManager::
/// ElementRemoved`): `lostpointercapture` ему, дальше события — элементу под точкой.
#[test]
fn touch_captured_element_reinserted() {
    let mut p = load_framed();
    ev(
        &mut p,
        "watch('pointermove ' + CAPTURE, a, b); a.addEventListener('pointerdown', e => b.setPointerCapture(id = e.pointerId))",
    );
    touch(&mut p, MouseAction::Down, (20.0, 20.0));
    touch(&mut p, MouseAction::Move, (21.0, 20.0));
    assert_eq!(log(&mut p), "gotpointercapture@b pointermove@b");
    assert_eq!(ev(&mut p, "b.remove(); p.append(b); b.hasPointerCapture(id)"), "false");
    touch(&mut p, MouseAction::Move, (22.0, 20.0));
    assert_eq!(log(&mut p), "lostpointercapture@b pointermove@a");
}

/// `pointerevent_pointercapture_in_frame.html` (`?mouse`, `?touch`): захвативший элемент кадра получает
/// события и за краем кадра, в координатах кадра.
#[test]
fn capture_in_frame() {
    let mut p = load_framed();
    ev(&mut p, "f.contentWindow.eval(\"k.addEventListener('pointerdown', e => k.setPointerCapture(e.pointerId))\")");
    let want = "pointerdown@20,20 gotpointercapture@200,-130 pointermove@200,-130 pointerup@200,-130 lostpointercapture@200,-130";
    down(&mut p, (20.0, 170.0));
    drag(&mut p, (200.0, 20.0));
    up(&mut p, (200.0, 20.0));
    assert_eq!(ev(&mut p, "f.contentWindow.log.splice(0).join(' ')"), want, "мышь");
    touch(&mut p, MouseAction::Down, (20.0, 170.0));
    touch(&mut p, MouseAction::Move, (200.0, 20.0));
    touch(&mut p, MouseAction::Up, (200.0, 20.0));
    assert_eq!(ev(&mut p, "f.contentWindow.log.splice(0).join(' ')"), want, "касание");
}

/// Касание чужого кадра: в главном документе указатель активен, но захват не ставится, в кадре —
/// `NotFoundError` (Blink `EventHandler::IsPointerEventActive`, `DetermineActivePointerTrackerFrame`).
#[test]
fn touch_over_other_frame() {
    let mut p = load_framed();
    ev(
        &mut p,
        "function set(n) { try { n.setPointerCapture(id); return String(n.hasPointerCapture(id)) } catch (e) { return e.name } } \
         const k = f.contentDocument.getElementById('k'); \
         for (const n of [a, k]) n.addEventListener('pointerdown', e => { id = e.pointerId; log.push(set(a), set(k)) })",
    );
    for (at, want) in [((20.0, 170.0), "false true"), ((20.0, 20.0), "true NotFoundError")] {
        touch(&mut p, MouseAction::Down, at);
        touch(&mut p, MouseAction::Up, at);
        assert_eq!(log(&mut p), want, "{at:?}");
    }
}

/// Вторая кнопка при захвате: цель нажатия ищется по точке, но события получает захвативший
/// (Blink `ProcessCaptureAndPositionOfPointerEvent`; снято в Chrome 157).
#[test]
fn second_button_goes_to_captured() {
    let mut p = load();
    ev(
        &mut p,
        "watch('pointerdown pointermove pointerup mousedown mouseup mouseenter mouseleave ' + CAPTURE, a, b); \
         a.addEventListener('pointerdown', e => b.setPointerCapture(e.pointerId))",
    );
    hover(&mut p, A);
    down(&mut p, A);
    drag(&mut p, (22.0, 20.0));
    log(&mut p);
    send(&mut p, MouseAction::Down, (22.0, 20.0), MouseButton::Right, 3);
    assert_eq!(log(&mut p), "pointermove@b mousedown@b");
    send(&mut p, MouseAction::Up, (22.0, 20.0), MouseButton::Right, 1);
    assert_eq!(log(&mut p), "pointermove@b mouseup@b");
    up(&mut p, (22.0, 20.0));
    assert_eq!(log(&mut p), "pointerup@b mouseup@b lostpointercapture@b mouseleave@b mouseenter@a");
}
