//@ уровень 2
// Находка 1: `Gc` не выносится из `Runtime::scope`.
use untra_js::{Gc, Runtime, Trace};
use untra_js_core::{glue, v8};

#[derive(Trace)]
struct T {
    id: u32,
}

fn main() {
    let mut rt = Runtime::new();
    let g = rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, ctx);
        Gc::new(glue::cx(s), T { id: 1 }) //~ lifetime may not live long enough
    });
    let _ = g.id;
}
