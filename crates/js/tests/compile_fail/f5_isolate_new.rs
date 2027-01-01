//@ уровень 2
// Находка 5: изолят наружу не выдаётся и не создаётся мимо `Runtime`.
fn main() {
    let _ = untra_js_core::v8::Isolate::new(Default::default()); //~ E0433
}
