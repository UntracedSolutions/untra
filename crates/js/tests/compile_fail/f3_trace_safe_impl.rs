// Находка 3: `Trace` — unsafe trait; безопасная ручная реализация не компилируется.
use untra_js::{Member, Trace, Visitor};

struct T {
    next: Member<T>,
}

impl Trace for T { //~ E0200
    fn trace(&self, _: &mut Visitor<'_>) {}
}

fn main() {}
