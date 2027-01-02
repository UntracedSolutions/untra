//! Методы расширений WebGL, сжатые текстуры, `copyTex*`, `drawingBufferStorage` и восстановление контекста:
//! проверки Blink, затем ANGLE. Номера и порядок ошибок — `webgl_rendering_context_base.cc` и файлы расширений
//! (`webgl_draw_buffers.cc`, `webgl_multi_draw.cc`, …) Chrome 157.

use crate::ffi::{Angle, Get};
use crate::*;

const GL_COPY_FLOAT_FORMATS: [u32; 9] = [0x822D, 0x822E, 0x822F, 0x8230, 0x881B, 0x8815, 0x881A, 0x8814, 0x8C3A];
const GL_COPY_HALF_FLOAT_FORMATS: [u32; 4] = [0x822D, 0x822F, 0x881B, 0x881A];
/// `kSupportedInternalFormatsES3`.
const GL_COPY_ES3_FORMATS: [u32; 35] = [
    0x8229, 0x822B, 0x8D62, 0x8051, 0x8056, 0x8057, 0x8058, 0x8059, 0x906F, 0x8C41, 0x8C43,
    0x8231, 0x8232, 0x8233, 0x8234, 0x8235, 0x8236, 0x8237, 0x8238, 0x8239, 0x823A, 0x823B, 0x823C,
    0x8D8E, 0x8D7C, 0x8D88, 0x8D76, 0x8D82, 0x8D70, 0x8D83, 0x8D71, 0x8D8F, 0x8D7D, 0x8D89, 0x8D77,
];

/// Стороны блоков ASTC: формат `0x93B0 + i` (и `0x93D0 + i` для sRGB).
const ASTC_BLOCKS: [(u64, u64); 14] = [
    (4, 4), (5, 4), (5, 5), (6, 5), (6, 6), (8, 5), (8, 6), (8, 8), (10, 5), (10, 6), (10, 8), (10, 10), (12, 10), (12, 12),
];

/// Форматы, которые расширение добавляет в `compressed_texture_formats_`, в порядке конструктора Blink.
fn compressed_formats(ext: &str) -> Vec<u32> {
    match ext {
        "EXT_texture_compression_bptc" => vec![0x8E8C, 0x8E8D, 0x8E8E, 0x8E8F],
        "EXT_texture_compression_rgtc" => vec![0x8DBB, 0x8DBC, 0x8DBD, 0x8DBE],
        "WEBGL_compressed_texture_astc" => (0..14).flat_map(|i| [0x93B0 + i, 0x93D0 + i]).collect(),
        "WEBGL_compressed_texture_etc" => {
            vec![0x9270, 0x9271, 0x9274, 0x9275, 0x9276, 0x9277, 0x9272, 0x9273, 0x9278, 0x9279]
        }
        "WEBGL_compressed_texture_etc1" => vec![0x8D64],
        "WEBGL_compressed_texture_pvrtc" => vec![0x8C00, 0x8C01, 0x8C02, 0x8C03],
        "WEBGL_compressed_texture_s3tc" => vec![0x83F0, 0x83F1, 0x83F2, 0x83F3],
        "WEBGL_compressed_texture_s3tc_srgb" => vec![0x8C4C, 0x8C4D, 0x8C4E, 0x8C4F],
        _ => Vec::new(),
    }
}

/// Размер изображения сжатого формата; `None` — формат без постоянного блока (PVRTC).
fn compressed_size(format: u32, w: i32, h: i32) -> Option<u64> {
    let ((bw, bh), bytes) = match format {
        // ETC1, DXT1, RED_RGTC1, R11_EAC, RGB8_ETC2, RGB8_PUNCHTHROUGH_ALPHA1_ETC2 и их варианты.
        0x8D64 | 0x83F0 | 0x83F1 | 0x8C4C | 0x8C4D | 0x8DBB | 0x8DBC | 0x9270 | 0x9271 | 0x9274..=0x9277 => ((4, 4), 8),
        0x83F2 | 0x83F3 | 0x8C4E | 0x8C4F | 0x8DBD | 0x8DBE | 0x8E8C..=0x8E8F | 0x9272 | 0x9273 | 0x9278 | 0x9279 => ((4, 4), 16),
        0x93B0..=0x93BD => (ASTC_BLOCKS[(format - 0x93B0) as usize], 16),
        0x93D0..=0x93DD => (ASTC_BLOCKS[(format - 0x93D0) as usize], 16),
        _ => return None,
    };
    let (w, h) = (u64::try_from(w).ok()?, u64::try_from(h).ok()?);
    Some(w.div_ceil(bw) * h.div_ceil(bh) * bytes)
}

/// Малая сторона с теми же свойствами, что у `n`: кратность 4 и степень двойки — по ним ANGLE проверяет
/// размер сжатой текстуры.
fn probe_side(n: i32) -> i32 {
    match n {
        ..=12 => n,
        _ if n & (n - 1) == 0 => 4,
        _ if n % 4 == 0 => 12,
        _ => 4 + n % 4,
    }
}

impl Context {
    /// `COMPRESSED_TEXTURE_FORMATS`: форматы включённых расширений в порядке включения.
    pub(crate) fn compressed_texture_formats(&self) -> Vec<u32> {
        self.enabled_extensions.iter().flat_map(|e| compressed_formats(e)).collect()
    }

    /// `ValidateCompressedTexFormat`: `true` — формат включённого расширения, иначе `INVALID_ENUM`.
    fn valid_compressed_format(&mut self, format: u32) -> bool {
        let ok = self.compressed_texture_formats().contains(&format);
        if !ok {
            self.synthesize(c::INVALID_ENUM);
        }
        ok
    }

    /// `compressedTexImage2D` из памяти. Привязку текстуры проверил вызывающий.
    #[allow(clippy::too_many_arguments)]
    pub fn compressed_tex_image_2d(&mut self, target: u32, level: i32, format: u32, w: i32, h: i32, border: i32, data: &[u8]) {
        if self.lost || !self.valid_compressed_format(format) {
            return;
        }
        if w < 0 || h < 0 || level < 0 || border != 0 {
            self.synthesize(c::INVALID_VALUE);
            return;
        }
        let probe = |gl: &Angle, level: i32, _: i32| {
            let (w, h, right) = (probe_side(w), probe_side(h), compressed_size(format, w, h) == Some(data.len() as u64));
            let size = compressed_size(format, w, h).unwrap_or(0) as usize + usize::from(!right);
            gl.compressed_tex_image_2d(target, level, format, w, h, 0, &vec![0; size]);
        };
        if self.tex_image_over(target, level, w, h, probe) {
            return;
        }
        self.with(|gl| gl.compressed_tex_image_2d(target, level, format, w, h, 0, data));
    }

    /// `compressedTexSubImage2D` из памяти.
    #[allow(clippy::too_many_arguments)]
    pub fn compressed_tex_sub_image_2d(&mut self, target: u32, level: i32, x: i32, y: i32, w: i32, h: i32, format: u32, data: &[u8]) {
        if self.lost || !self.valid_compressed_format(format) {
            return;
        }
        self.with(|gl| gl.compressed_tex_sub_image_2d(target, level, x, y, w, h, format, data));
    }

    /// `WEBGL_compressed_texture_astc.getSupportedProfiles()`.
    pub fn astc_profiles(&self) -> Vec<String> {
        let hdr = self.util.is_enabled("GL_KHR_texture_compression_astc_hdr");
        if hdr { vec!["ldr".into(), "hdr".into()] } else { vec!["ldr".into()] }
    }

    /// `ValidateCopyTexFormat`.
    fn valid_copy_format(&self, internal: u32) -> bool {
        let es3 = self.version == Version::WebGl2;
        matches!(internal, 0x1906..=0x190A) // ALPHA, RGB, RGBA, LUMINANCE, LUMINANCE_ALPHA
            || (es3 && GL_COPY_ES3_FORMATS.contains(&internal))
            || (self.extension_enabled("EXT_color_buffer_float") && GL_COPY_FLOAT_FORMATS.contains(&internal))
            || (self.extension_enabled("EXT_color_buffer_half_float") && GL_COPY_HALF_FLOAT_FORMATS.contains(&internal))
    }

    /// Чтение буфера кадра страницы командой `f` (`ClearIfComposited` и `ScopedDrawingBufferBinder`).
    fn reading_framebuffer(&mut self, f: impl FnOnce(&mut Self)) {
        self.clear_if_composited(ClearCaller::Other, 0);
        let Some(gl) = self.gl() else { return };
        if self.buffer.resolve_fbo == 0 || self.read_framebuffer != 0 {
            return f(self);
        }
        self.flush_errors(&gl);
        resolve(&gl, &self.buffer, self.version == Version::WebGl2, self.width, self.height);
        f(self);
        self.restore_framebuffer(&gl);
    }

    /// `copyTexImage2D`. Привязку текстуры проверил вызывающий.
    #[allow(clippy::too_many_arguments)]
    pub fn copy_tex_image_2d(&mut self, target: u32, level: i32, internal: u32, x: i32, y: i32, w: i32, h: i32, border: i32) {
        if self.lost {
            return;
        }
        if !self.valid_copy_format(internal) {
            self.synthesize(c::INVALID_ENUM);
            return;
        }
        if self.attachments_refused() {
            return;
        }
        self.reading_framebuffer(|this| {
            let probe = |gl: &Angle, level, side| gl.copy_tex_image_2d(target, level, internal, 0, 0, side, side, border);
            if !this.tex_image_over(target, level, w, h, probe) {
                this.with(|gl| gl.copy_tex_image_2d(target, level, internal, x, y, w, h, border));
            }
        });
    }

    /// `copyTexSubImage2D`: `to` — смещение в текстуре.
    #[allow(clippy::too_many_arguments)]
    pub fn copy_tex_sub_image_2d(&mut self, target: u32, level: i32, to: (i32, i32), x: i32, y: i32, w: i32, h: i32) {
        if self.lost || self.attachments_refused() {
            return;
        }
        self.reading_framebuffer(|this| this.with(|gl| gl.copy_tex_sub_image_2d(target, level, to, x, y, w, h)));
    }

    /// `ANGLE_instanced_arrays.drawArraysInstancedANGLE`: отказы — как у `drawArrays`; отрицательные числа отвергает, а
    /// ноль экземпляров пропускает клиент буфера команд (`GLES2Implementation::DrawArraysInstancedANGLE`).
    pub fn draw_arrays_instanced(&mut self, mode: u32, first: i32, count: i32, instances: i32) {
        if self.lost || self.draw_refused() {
            return;
        }
        self.before_draw();
        if count < 0 || instances < 0 {
            self.decoder_error(c::INVALID_VALUE);
        } else if instances > 0 {
            self.with(|gl| gl.draw_arrays_instanced(mode, first, count, instances));
        }
    }

    /// `ANGLE_instanced_arrays.drawElementsInstancedANGLE`: проверки — как у `drawElements`.
    pub fn draw_elements_instanced(&mut self, mode: u32, count: i32, ty: u32, offset: i64, instances: i32) {
        let Some(offset) = self.elements_offset(ty, offset) else { return };
        self.before_draw();
        if count < 0 || instances < 0 {
            self.decoder_error(c::INVALID_VALUE);
            return;
        }
        self.with(|gl| gl.draw_elements_instanced(mode, count, ty, offset as usize, instances));
    }

    /// `ANGLE_instanced_arrays.vertexAttribDivisorANGLE`.
    pub fn vertex_attrib_divisor(&mut self, index: u32, divisor: u32) {
        if !self.lost && !self.attrib_over(index) {
            self.with(|gl| gl.vertex_attrib_divisor(index, divisor));
        }
    }

    /// `WEBGL_draw_buffers.drawBuffersWEBGL`: у буфера рисования — ровно одно `BACK` или `NONE`.
    pub fn draw_buffers(&mut self, buffers: &[u32]) {
        const GL_MAX_COLOR_ATTACHMENTS: u32 = 0x8CDF;
        if self.lost {
            return;
        }
        if self.framebuffer == 0 {
            let &[buffer @ (GL_BACK | GL_NONE)] = buffers else {
                self.synthesize(c::INVALID_OPERATION);
                return;
            };
            self.with(|gl| gl.draw_buffers(&[if buffer == GL_BACK { GL_COLOR_ATTACHMENT0 } else { GL_NONE }]));
            self.back_draw_buffer = buffer;
            return;
        }
        let (declared, real) = self.limit(GL_MAX_DRAW_BUFFERS);
        let (attachments, real_attachments) = self.limit(GL_MAX_COLOR_ATTACHMENTS);
        let (max, real) = (declared.min(attachments), real.min(real_attachments));
        if buffers.len() as i64 > max {
            self.synthesize(c::INVALID_VALUE);
            return;
        }
        if buffers.iter().zip(GL_COLOR_ATTACHMENT0..).any(|(&b, own)| b != GL_NONE && b != own) {
            self.synthesize(c::INVALID_OPERATION);
            return;
        }
        // Между настоящим и объявленным — нехватка памяти (ADR 159, решение о пределах).
        if buffers.len() as i64 > real {
            self.decoder_error(c::OUT_OF_MEMORY);
            return;
        }
        self.with(|gl| gl.draw_buffers(buffers));
    }

    /// `WEBGL_debug_shaders.getTranslatedShaderSource`.
    pub fn translated_shader_source(&mut self, shader: Shader) -> String {
        self.with(|gl| gl.translated_shader_source(shader.0))
    }

    /// `ValidateDrawcount` и `ValidateArray` (`webgl_multi_draw_common.cc`) по массивам в порядке аргументов;
    /// отдаёт окна по `drawcount` чисел.
    fn multi_draw_windows<'a, const N: usize>(&mut self, arrays: [(&'a [i32], u32); N], drawcount: i32) -> Option<[&'a [i32]; N]> {
        // `kMaximumSupportedArrayBufferSize / sizeof(int32_t)`.
        const MAX_INTS: usize = ((1 << 31) - (2 << 20)) / 4;
        let Some(n) = usize::try_from(drawcount).ok().filter(|&n| n <= MAX_INTS) else {
            self.synthesize(c::INVALID_VALUE);
            return None;
        };
        let mut windows = [&[][..]; N];
        for (window, (array, offset)) in windows.iter_mut().zip(arrays) {
            let offset = offset as usize;
            if offset >= array.len() || n > array.len() - offset {
                self.synthesize(c::INVALID_OPERATION);
                return None;
            }
            *window = &array[offset..offset + n];
        }
        Some(windows)
    }

    /// `multiDrawArraysWEBGL` и, с `instances`, `multiDrawArraysInstancedWEBGL`: массив и смещение в нём. До GL — только
    /// проверка `DrawWrapper`; программу и буфер кадра проверяет GL (`webgl_multi_draw.cc`).
    /// `true` — рисование состоялось.
    pub fn multi_draw_arrays(&mut self, mode: u32, firsts: (&[i32], u32), counts: (&[i32], u32), instances: Option<(&[i32], u32)>, drawcount: i32) -> bool {
        if self.lost {
            return false;
        }
        let (f, n, i) = match instances {
            None => match self.multi_draw_windows([firsts, counts], drawcount) {
                Some([f, n]) => (f, n, None),
                None => return false,
            },
            Some(i) => match self.multi_draw_windows([firsts, counts, i], drawcount) {
                Some([f, n, i]) => (f, n, Some(i)),
                None => return false,
            },
        };
        if self.attribs_refused() {
            return false;
        }
        self.before_draw();
        if drawcount > 0 {
            self.with(|gl| gl.multi_draw_arrays(mode, f, n, i));
        }
        true
    }

    /// `multiDrawElementsWEBGL` и, с `instances`, `multiDrawElementsInstancedWEBGL`.
    #[allow(clippy::too_many_arguments)]
    pub fn multi_draw_elements(&mut self, mode: u32, counts: (&[i32], u32), ty: u32, offsets: (&[i32], u32), instances: Option<(&[i32], u32)>, drawcount: i32) -> bool {
        if self.lost {
            return false;
        }
        let (n, o, i) = match instances {
            None => match self.multi_draw_windows([counts, offsets], drawcount) {
                Some([n, o]) => (n, o, None),
                None => return false,
            },
            Some(i) => match self.multi_draw_windows([counts, offsets, i], drawcount) {
                Some([n, o, i]) => (n, o, Some(i)),
                None => return false,
            },
        };
        if self.attribs_refused() {
            return false;
        }
        self.before_draw();
        if drawcount > 0 {
            self.with(|gl| gl.multi_draw_elements(mode, n, ty, o, i));
        }
        true
    }

    /// `WEBGL_polygon_mode.polygonModeWEBGL`.
    pub fn polygon_mode(&mut self, face: u32, mode: u32) {
        self.with(|gl| gl.polygon_mode(face, mode));
    }

    /// `EXT_polygon_offset_clamp.polygonOffsetClampEXT`.
    pub fn polygon_offset_clamp(&mut self, factor: f32, units: f32, clamp: f32) {
        self.with(|gl| gl.polygon_offset_clamp(factor, units, clamp));
    }

    /// `EXT_clip_control.clipControlEXT`.
    pub fn clip_control(&mut self, origin: u32, depth: u32) {
        self.with(|gl| gl.clip_control(origin, depth));
    }

    /// `drawingBufferFormat`; у потерянного контекста 0.
    pub fn drawing_buffer_format(&self) -> u32 {
        if self.lost { 0 } else { self.color_format() }
    }

    /// `drawingBufferStorage(sizedFormat, width, height)` (`DrawingBuffer::ResizeWithFormat`): новый формат живёт
    /// и после смены размера холста. Буфер очищен, но изменённым не считается (`contents_changed_`): пока страница не
    /// нарисует, на ней остаётся показанный кадр.
    pub fn drawing_buffer_storage(&mut self, format: u32, w: i32, h: i32) {
        if self.lost {
            return;
        }
        let max = self.limit(c::MAX_RENDERBUFFER_SIZE).0;
        if w <= 0 || h <= 0 || i64::from(w) > max || i64::from(h) > max {
            self.synthesize(c::INVALID_VALUE);
            return;
        }
        if !self.requested.alpha {
            self.synthesize(c::INVALID_OPERATION);
            return;
        }
        let es3 = self.version == Version::WebGl2;
        let half_float = self.extension_enabled("EXT_color_buffer_half_float");
        let ok = match format {
            GL_RGBA8 => true,
            GL_SRGB8_ALPHA8 => es3 || self.extension_enabled("EXT_sRGB"),
            GL_RGBA16F => half_float || (es3 && self.extension_enabled("EXT_color_buffer_float")),
            _ => false,
        };
        if !ok {
            self.synthesize(c::INVALID_ENUM);
            return;
        }
        let Some(gl) = self.gl() else { return };
        self.flush_errors(&gl);
        // Текстура половинной точности WebGL1 требует расширения декодера.
        if format == GL_RGBA16F && !es3 && self.util.ensure(&gl, "GL_OES_texture_half_float").is_err() {
            self.lose();
            return;
        }
        // Без `preserveDrawingBuffer` показанный кадр — или уже в `front`, или в буфере, который ждёт очистки.
        let front = match self.front.take() {
            _ if self.contents_changed => None,
            None if self.clear_needed || self.actual.preserve_drawing_buffer => self.read_back(),
            front => front,
        };
        self.storage_format = Some(format);
        if !self.resize_framebuffer(&gl, w, h) {
            self.lose();
        }
        self.front = front;
    }

    /// Чем потерян контекст; `None` — не потерян.
    pub fn lost_mode(&self) -> Option<LostMode> {
        self.lost.then_some(self.lost_mode)
    }

    /// `MaybeRestoreContext`: новый контекст с теми же атрибутами создания и начальным состоянием под холст
    /// `width × height`. Неудача оставляет контекст потерянным.
    pub fn restore(&mut self, width: u32, height: u32) -> Result<(), Error> {
        let backend = Backend { angle: Rc::clone(&self.angle), abilities_checked: Rc::default() };
        let mut fresh = backend.open(self.version, self.requested, self.api.clone(), self.unmasked.clone(), (width, height))?;
        fresh.card = self.card;
        fresh.init_drawing_buffer()?;
        fresh.contents_changed = true;
        fresh.synthetic_errors = std::mem::take(&mut self.synthetic_errors);
        *self = fresh;
        Ok(())
    }

    /// Снимок буфера `RGBA16F`: значения приводятся к 8 битам с обрезкой к [0, 1].
    pub(crate) fn read_half_float(gl: &Angle, w: i32, h: i32, px: &mut [u8]) {
        let mut raw = vec![0u8; px.len() * 4];
        gl.read_pixels(0, 0, w, h, c::RGBA, c::FLOAT, &mut raw);
        for (p, f) in px.iter_mut().zip(raw.as_chunks::<4>().0) {
            *p = (f32::from_ne_bytes(*f).clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }

    /// Очистка буфера рисования: `drawBuffersWEBGL([NONE])` страницы на неё не действует (`ScopedDrawBuffer`).
    pub(crate) fn clear_back_buffer(&self, gl: &Angle, mask: u32) {
        let hidden = self.back_draw_buffer == GL_NONE;
        if hidden {
            gl.draw_buffers(&[GL_COLOR_ATTACHMENT0]);
        }
        gl.clear(mask);
        if hidden {
            gl.draw_buffers(&[GL_NONE]);
        }
    }

    /// Внутренний формат, формат и тип текстуры буфера рисования.
    pub(crate) fn color_texture_format(&self) -> (u32, u32, u32) {
        const GL_SRGB_ALPHA: u32 = 0x8C42;
        const GL_HALF_FLOAT: u32 = 0x140B;
        const GL_HALF_FLOAT_OES: u32 = 0x8D61;
        let es3 = self.version == Version::WebGl2;
        match self.color_format() {
            GL_SRGB8_ALPHA8 if es3 => (GL_SRGB8_ALPHA8, c::RGBA, c::UNSIGNED_BYTE),
            GL_SRGB8_ALPHA8 => (GL_SRGB_ALPHA, GL_SRGB_ALPHA, c::UNSIGNED_BYTE),
            GL_RGBA16F if es3 => (GL_RGBA16F, c::RGBA, GL_HALF_FLOAT),
            GL_RGBA16F => (c::RGBA, c::RGBA, GL_HALF_FLOAT_OES),
            GL_RGB8 => (GL_RGB, GL_RGB, c::UNSIGNED_BYTE),
            _ => (c::RGBA, c::RGBA, c::UNSIGNED_BYTE),
        }
    }
}

/// `f` без привязанного `PIXEL_UNPACK_BUFFER` страницы: выделение буфера рисования не читает из него.
pub(crate) fn without_unpack_buffer<R>(gl: &Angle, es3: bool, f: impl FnOnce() -> R) -> R {
    let unpack = if es3 { gl.get(Get::Int(GL_PIXEL_UNPACK_BUFFER_BINDING))[0] as u32 } else { 0 };
    if unpack != 0 {
        gl.bind_buffer(GL_PIXEL_UNPACK_BUFFER, 0);
    }
    let r = f();
    if unpack != 0 {
        gl.bind_buffer(GL_PIXEL_UNPACK_BUFFER, unpack);
    }
    r
}
