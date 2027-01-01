//! Тесты генератора и признаков untra-bindings одним бинарником: модуль — бывший файл
//! `tests/<имя>.rs`. `conv` и `shape` — отдельные бинарники: их привязки из `OUT_DIR`
//! ссылаются на `crate::conv`, `crate::reflect`, `crate::shape` корня крейта.

// Модули сборочного шага (`gen/`) — соседи, как в build.rs; тесты используют их частично.
#[allow(dead_code)]
#[path = "../../gen/cpp.rs"]
mod cpp;
#[allow(dead_code)]
#[path = "../../gen/emit.rs"]
mod emit;
#[allow(dead_code)]
#[path = "../../gen/features.rs"]
mod features;
#[allow(dead_code)]
#[path = "../../gen/gates.rs"]
mod gates;
#[allow(dead_code)]
#[path = "../../gen/idl.rs"]
mod idl;
#[allow(dead_code)]
#[path = "../../gen/json5.rs"]
mod json5;
#[allow(dead_code)]
#[path = "../../gen/model.rs"]
mod model;
#[allow(dead_code)]
#[path = "../../gen/runtime.rs"]
mod runtime;
#[allow(dead_code)]
#[path = "../../gen/tags.rs"]
mod tags;

mod gen_emit;
mod gen_features;
mod gen_gates;
mod runtime_enabled;
