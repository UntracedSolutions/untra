//! Тесты untra-js одним бинарником: модуль — бывший файл `tests/<имя>.rs`, общие наборы —
//! `el` (цикл событий) и `snap` (снимок). Отдельными процессами остаются: `abuse` и
//! `compile_fail` (их зовёт `./x own`), `event_loop_stress` (стресс GC на весь процесс),
//! `snapshot_first_isolate` и `snapshot_threads` (первый изолят процесса), `intl_defaults`
//! (язык и пояс ICU на процесс); тесты под стрессом GC — `tests/stress`.

mod attachments;
mod basic;
mod cached_accessor;
mod collection;
mod compile_function;
mod console;
mod console_sink;
mod cross_origin;
mod el;
mod event_loop;
mod glue;
mod hot_path;
mod incumbent;
mod modules;
mod realm;
mod snap;
mod snapshot;
mod transfer;
mod values;
mod wasm_streaming;
mod time_zone;
mod workers;
mod worlds;
