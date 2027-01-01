// Проход 3 (обход из третьего аудита): без `#![forbid(unsafe_code)]` в
// исходнике (снят или закомментирован) запрет всё равно действует — он
// задан `[workspace.lints]` (здесь — `[lints]` фикстуры), а не текстом.
// #![forbid(unsafe_code)]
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
