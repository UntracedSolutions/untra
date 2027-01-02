//! Текстуры WebGL 2: `texStorage2D/3D`, `texImage3D`, `texSubImage3D`, `copyTexSubImage3D`.

use crate::*;

/// Вызов `texImage3D`, со смещением `at` — `texSubImage3D`.
#[derive(Debug, Clone, Copy)]
pub struct Volume {
    pub target: u32,
    pub level: i32,
    /// `internalformat`; у `texSubImage3D` не смотрится.
    pub internal: i32,
    pub size: [i32; 3],
    pub border: i32,
    pub format: u32,
    pub ty: u32,
    pub at: Option<[i32; 3]>,
}

/// Данные [`Volume`].
#[derive(Debug, Clone, Copy)]
pub enum VolumeData<'a> {
    Empty,
    /// Данные страницы в раскладке `UNPACK_*`.
    Bytes(&'a [u8]),
    /// Упакованный источник: строки и слои плотно.
    Packed(&'a [u8]),
    /// Смещение в `PIXEL_UNPACK_BUFFER`.
    Buffer(i64),
}

/// Как [`image_size`], но для объёма: `layout` — ещё `UNPACK_IMAGE_HEIGHT` и `UNPACK_SKIP_IMAGES`. Высота
/// изображения не касается последнего слоя.
pub fn volume_size(format: u32, ty: u32, [w, h, d]: [i32; 3], [alignment, row_length, skip_rows, skip_pixels, image_height, skip_images]: [i32; 6]) -> Result<u64, u32> {
    if w < 0 || h < 0 || d < 0 {
        return Err(c::INVALID_VALUE);
    }
    if w == 0 || h == 0 || d == 0 {
        return Ok(0);
    }
    let image = if image_height > 0 { image_height } else { h } as u64;
    let rows = image * (d - 1) as u64 + h as u64;
    let skip = image * skip_images.max(0) as u64 + skip_rows.max(0) as u64;
    rows_size(format, ty, w, rows, [alignment, row_length, skip_pixels], skip)
}

impl Context {
    /// `texStorage2D`, с глубиной — `texStorage3D`: Blink проверок не делает, всё отвечает ANGLE.
    pub fn tex_storage(&mut self, target: u32, levels: i32, internal: u32, size: (i32, i32, Option<i32>)) {
        if !self.lost && !self.tex_storage_over(target, levels, internal, size) {
            self.with(|gl| gl.tex_storage(target, levels, internal, size));
        }
    }

    /// `texImage3D`/`texSubImage3D` после проверок Blink (привязка, уровень, формат, размеры, объём данных).
    pub fn tex_image_3d(&mut self, v: &Volume, data: VolumeData<'_>) {
        if self.lost {
            return;
        }
        match data {
            VolumeData::Empty => self.volume(v, |gl, v| gl.tex_image_3d(v, None)),
            VolumeData::Bytes(data) => {
                // Проверка предела идёт без данных: объём у неё другой.
                if !self.volume_over(v, |gl, v| gl.tex_image_3d(v, None)) {
                    self.with(|gl| gl.tex_image_3d(v, Some(data)));
                }
            }
            VolumeData::Packed(data) => {
                if !self.volume_over(v, |gl, v| gl.tex_image_3d(v, None)) {
                    self.packed_unpack(|gl| gl.tex_image_3d(v, Some(data)));
                }
            }
            VolumeData::Buffer(offset) => {
                let Some(offset) = self.fit_int32(offset) else { return };
                self.volume(v, |gl, v| gl.tex_image_3d_from_unpack_buffer(v, offset as usize));
            }
        }
    }

    fn volume(&mut self, v: &Volume, f: impl Fn(&Angle, &Volume)) {
        if !self.volume_over(v, &f) {
            self.with(|gl| f(gl, v));
        }
    }

    /// `copyTexSubImage3D`: слой `to[2]`. Привязку текстуры проверил вызывающий.
    pub fn copy_tex_sub_image_3d(&mut self, target: u32, level: i32, to: [i32; 3], from: (i32, i32, i32, i32)) {
        if self.lost || !self.valid_read_buffer() {
            return;
        }
        self.clear_if_composited(ClearCaller::Other, 0);
        let Some(gl) = self.gl() else { return };
        if self.buffer.resolve_fbo == 0 || self.read_framebuffer != 0 {
            gl.copy_tex_sub_image_3d(target, level, to, from);
            return;
        }
        self.flush_errors(&gl);
        resolve(&gl, &self.buffer, self.version == Version::WebGl2, self.width, self.height);
        gl.copy_tex_sub_image_3d(target, level, to, from);
        self.restore_framebuffer(&gl);
    }
}
