//! `./x own`: проверки модели владения (ADR 001, «Как проверено»).
//! Сборка и счётчики живых объектов — средства Rust, странице не видны.

use crate::Out;
use std::process::Command;
use untra_js::testing::{live_bytes, live_of, set_gc_stress};
use untra_page::Page;

/// (4) Порог байт кучи cppgc на узел: 176 (замер ADR 014, проход 1) + 10%.
/// Число задаёт сопровождающий, а не база `perf/baseline.json`.
const CPPGC_BYTES_PER_NODE_MAX: usize = 194;

/// (6) Ожидаемое число тестов-злоупотреблений untra-js (`tests/abuse.rs` +
/// `tests/compile_fail.rs`). Задаёт сопровождающий; проверка — на равенство.
const ABUSE_TESTS: usize = 68;

const PAGE: &[u8] =
    b"<!DOCTYPE html><html><head><title>own</title></head><body><p>x</p></body></html>";

struct Checker<'a> {
    out: &'a mut Out,
    ok: bool,
}

impl Checker<'_> {
    fn check(&mut self, name: &str, pass: bool, detail: String) {
        self.ok &= pass;
        self.out.line(format!(
            "{} {name}{}",
            if pass { "ok  " } else { "FAIL" },
            if detail.is_empty() {
                detail
            } else {
                format!(" — {detail}")
            }
        ));
    }
}

fn ev(page: &mut Page, src: &str) -> String {
    page.evaluate(src).unwrap_or_else(|e| e)
}

fn nodes() -> usize {
    live_of("Node").0
}

/// Проверки 1–3 и рассылка событий; `n` — число узлов для проверки 4.
fn checks(c: &mut Checker, n: usize) {
    let mut page = Page::load(PAGE);

    // (1) Идентичность обёртки и expando после полной сборки.
    ev(&mut page, "document.body.expando = 42; void 0");
    page.collect_garbage();
    let r = ev(
        &mut page,
        "document.body === document.body && document.body.expando === 42",
    );
    c.check(
        "(1) document.body === document.body, expando пережил GC",
        r == "true",
        r,
    );

    // (2) Оторванный узел с обработчиком-замыканием на самого себя.
    page.collect_garbage();
    let n0 = nodes();
    ev(
        &mut page,
        "globalThis.keep = document.createElement('div'); keep.e = 7; \
         keep.addEventListener('x', function () { return keep; }); void 0",
    );
    page.collect_garbage();
    let held = nodes();
    let e = ev(&mut page, "keep.e");
    ev(&mut page, "keep = null");
    page.collect_garbage();
    let after_keep = nodes();
    ev(
        &mut page,
        "(function () { const n = document.createElement('div'); \
         n.addEventListener('x', function () { return n; }); })(); void 0",
    );
    let before_gc = nodes();
    page.collect_garbage();
    let after = nodes();
    c.check(
        "(2) цикл узел ↔ замыкание собирается",
        held == n0 + 1 && e == "7" && after_keep == n0 && before_gc == n0 + 1 && after == n0,
        format!("узлов: база {n0}, удержан {held} (e={e}), отпущен {after_keep}; цикл: до GC {before_gc}, после {after}"),
    );

    // (3) Оторванное поддерево живёт, пока жива обёртка любого его узла.
    page.collect_garbage();
    let n0 = nodes();
    ev(
        &mut page,
        "(function () { const p = document.createElement('div'); p.expando = 'P'; \
         const c = document.createElement('span'); p.appendChild(c); \
         c.appendChild(document.createTextNode('t')); globalThis.child = c; })(); void 0",
    );
    page.collect_garbage();
    let held = nodes();
    let r = ev(
        &mut page,
        "child.parentNode.expando === 'P' && child.firstChild.textContent === 't'",
    );
    ev(&mut page, "child = null");
    page.collect_garbage();
    let after = nodes();
    c.check(
        "(3) поддерево живёт через обёртку ребёнка и собирается целиком",
        held == n0 + 3 && r == "true" && after == n0,
        format!("узлов: база {n0}, удержано {held}, expando родителя {r}, после {after}"),
    );

    // События: рассылка и обработчик-объект.
    let r = ev(
        &mut page,
        "(function () { let hits = 0; const e = document.createElement('i'); \
         e.addEventListener('ping', ev => { hits += ev.type.length; }); \
         e.addEventListener('ping', { handleEvent(ev) { hits += 10; } }); \
         return e.dispatchEvent(new Event('ping')) && hits; })()",
    );
    c.check("события: addEventListener + dispatchEvent", r == "14", r);

    // (4) Байт на узел.
    page.collect_garbage();
    let (b0, n0) = (live_bytes(), nodes());
    let v0 = page.heap_stats().v8_used;
    ev(
        &mut page,
        &format!(
            "(function () {{ const r = document.createElement('div'); \
             for (let i = 0; i < {n}; i++) r.appendChild(document.createElement('div')); \
             document.body.appendChild(r); }})(); void 0"
        ),
    );
    page.collect_garbage();
    let (b1, n1) = (live_bytes(), nodes());
    let v1 = page.heap_stats().v8_used;
    let added = n1.saturating_sub(n0);
    let per = (b1.saturating_sub(b0)) as f64 / added.max(1) as f64;
    let per_v8 = (v1 as f64 - v0 as f64) / added.max(1) as f64;
    // Порог байт cppgc на узел задаёт сопровождающий (ADR 014), не база perf.
    let limit_ok = per <= CPPGC_BYTES_PER_NODE_MAX as f64;
    let limit = format!("порог {CPPGC_BYTES_PER_NODE_MAX} (176 + 10%)");
    c.check(
        &format!("(4) {n} узлов: cppgc {per:.0} Б/узел, V8 (обёртки) {per_v8:.0} Б/узел"),
        added == n + 1 && limit_ok,
        format!("добавлено узлов {added}; {limit}"),
    );
}

/// (6) Набор «злоупотреблений» API untra-js (ADR 014):
/// `tests/abuse.rs` (паники под стрессом GC) и `tests/compile_fail.rs`
/// (некомпилируемость с конкретной ошибкой). Прошедших — ровно
/// [`ABUSE_TESTS`].
fn abuse(c: &mut Checker) {
    let r = Command::new("cargo")
        .current_dir(crate::root())
        .args([
            "test",
            "-p",
            "untra-js",
            "--release",
            "--quiet",
            "--test",
            "abuse",
            "--test",
            "compile_fail",
        ])
        .output();
    match r {
        Ok(o) => {
            let text = String::from_utf8_lossy(&o.stdout).to_string();
            let passed: usize = text
                .lines()
                .filter_map(|l| l.strip_prefix("test result: ok. "))
                .filter_map(|l| l.split(' ').next()?.parse::<usize>().ok())
                .sum();
            let detail = if o.status.success() {
                format!("тестов злоупотреблений прошло: {passed}, ожидается {ABUSE_TESTS}")
            } else {
                let err = String::from_utf8_lossy(&o.stderr);
                text.lines()
                    .chain(err.lines())
                    .find(|l| {
                        l.contains("FAILED") || l.contains("panicked") || l.starts_with("error")
                    })
                    .unwrap_or("cargo test упал")
                    .to_string()
            };
            c.check(
                "(6) злоупотребления API untra-js: не компилируются или паникуют",
                o.status.success() && passed == ABUSE_TESTS,
                detail,
            );
        }
        Err(e) => c.check("(6) злоупотребления API untra-js", false, e.to_string()),
    }
}

pub fn own(out: &mut Out) -> bool {
    let mut c = Checker { out, ok: true };
    checks(&mut c, 100_000);

    // (5) Тот же набор под стрессом GC в отдельном процессе (флаги V8 — на процесс).
    let exe = std::env::current_exe().expect("путь к себе");
    match Command::new(exe).arg("own-stress-child").output() {
        Ok(o) => {
            let text = String::from_utf8_lossy(&o.stdout).to_string();
            let pass = o.status.success();
            let detail = if pass {
                text.lines().last().unwrap_or("").to_string()
            } else {
                let err = String::from_utf8_lossy(&o.stderr);
                format!(
                    "код {:?}; {}",
                    o.status.code(),
                    err.lines()
                        .chain(text.lines())
                        .find(|l| l.contains("FAIL")
                            || l.contains("Fatal")
                            || l.contains("panicked"))
                        .unwrap_or("")
                )
            };
            c.check("(5) набор под стрессом GC без падений", pass, detail);
        }
        Err(e) => c.check("(5) набор под стрессом GC", false, e.to_string()),
    }
    abuse(&mut c);
    c.ok
}

/// Дочерний процесс стресса: V8 с `--stress-compaction --stress-scavenge`
/// и `--stress-marking` (`--gc-interval` в готовой release-сборке не действует),
/// плюс полная сборка перед каждым выделением в куче cppgc.
pub fn stress_child(out: &mut Out) -> bool {
    untra_page::init(untra_js::InitOptions { stress_gc: true });
    set_gc_stress(1);
    let mut c = Checker { out, ok: true };
    checks(&mut c, 300);
    for _ in 0..3 {
        let mut p = Page::load(b"<!DOCTYPE html><title>a</title><body><script>document.title += '!'; document.body.appendChild(document.createTextNode('z'));</script>");
        let t = p.title();
        c.check("стресс: разбор + скрипт", t == "a!", t);
        drop(p);
    }
    set_gc_stress(0);
    let ok = c.ok;
    c.out.line(format!(
        "стресс: {}",
        if ok {
            "без падений, проверки прошли"
        } else {
            "есть падения"
        }
    ));
    ok
}
