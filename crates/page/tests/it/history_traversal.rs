#![forbid(unsafe_code)]
//! `Page::traverse_history`: обход по запросу браузера внутри документа — тем же путём, что
//! `history.go()` (HTML «traverse the history by a delta»: `popstate`, затем задачей `hashchange`),
//! без перезагрузки; цель вне истории документа — `OtherDocument`, документ не тронут.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{HistoryTraversal, LoadOptions, Page, RunLimits, Url};
use untra_profile::Profile;

fn profile() -> Profile {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    untra_profile::load(text).expect("пример профиля")
}

const DOC: &[u8] = b"<!DOCTYPE html><script>
    globalThis.runs = (globalThis.runs || 0) + 1;
    globalThis.log = [];
    addEventListener('popstate', e => log.push('pop:' + location.hash + ':' + JSON.stringify(e.state)));
    addEventListener('hashchange', e => log.push('hc:' + new URL(e.oldURL).hash + '>' + new URL(e.newURL).hash));
</script>";

fn load() -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/p").expect("URL теста")),
        profile: Some(Arc::new(profile())),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(DOC, opts).expect("загрузка");
    idle(&mut p);
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
}

/// Журнал событий с прошлого вызова и текущий `location.href`.
fn take(p: &mut Page) -> String {
    ev(p, "(() => { const s = log.join(' ') + ' @ ' + location.href; log = []; return s; })()")
}

#[test]
fn same_document_back_and_forward() {
    let mut p = load();
    ev(&mut p, "location.hash = '#/active'; history.pushState({n: 1}, '', '/p/state'); 0");
    idle(&mut p);
    assert_eq!(p.history_entries().1, 2);
    take(&mut p);

    assert_eq!(p.traverse_history(-1), HistoryTraversal::SameDocument);
    // Обход — задачей цикла: до неё документ прежний.
    assert_eq!(p.document_url().as_str(), "https://a.test/p/state");
    idle(&mut p);
    // Другой путь (`/p/state` -> `/p#/active`): `hashchange` нет (Blink `EqualIgnoringFragmentIdentifier`).
    assert_eq!(take(&mut p), "pop:#/active:null @ https://a.test/p#/active");

    assert_eq!(p.traverse_history(-1), HistoryTraversal::SameDocument);
    idle(&mut p);
    assert_eq!(take(&mut p), "pop::null hc:#/active> @ https://a.test/p");

    assert_eq!(p.traverse_history(2), HistoryTraversal::SameDocument);
    idle(&mut p);
    assert_eq!(take(&mut p), "pop::{\"n\":1} @ https://a.test/p/state");
    assert_eq!(p.history_entries(), (vec!["https://a.test/p".into(), "https://a.test/p#/active".into(), "https://a.test/p/state".into()], 2));
    assert_eq!(ev(&mut p, "runs"), "1");
}

#[test]
fn outside_document_and_current_entry() {
    let mut p = load();
    ev(&mut p, "location.hash = '#a'; 0");
    idle(&mut p);
    take(&mut p);
    for delta in [-2, 1, i32::MIN, i32::MAX] {
        assert_eq!(p.traverse_history(delta), HistoryTraversal::OtherDocument, "{delta}");
    }
    assert_eq!(p.traverse_history(0), HistoryTraversal::SameDocument);
    idle(&mut p);
    assert_eq!(take(&mut p), " @ https://a.test/p#a");
    assert_eq!(ev(&mut p, "runs"), "1");
}

/// Blink: `hashchange` обхода — только при равных без фрагмента адресах; смена запроса его не даёт.
#[test]
fn traversal_hashchange_only_when_urls_equal_ignoring_fragment() {
    let mut p = load();
    ev(&mut p, "history.pushState(null, '', '/p?q=1#a'); history.pushState(null, '', '/p?q=1#b'); history.pushState(null, '', '/p?q=2#b'); log = []");
    idle(&mut p);
    // `?q=2#b` -> `?q=1#b`: запрос другой, фрагмент тот же.
    assert_eq!(p.traverse_history(-1), HistoryTraversal::SameDocument);
    idle(&mut p);
    assert_eq!(take(&mut p), "pop:#b:null @ https://a.test/p?q=1#b");
    // `?q=1#b` -> `?q=1#a`: тот же адрес без фрагмента.
    assert_eq!(p.traverse_history(-1), HistoryTraversal::SameDocument);
    idle(&mut p);
    assert_eq!(take(&mut p), "pop:#a:null hc:#b>#a @ https://a.test/p?q=1#a");
    // `?q=1#a` -> `/p` (без запроса, без фрагмента): `hashchange` нет.
    assert_eq!(p.traverse_history(-1), HistoryTraversal::SameDocument);
    idle(&mut p);
    assert_eq!(take(&mut p), "pop::null @ https://a.test/p");
}

/// `pushState` и `replaceState` `hashchange` не шлют (Blink `History::StateObjectAdded`).
#[test]
fn push_state_never_fires_hashchange() {
    let mut p = load();
    ev(&mut p, "history.pushState(null, '', '/p#x'); history.replaceState(null, '', '/p#y')");
    idle(&mut p);
    assert_eq!(take(&mut p), " @ https://a.test/p#y");
}
