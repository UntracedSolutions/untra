// Находка 2: непустой `Member` вне GC-объекта не создать: только `empty()`.
use untra_js::{Gc, Member, Scope, Trace};

#[derive(Trace)]
struct T {
    id: u32,
}

fn f<'s>(scope: &mut Scope<'s, '_>) -> Vec<Member<T>> {
    let g = Gc::new(scope, T { id: 1 });
    vec![Member::new(g)] //~ E0599
}

fn main() {
    let _ = f;
}
