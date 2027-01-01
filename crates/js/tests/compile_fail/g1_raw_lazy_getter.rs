//@ уровень 2
// Клей генератора: сырой геттер V8 (с `ReturnValue`) не ставится ленивым
// свойством мимо `guard`, сырой колбэк — функцией с данными.
use untra_js_core::glue;
use untra_js_core::v8::{self, Local, PinScope};

fn install<'s>(scope: &mut PinScope<'s, '_>, o: Local<'s, v8::Object>, k: Local<'s, v8::Name>) {
    let a = v8::PropertyAttribute::NONE;
    let _ = glue::lazy_data_property(scope, o, k, |_s, _k, _a, _rv| {}, 0, a); //~ E0593
    let _ = glue::function_with_data(scope, |_s, _a, _rv, _x| {}, 0, 0); //~ E0593
}

fn main() {
    let _ = install;
}
