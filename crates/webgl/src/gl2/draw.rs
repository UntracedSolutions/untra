//! Рисование WebGL 2: целые uniform и атрибуты, экземпляры, `drawBuffers`, `clearBuffer*`.

use std::ffi::CString;

use crate::query::Attrib;
use crate::*;

const GL_COLOR: u32 = 0x1800;
const GL_DEPTH: u32 = 0x1801;
const GL_STENCIL: u32 = 0x1802;
const GL_MAX_COLOR_ATTACHMENTS: u32 = 0x8CDF;

/// Каким вызовом задано значение атрибута (Blink `vertex_attrib_type_`; без записи — `vertexAttrib*f`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AttribInt {
    Int,
    Uint,
}

impl Context {
    /// `getFragDataLocation`: нет — `-1`.
    pub fn frag_data_location(&mut self, program: Program, name: &str) -> i32 {
        // Имя уходит в GL строкой C: до первого нуля.
        let name = CString::new(name.split('\0').next().unwrap_or_default()).unwrap_or_default();
        self.gl().map_or(-1, |gl| gl.frag_data_location(program.0, &name))
    }

    /// `uniform*ui[v]` — правила как у [`Context::uniform_i`].
    pub fn uniform_u(&mut self, n: usize, location: i32, data: &[u32]) {
        if self.lost || !self.uniform_len_ok(UniformKind::U(n), data.len()) {
            return;
        }
        self.with(|gl| gl.uniform_u(n, location, data));
    }

    /// `vertexAttribI4i[v]`: меньше четырёх чисел — `INVALID_VALUE`.
    pub fn vertex_attrib_i4(&mut self, index: u32, v: &[i32]) {
        if let Some(v) = self.four(v)
            && !self.attrib_over(index)
        {
            self.with(|gl| gl.vertex_attrib_i4(index, &v));
            self.attrib_ints.insert(index, AttribInt::Int);
        }
    }

    /// `vertexAttribI4ui[v]`.
    pub fn vertex_attrib_i4u(&mut self, index: u32, v: &[u32]) {
        if let Some(v) = self.four(v)
            && !self.attrib_over(index)
        {
            self.with(|gl| gl.vertex_attrib_i4u(index, &v));
            self.attrib_ints.insert(index, AttribInt::Uint);
        }
    }

    fn four<T: Copy>(&mut self, v: &[T]) -> Option<[T; 4]> {
        if self.lost {
            return None;
        }
        let four = v.first_chunk::<4>().copied();
        if four.is_none() {
            self.synthesize(c::INVALID_VALUE);
        }
        four
    }

    /// `CURRENT_VERTEX_ATTRIB`: вид массива — по последнему `vertexAttrib*`.
    pub(crate) fn current_vertex_attrib(&mut self, index: u32) -> Value {
        match self.attrib_ints.get(&index) {
            Some(AttribInt::Int) => Value::Ints(self.with(|gl| gl.current_vertex_attrib_i(index)).to_vec()),
            Some(AttribInt::Uint) => Value::Uints(self.with(|gl| gl.current_vertex_attrib_u(index)).to_vec()),
            None => Value::Floats(self.with(|gl| gl.current_vertex_attrib(index)).to_vec()),
        }
    }

    /// `vertexAttribIPointer` после проверок Blink; без `ARRAY_BUFFER` — как у [`Context::vertex_attrib_pointer`].
    pub fn vertex_attrib_i_pointer(&mut self, index: u32, size: i32, ty: u32, stride: i32, offset: u32) {
        if !self.valid_attrib_index(index) {
            return;
        }
        let buffer = self.array_buffer;
        if let Some(a) = self.attrib(index) {
            *a = Attrib { enabled: a.enabled, buffer, size, ty, normalized: false, stride, offset };
        }
        if buffer != 0 {
            self.with(|gl| gl.vertex_attrib_i_pointer(index, size, ty, stride, offset as usize));
        }
    }

    /// `vertexAttribDivisor`.
    pub fn vertex_attrib_divisor_gl2(&mut self, index: u32, divisor: u32) {
        if self.valid_attrib_index(index) {
            self.with(|gl| gl.vertex_attrib_divisor_gl2(index, divisor));
        }
    }

    /// `drawArraysInstanced`: отрицательные числа отвергает клиент буфера команд, ноль экземпляров до GL не доходит
    /// (`GLES2Implementation::DrawArraysInstancedANGLE`).
    pub fn draw_arrays_instanced_gl2(&mut self, mode: u32, first: i32, count: i32, instances: i32) {
        if self.lost || self.draw_refused() {
            return;
        }
        self.before_draw();
        if count < 0 || instances < 0 {
            self.decoder_error(c::INVALID_VALUE);
        } else if instances != 0 {
            self.with(|gl| gl.draw_arrays_instanced_gl2(mode, first, count, instances));
        }
    }

    /// `drawElementsInstanced`: проверки — как у [`Context::draw_elements`].
    pub fn draw_elements_instanced_gl2(&mut self, mode: u32, count: i32, ty: u32, offset: i64, instances: i32) {
        if self.lost {
            return;
        }
        let Some(offset) = self.fit_int32(offset) else { return };
        if self.draw_refused() {
            return;
        }
        self.before_draw();
        if count < 0 || instances < 0 {
            self.decoder_error(c::INVALID_VALUE);
            return;
        }
        self.with(|gl| gl.draw_elements_instanced_gl2(mode, count, ty, offset as usize, instances));
    }

    /// `drawRangeElements`: границы номеров сверяет только клиент буфера команд (`end < start`), декодер получает
    /// обычный `DrawElements`.
    pub fn draw_range_elements(&mut self, mode: u32, (start, end): (u32, u32), count: i32, ty: u32, offset: i64) {
        if self.lost {
            return;
        }
        let Some(offset) = self.fit_int32(offset) else { return };
        if self.draw_refused() {
            return;
        }
        self.before_draw();
        if end < start || count < 0 {
            self.decoder_error(c::INVALID_VALUE);
            return;
        }
        self.with(|gl| gl.draw_elements(mode, count, ty, offset as usize));
    }

    /// `drawBuffers`: сначала все перечисления, затем число и места — по буферу кадра.
    pub fn draw_buffers_gl2(&mut self, buffers: &[u32]) {
        if self.lost {
            return;
        }
        let (attachments, real_attachments) = self.limit(GL_MAX_COLOR_ATTACHMENTS);
        let color = |b: u32| b.checked_sub(GL_COLOR_ATTACHMENT0).is_some_and(|i| i64::from(i) < attachments.max(1));
        if !buffers.iter().all(|&b| b == GL_NONE || b == GL_BACK || color(b)) {
            self.synthesize(c::INVALID_ENUM);
            return;
        }
        if self.framebuffer == 0 {
            let &[buffer @ (GL_BACK | GL_NONE)] = buffers else {
                self.synthesize(c::INVALID_OPERATION);
                return;
            };
            self.with(|gl| gl.draw_buffers_gl2(&[if buffer == GL_BACK { GL_COLOR_ATTACHMENT0 } else { GL_NONE }]));
            self.back_draw_buffer = buffer;
            return;
        }
        let (declared, real) = self.limit(GL_MAX_DRAW_BUFFERS);
        let n = buffers.len() as i64;
        if n > declared.min(attachments) {
            self.synthesize(c::INVALID_VALUE);
        } else if buffers.iter().zip(GL_COLOR_ATTACHMENT0..).any(|(&b, own)| b != GL_NONE && b != own) {
            self.synthesize(c::INVALID_OPERATION);
        } else if n > real.min(real_attachments) {
            // Между настоящим и объявленным — нехватка памяти (ADR 159, решение о пределах).
            self.decoder_error(c::OUT_OF_MEMORY);
        } else {
            self.with(|gl| gl.draw_buffers_gl2(buffers));
        }
    }

    /// `clearBufferiv(buffer, drawbuffer, value, srcOffset)`.
    pub fn clear_buffer_i(&mut self, buffer: u32, drawbuffer: i32, value: &[i32], offset: u32) {
        let Some(value) = self.clear_value(buffer, value, offset) else { return };
        self.clear_if_composited(ClearCaller::DrawOrClear, 0);
        if !self.beyond_draw_buffers(buffer, drawbuffer) {
            self.with(|gl| gl.clear_buffer_i(buffer, drawbuffer, value));
        }
    }

    /// `clearBufferuiv`: показанный буфер рисования Blink здесь не чистит.
    pub fn clear_buffer_u(&mut self, buffer: u32, drawbuffer: i32, value: &[u32], offset: u32) {
        let Some(value) = self.clear_value(buffer, value, offset) else { return };
        if !self.beyond_draw_buffers(buffer, drawbuffer) {
            self.with(|gl| gl.clear_buffer_u(buffer, drawbuffer, value));
        }
    }

    /// `clearBufferfv`: единственный, кто отмечает холст изменённым.
    pub fn clear_buffer_f(&mut self, buffer: u32, drawbuffer: i32, value: &[f32], offset: u32) {
        let Some(value) = self.clear_value(buffer, value, offset) else { return };
        self.clear_if_composited(ClearCaller::DrawOrClear, 0);
        if !self.beyond_draw_buffers(buffer, drawbuffer) {
            self.with(|gl| gl.clear_buffer_f(buffer, drawbuffer, value));
        }
        self.mark_contents_changed();
    }

    /// `clearBufferfi`.
    pub fn clear_buffer_fi(&mut self, buffer: u32, drawbuffer: i32, depth: f32, stencil: i32) {
        if self.lost {
            return;
        }
        self.clear_if_composited(ClearCaller::DrawOrClear, 0);
        self.with(|gl| gl.clear_buffer_fi(buffer, drawbuffer, depth, stencil));
    }

    /// `ValidateClearBuffer`: значение очистки с `srcOffset`.
    fn clear_value<'a, T>(&mut self, buffer: u32, value: &'a [T], offset: u32) -> Option<&'a [T]> {
        if self.lost {
            return None;
        }
        // Длина и разность — `GLsizei`.
        let left = i32::try_from(value.len()).ok().and_then(|n| i32::try_from(i64::from(n) - i64::from(offset)).ok());
        let err = match (left, buffer) {
            (None, _) => c::INVALID_VALUE,
            (Some(n), GL_COLOR) if n < 4 => c::INVALID_VALUE,
            (Some(n), GL_DEPTH | GL_STENCIL) if n < 1 => c::INVALID_VALUE,
            (_, GL_COLOR | GL_DEPTH | GL_STENCIL) => return value.get(offset as usize..),
            _ => c::INVALID_ENUM,
        };
        self.synthesize(err);
        None
    }

    /// Цветной буфер между настоящим и объявленным `MAX_DRAW_BUFFERS`: задать его [`Context::draw_buffers_gl2`] не
    /// даст, там всегда `NONE` — очистка ничего не меняет.
    fn beyond_draw_buffers(&self, buffer: u32, drawbuffer: i32) -> bool {
        buffer == GL_COLOR && self.over(GL_MAX_DRAW_BUFFERS, i64::from(drawbuffer) + 1) == Some(c::OUT_OF_MEMORY)
    }
}
