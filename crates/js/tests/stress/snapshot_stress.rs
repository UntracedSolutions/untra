//! Снимок под стрессом GC (`STRESS_GC_FLAGS`): построение и запуск, обёртки
//! по шаблонам снимка, контексты рождаются и умирают. Тесты бинарника —
//! по одному (`crate::serial`): флаги V8 действуют на процесс.
#![forbid(unsafe_code)]

use crate::snap;

use snap::{PAGE, ev, item};
use untra_js::{Gc, testing};
use untra_js_core::glue::{self, snapshot};
use untra_js_core::v8;

#[test]
fn snapshot_under_gc_stress() {
    let _serial = crate::serial();
    glue::init_with_flags(glue::STRESS_GC_FLAGS);
    testing::set_gc_stress(1);
    let blob: &'static [u8] = Box::leak(
        snapshot::build(snap::refs(), |s| snap::context(s, 50)).into_boxed_slice(),
    );
    let base = testing::live_context_states();
    let mut first = None;
    for round in 0..3 {
        let mut rt = snapshot::runtime_from_snapshot(blob, snap::refs()).unwrap();
        rt.scope(|rs| {
            let hs = glue::runtime_pin(rs);
            let keep = snapshot::context_from_snapshot(hs);
            for _ in 0..3 {
                v8::scope!(let inner, &mut *hs);
                let ctx = snapshot::context_from_snapshot(inner);
                let s = &mut v8::ContextScope::new(inner, ctx);
                let page = ev(s, PAGE);
                assert_eq!(first.get_or_insert_with(|| page.clone()), &page);
                testing::collect_garbage(glue::cx(s));
            }
            let s = &mut v8::ContextScope::new(hs, keep);
            assert!(glue::context_mark(s, 1));
            let win = item(s, "Window");
            glue::bind_global(s, keep, win);
            let gcs: Vec<_> = (0..20).map(|_| item(s, "Thing")).collect();
            for &gc in &gcs {
                let o = glue::to_js(s, gc);
                let back = glue::unwrap_any(s, o).and_then(|a| a.downcast::<snap::Item>());
                assert!(back.is_some_and(|b| Gc::ptr_eq(b, gc)));
            }
            testing::collect_garbage(glue::cx(s));
            assert_eq!(
                ev(s, "lazy7 + '|' + new Thing().twice(round_dummy = 1)"),
                "lazy7:7|15"
            );
            let g = keep.global(s);
            let back = glue::unwrap_any(s, g).and_then(|a| a.downcast::<snap::Item>());
            assert!(back.is_some_and(|b| Gc::ptr_eq(b, win)), "раунд {round}");
        });
        drop(rt);
        assert_eq!(testing::live_context_states(), base, "раунд {round}");
    }
    testing::set_gc_stress(0);
}
