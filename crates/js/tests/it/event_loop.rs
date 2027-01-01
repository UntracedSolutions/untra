//! Цикл событий (ADR 022): набор `tests/it/el` без стресса GC.
#![forbid(unsafe_code)]

use crate::el;

el::suite!(false);
