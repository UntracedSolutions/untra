// Уровень 3 (ADR 014 п. 4): у `dom` и выше нет зависимости от `v8`.
#![forbid(unsafe_code)]
use v8::Isolate; //~ E0432

fn main() {
    let _ = std::mem::size_of::<Isolate>();
}
