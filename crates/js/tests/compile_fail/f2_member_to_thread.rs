// Находка 2: GC-ссылки не уходят в другой поток (куча своя у каждого изолята).
use untra_js::{Member, Trace};

#[derive(Trace)]
struct T {
    id: u32,
}

fn main() {
    let m = Member::<T>::empty();
    std::thread::spawn(move || drop(m)); //~ E0277
}
