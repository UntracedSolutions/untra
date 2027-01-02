//! Члены `WebGL2RenderingContext` по темам. Трейт реализует один блок `impl`, поэтому методы темы — макрос,
//! который раскрывается в нём (как `context_base!`), а помощники — обычные функции рядом.

#[macro_use]
pub(super) mod buffers;
#[macro_use]
mod draw;
#[macro_use]
mod framebuffer;
#[macro_use]
mod textures;
