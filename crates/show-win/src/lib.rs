//! Окно просмотра `--show`: показывает готовые картинки BGRA и ничего больше. Вне Windows крейт пуст. См. `SPEC.md`.

#[cfg(any(windows, test))]
mod geom;
#[cfg(windows)]
mod win;

#[cfg(windows)]
pub use win::Window;
