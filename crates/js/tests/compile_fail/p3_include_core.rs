// Проход 3: исходник ядра, включённый `include!`,
// компилируется как код уровня 3 — без `v8` в зависимостях и под
// `forbid(unsafe_code)`.
include!("../../core/src/scope.rs");
//~* E0433
//~* E0753
//~* unsafe_code

fn main() {}
