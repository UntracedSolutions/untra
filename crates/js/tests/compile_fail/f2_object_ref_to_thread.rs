// Находка 2: ссылка на GC-объект с GC-ссылками не уходит в другой поток.
use untra_js::{Gc, Member, Scope, Trace};

#[derive(Trace)]
struct T {
    next: Member<T>,
}

fn f<'s>(scope: &mut Scope<'s, '_>) {
    let g = Gc::new(scope, T { next: Member::empty() });
    let r: &T = &g;
    std::thread::scope(|ts| {
        ts.spawn(|| { //~ E0277
            let _ = &r.next;
        });
    });
}

fn main() {
    let _ = f;
}
