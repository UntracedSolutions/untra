//! Изолированные миры (ADR 060, CDP `Page.createIsolatedWorld`) и скрипты нового документа
//! (`Page.addScriptToEvaluateOnNewDocument`): свои обёртки и встроенные у мира, тот же DOM,
//! страница мира не видит; скрипт нового документа — до первого скрипта страницы; после
//! навигации (кадра и верхнего уровня) мир и скрипты действуют.
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_page::{Automation, ContextEvent, ContextId, FrameId, LoadOptions, Page, RunLimits, Url};

fn opts() -> LoadOptions {
    LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/page.html").expect("URL теста")),
        ..LoadOptions::DEFAULT
    }
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
}

fn load(html: &str) -> Page {
    load_auto(html, Automation::default())
}

fn load_auto(html: &str, a: Automation) -> Page {
    let mut p = Page::load_with_automation(html.as_bytes(), opts(), a).expect("загрузка");
    idle(&mut p);
    p
}

/// Страница с кадрами отрисовки: они идут только с частотой экрана профиля (ADR 042), а пересечения считает
/// обход кадра.
fn load_rendered(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut profile = untra_profile::load(text).expect("пример профиля");
    profile.screen.refresh_rate = Some(60.0);
    let opts = LoadOptions { profile: Some(Arc::new(profile)), ..opts() };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn ev_in(p: &mut Page, ctx: ContextId, src: &str) -> String {
    p.evaluate_in_world(ctx, src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Контекст мира `world` (`None` — главный) кадра `frame` среди живых.
fn context(p: &mut Page, frame: FrameId, world: Option<&str>) -> Option<ContextId> {
    p.enable_context_events()
        .into_iter()
        .find(|c| c.frame == frame && c.world.as_deref() == world)
        .map(|c| c.id)
}

/// Вложенный кадр: первый кадр с контекстом, кроме главного.
fn child_frame(p: &mut Page) -> FrameId {
    p.enable_context_events().into_iter().map(|c| c.frame).find(|f| *f != FrameId::MAIN).expect("вложенный кадр")
}

#[test]
fn own_wrappers_and_builtins() {
    let mut p = load(
        "<!DOCTYPE html><body><div id=a>text</div><script>
           var pageVar = 1;
           document.getElementById('a').expando = 'page';
           Array.prototype.pageExtra = 1;
         </script>",
    );
    let keys_before = ev(&mut p, "Object.getOwnPropertyNames(window).join()");
    let main = p.main_frame();
    let w = p.create_isolated_world(main, "util", true).expect("мир");
    assert_ne!(w, p.main_context());
    // Тот же мир кадра — тот же контекст.
    assert_eq!(p.create_isolated_world(main, "util", false).expect("мир"), w);
    // Тот же DOM, свои обёртки и встроенные.
    assert_eq!(
        ev_in(
            &mut p,
            w,
            "var a = document.getElementById('a');
             [a.textContent, String(a.expando), typeof pageVar, String([].pageExtra),
              a === document.querySelector('#a'), Object.getPrototypeOf(a) === HTMLDivElement.prototype,
              window === globalThis, document.defaultView === window, location.href].join('|')"
        ),
        "text|undefined|undefined|undefined|true|true|true|true|https://a.test/page.html"
    );
    // Правки мира: DOM виден странице, свойства обёрток и глобальные — нет.
    ev_in(
        &mut p,
        w,
        "document.getElementById('a').expando = 'world'; document.getElementById('a').title = 't';
         window.worldVar = 1; Array.prototype.worldExtra = 1; HTMLElement.prototype.worldProto = 1;",
    );
    assert_eq!(
        ev(
            &mut p,
            "(() => { const a = document.getElementById('a');
             return [a.expando, a.title, typeof worldVar, String([].worldExtra), String(a.worldProto)].join('|') })()"
        ),
        "page|t|undefined|undefined|undefined"
    );
    // Форма главного мира не изменилась.
    assert_eq!(ev(&mut p, "Object.getOwnPropertyNames(window).join()"), keys_before);
    // Глобальные мира живут между вызовами.
    assert_eq!(ev_in(&mut p, w, "worldVar + ':' + document.getElementById('a').expando"), "1:world");
}

#[test]
fn worlds_are_separate_by_name() {
    let mut p = load("<!DOCTYPE html><body>");
    let main = p.main_frame();
    let a = p.create_isolated_world(main, "a", false).expect("мир a");
    let b = p.create_isolated_world(main, "b", false).expect("мир b");
    assert_ne!(a, b);
    ev_in(&mut p, a, "document.body.mark = 'a'; var only = 'a'");
    assert_eq!(ev_in(&mut p, b, "String(document.body.mark) + '|' + typeof only"), "undefined|undefined");
    assert_eq!(ev_in(&mut p, a, "document.body.mark + '|' + only"), "a|a");
}

#[test]
fn page_events_reach_world_listeners() {
    let mut p = load("<!DOCTYPE html><body><button id=b></button>");
    let main = p.main_frame();
    let w = p.create_isolated_world(main, "util", true).expect("мир");
    ev_in(
        &mut p,
        w,
        "var got = []; document.getElementById('b').addEventListener('click', e => got.push(e.type + ':' + (e.target === document.getElementById('b'))))",
    );
    ev(&mut p, "document.getElementById('b').click()");
    assert_eq!(ev_in(&mut p, w, "got.join()"), "click:true");
}

#[test]
fn unknown_context_and_frame() {
    // Номер вложенного кадра другой страницы (на потоке одна страница за раз).
    let missing = {
        let mut q = load("<!DOCTYPE html><iframe></iframe>");
        child_frame(&mut q)
    };
    let mut p = load("<!DOCTYPE html><body>");
    let ctx = p.main_context();
    assert_eq!(ev_in(&mut p, ctx, "1 + 1"), "2");
    let err = p.create_isolated_world(missing, "x", false).unwrap_err();
    assert_eq!(err, "No frame for given id found");
    let w = p.create_isolated_world(FrameId::MAIN, "x", false).expect("мир");
    assert!(w.get() > ctx.get());
}

#[test]
fn init_script_runs_before_page_scripts() {
    let mut a = Automation::default();
    a.add_script("window.first = document.readyState + ':' + document.documentElement + ':' + typeof late", None);
    a.add_script("window.second = window.first + '+'", Some(""));
    let mut p = load_auto(
        "<!DOCTYPE html><script>var seen = window.second; var late = 1;</script>",
        a,
    );
    assert_eq!(ev(&mut p, "seen"), "loading:null:undefined+");
}

#[test]
fn init_script_in_world() {
    let mut a = Automation::default();
    a.add_script("window.inWorld = document.readyState; document.marker = 'w'", Some("util"));
    let mut p = load_auto("<!DOCTYPE html><script>var seen = typeof inWorld + ':' + String(document.marker)</script>", a);
    assert_eq!(ev(&mut p, "seen"), "undefined:undefined");
    let w = context(&mut p, FrameId::MAIN, Some("util")).expect("контекст мира скрипта");
    assert_eq!(ev_in(&mut p, w, "inWorld + ':' + document.marker"), "loading:w");
}

#[test]
fn init_script_not_in_current_document_and_removal() {
    let mut p = load("<!DOCTYPE html><body>");
    let id = p.add_script_to_evaluate_on_new_document("window.injected = 1", None);
    let gone = p.add_script_to_evaluate_on_new_document("window.removed = 1", None);
    assert!(gone.get() > id.get());
    assert_eq!(ev(&mut p, "typeof injected"), "undefined");
    p.remove_script_to_evaluate_on_new_document(gone).expect("снят");
    assert_eq!(p.remove_script_to_evaluate_on_new_document(gone).unwrap_err(), "Script not found");
    let auto = p.automation();
    assert_eq!(auto.scripts().len(), 1);
    drop(p);
    let mut q = load_auto("<!DOCTYPE html><script>var seen = typeof injected + typeof removed</script>", auto);
    assert_eq!(ev(&mut q, "seen"), "numberundefined");
}

#[test]
fn init_script_error_is_uncaught() {
    let mut a = Automation::default();
    a.add_script(
        "window.seenErr = []; addEventListener('error', e => seenErr.push([e.message, e.filename, e.lineno, e.colno, e.error].join('|')))",
        None,
    );
    a.add_script("Promise.resolve().then(() => window.micro = 1); throw new Error('init')", None);
    a.add_script("window.after = typeof micro", None);
    let mut p = load_auto("<!DOCTYPE html><script>var seen = after + ':' + seenErr.join(',')</script>", a);
    assert_eq!(ev(&mut p, "seen"), "number:Uncaught Error: init||1|49|Error: init");
    assert!(p.errors().messages.iter().any(|m| m == "Uncaught Error: init"));
}

#[test]
fn init_script_error_canceled_not_logged() {
    let mut a = Automation::default();
    a.add_script("onerror = () => true", None);
    a.add_script("throw new Error('quiet')", None);
    let p = load_auto("<!DOCTYPE html><body>", a);
    assert!(!p.errors().messages.iter().any(|m| m.contains("quiet")));
}

#[test]
fn init_script_error_in_world_only_to_its_listeners() {
    let mut a = Automation::default();
    a.add_script("window.mainErr = ''; addEventListener('error', e => mainErr += 'L' + e.message); onerror = m => { mainErr += 'H' + m }", None);
    a.add_script(
        "window.worldErr = ''; addEventListener('error', e => worldErr += e.message + '|' + (e.error instanceof Error) + '|' + (window.event === e) + ';')",
        Some("util"),
    );
    a.add_script("throw new Error('w')", Some("util"));
    let mut p = load_auto("<!DOCTYPE html><script>throw new Error('m')</script>", a);
    let w = context(&mut p, FrameId::MAIN, Some("util")).expect("контекст мира скрипта");
    assert_eq!(ev(&mut p, "mainErr"), "LUncaught Error: mHUncaught Error: m");
    assert_eq!(ev_in(&mut p, w, "worldErr"), "Uncaught Error: w|true|true;");
    assert!(p.errors().messages.iter().any(|m| m == "Uncaught Error: w"));
}

#[test]
fn error_event_of_other_world_hidden() {
    let mut a = Automation::default();
    a.add_script("window.seen = ''; addEventListener('error', () => seen += 'W')", Some("util"));
    let mut p = load_auto("<!DOCTYPE html><body>", a);
    let w = context(&mut p, FrameId::MAIN, Some("util")).expect("контекст мира");
    // Главный мир: своё `ErrorEvent` слушатели мира не получают, `Event` — получают.
    ev(&mut p, "dispatchEvent(new ErrorEvent('error', { error: 1 })); dispatchEvent(new Event('error')); ''");
    assert_eq!(ev_in(&mut p, w, "seen"), "W");
    // Мир: своё `ErrorEvent` слушатели главного мира не получают, `Event` — получают.
    ev(&mut p, "window.got = ''; addEventListener('error', () => got += 'M'); ''");
    ev_in(&mut p, w, "dispatchEvent(new ErrorEvent('error')); dispatchEvent(new Event('error')); ''");
    assert_eq!(ev(&mut p, "got"), "M");
    assert_eq!(ev_in(&mut p, w, "seen"), "WWW");
}

#[test]
fn top_navigation_keeps_worlds_and_scripts() {
    let mut p = load("<!DOCTYPE html><body>");
    let old = p.create_isolated_world(FrameId::MAIN, "util", true).expect("мир");
    p.add_script_to_evaluate_on_new_document("window.mark = 'init'", None);
    p.add_script_to_evaluate_on_new_document("window.worldMark = location.pathname", Some("util"));
    let auto = p.automation();
    assert_eq!(auto.worlds(), &[("util".to_owned(), true)]);
    drop(p);
    let mut q = load_auto("<!DOCTYPE html><script>var seen = window.mark + ':' + typeof worldMark</script>", auto);
    assert_eq!(ev(&mut q, "seen"), "init:undefined");
    let contexts = q.enable_context_events();
    // Номера контекстов вкладки не повторяются.
    assert!(contexts.iter().all(|c| c.id.get() > old.get()));
    let main = contexts.iter().find(|c| c.world.is_none()).expect("главный мир");
    assert_eq!((main.frame, main.origin.as_str()), (FrameId::MAIN, "https://a.test"));
    let util: Vec<_> = contexts.iter().filter(|c| c.world.as_deref() == Some("util")).collect();
    assert_eq!(util.len(), 1);
    assert_eq!(ev_in(&mut q, util[0].id, "worldMark"), "/page.html");
}

#[test]
fn frame_gets_scripts_and_worlds() {
    let mut a = Automation::default();
    a.add_script("window.injected = 'yes'", None);
    let mut p = load_auto("<!DOCTYPE html><body>", a);
    let w = p.create_isolated_world(FrameId::MAIN, "util", true).expect("мир");
    assert_eq!(p.enable_context_events().len(), 2);
    assert!(p.take_context_events().is_empty());
    // Кадр, подключённый скриптом: начальный пустой документ получает скрипт сразу; контекст мира
    // главного кадра в подкадре не объявлен (Blink создаёт его по обращению).
    assert_eq!(
        ev(
            &mut p,
            "var f = document.createElement('iframe'); document.body.appendChild(f);
             f.contentWindow.injected"
        ),
        "yes"
    );
    let events = p.take_context_events();
    let created: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            ContextEvent::Created(c) => Some(c.clone()),
            ContextEvent::Destroyed(_) => None,
        })
        .collect();
    assert_eq!(created.len(), 1, "{events:?}");
    let frame = created[0].frame;
    assert_ne!(frame, FrameId::MAIN);
    assert_eq!((created[0].world.as_deref(), created[0].origin.as_str()), (None, "https://a.test"));
    assert!(context(&mut p, frame, Some("util")).is_none());
    // Мир кадра: свой контекст, тот же DOM кадра; окна кадров в мире — прокси мира.
    let fw = p.create_isolated_world(frame, "util", true).expect("мир кадра");
    let events = p.take_context_events();
    assert!(
        matches!(&events[..], [ContextEvent::Created(c)] if c.id == fw && c.frame == frame && c.origin == "https://a.test"),
        "{events:?}"
    );
    assert_eq!(p.create_isolated_world(frame, "util", true), Ok(fw));
    assert!(p.take_context_events().is_empty());
    assert_eq!(
        ev_in(&mut p, fw, "typeof injected + ':' + (parent.document === top.document) + ':' + location.href"),
        "undefined:true:about:blank"
    );
    ev_in(&mut p, w, "window.topWorld = 1");
    assert_eq!(
        ev_in(&mut p, w, "var fw = document.querySelector('iframe').contentWindow; fw.parent === window"),
        "true"
    );
    assert_eq!(ev_in(&mut p, fw, "parent.topWorld"), "1");
    // Снятие кадра снимает его контексты.
    ev(&mut p, "f.remove()");
    let events = p.take_context_events();
    assert!(
        events.iter().filter(|e| matches!(e, ContextEvent::Destroyed(_))).count() == 2,
        "{events:?}"
    );
    assert_eq!(
        p.evaluate_in_world(fw, "1").unwrap_err(),
        "Cannot find context with specified id"
    );
}

#[test]
fn frame_navigation_recreates_world() {
    let mut p = load("<!DOCTYPE html><body><iframe id=f srcdoc='<p>one</p>'></iframe>");
    let frame = child_frame(&mut p);
    let w1 = p.create_isolated_world(frame, "util", true).expect("мир кадра");
    assert_eq!(ev_in(&mut p, w1, "window.flag = 1; document.body.textContent"), "one");
    p.add_script_to_evaluate_on_new_document("window.inj = location.href", None);
    p.add_script_to_evaluate_on_new_document("window.worldInj = document.readyState", Some("util"));
    p.take_context_events();
    ev(
        &mut p,
        "var proxy = document.getElementById('f').contentWindow;
         document.getElementById('f').srcdoc = '<p>two</p><script>parent.seen = inj + \":\" + typeof worldInj</script>'",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "seen + ':' + (proxy === document.getElementById('f').contentWindow)"), "about:srcdoc:undefined:true");
    let events = p.take_context_events();
    let destroyed = events.iter().filter(|e| matches!(e, ContextEvent::Destroyed(_))).count();
    assert!(events.contains(&ContextEvent::Destroyed(w1)), "{events:?}");
    assert_eq!(destroyed, 2, "{events:?}");
    let w2 = context(&mut p, frame, Some("util")).expect("мир нового документа");
    assert_ne!(w1, w2);
    assert_eq!(
        p.evaluate_in_world(w1, "1").unwrap_err(),
        "Cannot find context with specified id"
    );
    assert_eq!(
        ev_in(&mut p, w2, "typeof flag + ':' + worldInj + ':' + document.body.firstChild.textContent + ':' + typeof inj"),
        "undefined:loading:two:undefined"
    );
    // Главный мир кадра — по номеру контекста.
    let main = context(&mut p, frame, None).expect("главный мир кадра");
    assert_eq!(ev_in(&mut p, main, "inj"), "about:srcdoc");
}

/// Наблюдатель за `#t` в своём контексте: вызовы обработчика — в `calls`.
const WATCH: &str = "var t = document.getElementById('t'), calls = [];
    var io = new IntersectionObserver(function (e, o) {
      calls.push([e.length, e[0].target === t, e[0] instanceof IntersectionObserverEntry, e[0].isIntersecting,
        o === io, this === io].join());
    });
    io.observe(t); ''";

/// Мир главного кадра: записи — его обработчику, по одному разу.
#[test]
fn intersection_observer_of_a_main_frame_world() {
    let mut p = load_rendered("<!DOCTYPE html><body><p id=t>t</p>");
    let main = p.main_frame();
    let w = p.create_isolated_world(main, "util", true).expect("мир");
    ev_in(&mut p, w, WATCH);
    idle(&mut p);
    assert_eq!(ev_in(&mut p, w, "calls.join('|')"), "1,true,true,true,true,true");
    assert_eq!(ev(&mut p, "typeof calls"), "undefined");
}

/// Страница кадра: свой обработчик и функция вершины. У второй окно наблюдателя и окно функции разные:
/// задача — в очереди окна наблюдателя, записи оборачиваются в контексте функции.
#[test]
fn intersection_observer_of_a_frame_page() {
    let mut p = load_rendered("<!DOCTYPE html><body><iframe srcdoc='<p id=t>t</p>'></iframe>");
    let frame = child_frame(&mut p);
    let main = context(&mut p, frame, None).expect("главный мир кадра");
    ev_in(&mut p, main, WATCH);
    ev(
        &mut p,
        "var calls = [];
         var io = new frames[0].IntersectionObserver((e, o) => {
           calls.push([e.length, e[0] instanceof IntersectionObserverEntry, o === io].join());
         });
         io.observe(frames[0].document.getElementById('t')); ''",
    );
    idle(&mut p);
    assert_eq!(ev_in(&mut p, main, "calls.join('|')"), "1,true,true,true,true,true");
    assert_eq!(ev(&mut p, "calls.join('|')"), "1,true,true");
}

/// Наблюдатели трёх миров одного кадра: каждому — свои записи, по одному разу на перемену.
#[test]
fn intersection_observers_of_every_frame_world() {
    let mut p = load_rendered("<!DOCTYPE html><body><iframe srcdoc='<p id=t>t</p>'></iframe>");
    let frame = child_frame(&mut p);
    let one = p.create_isolated_world(frame, "one", true).expect("мир кадра");
    let two = p.create_isolated_world(frame, "two", true).expect("мир кадра");
    let main = context(&mut p, frame, None).expect("главный мир кадра");
    for c in [one, two, main] {
        ev_in(&mut p, c, WATCH);
    }
    idle(&mut p);
    for c in [one, two, main] {
        assert_eq!(ev_in(&mut p, c, "calls.splice(0).join('|')"), "1,true,true,true,true,true");
    }
    // Снятый наблюдатель одного мира остальным не мешает.
    ev_in(&mut p, two, "io.disconnect(); ''");
    ev_in(&mut p, main, "t.style.display = 'none'; ''");
    idle(&mut p);
    assert_eq!(ev_in(&mut p, one, "calls.join('|')"), "1,true,true,false,true,true");
    assert_eq!(ev_in(&mut p, two, "calls.join('|')"), "");
    assert_eq!(ev_in(&mut p, main, "calls.join('|')"), "1,true,true,false,true,true");
}

/// Обработчик одного мира снял кадр: обработчик другого мира из той же пачки не вызывается
/// (Blink `IsCallbackFunctionRunnable`).
#[test]
fn intersection_observer_removes_its_frame() {
    for remove in [false, true] {
        let mut p = load_rendered("<!DOCTYPE html><body><iframe srcdoc='<p id=t>t</p>'></iframe>");
        ev(&mut p, "document.documentElement.setAttribute('seen', ''); ''");
        let frame = child_frame(&mut p);
        for name in ["one", "two"] {
            let w = p.create_isolated_world(frame, name, true).expect("мир кадра");
            ev_in(
                &mut p,
                w,
                &format!(
                    "var root = top.document.documentElement, host = frameElement;
                     new IntersectionObserver(() => {{
                       root.setAttribute('seen', root.getAttribute('seen') + '{name};');
                       if ({remove}) host.remove();
                     }}).observe(document.getElementById('t')); ''"
                ),
            );
        }
        idle(&mut p);
        let seen = if remove { "one;" } else { "one;two;" };
        assert_eq!(ev(&mut p, "document.documentElement.getAttribute('seen')"), seen);
    }
}

#[test]
fn world_promise_and_json() {
    let mut p = load("<!DOCTYPE html><body>");
    let w = p.create_isolated_world(FrameId::MAIN, "util", true).expect("мир");
    assert_eq!(ev_in(&mut p, w, "new Promise(r => setTimeout(() => r(document.body.tagName), 10))"), "BODY");
    assert_eq!(
        p.evaluate_json_in_world(w, "({a: [1, 'x']})", false).expect("JSON"),
        untra_page::Evaluated::Json("{\"a\":[1,\"x\"]}".into())
    );
}

#[test]
fn world_wrappers_survive_gc() {
    let mut p = load("<!DOCTYPE html><body><p id=x></p><iframe srcdoc='<b>in</b>'></iframe>");
    let w = p.create_isolated_world(FrameId::MAIN, "util", true).expect("мир");
    ev_in(&mut p, w, "document.getElementById('x').mine = 'kept'; var fdoc = frames[0].document");
    p.collect_garbage_precise();
    assert_eq!(
        ev_in(&mut p, w, "document.getElementById('x').mine + ':' + (fdoc === frames[0].document) + ':' + fdoc.body.textContent"),
        "kept:true:in"
    );
    ev(&mut p, "document.querySelector('iframe').remove()");
    p.collect_garbage_precise();
    assert_eq!(ev_in(&mut p, w, "frames.length + ':' + fdoc.body.textContent"), "0:in");
}

/// Кадр с глобалом страницы и её `onerror`; второй итог — его мир инструмента.
fn framed(mut p: Page) -> (Page, ContextId, ContextId) {
    let frame = child_frame(&mut p);
    let w = p.create_isolated_world(frame, "util", true).expect("мир кадра");
    let main = context(&mut p, frame, None).expect("главный мир кадра");
    ev_in(&mut p, main, "window.pageVar = 1; window.pageErrors = 0; onerror = () => { pageErrors++ }; ''");
    ev_in(&mut p, w, "var got = [], errors = 0; addEventListener('error', () => { errors++ }); ''");
    (p, main, w)
}

/// Записи наблюдателя мира кадра доставляются его обработчику в его мире, хотя собраны обходом
/// отрисовки вершины (Blink: задача — в очереди окна наблюдателя, вызов — в контексте функции).
#[test]
fn intersection_observer_of_a_frame_world() {
    let (mut p, main, w) = framed(load_rendered("<!DOCTYPE html><body><iframe srcdoc='<p id=t>t</p>'></iframe>"));
    ev_in(
        &mut p,
        w,
        "var t = document.getElementById('t');
         var io = new IntersectionObserver(function (entries, o) {
           got.push([typeof pageVar, Object.getPrototypeOf(entries) === Array.prototype,
             entries[0] instanceof IntersectionObserverEntry, entries[0].target === t, entries[0].isIntersecting,
             o === io, this === io].join());
           throw new Error('свой');
         });
         io.observe(t); ''",
    );
    idle(&mut p);
    assert_eq!(ev_in(&mut p, w, "got.join('|') + ' ' + errors"), "undefined,true,true,true,true,true,true 1");
    assert_eq!(ev_in(&mut p, main, "String(pageErrors)"), "0");
    // Следующие записи — тоже.
    ev_in(&mut p, w, "t.style.display = 'none'; ''");
    idle(&mut p);
    assert_eq!(ev_in(&mut p, w, "got.length + ' ' + got[1].split(',')[4]"), "2 false");
}

/// Кадр снят обработчиком вершины до доставки: обработчик мира кадра не вызывается.
#[test]
fn intersection_observer_of_a_closed_frame_world() {
    for remove in [false, true] {
        let (mut p, _, w) = framed(load_rendered("<!DOCTYPE html><body><p id=a>a</p><iframe srcdoc='<p id=t>t</p>'></iframe>"));
        ev_in(
            &mut p,
            w,
            "var root = top.document.documentElement;
             new IntersectionObserver(() => root.setAttribute('seen', root.getAttribute('seen') + 'F'))
               .observe(document.getElementById('t')); ''",
        );
        ev(
            &mut p,
            &format!(
                "document.documentElement.setAttribute('seen', '');
                 new IntersectionObserver(() => {{
                   document.documentElement.setAttribute('seen', document.documentElement.getAttribute('seen') + 'T');
                   if ({remove}) document.querySelector('iframe').remove();
                 }}).observe(document.getElementById('a')); ''"
            ),
        );
        idle(&mut p);
        assert_eq!(ev(&mut p, "document.documentElement.getAttribute('seen')"), if remove { "T" } else { "TF" });
    }
}

/// То же у `PerformanceObserver`: запись поставлена своим кодом мира, страницей кадра и функцией
/// вершины (текущий контекст — вершины).
#[test]
fn performance_observer_of_a_frame_world() {
    let (mut p, main, w) = framed(load("<!DOCTYPE html><body><iframe srcdoc='<p>t</p>'></iframe>"));
    ev_in(
        &mut p,
        w,
        "var po = new PerformanceObserver(function (list, o, options) {
           got.push([typeof pageVar, list.getEntries().map(e => e.name).join('+'), list instanceof PerformanceObserverEntryList,
             o === po, this === po, Object.getPrototypeOf(options) === Object.prototype].join());
           throw new Error('свой');
         });
         po.observe({ type: 'mark' }); ''",
    );
    let seen = |p: &mut Page| {
        idle(p);
        ev_in(p, w, "got.splice(0).join('|')")
    };
    ev_in(&mut p, w, "performance.mark('world'); ''");
    assert_eq!(seen(&mut p), "undefined,world,true,true,true,true");
    ev_in(&mut p, main, "performance.mark('page'); ''");
    assert_eq!(seen(&mut p), "undefined,page,true,true,true,true");
    ev(&mut p, "performance.mark.call(frames[0].performance, 'top'); ''");
    assert_eq!(seen(&mut p), "undefined,top,true,true,true,true");
    assert_eq!(ev_in(&mut p, w, "String(errors)"), "3");
    assert_eq!(ev_in(&mut p, main, "String(pageErrors)"), "0");
}
