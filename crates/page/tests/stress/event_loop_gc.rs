#![forbid(unsafe_code)]
//! Таймеры страницы под стрессом GC (`STRESS_GC_FLAGS`): колбэки и их
//! замыкания живут (полная сборка перед каждым выделением), пока таймер жив; сработавший одноразовый и снятый таймер
//! отпускают их; страница с живыми таймерами уничтожается без утечки.
//! Тесты бинарника — по одному (`crate::serial`): флаги V8 и счётчики живых объектов.

use std::time::Duration;
use untra_js::testing::{leaked_runtimes, live_of, set_gc_stress};
use untra_page::{InitOptions, LoadOptions, Page, RunLimits, RunOutcome};

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn timers_under_gc_stress() {
    let _serial = crate::serial();
    untra_page::init(InitOptions { stress_gc: true });
    // Полная сборка перед каждым выделением `Gc::new`.
    set_gc_stress(1);
    let opts = LoadOptions {
        virtual_time: true,
        ..LoadOptions::DEFAULT
    };
    {
        let mut p = Page::load_with(
            b"<!DOCTYPE html><body><script>globalThis.hits = 0; (() => {\
              for (let i = 0; i < 40; i++) {\
                const n = document.createElement('div'); n.onclick = () => n;\
                setTimeout(() => { hits++; n.dispatchEvent(new Event('click')) }, i % 7);\
              }\
              const keep = document.createElement('p');\
              globalThis.iv = setInterval((k) => { hits++; k.textContent = String(hits) }, 3, keep);\
              const dead = document.createElement('b'); clearTimeout(setTimeout(() => dead, 1));\
              })()</script>",
            opts.clone(),
        )
        .expect("загрузка");
        p.collect_garbage_precise();
        let nodes = live_of("Node").0;
        assert_eq!(live_of("untra::Timer").0, 41, "40 одноразовых и повтор");
        let limits = RunLimits {
            max_tasks: usize::MAX,
            max_time: Duration::from_millis(30),
        };
        assert_eq!(p.run_until_idle(limits), RunOutcome::TimeLimit);
        assert_eq!(ev(&mut p, "hits >= 45"), "true");
        p.collect_garbage_precise();
        assert_eq!(live_of("untra::Timer").0, 1, "остался повтор");
        let after = live_of("Node").0;
        // 40 узлов сработавших таймеров отпущены; у `keep` появился текстовый узел.
        assert!(after + 39 <= nodes, "узлы сработавших таймеров отпущены: {nodes} → {after}");
        // Повтор держит свой аргумент; снят — отпускает.
        assert_eq!(ev(&mut p, "clearInterval(iv); 0"), "0");
        assert_eq!(p.run_until_idle(RunLimits::default()), RunOutcome::Idle);
        p.collect_garbage_precise();
        assert_eq!(live_of("untra::Timer").0, 0);
        assert!(live_of("Node").0 < after);
        // Страница уничтожается с живыми таймерами и задачами.
        ev(
            &mut p,
            "for (let i = 0; i < 20; i++) setInterval(() => document.body.append, 5 + i); 0",
        );
    }
    assert_eq!(leaked_runtimes(), 0);
    // Следующая страница на том же потоке начинает с чистого цикла.
    let mut p = Page::load_with(b"<!DOCTYPE html><script>globalThis.x = 0; setTimeout(() => x = 1, 5)</script>", opts).expect("загрузка");
    assert_eq!(p.run_until_idle(RunLimits::default()), RunOutcome::Idle);
    assert_eq!(ev(&mut p, "x + document.readyState"), "1complete");
}
