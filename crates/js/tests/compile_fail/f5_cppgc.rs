//@ уровень 2
// Находка 5: `cppgc` (кучи, `Persistent`, `make_garbage_collected`) наружу не выдаётся.
fn main() {
    let _ = untra_js_core::v8::cppgc::Heap::create; //~ E0433
}
