//! Тесты untra-js под стрессом GC (`glue::STRESS_GC_FLAGS` — флаги V8 на весь процесс):
//! прежде — по процессу на файл, здесь — по одному в процессе.

#[path = "../it/snap/mod.rs"]
mod snap;

/// Тесты бинарника идут по одному: счётчики живых объектов, стресс GC и флаги V8 общие
/// на процесс. Паника теста не останавливает следующие.
fn serial() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

mod context_stress;
mod modules_stress;
mod snapshot_stress;
mod threads_stress;
