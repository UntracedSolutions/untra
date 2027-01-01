//! Снимок не зависит от того, из какого блоба создан первый изолят процесса.
//! Read-only куча V8 общая на процесс и задаёт изолятам после неё счётчик
//! номеров функций; изолят из снимка ядра, оказавшийся первым живым, сдвигал
//! его, и снимок, построенный рядом, расходился с прежним (так падал
//! `snapshot_threads`). Отдельный процесс: изоляты других тестов скрыли бы
//! порядок.
#![forbid(unsafe_code)]

#[path = "it/snap/mod.rs"]
mod snap;

use untra_js_core::glue::snapshot;

const LAZY: u32 = 10;

#[test]
fn snapshot_same_when_snapshot_runtime_is_first_isolate() {
    untra_js::init(untra_js::InitOptions::default());
    let first = snapshot::build(snap::refs(), |s| snap::context(s, LAZY));
    let blob: &'static [u8] = Box::leak(first.clone().into_boxed_slice());
    // Создатель уничтожен: живых изолятов клея нет, этот — первый.
    let rt = snapshot::runtime_from_snapshot(blob, snap::refs()).unwrap();
    let second = std::thread::spawn(|| snapshot::build(snap::refs(), |s| snap::context(s, LAZY)))
        .join()
        .unwrap();
    drop(rt);
    assert!(first == second, "снимок изменился после изолята из снимка первым в процессе");
}
