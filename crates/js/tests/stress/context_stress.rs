//! Состояние на контекст (`glue::context_mark`) под стрессом GC: контексты
//! рождаются и умирают, `Runtime` уничтожается с живыми контекстами.
//! Тесты бинарника — по одному (`crate::serial`): флаги V8 действуют на процесс.
#![forbid(unsafe_code)]

use untra_js::{Runtime, testing};
use untra_js_core::glue;
use untra_js_core::v8;

#[test]
fn context_marks_survive_gc_stress_and_teardown() {
    let _serial = crate::serial();
    glue::init_with_flags(glue::STRESS_GC_FLAGS);
    testing::set_gc_stress(1);
    let base = testing::live_context_states();
    for round in 0..4u32 {
        let mut rt = Runtime::new();
        rt.scope(|rs| {
            let hs = glue::runtime_pin(rs);
            // Живут до конца области: `Runtime` умирает вместе с ними.
            let keep: Vec<_> = (0..3).map(|_| glue::new_context(hs, None)).collect();
            for (i, &ctx) in keep.iter().enumerate() {
                let s = &mut v8::ContextScope::new(hs, ctx);
                assert!(!glue::context_mark(s, round));
                assert!(glue::context_mark(s, round));
                assert!(!glue::context_mark(s, 100 + i as u32));
            }
            for k in 0..5u32 {
                {
                    v8::scope!(let inner, &mut *hs);
                    let ctx = glue::new_context(inner, None);
                    let s = &mut v8::ContextScope::new(inner, ctx);
                    assert!(!glue::context_mark(s, round), "отметка мёртвого контекста");
                    assert!(glue::context_mark(s, round));
                    assert!(!glue::context_mark(s, 200 + k));
                }
                testing::collect_garbage(glue::cx(&mut v8::ContextScope::new(hs, keep[0])));
            }
            for (i, &ctx) in keep.iter().enumerate() {
                let s = &mut v8::ContextScope::new(hs, ctx);
                assert!(glue::context_mark(s, 100 + i as u32), "отметка потеряна");
                assert!(!glue::context_mark(s, 300), "чужая отметка");
            }
            assert_eq!(testing::live_context_states(), base + keep.len());
        });
        drop(rt);
        assert_eq!(
            testing::live_context_states(),
            base,
            "раунд {round}: состояние пережило Runtime"
        );
    }
    testing::set_gc_stress(0);
}
