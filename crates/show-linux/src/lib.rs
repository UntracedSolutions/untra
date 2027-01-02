//! Окно просмотра `--show` для Linux: показывает готовые картинки BGRA и ничего больше. Вне Linux крейт пуст.
//! См. `SPEC.md`.

#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
mod bar;
#[cfg(target_os = "linux")]
mod dial;
#[cfg(target_os = "linux")]
#[allow(dead_code)]
// Нужно не всё: рамку и перетаскивание краёв здесь ведёт оконный менеджер.
#[path = "../../show-win/src/geom.rs"]
mod geom;
#[cfg(target_os = "linux")]
mod place;
#[cfg(target_os = "linux")]
mod scale;
#[cfg(all(test, target_os = "linux"))]
mod tests;
#[cfg(target_os = "linux")]
mod wayland;
#[cfg(target_os = "linux")]
mod window;
#[cfg(target_os = "linux")]
mod x11;

#[cfg(target_os = "linux")]
pub use window::Window;
