// Находка 3: то же для GC-ссылки, спрятанной во вложенном типе.
use untra_js::{Member, MemberVec, Trace};

#[derive(Trace)]
struct Inner {
    list: MemberVec<Inner>,
}

#[derive(Trace)]
struct T {
    #[no_trace]
    inner: Option<Box<Inner>>, //~ E0277
    next: Member<T>,
}

fn main() {}
