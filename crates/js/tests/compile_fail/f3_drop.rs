// Находка 3: GC-объект с `Drop` не компилируется: деструктор при подметании
// мог бы вынести GC-ссылку из объекта.
use untra_js::{Member, Trace};

#[derive(Trace)] //~ E0119
struct T {
    next: Member<T>,
}

impl Drop for T {
    fn drop(&mut self) {}
}

fn main() {}
