//! Цикл событий (ADR 022) под стрессом GC: флаги `STRESS_GC_FLAGS` и полная
//! сборка перед каждым выделением в куче cppgc. Отдельный процесс — флаги V8
//! действуют на процесс.
#![forbid(unsafe_code)]

#[path = "it/el/mod.rs"]
mod el;

el::suite!(true);
