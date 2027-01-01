// Находка 6: `TracedRef` не создаётся на стеке со значением — только `empty()`,
// а `set` — уже внутри размещённого объекта.
use untra_js::{JsValue, Scope, TracedRef};

fn f<'s>(scope: &mut Scope<'s, '_>, v: JsValue<'s>) -> TracedRef {
    TracedRef::new(scope, v) //~ E0599
}

fn main() {
    let _ = f;
}
