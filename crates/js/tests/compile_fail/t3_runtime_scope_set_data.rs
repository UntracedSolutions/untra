// Уровень 3: область `Runtime::scope` тоже не даёт изолята.
#![forbid(unsafe_code)]

fn main() {
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| rs.set_data(0, std::ptr::null_mut())); //~ E0599
}
