//! Тесты untra-page, которые считают живые объекты (`live_of`, `leaked_runtimes`), пик памяти
//! процесса или зависят от точной сборки: идут по одному, V8 с флагами по умолчанию.

/// Тесты бинарника идут по одному: счётчики живых объектов, стресс GC и флаги V8 общие
/// на процесс. Паника теста не останавливает следующие.
fn serial() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

mod abort_timeout_gc;
mod collections_gc;
mod dom_coll_gc;
mod dom_shadow_gc;
mod dom_xpath_roots;
mod event_handler_gc;
mod form_fields_gc;
mod frames_gc;
mod id_map_gc;
mod scroll_clamps_gc;
mod waapi_gc;
mod web_abort_gc;
mod web_blob_async;
mod web_fetch_abort_gc;
mod web_fetch_gc;
mod web_fetch_stream_flow;
mod web_gc;
mod web_inflight_close;
mod window_objects_gc;
mod worker_ports_gc;
