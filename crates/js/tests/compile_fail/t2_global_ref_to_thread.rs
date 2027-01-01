//@ уровень 2
// Находка C: `GlobalRef` не уходит в другой поток (уничтожение на чужом потоке).
use untra_js_core::glue::GlobalRef;
use untra_js_core::v8;

fn f(g: GlobalRef<v8::Object>) {
    std::thread::spawn(move || drop(g)); //~ E0277
}

fn main() {
    let _ = f;
}
