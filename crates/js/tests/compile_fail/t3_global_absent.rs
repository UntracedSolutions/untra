//@ уровень 2
// Находка C: `v8::Global` (`Send`, корень мимо обхода) не реэкспортирован.
#![forbid(unsafe_code)]

fn main() {
    let _ = untra_js_core::v8::Global::<untra_js_core::v8::Object>::new; //~ E0433
}
