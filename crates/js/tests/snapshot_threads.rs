//! Снимок на нескольких потоках одновременно: каждый поток со своим
//! `Runtime` строит снимок, запускается из него и рядом гоняет обычный
//! `Runtime`. Раунды разделены барьером. Первые `BUILD_ONLY` раундов только
//! строят: изолятов между раундами нет, и в каждом создатель снимка может
//! оказаться первым изолятом процесса (тогда V8 оставлял общую read-only кучу
//! открытой для записи — ADR 007, SPEC ядра). Дальше раунды и запускаются из
//! снимка; первый такой запуск оставляет держатель read-only кучи до конца
//! процесса (ADR 020), и первым создатель уже не бывает.
//! Отдельный процесс: другие тесты держали бы изоляты и прятали гонку.
#![forbid(unsafe_code)]

#[path = "it/snap/mod.rs"]
mod snap;

use snap::{PAGE, ev};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::{Arc, Barrier};
use untra_js::Runtime;
use untra_js_core::glue::{self, snapshot};
use untra_js_core::v8;

const THREADS: usize = 4;
const BUILD_ONLY: usize = 8;
const ROUNDS: usize = 16;
const LAZY: u32 = 10;

fn page_plain() -> String {
    let mut rt = Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = snap::context(hs, LAZY);
        ev(&mut v8::ContextScope::new(hs, ctx), PAGE)
    })
}

fn page_snapshot(blob: &'static [u8]) -> String {
    let mut rt = snapshot::runtime_from_snapshot(blob, snap::refs()).unwrap();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = snapshot::context_from_snapshot(hs);
        let s = &mut v8::ContextScope::new(hs, ctx);
        assert!(glue::context_mark(s, 1), "отметка снимка потеряна");
        ev(s, PAGE)
    })
}

#[test]
fn snapshot_build_and_run_on_parallel_threads() {
    untra_js::init(untra_js::InitOptions::default());
    let expected = std::thread::spawn(page_plain).join().unwrap();
    let start = Arc::new(Barrier::new(THREADS));
    let done = Arc::new(Barrier::new(THREADS));
    let workers: Vec<_> = (0..THREADS)
        .map(|t| {
            let (start, done, expected) = (start.clone(), done.clone(), expected.clone());
            std::thread::spawn(move || {
                let mut first_blob: Option<Vec<u8>> = None;
                let mut failed = None;
                for round in 0..BUILD_ONLY + ROUNDS {
                    start.wait();
                    // Упавший поток дальше только проходит барьеры, иначе
                    // остальные ждали бы его вечно; паника — после раундов.
                    if failed.is_none() {
                        let r = catch_unwind(AssertUnwindSafe(|| {
                            // Поочерёдно: кто-то строит, пока другие уже работают.
                            if (t + round) % 2 == 1 {
                                assert_eq!(page_plain(), expected, "без снимка, поток {t}");
                            }
                            let blob = snapshot::build(snap::refs(), |s| snap::context(s, LAZY));
                            // Снимок не зависит от порядка изолятов в процессе.
                            assert!(
                                *first_blob.get_or_insert_with(|| blob.clone()) == blob,
                                "снимок разный в раундах, поток {t}, раунд {round}"
                            );
                            if round >= BUILD_ONLY {
                                let blob: &'static [u8] = Box::leak(blob.into_boxed_slice());
                                assert_eq!(page_snapshot(blob), expected, "из снимка, поток {t}");
                            }
                        }));
                        failed = r.err();
                    }
                    done.wait();
                }
                if let Some(e) = failed {
                    resume_unwind(e);
                }
                first_blob.unwrap()
            })
        })
        .collect();
    let blobs: Vec<Vec<u8>> = workers
        .into_iter()
        .map(|w| w.join().unwrap_or_else(|e| resume_unwind(e)))
        .collect();
    assert!(blobs.windows(2).all(|w| w[0] == w[1]), "снимки потоков различаются");
}
