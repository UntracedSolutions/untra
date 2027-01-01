// Находка 1: `Gc` не выносится за границу, на которой усекается стек корней.
use untra_js::{Gc, Scope, Trace};

#[derive(Trace)]
struct T {
    id: u32,
}

fn f<'s>(scope: &mut Scope<'s, '_>) -> u32 {
    let mut keep: Vec<Gc<'s, T>> = Vec::new();
    untra_js::nested(scope, |s| keep.push(Gc::new(s, T { id: 1 }))); //~ E0521
    keep[0].id
}

fn main() {
    let _ = f;
}
