// Проход 3 (ADR 014): фасад `untra-js` не реэкспортирует `glue` и `v8` —
// у уровня 3 этих имён нет.
use untra_js::glue; //~ E0432
use untra_js::v8; //~ E0432

fn main() {}
