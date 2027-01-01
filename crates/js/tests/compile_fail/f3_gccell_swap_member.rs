// Находка 3/2: `GcCell::with` не даёт `&mut` к GC-ссылке (иначе её можно
// вынуть из объекта через `mem::swap`).
use untra_js::{GcCell, Member, Scope, Trace};

#[derive(Trace)]
struct T {
    next: GcCell<Member<T>>,
}

fn f(scope: &mut Scope<'_, '_>, t: &T) {
    let mut out = Member::empty();
    t.next.with(scope, |m| std::mem::swap(m, &mut out)); //~ E0599
}

fn main() {
    let _ = f;
}
