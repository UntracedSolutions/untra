#![forbid(unsafe_code)]
// Находка 3: в крейтах с `forbid(unsafe_code)` ручной
// `unsafe impl Trace` запрещён; остаётся только `#[derive(Trace)]`.
use untra_js::{Member, Trace, Visitor};

struct T {
    next: Member<T>,
}

unsafe impl Trace for T { //~ unsafe_code
    fn trace(&self, _: &mut Visitor<'_>) {}
}

fn main() {}
