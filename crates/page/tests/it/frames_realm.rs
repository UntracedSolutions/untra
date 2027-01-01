//! Realm обёрток через границу кадра (ADR 039): событие оборачивается в realm цели, запись
//! `MutationObserver` и `frameElement` — в realm получателя, а не текущего контекста.
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load_html(html: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/dir/page.html").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits {
        max_tasks: 1000,
        max_time: Duration::from_secs(5),
    });
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn listener_from_frame_gets_event_of_target_realm() {
    let mut p = load_html("<!DOCTYPE html><body><iframe></iframe>");
    // Событие создаёт движок (`click()`), готовой обёртки нет: realm — цели (DOM «fire an event», шаг 2;
    // js_based_event_listener.cc:119); снято в Chrome 157.
    let r = ev(
        &mut p,
        "var w = document.querySelector('iframe').contentWindow;
         document.body.addEventListener('click', w.Function('e', 'window.got = [e instanceof Event, this instanceof top.Node].join()'));
         document.body.click();
         w.got",
    );
    // Цель уже обёрнута (родителем) — готовая обёртка не меняет realm.
    assert_eq!(r, "false,true", "{r}");
}

#[test]
fn event_is_parent_event_for_frame_listener() {
    let mut p = load_html("<!DOCTYPE html><body><iframe></iframe>");
    let r = ev(
        &mut p,
        "var w = document.querySelector('iframe').contentWindow;
         document.body.addEventListener('click', w.Function('e', 'window.parentEvent = e instanceof top.Event'));
         document.body.click();
         String(w.parentEvent)",
    );
    assert_eq!(r, "true", "{r}");
}

#[test]
fn mutation_records_come_from_callback_realm() {
    let mut p = load_html("<!DOCTYPE html><body><iframe></iframe>");
    ev(
        &mut p,
        "var w = document.querySelector('iframe').contentWindow;
         var cb = w.Function('recs', 'window.out = [recs instanceof Array, recs[0] instanceof MutationRecord, recs[0] instanceof top.MutationRecord, recs[0].target instanceof Node, recs[0].target instanceof top.Node].join()');
         new MutationObserver(cb).observe(document.body, { childList: true });
         document.body.appendChild(document.createElement('b'));",
    );
    p.run_until_idle(RunLimits {
        max_tasks: 100,
        max_time: Duration::from_secs(1),
    });
    // Запись — MutationRecord кадра. Массив создаёт движок в текущем контексте доставки.
    let r = ev(&mut p, "document.querySelector('iframe').contentWindow.out");
    let parts: Vec<&str> = r.split(',').collect();
    assert_eq!(parts[1..3], ["true", "false"], "{r}");
}

#[test]
fn frame_element_belongs_to_parent_realm() {
    let mut p = load_html("<!DOCTYPE html><body><iframe></iframe>");
    let r = ev(
        &mut p,
        "var w = document.querySelector('iframe').contentWindow;
         var el = w.Function('return window.frameElement')();
         [el instanceof HTMLIFrameElement, el instanceof w.HTMLIFrameElement, el === document.querySelector('iframe')].join()",
    );
    assert_eq!(r, "true,false,true", "{r}");
}

/// Регрессия (проходила и до правок): `V8NodeFilter` оборачивает узел-аргумент `acceptNode` в
/// realm колбэка, если у узла ещё нет обёртки.
#[test]
fn regression_node_filter_from_frame_gets_unwrapped_node_in_its_realm() {
    let mut p = load_html("<!DOCTYPE html><body><iframe></iframe><i id=i><b></b></i>");
    let r = ev(
        &mut p,
        "var w = document.querySelector('iframe').contentWindow;
         var f = w.Function('n', 'window.out = [n instanceof Node, n instanceof top.Node].join(); return 1');
         var root = document.getElementById('i'); document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT, f).nextNode();
         var o = { acceptNode: w.Function('n', 'window.out2 = [n instanceof Node, n instanceof top.Node].join(); return 1') };
         var it = document.createNodeIterator(document.getElementById('i'), NodeFilter.SHOW_ELEMENT, o); it.nextNode(); it.nextNode();
         [w.out, w.out2].join('|')",
    );
    assert_eq!(r, "true,false|true,false", "{r}");
}

/// HTML «current event»: `window.event` ставится у окна realm слушателя, а не у окна отправки.
#[test]
fn window_event_is_set_on_listener_realm_window() {
    let mut p = load_html("<!DOCTYPE html><body><iframe></iframe>");
    let r = ev(
        &mut p,
        "var w = document.querySelector('iframe').contentWindow;
         document.body.addEventListener('click', w.Function('e', 'window.inner = [window.event === e, top.event === undefined].join()'));
         document.body.addEventListener('click', () => { window.outer = String(window.event) });
         document.body.click();
         [w.inner, String(w.event), outer].join('|')",
    );
    assert_eq!(r, "true,true|undefined|[object PointerEvent]", "{r}");
}

/// Realm берётся от самого объекта-колбэка, не от метода `handleEvent`; геттер читается один раз.
#[test]
fn window_event_for_handle_event_object_from_frame() {
    let mut p = load_html("<!DOCTYPE html><body><iframe></iframe>");
    let r = ev(
        &mut p,
        "var w = document.querySelector('iframe').contentWindow;
         var reads = 0;
         var o = w.Object();
         Object.defineProperty(o, 'handleEvent', { get() { reads++; return w.Function('e', 'window.inner = [window.event === e, top.event === undefined].join()'); } });
         document.body.addEventListener('click', o);
         document.body.click();
         [w.inner, String(w.event), reads].join('|')",
    );
    assert_eq!(r, "true,true|undefined|1", "{r}");
}

/// Объект-колбэк из кадра, `handleEvent` — функция верхнего окна: `window.event` ставится у окна
/// кадра (realm объекта), у верхнего — нет.
#[test]
fn window_event_for_frame_object_with_top_handle_event() {
    let mut p = load_html("<!DOCTYPE html><body><iframe></iframe>");
    let r = ev(
        &mut p,
        "var w = document.querySelector('iframe').contentWindow;
         var o = w.Object();
         o.handleEvent = function (e) { window.inner = [w.event === e, window.event === undefined].join(); };
         document.body.addEventListener('click', o);
         document.body.click();
         [inner, String(w.event), String(window.event)].join('|')",
    );
    assert_eq!(r, "true,true|undefined|undefined", "{r}");
}

/// Подмена `constructor` у функции не меняет определение окна слушателя.
#[test]
fn window_event_ignores_constructor_override() {
    let mut p = load_html("<!DOCTYPE html><body><iframe></iframe>");
    let r = ev(
        &mut p,
        "var w = document.querySelector('iframe').contentWindow;
         var f = w.Function('e', 'window.inner = String(window.event === e) + String(top.event)');
         f.constructor = top.Function;
         document.body.addEventListener('click', f);
         document.body.click();
         [w.inner, String(top.event)].join('|')",
    );
    assert_eq!(r, "trueundefined|undefined", "{r}");
}
