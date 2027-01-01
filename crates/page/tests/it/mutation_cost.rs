#![forbid(unsafe_code)]
//! Цена доставки `MutationObserver`: снимаются только транзитные регистрации (Blink
//! `MutationObserver::Deliver`), узлы с обычной регистрацией не обходятся.

use untra_dom::observer_slot_visits_for_testing as visits;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome};

fn page() -> Page {
    let opts = LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT };
    Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(&format!("{{ {src} }}")).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Асинхронное тело с `out` в конце; ответ и число пройденных ячеек.
fn run(p: &mut Page, body: &str) -> (String, u64) {
    let before = visits();
    ev(p, &format!("globalThis.out = '-'; (async () => {{ {body} }})().catch(e => {{ out = String(e) }}); 0"));
    assert_eq!(p.run_until_idle(RunLimits::default()), RunOutcome::Idle);
    (ev(p, "out"), visits() - before)
}

/// Наблюдатель `n` узлов: у корня — с поддеревом, у каждого ребёнка — своя регистрация.
fn observed(p: &mut Page, n: usize) {
    ev(
        p,
        &format!(
            "globalThis.hits = 0; globalThis.root = document.createElement('div'); \
             globalThis.mo = new MutationObserver(r => {{ hits += r.length }}); \
             mo.observe(root, {{childList: true, subtree: true}}); \
             for (let i = 0; i < {n}; i++) \
               mo.observe(root.appendChild(document.createElement('i')), {{attributes: true}}); 0"
        ),
    );
    p.run_until_idle(RunLimits::default());
    ev(p, "hits = 0; 0");
}

#[test]
fn delivery_does_not_walk_observed_nodes() {
    for n in [500, 4000] {
        let mut p = page();
        observed(&mut p, n);
        let plain = run(
            &mut p,
            "for (let i = 0; i < 100; i++) { root.firstChild.setAttribute('a', i); await 0; await 0; } out = hits",
        );
        assert_eq!(plain, ("100".into(), 0), "узлов {n}: доставка без транзитных регистраций");

        // По одной транзитной регистрации на доставку: пройдена она одна.
        let transient = run(
            &mut p,
            "hits = 0; for (let i = 0; i < 100; i++) { root.lastChild.remove(); await 0; await 0; } out = hits",
        );
        assert_eq!(transient, ("100".into(), 100), "узлов {n}: одна транзитная регистрация на доставку");
    }
}

#[test]
fn observing_many_nodes_is_linear() {
    let mut p = page();
    let before = visits();
    observed(&mut p, 8000);
    let spent = visits() - before;
    assert!(spent <= 2 * 8000, "8000 регистраций прошли {spent} ячеек");

    // Повторный `observe` заменяет параметры и списка не удлиняет: `disconnect` проходит узлы один раз.
    ev(&mut p, "for (let k = 0; k < 5; k++) for (const c of root.children) mo.observe(c, {attributes: true}); 0");
    let before = visits();
    ev(&mut p, "mo.disconnect(); 0");
    assert_eq!(visits() - before, 8001);
    assert_eq!(run(&mut p, "root.firstChild.id = 'x'; await 0; await 0; out = hits").0, "0", "снят и молчит");
}

/// Повторный `observe` снимает транзитные регистрации только своей (Blink
/// `MutationObserverRegistration::ResetObservation`), доставка — все.
#[test]
fn reobserve_drops_only_own_transients() {
    let mut p = page();
    let (out, _) = run(
        &mut p,
        "const log = []; const mk = () => { \
           const g = document.createElement('div'), a = g.appendChild(document.createElement('p')), \
             c = a.appendChild(document.createElement('i')); \
           const mo = new MutationObserver(r => log.push(r.map(x => x.type + ':' + x.attributeName).join())); \
           const all = {attributes: true, subtree: true}; mo.observe(g, all); mo.observe(a, all); c.remove(); \
           return {g, a, c, mo}; }; \
         const own = {attributes: true}; \
         { const {a, c, mo} = mk(); mo.observe(a, own); c.id = 'x'; await 0; await 0; c.id = 'y'; await 0; await 0; log.push('-'); } \
         { const {g, a, c, mo} = mk(); mo.observe(a, own); mo.observe(g, own); c.id = 'x'; await 0; await 0; log.push('-'); } \
         out = log.join('|')",
    );
    assert_eq!(out, "attributes:id|-|-");
}
