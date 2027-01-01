// Проход 3: ядро не подключается `extern crate` мимо `Cargo.toml` — оно
// лежит в каталоге сборки как транзитивная зависимость (`-L dependency=`),
// а поиск прямой зависимости туда не смотрит.
extern crate untra_js_core; //~ E0463
extern crate v8; //~ E0463

fn main() {}
