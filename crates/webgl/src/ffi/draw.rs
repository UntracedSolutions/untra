//! Рисование WebGL 2: целые uniform и атрибуты, экземпляры, `drawBuffers`, `clearBuffer*`.

use super::*;

type UniformMatrix = unsafe extern "C" fn(i32, i32, u8, *const f32);

fns!(DrawFns {
    get_frag_data_location = "glGetFragDataLocation": fn(u32, *const c_char) -> i32;
    uniform1uiv = "glUniform1uiv": fn(i32, i32, *const u32);
    uniform2uiv = "glUniform2uiv": fn(i32, i32, *const u32);
    uniform3uiv = "glUniform3uiv": fn(i32, i32, *const u32);
    uniform4uiv = "glUniform4uiv": fn(i32, i32, *const u32);
    uniform_matrix2x3fv = "glUniformMatrix2x3fv": fn(i32, i32, u8, *const f32);
    uniform_matrix3x2fv = "glUniformMatrix3x2fv": fn(i32, i32, u8, *const f32);
    uniform_matrix2x4fv = "glUniformMatrix2x4fv": fn(i32, i32, u8, *const f32);
    uniform_matrix4x2fv = "glUniformMatrix4x2fv": fn(i32, i32, u8, *const f32);
    uniform_matrix3x4fv = "glUniformMatrix3x4fv": fn(i32, i32, u8, *const f32);
    uniform_matrix4x3fv = "glUniformMatrix4x3fv": fn(i32, i32, u8, *const f32);
    vertex_attrib_i4iv = "glVertexAttribI4iv": fn(u32, *const i32);
    vertex_attrib_i4uiv = "glVertexAttribI4uiv": fn(u32, *const u32);
    get_vertex_attrib_iiv = "glGetVertexAttribIiv": fn(u32, u32, *mut i32);
    get_vertex_attrib_iuiv = "glGetVertexAttribIuiv": fn(u32, u32, *mut u32);
    vertex_attrib_i_pointer = "glVertexAttribIPointer": fn(u32, i32, u32, i32, *const c_void);
    vertex_attrib_divisor = "glVertexAttribDivisor": fn(u32, u32);
    draw_arrays_instanced = "glDrawArraysInstanced": fn(u32, i32, i32, i32);
    draw_elements_instanced = "glDrawElementsInstanced": fn(u32, i32, u32, *const c_void, i32);
    draw_buffers = "glDrawBuffers": fn(i32, *const u32);
    clear_bufferiv = "glClearBufferiv": fn(u32, i32, *const i32);
    clear_bufferuiv = "glClearBufferuiv": fn(u32, i32, *const u32);
    clear_bufferfv = "glClearBufferfv": fn(u32, i32, *const f32);
    clear_bufferfi = "glClearBufferfi": fn(u32, i32, f32, i32);
});

const GL_CURRENT_VERTEX_ATTRIB: u32 = 0x8626;

/// Чисел в значении `glClearBuffer*`: у `COLOR` четыре, у остальных одно.
fn clear_len(buffer: u32) -> usize {
    if buffer == 0x1800 { 4 } else { 1 }
}

impl DrawFns {
    /// `glUniformMatrix{c}x{r}fv`.
    pub(super) fn uniform_matrix(&self, c: usize, r: usize) -> Option<UniformMatrix> {
        Some(match (c, r) {
            (2, 3) => self.uniform_matrix2x3fv,
            (3, 2) => self.uniform_matrix3x2fv,
            (2, 4) => self.uniform_matrix2x4fv,
            (4, 2) => self.uniform_matrix4x2fv,
            (3, 4) => self.uniform_matrix3x4fv,
            (4, 3) => self.uniform_matrix4x3fv,
            _ => return None,
        })
    }
}

impl Angle {
    pub(crate) fn frag_data_location(&self, program: u32, name: &CStr) -> i32 {
        // SAFETY: строка завершена нулём и живёт до конца вызова.
        unsafe { (self.draw.get_frag_data_location)(program, name.as_ptr()) }
    }

    /// `glUniform{n}uiv`; длина кратна `n` (проверено здесь).
    pub(crate) fn uniform_u(&self, n: usize, location: i32, data: &[u32]) {
        let f = match n {
            1 => self.draw.uniform1uiv,
            2 => self.draw.uniform2uiv,
            3 => self.draw.uniform3uiv,
            4 => self.draw.uniform4uiv,
            _ => return,
        };
        let Ok(count) = i32::try_from(data.len() / n) else { return };
        // SAFETY: ANGLE читает `count × n` чисел — не больше длины среза.
        unsafe { f(location, count, data.as_ptr()) }
    }

    pub(crate) fn vertex_attrib_i4(&self, index: u32, v: &[i32; 4]) {
        // SAFETY: читаются ровно четыре числа.
        unsafe { (self.draw.vertex_attrib_i4iv)(index, v.as_ptr()) }
    }

    pub(crate) fn vertex_attrib_i4u(&self, index: u32, v: &[u32; 4]) {
        // SAFETY: читаются ровно четыре числа.
        unsafe { (self.draw.vertex_attrib_i4uiv)(index, v.as_ptr()) }
    }

    /// `CURRENT_VERTEX_ATTRIB` атрибута, заданного `vertexAttribI4i[v]`.
    pub(crate) fn current_vertex_attrib_i(&self, index: u32) -> [i32; 4] {
        let mut v = [0; 4];
        // SAFETY: у этого параметра четыре значения.
        unsafe { (self.draw.get_vertex_attrib_iiv)(index, GL_CURRENT_VERTEX_ATTRIB, v.as_mut_ptr()) };
        v
    }

    /// `CURRENT_VERTEX_ATTRIB` атрибута, заданного `vertexAttribI4ui[v]`.
    pub(crate) fn current_vertex_attrib_u(&self, index: u32) -> [u32; 4] {
        let mut v = [0; 4];
        // SAFETY: у этого параметра четыре значения.
        unsafe { (self.draw.get_vertex_attrib_iuiv)(index, GL_CURRENT_VERTEX_ATTRIB, v.as_mut_ptr()) };
        v
    }

    pub(crate) fn vertex_attrib_i_pointer(&self, index: u32, size: i32, ty: u32, stride: i32, offset: usize) {
        // SAFETY: `offset` — смещение в `ARRAY_BUFFER`: клиентские массивы выключены.
        unsafe { (self.draw.vertex_attrib_i_pointer)(index, size, ty, stride, offset as *const c_void) }
    }

    pub(crate) fn vertex_attrib_divisor_gl2(&self, index: u32, divisor: u32) {
        // SAFETY: только числа.
        unsafe { (self.draw.vertex_attrib_divisor)(index, divisor) }
    }

    pub(crate) fn draw_arrays_instanced_gl2(&self, mode: u32, first: i32, count: i32, instances: i32) {
        // SAFETY: границы вершинных буферов проверяет ANGLE (контекст WebGL, robust access).
        unsafe { (self.draw.draw_arrays_instanced)(mode, first, count, instances) }
    }

    pub(crate) fn draw_elements_instanced_gl2(&self, mode: u32, count: i32, ty: u32, offset: usize, instances: i32) {
        // SAFETY: `offset` — смещение в `ELEMENT_ARRAY_BUFFER`: клиентские массивы выключены, границы проверяет ANGLE.
        unsafe { (self.draw.draw_elements_instanced)(mode, count, ty, offset as *const c_void, instances) }
    }

    pub(crate) fn draw_buffers_gl2(&self, buffers: &[u32]) {
        let Ok(n) = i32::try_from(buffers.len()) else { return };
        // SAFETY: читается ровно `n` чисел — длина среза.
        unsafe { (self.draw.draw_buffers)(n, buffers.as_ptr()) }
    }

    /// `glClearBufferiv`; коротких `value` не передаёт (у `uiv` и `fv` — так же).
    pub(crate) fn clear_buffer_i(&self, buffer: u32, drawbuffer: i32, value: &[i32]) {
        if value.len() >= clear_len(buffer) {
            // SAFETY: ANGLE читает не больше `clear_len(buffer)` чисел.
            unsafe { (self.draw.clear_bufferiv)(buffer, drawbuffer, value.as_ptr()) }
        }
    }

    pub(crate) fn clear_buffer_u(&self, buffer: u32, drawbuffer: i32, value: &[u32]) {
        if value.len() >= clear_len(buffer) {
            // SAFETY: как в `clear_buffer_i`.
            unsafe { (self.draw.clear_bufferuiv)(buffer, drawbuffer, value.as_ptr()) }
        }
    }

    pub(crate) fn clear_buffer_f(&self, buffer: u32, drawbuffer: i32, value: &[f32]) {
        if value.len() >= clear_len(buffer) {
            // SAFETY: как в `clear_buffer_i`.
            unsafe { (self.draw.clear_bufferfv)(buffer, drawbuffer, value.as_ptr()) }
        }
    }

    pub(crate) fn clear_buffer_fi(&self, buffer: u32, drawbuffer: i32, depth: f32, stencil: i32) {
        // SAFETY: только числа.
        unsafe { (self.draw.clear_bufferfi)(buffer, drawbuffer, depth, stencil) }
    }
}
