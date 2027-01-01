//@ уровень 2
// Находка C: `GlobalRef` (замена `v8::Global`) не `Send`, поэтому не
// проходит в поле `#[no_trace]` (корень мимо обхода).
use untra_js_core::glue::GlobalRef;
use untra_js::Trace;
use untra_js_core::v8;

#[derive(Trace)]
struct T {
    #[no_trace]
    g: GlobalRef<v8::Object>, //~ E0277
}

fn main() {}
