// Находка 3: `#[no_trace]` на поле с GC-ссылкой не компилируется (поле обязано быть `Send`).
use untra_js::{Member, Trace};

#[derive(Trace)]
struct T {
    #[no_trace]
    next: Member<T>, //~ E0277
}

fn main() {}
