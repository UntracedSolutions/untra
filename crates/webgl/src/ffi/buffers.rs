//! Буферы WebGL 2: копирование, чтение, индексные привязки, блоки uniform.

use super::*;

fns!(BufferFns {
    copy_buffer_sub_data = "glCopyBufferSubData": fn(u32, u32, isize, isize, isize);
    map_buffer_range = "glMapBufferRange": fn(u32, isize, isize, u32) -> *mut c_void;
    unmap_buffer = "glUnmapBuffer": fn(u32) -> u8;
    bind_buffer_base = "glBindBufferBase": fn(u32, u32, u32);
    bind_buffer_range = "glBindBufferRange": fn(u32, u32, u32, isize, isize);
    get_integeri_v = "glGetIntegeri_v": fn(u32, u32, *mut i32);
    get_integer64i_v = "glGetInteger64i_v": fn(u32, u32, *mut i64);
    get_uniform_indices = "glGetUniformIndices": fn(u32, i32, *const *const c_char, *mut u32);
    get_active_uniformsiv = "glGetActiveUniformsiv": fn(u32, i32, *const u32, u32, *mut i32);
    get_uniform_block_index = "glGetUniformBlockIndex": fn(u32, *const c_char) -> u32;
    get_active_uniform_blockiv = "glGetActiveUniformBlockiv": fn(u32, u32, u32, *mut i32);
    get_active_uniform_block_name = "glGetActiveUniformBlockName": fn(u32, u32, i32, *mut i32, *mut c_char);
    uniform_block_binding = "glUniformBlockBinding": fn(u32, u32, u32);
});

const GL_MAP_READ_BIT: u32 = 1;

impl Angle {
    pub(crate) fn copy_buffer_sub_data(&self, read: u32, write: u32, from: isize, to: isize, size: isize) {
        // SAFETY: только числа; границы буферов проверяет ANGLE.
        unsafe { (self.buffers.copy_buffer_sub_data)(read, write, from, to, size) }
    }

    /// Байты буфера цели `target` с `offset` в `out`; отказ GL (ошибка — в `getError`) — `out` не меняется.
    pub(crate) fn read_buffer_data(&self, target: u32, offset: isize, out: &mut [u8]) {
        let Ok(len) = isize::try_from(out.len()) else { return };
        // SAFETY: при успехе ANGLE отдаёт `len` байт, доступных до `glUnmapBuffer`; `out` — другая память.
        unsafe {
            let p = (self.buffers.map_buffer_range)(target, offset, len, GL_MAP_READ_BIT);
            if p.is_null() {
                return;
            }
            std::ptr::copy_nonoverlapping(p.cast::<u8>(), out.as_mut_ptr(), out.len());
            (self.buffers.unmap_buffer)(target);
        }
    }

    pub(crate) fn bind_buffer_base(&self, target: u32, index: u32, buffer: u32) {
        // SAFETY: перечисление, номер и имя.
        unsafe { (self.buffers.bind_buffer_base)(target, index, buffer) }
    }

    pub(crate) fn bind_buffer_range(&self, target: u32, index: u32, buffer: u32, offset: isize, size: isize) {
        // SAFETY: перечисление, номер, имя и числа.
        unsafe { (self.buffers.bind_buffer_range)(target, index, buffer, offset, size) }
    }

    /// Целые индексного параметра (`COLOR_WRITEMASK` — четыре, прочие — одно); ошибка GL — `-1`.
    pub(crate) fn indexed_ints(&self, pname: u32, index: u32) -> [i32; 4] {
        let mut v = [-1; 4];
        // SAFETY: больше четырёх значений индексных параметров не бывает.
        unsafe { (self.buffers.get_integeri_v)(pname, index, v.as_mut_ptr()) };
        v
    }

    /// 64-битный индексный параметр; ошибка GL — `-1`.
    pub(crate) fn indexed_i64(&self, pname: u32, index: u32) -> i64 {
        let mut v = -1;
        // SAFETY: одно значение в локальную переменную.
        unsafe { (self.buffers.get_integer64i_v)(pname, index, &mut v) };
        v
    }

    /// Номера uniform по именам; ошибка GL — нули.
    pub(crate) fn uniform_indices(&self, program: u32, names: &[CString]) -> Vec<u32> {
        let ptrs: Vec<*const c_char> = names.iter().map(|n| n.as_ptr()).collect();
        let mut out = vec![0; names.len()];
        let Ok(n) = i32::try_from(names.len()) else { return out };
        // SAFETY: `n` указателей на строки с нулём в конце, живых до конца вызова, и `n` мест под ответ.
        unsafe { (self.buffers.get_uniform_indices)(program, n, ptrs.as_ptr(), out.as_mut_ptr()) };
        out
    }

    /// Параметр `pname` каждого из uniform `indices`; ошибка GL — нули.
    pub(crate) fn active_uniforms(&self, program: u32, indices: &[u32], pname: u32) -> Vec<i32> {
        let mut out = vec![0; indices.len()];
        let Ok(n) = i32::try_from(indices.len()) else { return out };
        // SAFETY: `n` номеров и `n` мест под ответ, по одному целому на номер.
        unsafe { (self.buffers.get_active_uniformsiv)(program, n, indices.as_ptr(), pname, out.as_mut_ptr()) };
        out
    }

    pub(crate) fn uniform_block_index(&self, program: u32, name: &CStr) -> u32 {
        // SAFETY: строка завершена нулём и живёт до конца вызова.
        unsafe { (self.buffers.get_uniform_block_index)(program, name.as_ptr()) }
    }

    /// `n` целых параметра блока uniform; сколько их пишет `pname`, знает вызывающий крейт: у
    /// `UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES` — `UNIFORM_BLOCK_ACTIVE_UNIFORMS`, у прочих одно.
    fn block_ints(&self, program: u32, block: u32, pname: u32, n: usize) -> Vec<i32> {
        let mut v = vec![0; n.max(1)];
        // SAFETY: `v` вмещает все значения `pname` — оба вызова ниже соблюдают число из описания.
        unsafe { (self.buffers.get_active_uniform_blockiv)(program, block, pname, v.as_mut_ptr()) };
        v.truncate(n);
        v
    }

    /// Параметр блока из одного целого; список номеров — [`Angle::uniform_block_uniforms`].
    pub(crate) fn uniform_block_param(&self, program: u32, block: u32, pname: u32) -> i32 {
        if pname == GL_UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES {
            return 0;
        }
        self.block_ints(program, block, pname, 1)[0]
    }

    /// `UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES`.
    pub(crate) fn uniform_block_uniforms(&self, program: u32, block: u32) -> Vec<u32> {
        const GL_UNIFORM_BLOCK_ACTIVE_UNIFORMS: u32 = 0x8A42;
        let n = self.uniform_block_param(program, block, GL_UNIFORM_BLOCK_ACTIVE_UNIFORMS).max(0) as usize;
        self.block_ints(program, block, GL_UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES, n).into_iter().map(|x| x as u32).collect()
    }

    /// Имя блока; нет — пустая строка.
    pub(crate) fn uniform_block_name(&self, program: u32, block: u32) -> String {
        const GL_ACTIVE_UNIFORM_BLOCK_MAX_NAME_LENGTH: u32 = 0x8A35;
        let max = self.program_param(program, GL_ACTIVE_UNIFORM_BLOCK_MAX_NAME_LENGTH).max(0);
        let mut buf = vec![0u8; max as usize + 1];
        let mut len = 0;
        // SAFETY: в `buf` места больше, чем `max`; длину без нуля ANGLE пишет в `len`.
        unsafe { (self.buffers.get_active_uniform_block_name)(program, block, max, &mut len, buf.as_mut_ptr().cast()) };
        buf.truncate(len.max(0) as usize);
        String::from_utf8_lossy(&buf).into_owned()
    }

    pub(crate) fn uniform_block_binding(&self, program: u32, block: u32, binding: u32) {
        // SAFETY: имя и числа.
        unsafe { (self.buffers.uniform_block_binding)(program, block, binding) }
    }
}

const GL_UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES: u32 = 0x8A43;
