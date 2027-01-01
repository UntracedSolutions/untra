//@ уровень 2
// Находка 1: `Gc` из тела колбэка не выносится в `'static`-место (тело
// обобщено по времени жизни области, на выходе стек корней усекается).
use std::cell::Cell;
use untra_js_core::v8::{FunctionCallbackArguments, Local, PinScope, Value};
use untra_js::{Fallible, Gc, Trace};
use untra_js_core::glue;

#[derive(Trace)]
struct T {
    id: u32,
}

thread_local! {
    static KEEP: Cell<Option<Gc<'static, T>>> = const { Cell::new(None) };
}

fn body<'s>(
    scope: &mut PinScope<'s, '_>,
    _args: FunctionCallbackArguments<'s>,
) -> Fallible<Option<Local<'s, Value>>> {
    let g = Gc::new(glue::cx(scope), T { id: 1 });
    KEEP.with(|k| k.set(Some(g))); //~ E0521
    Ok(None)
}

fn main() {
    let _ = body;
}
