//! Обычные `Runtime` и `Runtime` из снимка на нескольких потоках одновременно
//! под стрессом GC (`STRESS_GC_FLAGS`): ленивые свойства, колбэки с данными,
//! обёртки, сборка мусора. Тесты бинарника — по одному
//! (`crate::serial`): флаги V8 действуют на процесс.
#![forbid(unsafe_code)]

use crate::snap;

use snap::{PAGE, ev, item};
use std::sync::{Arc, Barrier, OnceLock};
use untra_js::{Gc, Runtime, testing};
use untra_js_core::glue::{self, snapshot};
use untra_js_core::v8;

const THREADS: usize = 4;
const ROUNDS: usize = 4;
const LAZY: u32 = 10;

/// Страница и обёртки в контексте `ctx`; после сборки мусора обёртки — те же.
fn work(hs: &mut v8::PinScope<'_, '_, ()>, ctx: v8::Local<'_, v8::Context>) -> String {
    let s = &mut v8::ContextScope::new(hs, ctx);
    let page = ev(s, PAGE);
    let gcs: Vec<_> = (0..10).map(|_| item(s, "Thing")).collect();
    for &gc in &gcs {
        glue::to_js(s, gc);
    }
    testing::collect_garbage(glue::cx(s));
    for &gc in &gcs {
        let o = glue::to_js(s, gc);
        let back = glue::unwrap_any(s, o).and_then(|a| a.downcast::<snap::Item>());
        assert!(back.is_some_and(|b| Gc::ptr_eq(b, gc)));
    }
    assert_eq!(ev(s, "lazy7 + '|' + new Thing().twice(1)"), "lazy7:7|15");
    page
}

fn page_plain() -> String {
    let mut rt = Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = snap::context(hs, LAZY);
        work(hs, ctx)
    })
}

fn page_snapshot(blob: &'static [u8]) -> String {
    let mut rt = snapshot::runtime_from_snapshot(blob, snap::refs()).unwrap();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = snapshot::context_from_snapshot(hs);
        work(hs, ctx)
    })
}

#[test]
fn runtimes_on_parallel_threads_under_gc_stress() {
    let _serial = crate::serial();
    glue::init_with_flags(glue::STRESS_GC_FLAGS);
    testing::set_gc_stress(1);
    let expected = std::thread::spawn(page_plain).join().unwrap();
    let blob: Arc<OnceLock<&'static [u8]>> = Arc::default();
    let start = Arc::new(Barrier::new(THREADS));
    let workers: Vec<_> = (0..THREADS)
        .map(|t| {
            let (start, blob, expected) = (start.clone(), blob.clone(), expected.clone());
            std::thread::spawn(move || {
                for round in 0..ROUNDS {
                    start.wait();
                    assert_eq!(page_plain(), expected, "без снимка, поток {t}, раунд {round}");
                    let b = *blob.get_or_init(|| {
                        let b = snapshot::build(snap::refs(), |s| snap::context(s, LAZY));
                        Box::leak(b.into_boxed_slice())
                    });
                    assert_eq!(page_snapshot(b), expected, "из снимка, поток {t}, раунд {round}");
                }
            })
        })
        .collect();
    for w in workers {
        w.join().unwrap();
    }
    testing::set_gc_stress(0);
}
