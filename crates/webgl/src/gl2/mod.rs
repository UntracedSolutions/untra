//! Методы WebGL 2 по темам (`webgl2_rendering_context_base.cc`).

mod buffers;
mod draw;
mod framebuffer;
mod textures;

pub(crate) use draw::AttribInt;
pub use framebuffer::sampled_format;
pub use textures::{Volume, VolumeData, volume_size};
