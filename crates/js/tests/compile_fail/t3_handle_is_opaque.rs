// Уровень 3: хендл значения JS непрозрачен — до `v8::Local` не добраться.
#![forbid(unsafe_code)]
use untra_js::JsObject;

fn f(o: JsObject<'_>) {
    let _ = o.0; //~ E0616
}

fn main() {
    let _ = f;
}
