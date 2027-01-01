// Проход 3: снять запрет в исходнике нельзя — `forbid` из `[lints]` сильнее
// `allow` в атрибуте.
#![allow(unsafe_code)] //~ E0453
use untra_js::{Member, Trace, Visitor};

struct T {
    next: Member<T>,
}

unsafe impl Trace for T { //~ unsafe_code
    fn trace(&self, v: &mut Visitor<'_>) {
        self.next.trace(v);
    }
}

fn main() {}
