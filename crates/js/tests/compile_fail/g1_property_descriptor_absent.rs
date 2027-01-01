//@ уровень 2
// Клей генератора: `PropertyDescriptor` держит хендлы без времени жизни
// области — аксессор на готовом объекте ставит `glue::define_accessor`.
use untra_js_core::v8;

fn main() {
    let _ = v8::PropertyDescriptor::new(); //~ E0433
}
