#![forbid(unsafe_code)]
//! Наблюдение окна `--show` ([`untra_page::Watch`]): точки — те, что получила страница; пароли не
//! пишутся; кадр снимается по просьбе и только при смене картинки; странице наблюдение не видно.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{
    ActionKind, KeyAction, KeyInput, LoadOptions, MASK, MOD_CTRL, MouseAction, MouseButton, MouseInput, Page, PointerKind,
    RunLimits, RunOutcome, Watch, WheelInput,
};

fn profile() -> Arc<untra_profile::Profile> {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut profile = untra_profile::load(text).expect("пример профиля");
    profile.screen.refresh_rate = Some(60.0);
    Arc::new(profile)
}

fn start(html: &str, watch: Option<Arc<Watch>>) -> Page {
    let opts = LoadOptions { virtual_time: true, profile: Some(profile()), watch, ..LoadOptions::DEFAULT };
    Page::load_with(format!("<!DOCTYPE html>{html}").as_bytes(), opts).expect("загрузка")
}

fn load(html: &str, watch: Option<Arc<Watch>>) -> Page {
    let mut p = start(html, watch);
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(60) };
    p.forget_capture_costs_for_testing();
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p.forget_capture_costs_for_testing();
    p.serve_watch();
}

/// До конца тишины сети: её срок — по настоящим часам и при виртуальных часах страницы, а съём
/// перед близким сроком не начинается.
pub(crate) fn quiet(p: &mut Page) {
    for _ in 0..200 {
        p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(60) });
        if p.next_work().is_none() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("тишины сети нет");
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn mouse(p: &mut Page, action: MouseAction, x: f64, y: f64) {
    let (button, buttons) = match action {
        MouseAction::Move => (MouseButton::None, 0),
        MouseAction::Down => (MouseButton::Left, 1),
        MouseAction::Up => (MouseButton::Left, 0),
    };
    p.dispatch_mouse(&MouseInput { action, x, y, button, buttons, click_count: 1, modifiers: 0, force: None });
}

fn key(p: &mut Page, key: &str, text: &str, modifiers: u16) {
    let down = KeyInput { key: key.into(), text: text.into(), modifiers, ..press("") };
    p.dispatch_key(&down);
    p.dispatch_key(&KeyInput { action: KeyAction::KeyUp, text: String::new(), ..down });
}

fn press(key: &str) -> KeyInput {
    KeyInput {
        action: KeyAction::KeyDown,
        key: key.into(),
        code: String::new(),
        key_code: 0,
        text: key.into(),
        location: 0,
        repeat: false,
        modifiers: 0,
        commands: Vec::new(),
    }
}

fn typed(p: &mut Page, text: &str) {
    for c in text.chars() {
        key(p, &c.to_string(), &c.to_string(), 0);
    }
}

fn actions(w: &Watch) -> Vec<ActionKind> {
    w.state(0).actions.into_iter().map(|a| a.kind).collect()
}

fn text(s: &str) -> ActionKind {
    ActionKind::Text(s.into())
}

#[test]
fn points_are_those_the_page_received() {
    let w = Watch::new();
    let mut p = load(
        "<body style='margin:0;height:500px'><script>r = []; for (const t of ['mousemove', 'mousedown', 'mouseup'])
         addEventListener(t, e => r.push(`${e.type} ${e.clientX} ${e.clientY} ${e.buttons}`))</script>",
        Some(w.clone()),
    );
    for (a, x, y) in [(MouseAction::Move, 10.0, 20.0), (MouseAction::Move, 31.0, 44.0), (MouseAction::Down, 31.0, 44.0), (MouseAction::Up, 31.0, 44.0)] {
        mouse(&mut p, a, x, y);
    }
    let s = w.state(0);
    let seen: Vec<String> = s
        .pointer
        .iter()
        .map(|m| {
            let name = match m.kind {
                PointerKind::Move => "mousemove",
                PointerKind::Down(MouseButton::Left) => "mousedown",
                PointerKind::Up(MouseButton::Left) => "mouseup",
                k => panic!("{k:?}"),
            };
            format!("{name} {} {} {}", m.x, m.y, m.buttons)
        })
        .collect();
    assert_eq!(seen.join(","), ev(&mut p, "r.join()"));
    assert_eq!(seen.len(), 4);
    assert_eq!(s.cursor, Some((31.0, 44.0)));
    assert_eq!(actions(&w), [ActionKind::Click { x: 31.0, y: 44.0, button: MouseButton::Left }]);
    assert!(w.state(s.seq).pointer.is_empty(), "после последнего номера записей нет");
}

#[test]
fn typing_joins_and_named_keys_stand_apart() {
    let w = Watch::new();
    let mut p = load("<input id=q>", Some(w.clone()));
    ev(&mut p, "q.focus()");
    typed(&mut p, "при");
    let first = w.state(0);
    typed(&mut p, "вет");
    let next = w.state(first.seq);
    assert_eq!(next.actions.len(), 1);
    assert_eq!(next.actions[0].id, first.actions[0].id, "продолжение — то же действие");
    assert_eq!(next.actions[0].kind, text("привет"));
    key(&mut p, "a", "", MOD_CTRL);
    key(&mut p, "Enter", "\r", 0);
    p.insert_text("два");
    assert_eq!(actions(&w), [text("привет"), ActionKind::Key("Control+a".into()), ActionKind::Key("Enter".into()), text("два")]);
    p.insert_text(&"я".repeat(1000));
    let Some(ActionKind::Text(long)) = actions(&w).pop() else { panic!("текст") };
    assert_eq!(long.chars().count(), 201);
    assert!(long.ends_with('…'));
}

#[test]
fn secrets_are_never_written() {
    let w = Watch::new();
    let mut p = load(
        "<input id=u><input id=p type=password><input id=shown name=user_password><input id=c autocomplete=cc-csc>
         <input id=styled style='-webkit-text-security:disc'>
         <div id=host></div><iframe srcdoc='<input type=password autofocus>'></iframe>
         <input id=jump onkeydown='p.focus()'>
         <script>host.attachShadow({mode: 'closed'}).innerHTML = '<input type=password>'; root = null</script>",
        Some(w.clone()),
    );
    for id in ["p", "shown", "c", "styled"] {
        ev(&mut p, &format!("{id}.focus()"));
        typed(&mut p, "S3kr");
        key(&mut p, "Backspace", "", 0);
        p.insert_text("S3kr");
        ev(&mut p, "u.focus()");
        typed(&mut p, "ok");
    }
    let got = actions(&w);
    let want: Vec<ActionKind> = (0..8).map(|i| text(if i % 2 == 0 { MASK } else { "ok" })).collect();
    assert_eq!(got, want);
    // Фокус внутри закрытого дерева теней и кадра, без поля и переведённый самим нажатием.
    ev(&mut p, "const h = document.createElement('div'); document.body.append(h); const s = h.attachShadow({mode: 'closed'}); s.innerHTML = '<input type=password>'; s.firstChild.focus()");
    typed(&mut p, "S3kr");
    ev(&mut p, "const d = document.querySelector('iframe'); d.contentWindow.focus(); d.contentDocument.querySelector('input').focus()");
    typed(&mut p, "S3kr");
    ev(&mut p, "d2 = document.activeElement; d2.blur(); jump.focus()");
    typed(&mut p, "S");
    ev(&mut p, "document.activeElement.blur()");
    typed(&mut p, "S3kr");
    // `text` в отпускании клавиши, увод фокуса из пароля обратно, открытый глазком пароль.
    ev(&mut p, "p.onkeydown = () => u.focus(); p.focus()");
    p.dispatch_key(&KeyInput { action: KeyAction::KeyUp, ..press("S") });
    ev(&mut p, "u.onkeydown = () => { p.onkeydown = null; p.focus() }; p.oninput = () => u.focus(); u.focus()");
    p.dispatch_key(&press("S"));
    ev(&mut p, "u.onkeydown = p.oninput = null; e = document.createElement('input'); e.type = 'password'; document.body.append(e); e.focus()");
    p.insert_text("S3kr");
    ev(&mut p, "e.type = 'text'");
    let before = w.state(0).seq;
    p.insert_text("S3kr");
    assert_eq!(w.state(0).seq, before, "число нажатий не видно");
    let all = format!("{:?}", w.state(0));
    assert!(!all.contains("S3") && !all.contains("\"S\""), "{all}");
}

#[test]
fn wheel_steps_join() {
    let w = Watch::new();
    let mut p = load("<body style='height:5000px'>", Some(w.clone()));
    for _ in 0..3 {
        p.dispatch_wheel(&WheelInput { x: 5.0, y: 5.0, delta_x: 0.0, delta_y: 100.0, ticks_x: 0.0, ticks_y: -1.0, buttons: 0, modifiers: 0 });
    }
    assert_eq!(actions(&w), [ActionKind::Scroll { dx: 0.0, dy: 300.0 }]);
}

/// Прокручивать нечего: неуслышанное колесо — два щелчка, у слушающей страницы (хоть пассивно, хоть в тени) — десять.
#[test]
fn a_wheel_nobody_hears_stops_at_once() {
    const SHADOW: &str = "<div id=h style='height:600px'></div><script>h.attachShadow({mode: 'open'}).innerHTML = '<p style=\"height:600px\">x</p>'; h.shadowRoot.addEventListener('wheel', () => {})</script>";
    for (html, clicks) in [
        ("<p>short</p>", 2.0),
        ("<p>short</p><script>document.body.onclick = onscroll = () => {}</script>", 2.0),
        ("<p>short</p><script>addEventListener('wheel', () => {}, {passive: true})</script>", 10.0),
        ("<p>short</p><script>document.onmousewheel = () => {}</script>", 10.0),
        (SHADOW, 10.0),
    ] {
        let w = Watch::new();
        let mut p = load(html, Some(w.clone()));
        let mut a = p.actor(4).unwrap();
        let r = p.scroll(&mut a, 0.0, 3000.0).unwrap();
        assert!(!r.moved && r.end, "{html}: {r:?}");
        let turned: f32 = actions(&w).iter().map(|k| if let ActionKind::Scroll { dy, .. } = k { *dy } else { 0.0 }).sum();
        assert_eq!(turned, clicks * 100.0, "{html}");
    }
}

#[test]
fn frame_only_on_request_and_change() {
    let w = Watch::new();
    let mut p = load("<title>Имя</title><div id=d>x</div>", Some(w.clone()));
    quiet(&mut p);
    assert!(w.take_frame().is_none(), "без просьбы кадра нет");
    w.request_frame(400, 300);
    p.serve_watch();
    let f = w.take_frame().expect("кадр");
    let px = f.image.raster().expect("растр");
    assert!(px.width > 0 && px.width <= 400 && px.height <= 300 && f.max == (400, 300));
    assert_eq!(px.bgra.len(), (px.width * px.height * 4) as usize);
    let s = w.state(0);
    assert_eq!((s.title.as_str(), s.loading, f.generation), ("Имя", false, s.generation));
    assert!(s.viewport.0 > 0.0 && s.viewport.1 > 0.0);

    // Съём картинку не меняет: новая просьба ждёт.
    w.request_frame(400, 300);
    p.serve_watch();
    idle(&mut p);
    assert!(w.take_frame().is_none());
    // Циклу `requestAnimationFrame` без правок снимать нечего.
    ev(&mut p, "n = 0; (function f() { if (++n < 20) requestAnimationFrame(f) })()");
    idle(&mut p);
    assert_eq!(ev(&mut p, "n"), "20");
    assert!(w.take_frame().is_none());

    // Правка заказывает кадр страницы (ADR 142), и раскладки этого кадра окну достаточно.
    let mut last = f.generation;
    for change in [
        "d.textContent = 'y'",
        "d.style.color = 'red'",
        "document.body.append(Object.assign(document.createElement('input'), {id: 'i'}))",
        "i.value = 'z'",
        "d.style.height = '9000px'",
        "scrollTo(0, 700)",
    ] {
        ev(&mut p, change);
        idle(&mut p);
        assert!(w.state(0).generation > last, "картинка сменилась: {change}");
        let f = w.take_frame().unwrap_or_else(|| panic!("нет кадра: {change}"));
        assert_eq!(f.generation, w.state(0).generation, "{change}");
        last = f.generation;
        w.request_frame(400, 300);
    }
    // Анимация видна с кадра страницы.
    ev(&mut p, "d.animate([{opacity: 0}, {opacity: 1}], 1000)");
    idle(&mut p);
    assert!(w.take_frame().is_some());
    w.request_frame(400, 300);
    p.serve_watch();
    w.take_frame();
    w.request_frame(400, 300);
    p.serve_watch();
    assert!(w.take_frame().is_none());
    p.set_emulated_media("", vec![("prefers-color-scheme".into(), "dark".into())]);
    idle(&mut p);
    assert!(w.take_frame().is_some(), "эмуляция медиа");
}

#[test]
fn watch_outlives_the_page() {
    let w = Watch::new();
    let mut a = load("<title>A</title>", Some(w.clone()));
    let first = w.state(0);
    mouse(&mut a, MouseAction::Move, 3.0, 4.0);
    drop(a);
    let mut b = load("<title>B</title>", Some(w.clone()));
    w.request_frame(100, 100);
    idle(&mut b);
    let s = w.state(0);
    assert_eq!((first.title.as_str(), s.title.as_str()), ("A", "B"));
    assert!(s.generation > first.generation);
    assert_eq!(s.cursor, Some((3.0, 4.0)));
    assert!(w.take_frame().is_some());
    w.note(ActionKind::Navigate("https://u:pw@a.test/".into()));
    assert_eq!(actions(&w).pop(), Some(ActionKind::Navigate("https://a.test/".into())));
}

/// Всё, что страница может заметить: порядок событий и кадров, размеры, прокрутка, анимации.
const PROBE: &str = "<style>@font-face { font-family: F; src: url(data:font/woff2,x) }
  #t { width: 10px } #t.on { width: 200px } #late { font-family: F }
  @keyframes k { to { margin-left: 50px } } #a { animation: k 80ms }
  #bg { background: url(data:image/gif;base64,R0lGODlhAQABAAAAACw=) }</style>
  <meta http-equiv=Content-Security-Policy content=\"img-src 'none'\">
  <div id=t></div><div id=a>a</div><div id=bg>b</div><div id=s style='height:50px;overflow:auto'><div id=in style='height:900px'></div></div>
  <div id=tall style='height:4000px'></div>
  <script>
  r = []; const log = s => r.push(s);
  for (const e of ['scroll', 'scrollend', 'resize', 'animationstart', 'animationend', 'securitypolicyviolation', 'focusin', 'focusout'])
    document.addEventListener(e, x => log(e + ':' + (x.target.id || x.target.nodeName)), true);
  for (const e of ['loadingdone', 'loading']) document.fonts.addEventListener(e, () => log(e));
  new ResizeObserver(l => l.forEach(x => log('ro:' + x.target.id + x.contentRect.width))).observe(t);
  new IntersectionObserver(l => l.forEach(x => log('io:' + x.isIntersecting))).observe(tall);
  let n = 0; (function f() { log('raf'); if (++n < 12) requestAnimationFrame(f) })();
  setTimeout(() => { t.className = 'on' }, 30);
  setTimeout(() => { s.scrollTop = 800; scrollTo(0, 3000) }, 60);
  setTimeout(() => { document.getElementById('in').style.height = '100px'; tall.style.height = '10px'; log('late') }, 150);
  setTimeout(() => { bg.insertAdjacentHTML('afterend', '<p id=late>late</p>') }, 170);
  </script>";

#[test]
fn page_does_not_notice_frames() {
    let run = |watch: Option<Arc<Watch>>| {
        if let Some(w) = &watch {
            w.request_frame(640, 480);
        }
        let mut p = start(PROBE, watch.clone());
        let mut frames = 0;
        // По задаче: съём возможен между любыми двумя.
        for _ in 0..400 {
            p.forget_capture_costs_for_testing();
            let done = p.run_until_idle(RunLimits { max_tasks: 1, max_time: Duration::from_secs(60) }) == RunOutcome::Idle;
            p.forget_capture_costs_for_testing();
            p.serve_watch();
            if let Some(w) = &watch {
                frames += usize::from(w.take_frame().is_some());
                w.request_frame(640, 480);
            }
            if done {
                break;
            }
        }
        let end = ev(&mut p, "JSON.stringify([r, scrollY, s.scrollTop, t.offsetWidth, a.getBoundingClientRect().x, document.getAnimations().length, document.fonts.status, performance.now(), document.documentElement.outerHTML.length])");
        (end, frames)
    };
    let (plain, _) = run(None);
    let (watched, frames) = run(Some(Watch::new()));
    assert!(frames > 5, "кадров {frames}");
    assert!(plain.contains("animationend") && plain.contains("scrollend:s") && plain.contains("late"), "{plain}");
    assert_eq!(plain, watched);
}

/// Страница с частым таймером: правка заказывает кадр страницы (ADR 142), с его раскладки окно
/// показывает новую картинку и без чтения геометрии; страница съёма не замечает.
#[test]
fn busy_page_shows_each_edit_from_page_frames() {
    for (what, change) in [
        ("цвет", "d.style.color = `rgb(${n * 5 % 256}, 0, 0)`"),
        ("текст", "d.textContent = 'шаг ' + n"),
        ("текст и геометрия", "d.textContent = 'шаг ' + n; d.offsetWidth"),
    ] {
        let run = |watch: Option<Arc<Watch>>| {
            let html = format!(
                "<div id=d>текст</div><script>n = 0; r = []; \
                 t = setInterval(() => {{ n++; {change}; r.push(performance.now()); if (n == 100) clearInterval(t) }}, 50)</script>"
            );
            let mut p = start(&html, watch.clone());
            let mut pictures = std::collections::HashSet::new();
            while p.run_until_idle(RunLimits { max_tasks: 1, max_time: Duration::from_secs(60) }) != RunOutcome::Idle {
                let Some(w) = &watch else { continue };
                w.request_frame(640, 480);
                // Часы страницы виртуальные, а отдых после съёма — настоящий: шаг таймера длится столько же.
                std::thread::sleep(Duration::from_millis(50));
                if ev(&mut p, "n > 0 && n < 100") == "true" {
                    p.serve_watch();
                    if let Some(f) = w.take_frame() {
                        pictures.insert(f.image.raster().expect("растр").bgra);
                    }
                }
            }
            (ev(&mut p, "JSON.stringify([n, r])"), pictures.len())
        };
        let (plain, _) = run(None);
        let (watched, pictures) = run(Some(Watch::new()));
        assert_eq!(plain, watched, "{what}");
        assert!(plain.starts_with("[100,"), "{what}: {plain}");
        // Цены съёма настоящие: в debug под чужой нагрузкой они дороже срока. С подставной ценой
        // число кадров проверяет `watch::tests::capture_dearer_than_the_time_left_is_not_taken`.
        let least = if cfg!(debug_assertions) { 1 } else { 5 };
        assert!(pictures >= least, "{what}: разных картинок {pictures}");
    }
}

/// Сеть без ответов: `WebSocket` остаётся открываемым.
struct Silent;

impl untra_page::ResourceLoader for Silent {
    fn start(&self, _: untra_page::Request, _: untra_page::Reply) {}
    fn websocket(&self, _: untra_dom::WebSocketRequest, _: untra_dom::WebSocketEvents) -> untra_dom::WebSocketCommands {
        Box::new(|_| {})
    }
}

/// Частый таймер на настоящих часах, правка которого кадра не заказывает (ADR 142): своей раскладки
/// съём не считает ни на какой странице; кадры есть у той, что читает геометрию между правками.
#[test]
fn own_layout_is_never_taken() {
    let big = "<script>for (let i = 0; i < 400; i++) document.body.append(document.createElement('p'))</script>";
    for (what, extra, reads) in [
        ("обычная", "", false),
        ("читает геометрию", "<script>setTimeout(() => setInterval(() => d.offsetWidth, 50), 25)</script>", true),
        ("большая", big, false),
        ("воркер", "<script>w = new Worker('data:text/javascript,')</script>", false),
        ("WebSocket", "<script>w = new WebSocket('ws://a.test/')</script>", false),
    ] {
        let watch = Watch::new();
        let html = format!(
            "<!DOCTYPE html><div id=d>текст</div>{extra}<script>n = 0; \
             setInterval(() => {{ n++; d.dataset.n = n }}, 50)</script>"
        );
        let opts = LoadOptions { loader: Some(Arc::new(Silent)), profile: Some(profile()), watch: Some(watch.clone()), ..LoadOptions::DEFAULT };
        let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
        let (mut own, mut frames) = (0, 0);
        let end = std::time::Instant::now() + Duration::from_secs(3);
        while std::time::Instant::now() < end {
            p.run_until_idle(RunLimits { max_tasks: 1, max_time: Duration::from_millis(5) });
            // Кадр, снятый внутри шага, — с раскладки, готовой тогда: к проверке ниже не относится.
            frames += u32::from(watch.take_frame().is_some());
            let ready = p.capture_frame_for_testing(640, 480, untra_dom::CaptureLayout::Ready, &untra_dom::FrameShots::default()).expect("съём").is_some();
            watch.request_frame(640, 480);
            p.serve_watch();
            let shown = watch.take_frame().is_some();
            frames += u32::from(shown);
            own += u32::from(shown && !ready);
        }
        assert!(ev(&mut p, "n").parse::<u32>().unwrap() > 20, "{what}: таймер стоял");
        assert!(own == 0 && (frames > 0 || !reads), "{what}: своих раскладок {own}, кадров {frames}");
    }
}
