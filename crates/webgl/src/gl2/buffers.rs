//! Буферы WebGL 2: `copyBufferSubData`, `getBufferSubData`, `bindBufferBase/Range`, блоки uniform.

use std::ffi::CString;

use crate::*;

const GL_UNIFORM_BUFFER: u32 = 0x8A11;
const GL_TRANSFORM_FEEDBACK_BUFFER: u32 = 0x8C8E;
const GL_MAX_UNIFORM_BUFFER_BINDINGS: u32 = 0x8A2F;
const GL_MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS: u32 = 0x8C8B;
const GL_UNIFORM_TYPE: u32 = 0x8A37;
const GL_INVALID_INDEX: u32 = 0xFFFF_FFFF;
const GL_UNIFORM_IS_ROW_MAJOR: u32 = 0x8A3E;

/// Предел числа индексных привязок цели.
fn index_limit(target: u32) -> u32 {
    if target == GL_UNIFORM_BUFFER { GL_MAX_UNIFORM_BUFFER_BINDINGS } else { GL_MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS }
}

/// Имя уходит в GL строкой C: до первого нуля.
fn c_name(name: &str) -> CString {
    CString::new(name.split('\0').next().unwrap_or_default()).unwrap_or_default()
}

impl Context {
    /// Границы `copyBufferSubData`: выход за один из буферов — `INVALID_VALUE`.
    pub fn copy_fits(&mut self, (read, write): (u32, u32), (from, to): (i32, i32), size: i32) -> bool {
        let fits = [(read, from), (write, to)].into_iter().all(|(target, at)| {
            let len = self.with(|gl| gl.object_param(ffi::ObjectParam::Buffer(target, GL_BUFFER_SIZE)));
            i64::from(at) + i64::from(size) <= i64::from(len)
        });
        if !fits {
            self.synthesize(c::INVALID_VALUE);
        }
        fits
    }

    /// `copyBufferSubData` после проверок Blink; пересечение внутри одного буфера отклоняет ANGLE.
    pub fn copy_buffer_sub_data(&mut self, (read, write): (u32, u32), (from, to): (i32, i32), size: i32) {
        self.with(|gl| gl.copy_buffer_sub_data(read, write, from as isize, to as isize, size as isize));
    }

    /// `getBufferSubData`: `len` байт с `offset`. Отказ GL — нули: клиент буфера команд обнуляет общую память до
    /// вызова и копирует её в приёмник в любом случае (`GetBufferSubDataCHROMIUM`).
    pub fn read_buffer_data(&mut self, target: u32, offset: i32, len: usize) -> Vec<u8> {
        let mut out = vec![0; len];
        self.with(|gl| gl.read_buffer_data(target, offset as isize, &mut out));
        out
    }

    /// `ValidateBufferBaseTarget`: цель индексной привязки, иначе `INVALID_ENUM`.
    pub fn valid_indexed_target(&mut self, target: u32) -> bool {
        let ok = matches!(target, GL_TRANSFORM_FEEDBACK_BUFFER | GL_UNIFORM_BUFFER);
        if !ok {
            self.synthesize(c::INVALID_ENUM);
        }
        ok
    }

    /// Номер индексной привязки: вне объявленного предела — `INVALID_VALUE`, вне настоящего — нехватка памяти.
    pub fn valid_buffer_index(&mut self, target: u32, index: u32) -> bool {
        if !self.buffer_index_declared(target, index) {
            return false;
        }
        match self.over(index_limit(target), i64::from(index) + 1) {
            Some(err) => {
                self.decoder_error(err);
                false
            }
            None => true,
        }
    }

    /// То же — только объявленный предел (`getIndexedParameter`: между пределами привязок нет, спросить можно).
    pub fn buffer_index_declared(&mut self, target: u32, index: u32) -> bool {
        let ok = i64::from(index) < self.limit(index_limit(target)).0;
        if !ok {
            self.synthesize(c::INVALID_VALUE);
        }
        ok
    }

    /// `bindBufferBase` и, с `range`, `bindBufferRange` после проверок Blink.
    pub fn bind_buffer_indexed(&mut self, target: u32, index: u32, buffer: Option<Buffer>, range: Option<(i32, i32)>) {
        let name = buffer.map_or(0, |b| b.0);
        self.with(|gl| match range {
            None => gl.bind_buffer_base(target, index, name),
            Some((offset, size)) => gl.bind_buffer_range(target, index, name, offset as isize, size as isize),
        });
    }

    /// `getIndexedParameter`, кроме привязок буферов.
    pub fn indexed_parameter(&mut self, pname: u32, index: u32) -> Value {
        if self.lost {
            return Value::Null;
        }
        match pname {
            // TRANSFORM_FEEDBACK_BUFFER_START/SIZE, UNIFORM_BUFFER_START/SIZE
            0x8C84 | 0x8C85 | 0x8A29 | 0x8A2A => {
                let target = if pname < 0x8C00 { GL_UNIFORM_BUFFER } else { GL_TRANSFORM_FEEDBACK_BUFFER };
                // Между пределами привязок нет — начальное значение; за объявленным — ошибка декодера.
                let (declared, real) = self.limit(index_limit(target));
                let n = i64::from(index);
                if n >= real && n < declared {
                    return Value::Int(0);
                }
                if n >= declared && declared != real {
                    self.decoder_error(c::INVALID_VALUE);
                    return Value::Int(-1);
                }
                Value::Int(self.gl().map_or(-1, |gl| gl.indexed_i64(pname, index)))
            }
            // BLEND_EQUATION_RGB/ALPHA, BLEND_DST/SRC_RGB/ALPHA
            0x8009 | 0x883D | 0x80C8..=0x80CB | GL_COLOR_WRITEMASK if self.extension_enabled("OES_draw_buffers_indexed") => {
                if i64::from(index) >= self.limit(GL_MAX_DRAW_BUFFERS).0 {
                    self.synthesize(c::INVALID_VALUE);
                    return Value::Null;
                }
                let v = self.gl().map_or([-1; 4], |gl| gl.indexed_ints(pname, index));
                if pname == GL_COLOR_WRITEMASK { Value::Bools(v.map(|x| x != 0).to_vec()) } else { Value::Int(i64::from(v[0])) }
            }
            _ => {
                self.synthesize(c::INVALID_ENUM);
                Value::Null
            }
        }
    }

    /// `getUniformIndices`: неизвестное имя — `INVALID_INDEX`; программа не скомпонована — ошибка ANGLE и нули.
    pub fn uniform_indices(&mut self, program: Program, names: &[String]) -> Vec<u32> {
        if names.is_empty() {
            return Vec::new();
        }
        let names: Vec<CString> = names.iter().map(|n| c_name(n)).collect();
        self.with(|gl| gl.uniform_indices(program.0, &names))
    }

    /// `getActiveUniforms`: значения по порядку `indices`; `None` — `null`.
    pub fn active_uniforms(&mut self, program: Program, indices: &[u32], pname: u32) -> Option<Vec<Value>> {
        if self.lost {
            return None;
        }
        // UNIFORM_TYPE … UNIFORM_IS_ROW_MAJOR, кроме UNIFORM_NAME_LENGTH.
        if !(GL_UNIFORM_TYPE..=GL_UNIFORM_IS_ROW_MAJOR).contains(&pname) || pname == 0x8A39 {
            self.synthesize(c::INVALID_ENUM);
            return None;
        }
        let active = self.with(|gl| gl.program_param(program.0, GL_ACTIVE_UNIFORMS)) as u32;
        if indices.iter().any(|&i| i >= active) {
            self.synthesize(c::INVALID_VALUE);
            return None;
        }
        let item = |v: i32| match pname {
            GL_UNIFORM_IS_ROW_MAJOR => Value::Bool(v != 0),
            // UNIFORM_TYPE, UNIFORM_SIZE — без знака.
            GL_UNIFORM_TYPE | 0x8A38 => Value::Int(i64::from(v as u32)),
            _ => Value::Int(i64::from(v)),
        };
        Some(self.with(|gl| gl.active_uniforms(program.0, indices, pname)).into_iter().map(item).collect())
    }

    /// `getUniformBlockIndex`: негодное имя — `INVALID_VALUE` и 0, нет блока — `INVALID_INDEX`.
    pub fn uniform_block_index(&mut self, program: Program, name: &str) -> u32 {
        if !name.encode_utf16().all(|u| valid_glsl_char(u as u8)) {
            self.synthesize(c::INVALID_VALUE);
            return 0;
        }
        // Имя сличает клиент буфера команд, дословно (`ProgramInfoManager`): ANGLE и массив `Q[n]` находит по `Q`.
        self.with(|gl| {
            let index = gl.uniform_block_index(program.0, &c_name(name));
            if index != GL_INVALID_INDEX && gl.uniform_block_name(program.0, index) != name { GL_INVALID_INDEX } else { index }
        })
    }

    /// `ValidateUniformBlockIndex`: программа не скомпонована — `INVALID_OPERATION`, нет такого блока — `INVALID_VALUE`.
    fn valid_uniform_block(&mut self, program: Program, block: u32) -> bool {
        if self.lost {
            return false;
        }
        if !self.program_linked(program) {
            self.synthesize(c::INVALID_OPERATION);
            return false;
        }
        let ok = block < self.with(|gl| gl.program_param(program.0, GL_ACTIVE_UNIFORM_BLOCKS)) as u32;
        if !ok {
            self.synthesize(c::INVALID_VALUE);
        }
        ok
    }

    pub fn uniform_block_parameter(&mut self, program: Program, block: u32, pname: u32) -> Value {
        if !self.valid_uniform_block(program, block) {
            return Value::Null;
        }
        match pname {
            // UNIFORM_BLOCK_BINDING, UNIFORM_BLOCK_DATA_SIZE, UNIFORM_BLOCK_ACTIVE_UNIFORMS
            0x8A3F | 0x8A40 | 0x8A42 => Value::Int(i64::from(self.with(|gl| gl.uniform_block_param(program.0, block, pname)) as u32)),
            // UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES
            0x8A43 => Value::Uints(self.with(|gl| gl.uniform_block_uniforms(program.0, block))),
            // UNIFORM_BLOCK_REFERENCED_BY_VERTEX_SHADER, UNIFORM_BLOCK_REFERENCED_BY_FRAGMENT_SHADER
            0x8A44 | 0x8A46 => Value::Bool(self.with(|gl| gl.uniform_block_param(program.0, block, pname)) != 0),
            _ => {
                self.synthesize(c::INVALID_ENUM);
                Value::Null
            }
        }
    }

    pub fn uniform_block_name(&mut self, program: Program, block: u32) -> Option<String> {
        if !self.valid_uniform_block(program, block) {
            return None;
        }
        Some(self.with(|gl| gl.uniform_block_name(program.0, block))).filter(|n| !n.is_empty())
    }

    /// `uniformBlockBinding`: точку привязки Blink не сверяет — за пределом ошибка декодера.
    pub fn uniform_block_binding(&mut self, program: Program, block: u32, binding: u32) {
        if !self.valid_uniform_block(program, block) {
            return;
        }
        if let Some(err) = self.over(GL_MAX_UNIFORM_BUFFER_BINDINGS, i64::from(binding) + 1) {
            self.decoder_error(err);
            return;
        }
        self.with(|gl| gl.uniform_block_binding(program.0, block, binding));
    }
}
