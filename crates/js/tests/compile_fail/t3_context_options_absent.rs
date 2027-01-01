//@ уровень 2
// Находка A: `ContextOptions` с сырым `microtask_queue` не реэкспортирован;
// контекст создаётся только `glue::new_context`.
#![forbid(unsafe_code)]

fn main() {
    let _ = untra_js_core::v8::ContextOptions::default(); //~ E0433
}
