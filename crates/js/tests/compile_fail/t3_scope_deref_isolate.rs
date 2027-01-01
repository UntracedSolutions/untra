// Уровень 3: `Scope` не разыменовывается в `Isolate`/`PinScope` (только в
// `RuntimeScope`, а тот — никуда).
#![forbid(unsafe_code)]
use untra_js::Scope;

fn f(cx: &mut Scope<'_, '_>) {
    let _iso = &mut ***cx; //~ E0614
}

fn main() {
    let _ = f;
}
