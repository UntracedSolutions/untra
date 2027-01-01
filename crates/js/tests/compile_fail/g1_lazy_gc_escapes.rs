//@ уровень 2
// Клей генератора: `Gc` из тела ленивого свойства не выносится в
// `'static`-место (тело обобщено по времени жизни области, как у колбэка).
use std::cell::Cell;
use untra_js::{Fallible, Gc, Trace};
use untra_js_core::glue;
use untra_js_core::v8::{Local, Name, PinScope, Value};

#[derive(Trace)]
struct T {
    id: u32,
}

thread_local! {
    static KEEP: Cell<Option<Gc<'static, T>>> = const { Cell::new(None) };
}

fn body<'s>(
    scope: &mut PinScope<'s, '_>,
    _name: Local<'s, Name>,
    data: u32,
) -> Fallible<Option<Local<'s, Value>>> {
    let g = Gc::new(glue::cx(scope), T { id: data });
    KEEP.with(|k| k.set(Some(g))); //~ E0521
    Ok(None)
}

fn main() {
    let _ = body;
}
