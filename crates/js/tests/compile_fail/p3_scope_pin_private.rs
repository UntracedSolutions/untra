// Проход 3: у типов уровня 3 нет публичных методов, отдающих типы `v8`
// (переход между областями — только свободные функции `glue` в ядре).
use untra_js::{JsValue, Scope};

fn f(cx: &mut Scope<'_, '_>) {
    let _ = cx.pin(); //~ E0624
}

fn g(v: JsValue<'_>) {
    let _ = v.0; //~ E0616
}

fn main() {
    let _ = f;
    let _ = g;
}
