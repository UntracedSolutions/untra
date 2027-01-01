// Уровень 3: через `Scope` не вызвать методы изолята (`set_data` без
// проверки границ и т. п.).
#![forbid(unsafe_code)]
use untra_js::Scope;

fn f(cx: &mut Scope<'_, '_>) {
    cx.set_data(0, std::ptr::null_mut()); //~ E0599
}

fn main() {
    let _ = f;
}
