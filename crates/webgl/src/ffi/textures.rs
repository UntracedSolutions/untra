//! Текстуры WebGL 2: `texStorage*`, `texImage3D`, `texSubImage3D`, `copyTexSubImage3D`.

use super::*;
use crate::gl2::Volume;

fns!(TextureFns {
    tex_storage_2d = "glTexStorage2D": fn(u32, i32, u32, i32, i32);
    tex_storage_3d = "glTexStorage3D": fn(u32, i32, u32, i32, i32, i32);
    tex_image_3d = "glTexImage3D": fn(u32, i32, i32, i32, i32, i32, i32, u32, u32, *const c_void);
    tex_sub_image_3d = "glTexSubImage3D": fn(u32, i32, i32, i32, i32, i32, i32, i32, u32, u32, *const c_void);
    tex_image_3d_robust = "glTexImage3DRobustANGLE": fn(u32, i32, i32, i32, i32, i32, i32, u32, u32, i32, *const c_void);
    tex_sub_image_3d_robust = "glTexSubImage3DRobustANGLE": fn(u32, i32, i32, i32, i32, i32, i32, i32, u32, u32, i32, *const c_void);
    copy_tex_sub_image_3d = "glCopyTexSubImage3D": fn(u32, i32, i32, i32, i32, i32, i32, i32, i32);
});

impl Angle {
    /// `glTexStorage2D`, с глубиной — `glTexStorage3D`.
    pub(crate) fn tex_storage(&self, target: u32, levels: i32, internal: u32, (w, h, depth): (i32, i32, Option<i32>)) {
        // SAFETY: только числа и перечисления.
        unsafe {
            match depth {
                None => (self.textures.tex_storage_2d)(target, levels, internal, w, h),
                Some(d) => (self.textures.tex_storage_3d)(target, levels, internal, w, h, d),
            }
        }
    }

    /// `texImage3D`/`texSubImage3D` из памяти: ANGLE читает не больше `data.len()` байт; `None` — без данных.
    pub(crate) fn tex_image_3d(&self, v: &Volume, data: Option<&[u8]>) {
        let (len, ptr) = match data {
            Some(d) => (i32::try_from(d.len()).unwrap_or(i32::MAX), d.as_ptr().cast::<c_void>()),
            None => (0, std::ptr::null()),
        };
        let Volume { target, level, internal, size: [w, h, d], border, format, ty, at } = *v;
        // SAFETY: ANGLE (robust client memory) читает не больше `len ≤ data.len()` байт.
        unsafe {
            match at {
                None => (self.textures.tex_image_3d_robust)(target, level, internal, w, h, d, border, format, ty, len, ptr),
                Some([x, y, z]) => (self.textures.tex_sub_image_3d_robust)(target, level, x, y, z, w, h, d, format, ty, len, ptr),
            }
        }
    }

    /// То же из `PIXEL_UNPACK_BUFFER` со смещения `offset`. Без привязанного буфера ничего не делает: тогда GL
    /// читал бы указатель как память клиента.
    pub(crate) fn tex_image_3d_from_unpack_buffer(&self, v: &Volume, offset: usize) {
        const GL_PIXEL_UNPACK_BUFFER_BINDING: u32 = 0x88EF;
        if self.ints::<1>(GL_PIXEL_UNPACK_BUFFER_BINDING)[0] == 0 {
            return;
        }
        let ptr = std::ptr::without_provenance::<c_void>(offset);
        let Volume { target, level, internal, size: [w, h, d], border, format, ty, at } = *v;
        // SAFETY: привязан `PIXEL_UNPACK_BUFFER` — `ptr` GL понимает как смещение в нём (ES 3.0 §3.7.1) и память
        // клиента не читает; границы буфера проверяет ANGLE.
        unsafe {
            match at {
                None => (self.textures.tex_image_3d)(target, level, internal, w, h, d, border, format, ty, ptr),
                Some([x, y, z]) => (self.textures.tex_sub_image_3d)(target, level, x, y, z, w, h, d, format, ty, ptr),
            }
        }
    }

    /// `to` — смещение в текстуре, `(x, y, w, h)` — прямоугольник буфера кадра.
    pub(crate) fn copy_tex_sub_image_3d(&self, target: u32, level: i32, to: [i32; 3], (x, y, w, h): (i32, i32, i32, i32)) {
        // SAFETY: только числа и перечисления.
        unsafe { (self.textures.copy_tex_sub_image_3d)(target, level, to[0], to[1], to[2], x, y, w, h) }
    }
}
