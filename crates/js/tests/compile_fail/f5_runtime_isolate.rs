// Находка 5: у `Runtime` нет доступа к `OwnedIsolate` (подмена через `mem::replace`).
fn main() {
    let mut rt = untra_js::Runtime::new();
    let _ = rt.isolate(); //~ E0599
}
