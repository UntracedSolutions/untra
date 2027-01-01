//! `Worker` у создателя (`untra-dom`, `worker.rs`; ADR 043 п. 4, 6, 7): разрешение URL и
//! тексты исключений Blink `AbstractWorker::ResolveURL`, `error` при незапущенном воркере
//! (хозяина воркеров в этом тесте нет), проверка `postMessage`. Ожидания — Chrome 157.
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/dir/page.html").expect("URL")),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
}

#[test]
fn resolve_url_errors() {
    let mut p = load("<!DOCTYPE html>");
    let cases = [
        ("new Worker('https://b.test/w.js')", "SecurityError: Failed to construct 'Worker': Script at 'https://b.test/w.js' cannot be accessed from origin 'https://a.test'."),
        ("new Worker('http://[')", "SyntaxError: Failed to construct 'Worker': 'http://[' is not a valid URL."),
        ("new Worker('w.js', {type: 'bogus'})", "TypeError"),
    ];
    for (src, want) in cases {
        let got = ev(&mut p, &format!("try {{ {src}; 'нет исключения' }} catch (e) {{ e.name + ': ' + e.message }}"));
        assert!(got.starts_with(want), "{src}: {got}");
    }
    let ok = ev(&mut p, "[new Worker('w.js'), new Worker('data:text/javascript,1')].map(w => String(w)).join()");
    assert_eq!(ok, "[object Worker],[object Worker]");
}

#[test]
fn unstarted_worker_fires_error() {
    let mut p = load("<!DOCTYPE html>");
    ev(
        &mut p,
        "window.log = []; const w = new Worker('w.js');
         w.onerror = e => log.push(e.constructor.name + ':' + e.type + ':' + e.cancelable + ':' + e.isTrusted);
         w.postMessage({a: 1}, [new ArrayBuffer(8)]);",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "Event:error:true:true");
}

#[test]
fn post_message_checks() {
    let mut p = load("<!DOCTYPE html>");
    let got = ev(
        &mut p,
        "const w = new Worker('w.js'); const r = [];
         try { w.postMessage(() => 1) } catch (e) { r.push(e.name) }
         const b = new ArrayBuffer(4); w.postMessage(b, [b]); r.push(b.byteLength);
         try { w.postMessage(1, [b]) } catch (e) { r.push(e.name) }
         w.terminate(); w.postMessage(2); r.push('ok'); r.join()",
    );
    assert_eq!(got, "DataCloneError,0,DataCloneError,ok");
}
