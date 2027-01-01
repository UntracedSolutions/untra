//! Обёртка события у каждого мира своя (Blink `JSBasedEventListener::Invoke`: `js_event` берётся
//! заново для мира слушателя, js_based_event_listener.cc:119-166): свойство одного мира другому
//! не видно, `instanceof Event` верно в каждом, а в одном мире объект один и тот же, даже когда
//! между его слушателями сработал слушатель другого мира. Ожидания сняты с Chrome for Testing 157
//! (`Page.createIsolatedWorld`).
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{ContextId, LoadOptions, Page, RunLimits, Url};

fn load(html: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/page.html").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn ev_in(p: &mut Page, ctx: ContextId, src: &str) -> String {
    p.evaluate_in_world(ctx, src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Страница сценария.
const PAGE: &str = r#"<!DOCTYPE html><body><button id=b></button><button id=c></button><script>var log = [], first = null, log2 = [], first2 = null;</script>"#;

/// Главный, служебный, главный, служебный, главный на одном узле (функции и `handleEvent`).
const MAIN_1: &str = r#"const b = document.getElementById('b'); b.addEventListener('click', e => { first = e; e.mark = 'main'; log.push('M1'); })"#;
const WORLD_1: &str = r#"var wlog = [], wfirst = null; document.getElementById('b').addEventListener('click', e => { wfirst = e; wlog.push(['W1', e instanceof Event, String(e.mark), e.type].join(':')); e.wmark = 'w'; })"#;
const MAIN_2: &str = r#"document.getElementById('b').addEventListener('click', { handleEvent(e) { log.push(['M2', e === first, e.mark, String(e.wmark), e instanceof Event].join(':')); } })"#;
const WORLD_2: &str = r#"document.getElementById('b').addEventListener('click', { handleEvent(e) { wlog.push(['W2', e === wfirst, e.wmark, String(e.mark)].join(':')); } })"#;
const MAIN_3: &str = r#"document.getElementById('b').addEventListener('click', e => log.push(['M3', e === first, e.mark, String(e.wmark)].join(':')))"#;

/// Обратный порядок и обработчик атрибута (мир — главный): служебный, атрибут, служебный, главный.
const WORLD_A: &str = r#"var wlog2 = [], wfirst2 = null; document.getElementById('c').addEventListener('click', e => { wfirst2 = e; wlog2.push(['W1', e instanceof Event, String(e.mark)].join(':')); e.wmark = 'w'; })"#;
const ATTR: &str = r#"document.getElementById('c').setAttribute('onclick', "first2 = event; event.mark = 'main'; log2.push(['A', String(event.wmark), event instanceof Event].join(':'))")"#;
const WORLD_B: &str = r#"document.getElementById('c').addEventListener('click', { handleEvent(e) { wlog2.push(['W2', e === wfirst2, e.wmark, String(e.mark)].join(':')); } })"#;
const MAIN_B: &str = r#"document.getElementById('c').addEventListener('click', e => log2.push(['M', e === first2, e.mark, String(e.wmark)].join(':')))"#;

fn scenario() -> (String, String, String, String) {
    let mut p = load(PAGE);
    let main = p.main_frame();
    let w = p.create_isolated_world(main, "util", true).expect("мир");
    ev(&mut p, MAIN_1);
    ev_in(&mut p, w, WORLD_1);
    ev(&mut p, MAIN_2);
    ev_in(&mut p, w, WORLD_2);
    ev(&mut p, MAIN_3);
    ev_in(&mut p, w, WORLD_A);
    ev(&mut p, ATTR);
    ev_in(&mut p, w, WORLD_B);
    ev(&mut p, MAIN_B);
    ev(&mut p, "document.getElementById('b').click(); document.getElementById('c').click()");
    (ev(&mut p, "log.join()"), ev_in(&mut p, w, "wlog.join()"), ev(&mut p, "log2.join()"), ev_in(&mut p, w, "wlog2.join()"))
}

#[test]
fn each_world_gets_its_own_event_wrapper() {
    let (log, wlog, log2, wlog2) = scenario();
    assert_eq!(log, "M1,M2:true:main:undefined:true,M3:true:main:undefined");
    assert_eq!(wlog, "W1:true:undefined:click,W2:true:w:undefined");
    assert_eq!(log2, "A:undefined:true,M:true:main:undefined");
    assert_eq!(wlog2, "W1:true:undefined,W2:true:w:undefined");
}
