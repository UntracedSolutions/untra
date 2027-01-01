//! Тесты untra-page под стрессом сборщиков (`InitOptions { stress_gc: true }` — флаги V8 на
//! весь процесс): прежде — по процессу на файл, здесь — по одному в процессе.

/// Тесты бинарника идут по одному: счётчики живых объектов, стресс GC и флаги V8 общие
/// на процесс. Паника теста не останавливает следующие.
fn serial() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

mod abort_gc;
mod console_panic;
mod dispatch_gc;
mod document_open_gc;
mod dom_focus_gc;
mod dom_gc;
mod dom_mutation_gc;
mod dom_parser_gc;
mod dom_range_gc;
mod dom_selectors_gc;
mod dom_traverse_gc;
mod event_loop_gc;
mod id_map_gc;
