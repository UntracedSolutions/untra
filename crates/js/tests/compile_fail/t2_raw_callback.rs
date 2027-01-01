//@ уровень 2
// Находка F: сырой колбэк V8 (с `ReturnValue`) не регистрируется мимо
// `guard`: `function_template` принимает только тело `glue::Callback`.
use untra_js_core::glue;
use untra_js_core::v8::{self, PinScope};

fn install(scope: &mut PinScope<'_, '_, ()>) {
    let _ = glue::function_template(scope, |_s, _a, _rv| {}, 0, None); //~ E0593
    let _: Option<v8::ReturnValue> = None; //~ E0425
}

fn main() {
    let _ = install;
}
