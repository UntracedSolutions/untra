//! Запросы состояния объектов WebGL (`getBufferParameter`, `getTexParameter`, `getUniform`,
//! `getVertexAttrib`, …). Какой параметр разрешён и вид ответа — Blink
//! (`webgl_rendering_context_base.cc`, `webgl2_rendering_context_base.cc`), значение — у ANGLE.
//! Привязки объектов ведёт вызывающий.

use crate::ffi::ObjectParam;
use crate::{Buffer, Context, Program, Shader, Value, Version, consts as c};

/// Вложение буфера кадра, как его помнит вызывающий.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attached {
    None,
    Texture,
    Renderbuffer,
}

const BUFFER_SIZE: u32 = 0x8764;
const INVALID_FRAMEBUFFER_OPERATION: u32 = 0x0506;
const VERTEX_ATTRIB_ARRAY_POINTER: u32 = 0x8645;
const DEPTH_STENCIL: u32 = 0x84F9;
const DEPTH24_STENCIL8: u32 = 0x88F0;
const TYPE_NONE: i64 = 0;
const FRAMEBUFFER_DEFAULT: i64 = 0x8218;
const TEXTURE: i64 = 0x1702;
const RENDERBUFFER: i64 = 0x8D41;
const BACK: u32 = 0x0405;
const DEPTH: u32 = 0x1801;
const STENCIL: u32 = 0x1802;
const COLOR_ATTACHMENT0: u32 = 0x8CE0;
const DEPTH_ATTACHMENT: u32 = 0x8D00;
const STENCIL_ATTACHMENT: u32 = 0x8D20;
const DEPTH_STENCIL_ATTACHMENT: u32 = 0x821A;
const OBJECT_TYPE: u32 = 0x8CD0;
const OBJECT_NAME: u32 = 0x8CD1;
const COMPONENT_TYPE: u32 = 0x8211;
const COLOR_ENCODING: u32 = 0x8210;
const MAX_COLOR_ATTACHMENTS: u32 = 0x8CDF;
const LINEAR: i64 = 0x2601;
const UNSIGNED_NORMALIZED: i64 = 0x8C17;

/// Атрибут массива вершин, как его помнит клиент буфера команд (`vertex_array_object_manager.cc`):
/// запись идёт до проверок ANGLE, и `getVertexAttrib` отвечает ею даже после отказа.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Attrib {
    pub(crate) enabled: bool,
    pub(crate) buffer: u32,
    pub(crate) size: i32,
    pub(crate) ty: u32,
    pub(crate) normalized: bool,
    pub(crate) stride: i32,
    pub(crate) offset: u32,
}

impl Default for Attrib {
    fn default() -> Self {
        Attrib { enabled: false, buffer: 0, size: 4, ty: c::FLOAT, normalized: false, stride: 0, offset: 0 }
    }
}

impl Context {
    /// Атрибут текущего массива вершин; за настоящим пределом записи нет — ошибку даст ANGLE.
    pub(crate) fn attrib(&mut self, index: u32) -> Option<&mut Attrib> {
        if i64::from(index) >= self.limit(c::MAX_VERTEX_ATTRIBS).1 {
            return None;
        }
        let list = self.attribs.entry(self.vertex_array).or_default();
        let at = index as usize;
        if list.len() <= at {
            list.resize(at + 1, Attrib::default());
        }
        list.get_mut(at)
    }

    pub fn enable_vertex_attrib_array(&mut self, index: u32) {
        if !self.valid_attrib_index(index) {
            return;
        }
        if let Some(a) = self.attrib(index) {
            a.enabled = true;
        }
        self.with(|gl| gl.enable_vertex_attrib_array(index));
    }

    pub fn disable_vertex_attrib_array(&mut self, index: u32) {
        if !self.valid_attrib_index(index) {
            return;
        }
        if let Some(a) = self.attrib(index) {
            a.enabled = false;
        }
        self.with(|gl| gl.disable_vertex_attrib_array(index));
    }

    /// `vertexAttribPointer`: без `ARRAY_BUFFER` вызов до ANGLE не доходит, и ошибок размера и типа нет
    /// (`GLES2Implementation::VertexAttribPointer`).
    pub fn vertex_attrib_pointer(&mut self, index: u32, size: i32, ty: u32, normalized: bool, stride: i32, offset: u32) {
        if !self.valid_attrib_index(index) {
            return;
        }
        let buffer = self.array_buffer;
        if let Some(a) = self.attrib(index) {
            *a = Attrib { enabled: a.enabled, buffer, size, ty, normalized, stride, offset };
        }
        if buffer != 0 {
            self.with(|gl| gl.vertex_attrib_pointer(index, size, ty, normalized, stride, offset as usize));
        }
    }

    /// `RemoveBoundBuffer`: удалённый буфер снимается с `ARRAY_BUFFER`, `PIXEL_PACK_BUFFER`, `PIXEL_UNPACK_BUFFER` и
    /// атрибутов текущего массива вершин, даже если объект GL ещё держит другой массив. Привязок самого GL Blink при этом
    /// не меняет: указатель на данные страницы ANGLE принимает за смещение и должна отвергнуть (ответ в Chrome не снят).
    pub fn forget_attrib_buffer(&mut self, buffer: Buffer) {
        let buffer = buffer.0;
        for bound in [&mut self.array_buffer, &mut self.pixel_pack_buffer, &mut self.pixel_unpack_buffer] {
            if *bound == buffer {
                *bound = 0;
            }
        }
        for a in self.attribs.get_mut(&self.vertex_array).into_iter().flatten() {
            if a.buffer == buffer {
                a.buffer = 0;
            }
        }
    }

    /// Вложения `DEPTH`/`STENCIL`/`DEPTH_STENCIL` буфера кадра WebGL1 спорят (`WebGLFramebuffer::CheckDepthStencilStatus`,
    /// `webgl_framebuffer.cc`): их знает вызывающий и сообщает перед каждым рисованием, очисткой, чтением и копированием.
    pub fn set_depth_stencil_conflict(&mut self, conflict: bool) {
        self.depth_stencil_conflict = conflict;
    }

    /// Отказ рисования до GL, порядок Blink: нет программы (`ValidateRenderingState`), спор вложений WebGL1,
    /// включённый атрибут без буфера (`DrawWrapper`). Прочую неполноту буфера кадра видит только GL — позже.
    pub(crate) fn draw_refused(&mut self) -> bool {
        if !self.program_in_use {
            self.synthesize(c::INVALID_OPERATION);
            return true;
        }
        self.attachments_refused() || self.attribs_refused()
    }

    /// Отказ при споре вложений WebGL1 ([`Context::set_depth_stencil_conflict`]): `clear`, `ReadPixelsHelper`,
    /// `ValidateReadBufferAndGetInfo`, `ValidateDrawArrays`, `ValidateDrawElements`.
    pub(crate) fn attachments_refused(&mut self) -> bool {
        if self.depth_stencil_conflict {
            self.synthesize(INVALID_FRAMEBUFFER_OPERATION);
        }
        self.depth_stencil_conflict
    }

    /// `DrawWrapper`: включённый атрибут текущего массива вершин без буфера. У GL в нём остаётся прежний буфер
    /// ([`Context::vertex_attrib_pointer`]), и рисование прошло бы.
    pub(crate) fn attribs_refused(&mut self) -> bool {
        let refused = self.attribs.get(&self.vertex_array).is_some_and(|l| l.iter().any(|a| a.enabled && a.buffer == 0));
        if refused {
            self.synthesize(c::INVALID_OPERATION);
        }
        refused
    }

    /// `ValidateValueFitNonNegInt32`: отрицательное — `INVALID_VALUE`, больше `i32::MAX` — `INVALID_OPERATION`.
    pub fn fit_int32(&mut self, v: i64) -> Option<i32> {
        match i32::try_from(v) {
            Ok(v) if v >= 0 => Some(v),
            _ => {
                self.synthesize(if v < 0 { c::INVALID_VALUE } else { c::INVALID_OPERATION });
                None
            }
        }
    }

    /// Размер `bufferData`/`bufferSubData`: [`Context::fit_int32`], затем `ValidateBufferDataBufferSize` — больше
    /// `partition_alloc::MaxAllocationSize()` (2 ГиБ − 2 МиБ) — `INVALID_VALUE`.
    pub fn fit_buffer_size(&mut self, size: i64) -> Option<i32> {
        const MAX_ALLOCATION_SIZE: i32 = i32::MAX - (1 << 21) + 1;
        let size = self.fit_int32(size)?;
        if size > MAX_ALLOCATION_SIZE {
            self.synthesize(c::INVALID_VALUE);
            return None;
        }
        Some(size)
    }

    fn refuse(&mut self, err: u32) -> Value {
        self.synthesize(err);
        Value::Null
    }

    fn param(&mut self, what: ObjectParam) -> i32 {
        self.with(|gl| gl.object_param(what))
    }

    /// Перечисление — без знака, как `WebGLAny(unsigned)`.
    fn uint(&mut self, what: ObjectParam) -> Value {
        Value::Int(i64::from(self.param(what) as u32))
    }

    fn int(&mut self, what: ObjectParam) -> Value {
        Value::Int(i64::from(self.param(what)))
    }

    fn flag(&mut self, what: ObjectParam) -> Value {
        Value::Bool(self.param(what) != 0)
    }

    /// `bufferSubData` после проверки цели (`BufferSubDataImpl`): смещение — [`Context::fit_int32`], длина —
    /// [`Context::fit_buffer_size`], выход за буфер — `INVALID_VALUE`; всё это раньше ошибок декодера.
    pub fn buffer_sub_data(&mut self, target: u32, offset: i64, data: &[u8]) {
        if self.lost {
            return;
        }
        let Some(at) = self.fit_int32(offset) else { return };
        let Some(len) = self.fit_buffer_size(data.len() as i64) else { return };
        if i64::from(at) + i64::from(len) > i64::from(self.param(ObjectParam::Buffer(target, BUFFER_SIZE))) {
            self.synthesize(c::INVALID_VALUE);
            return;
        }
        self.with(|gl| gl.buffer_sub_data(target, at as isize, data));
    }

    /// `getBufferParameter`: `BUFFER_SIZE`, `BUFFER_USAGE`.
    pub fn buffer_parameter(&mut self, target: u32, pname: u32) -> Value {
        if self.lost || !self.valid_buffer_target(target) {
            return Value::Null;
        }
        match pname {
            BUFFER_SIZE => self.int(ObjectParam::Buffer(target, pname)),
            0x8765 => self.uint(ObjectParam::Buffer(target, pname)),
            _ => self.refuse(c::INVALID_ENUM),
        }
    }

    /// `getRenderbufferParameter` привязанного рендербуфера.
    pub fn renderbuffer_parameter(&mut self, target: u32, pname: u32) -> Value {
        if self.lost {
            return Value::Null;
        }
        if i64::from(target) != RENDERBUFFER {
            return self.refuse(c::INVALID_ENUM);
        }
        if self.renderbuffer == 0 {
            return self.refuse(c::INVALID_OPERATION);
        }
        match pname {
            // WIDTH, HEIGHT, RED/GREEN/BLUE/ALPHA/DEPTH/STENCIL_SIZE
            0x8D42 | 0x8D43 | 0x8D50..=0x8D55 => self.int(ObjectParam::Renderbuffer(pname)),
            // SAMPLES
            0x8CAB if self.version == Version::WebGl2 => match self.renderbuffer_samples.get(&self.renderbuffer) {
                Some(&declared) => Value::Int(declared),
                None => self.int(ObjectParam::Renderbuffer(pname)),
            },
            // INTERNAL_FORMAT — запрошенный страницей (`WebGLRenderbuffer::InternalFormat`), до хранения `RGBA4`.
            0x8D44 => Value::Int(i64::from(self.renderbuffer_formats.get(&self.renderbuffer).copied().unwrap_or(0x8056))),
            _ => self.refuse(c::INVALID_ENUM),
        }
    }

    /// Формат `renderbufferStorage` в GL (`RenderbufferStorageImpl`); незнакомый или без своего
    /// расширения — `INVALID_ENUM`.
    pub(crate) fn renderbuffer_format(&mut self, internal: u32) -> Option<u32> {
        let ok = match (self.version, internal) {
            // DEPTH_COMPONENT16, RGBA4, RGB5_A1, RGB565, STENCIL_INDEX8, DEPTH_STENCIL
            (_, 0x81A5 | 0x8056 | 0x8057 | 0x8D62 | 0x8D48 | DEPTH_STENCIL) => true,
            (Version::WebGl1, 0x8C43) => self.extension_enabled("EXT_sRGB"), // SRGB8_ALPHA8
            (Version::WebGl1, 0x881A | 0x881B) => self.extension_enabled("EXT_color_buffer_half_float"), // RGBA16F, RGB16F
            (Version::WebGl1, 0x8814) => self.extension_enabled("WEBGL_color_buffer_float"), // RGBA32F
            (Version::WebGl1, _) => false,
            // Целые: R/RG 8/16/32, RGBA 8/16/32, RGB10_A2UI.
            (_, 0x8231..=0x823C | 0x8D70 | 0x8D76 | 0x8D7C | 0x8D82 | 0x8D88 | 0x8D8E | 0x906F) => true,
            // R8, RG8, RGB8, RGBA8, RGB10_A2, SRGB8_ALPHA8
            (_, 0x8229 | 0x822B | 0x8051 | 0x8058 | 0x8059 | 0x8C43) => true,
            // DEPTH_COMPONENT24, DEPTH_COMPONENT32F, DEPTH24_STENCIL8, DEPTH32F_STENCIL8
            (_, 0x81A6 | 0x8CAC | DEPTH24_STENCIL8 | 0x8CAD) => true,
            // R16F, RG16F, RGBA16F
            (_, 0x822D | 0x822F | 0x881A) => self.extension_enabled("EXT_color_buffer_float") || self.extension_enabled("EXT_color_buffer_half_float"),
            // R32F, RG32F, RGBA32F, R11F_G11F_B10F
            (_, 0x822E | 0x8230 | 0x8814 | 0x8C3A) => self.extension_enabled("EXT_color_buffer_float"),
            (_, 0x8C3D) => self.extension_enabled("WEBGL_render_shared_exponent"), // RGB9_E5
            (_, 0x822A | 0x822C | 0x805B) => self.extension_enabled("EXT_texture_norm16"), // R16, RG16, RGBA16
            (_, 0x8F94 | 0x8F95 | 0x8F97) => self.extension_enabled("EXT_render_snorm"), // R8, RG8, RGBA8 _SNORM
            // R16, RG16, RGBA16 _SNORM
            (_, 0x8F98 | 0x8F99 | 0x8F9B) => self.extension_enabled("EXT_render_snorm") && self.extension_enabled("EXT_texture_norm16"),
            _ => false,
        };
        if !ok {
            self.synthesize(c::INVALID_ENUM);
        }
        ok.then_some(if internal == DEPTH_STENCIL { DEPTH24_STENCIL8 } else { internal })
    }

    /// `ValidateFramebufferFuncParameters`: цель и вложение.
    pub fn valid_attachment(&mut self, target: u32, attachment: u32) -> bool {
        if !self.valid_framebuffer_target(target) {
            return false;
        }
        let ok = match attachment {
            COLOR_ATTACHMENT0 | DEPTH_ATTACHMENT | STENCIL_ATTACHMENT | DEPTH_STENCIL_ATTACHMENT => true,
            _ if self.version == Version::WebGl2 || self.extension_enabled("WEBGL_draw_buffers") => {
                // Объявленный предел; сверх настоящего вложения нет.
                let (declared, real) = self.limit(MAX_COLOR_ATTACHMENTS);
                let n = i64::from(attachment) - i64::from(COLOR_ATTACHMENT0);
                if (real..declared).contains(&n) {
                    self.decoder_error(c::OUT_OF_MEMORY);
                    return false;
                }
                (0..declared).contains(&n)
            }
            _ => false,
        };
        if !ok {
            self.synthesize(c::INVALID_ENUM);
        }
        ok
    }

    /// `getFramebufferAttachmentParameter` до параметра: цель, вложение, привязанный буфер кадра. `same` —
    /// у `DEPTH_STENCIL_ATTACHMENT` WebGL2 глубина и трафарет — один объект.
    pub fn valid_attachment_query(&mut self, target: u32, attachment: u32, same: bool) -> bool {
        if self.lost {
            return false;
        }
        let es3 = self.version == Version::WebGl2;
        if es3 && self.framebuffer_binding(target) == 0 {
            // Буфер рисования WebGL2: `BACK`, `DEPTH`, `STENCIL`.
            let ok = self.valid_framebuffer_target(target);
            if ok && !matches!(attachment, BACK | DEPTH | STENCIL) {
                self.synthesize(c::INVALID_ENUM);
                return false;
            }
            return ok;
        }
        if !self.valid_attachment(target, attachment) {
            return false;
        }
        if self.framebuffer_binding(target) == 0 || !same {
            self.synthesize(c::INVALID_OPERATION);
            return false;
        }
        true
    }

    /// `getFramebufferAttachmentParameter` после [`Context::valid_attachment_query`]; `attached` — что
    /// вложено. `OBJECT_NAME` вложенного объекта знает вызывающий.
    pub fn attachment_parameter(&mut self, target: u32, attachment: u32, pname: u32, attached: Attached) -> Value {
        if self.lost {
            return Value::Null;
        }
        let es3 = self.version == Version::WebGl2;
        if es3 && self.framebuffer_binding(target) == 0 {
            return self.default_attachment_parameter(attachment, pname);
        }
        let from_gl = ObjectParam::Attachment(target, attachment, pname);
        if attached == Attached::None {
            return match pname {
                OBJECT_TYPE => Value::Int(TYPE_NONE),
                OBJECT_NAME if es3 => Value::Null,
                _ => self.refuse(if es3 { c::INVALID_OPERATION } else { c::INVALID_ENUM }),
            };
        }
        let texture = attached == Attached::Texture;
        match pname {
            OBJECT_TYPE => Value::Int(if texture { TEXTURE } else { RENDERBUFFER }),
            0x8CD2 | 0x8CD3 if texture => self.int(from_gl), // TEXTURE_LEVEL, TEXTURE_CUBE_MAP_FACE
            0x8CD4 if texture && es3 => self.int(from_gl),   // TEXTURE_LAYER
            // RED/GREEN/BLUE/ALPHA/DEPTH/STENCIL_SIZE
            0x8212..=0x8217 if es3 => self.int(from_gl),
            COLOR_ENCODING if es3 || self.extension_enabled("EXT_sRGB") => self.uint(from_gl),
            COMPONENT_TYPE if es3 || self.extension_enabled("EXT_color_buffer_half_float") || self.extension_enabled("WEBGL_color_buffer_float") => {
                if attachment == DEPTH_STENCIL_ATTACHMENT {
                    return self.refuse(c::INVALID_OPERATION);
                }
                self.uint(from_gl)
            }
            // TEXTURE_NUM_VIEWS_OVR, TEXTURE_BASE_VIEW_INDEX_OVR
            0x9630 | 0x9632 if es3 && self.extension_enabled("OVR_multiview2") => self.uint(from_gl),
            _ => self.refuse(c::INVALID_ENUM),
        }
    }

    /// Буфер рисования WebGL2 (`GetFramebufferAttachmentParameterForDefaultFramebuffer` по атрибутам
    /// контекста): своих вложений у него для страницы нет.
    fn default_attachment_parameter(&mut self, attachment: u32, pname: u32) -> Value {
        let a = self.requested;
        let present = match attachment {
            DEPTH => a.depth,
            STENCIL => a.stencil,
            _ => true,
        };
        if !present {
            return if pname == OBJECT_TYPE { Value::Int(TYPE_NONE) } else { self.refuse(c::INVALID_OPERATION) };
        }
        let bits = |on: bool, n: i64| Value::Int(if on { n } else { 0 });
        match pname {
            OBJECT_TYPE => Value::Int(FRAMEBUFFER_DEFAULT),
            0x8212..=0x8214 => bits(attachment == BACK, 8),
            0x8215 => bits(attachment == BACK && a.alpha, 8),
            0x8216 => bits(attachment == DEPTH, 24),
            0x8217 => bits(attachment == STENCIL, 8),
            COMPONENT_TYPE => Value::Int(UNSIGNED_NORMALIZED),
            COLOR_ENCODING => Value::Int(LINEAR),
            0x9630 | 0x9632 if self.extension_enabled("OVR_multiview2") => Value::Int(0),
            _ => self.refuse(c::INVALID_ENUM),
        }
    }

    /// `getTexParameter` текстуры, привязанной к `target` (цель и привязку проверил вызывающий).
    pub fn tex_parameter(&mut self, target: u32, pname: u32) -> Value {
        if self.lost {
            return Value::Null;
        }
        let es3 = self.version == Version::WebGl2;
        let what = ObjectParam::Texture(target, pname);
        match pname {
            0x2800..=0x2803 => self.uint(what), // MAG_FILTER, MIN_FILTER, WRAP_S, WRAP_T
            0x84FE if self.extension_enabled("EXT_texture_filter_anisotropic") => self.tex_float(target, pname),
            0x8072 | 0x884C | 0x884D if es3 => self.uint(what), // WRAP_R, COMPARE_MODE, COMPARE_FUNC
            0x82DF if es3 => self.uint(what),                   // IMMUTABLE_LEVELS
            0x912F if es3 => self.flag(what),                   // IMMUTABLE_FORMAT
            0x813C | 0x813D if es3 => self.int(what),           // BASE_LEVEL, MAX_LEVEL
            0x813A | 0x813B if es3 => self.tex_float(target, pname), // MIN_LOD, MAX_LOD
            0x90EA if es3 && self.extension_enabled("WEBGL_stencil_texturing") => self.uint(what),
            _ => self.refuse(c::INVALID_ENUM),
        }
    }

    fn tex_float(&mut self, target: u32, pname: u32) -> Value {
        Value::Float(f64::from(self.with(|gl| gl.tex_parameter_float(target, pname))))
    }

    /// `getShaderSource`: строка последнего `shaderSource`, до неё — пустая.
    pub fn shader_source_text(&self, shader: Shader) -> String {
        self.shader_sources.get(&shader.0).cloned().unwrap_or_default()
    }

    /// `getUniform(program, location)`: место принадлежит программе (проверил вызывающий). Тип — у
    /// активной переменной с этим местом (`GetUniform` перебирает их вместе с элементами массивов); нет
    /// такой — `INVALID_VALUE`.
    pub fn uniform(&mut self, program: Program, location: i32) -> Value {
        if self.lost {
            return Value::Null;
        }
        let count = self.with(|gl| gl.program_param(program.0, crate::GL_ACTIVE_UNIFORMS));
        let mut found = None;
        for i in 0..u32::try_from(count).unwrap_or(0) {
            let Some((size, ty, name)) = self.active_info(true, program, i) else { return Value::Null };
            let base = name.strip_suffix("[0]").unwrap_or(&name);
            let at = |gl: &crate::ffi::Angle, k: i32| {
                let element = if k == 0 { base.to_string() } else { format!("{base}[{k}]") };
                gl.uniform_location(program.0, &element)
            };
            if self.with(|gl| (0..size).any(|k| at(gl, k) == location)) {
                found = Some(ty);
                break;
            }
        }
        let Some(ty) = found else { return self.refuse(c::INVALID_VALUE) };
        let es3 = self.version == Version::WebGl2;
        let floats = |s: &mut Self, n: usize| s.with(|gl| gl.uniform_floats(program.0, location))[..n].to_vec();
        let ints = |s: &mut Self, n: usize| s.with(|gl| gl.uniform_ints(program.0, location))[..n].to_vec();
        match ty {
            0x1406 => Value::Float(f64::from(floats(self, 1)[0])),
            0x8B50..=0x8B52 => Value::Floats(floats(self, (ty - 0x8B50 + 2) as usize)), // FLOAT_VEC*
            0x1404 => Value::Int(i64::from(ints(self, 1)[0])),
            0x8B53..=0x8B55 => Value::Ints(ints(self, (ty - 0x8B53 + 2) as usize)), // INT_VEC*
            0x8B56 => Value::Bool(ints(self, 1)[0] != 0),
            0x8B57..=0x8B59 => Value::Bools(ints(self, (ty - 0x8B57 + 2) as usize).iter().map(|v| *v != 0).collect()),
            0x8B5A => Value::Floats(floats(self, 4)), // FLOAT_MAT2, MAT3, MAT4
            0x8B5B => Value::Floats(floats(self, 9)),
            0x8B5C => Value::Floats(floats(self, 16)),
            0x8B5E | 0x8B60 => Value::Int(i64::from(ints(self, 1)[0])), // SAMPLER_2D, SAMPLER_CUBE
            0x8B65 | 0x8B67 if es3 => Value::Floats(floats(self, 6)), // MAT2x3, MAT3x2
            0x8B66 | 0x8B69 if es3 => Value::Floats(floats(self, 8)), // MAT2x4, MAT4x2
            0x8B68 | 0x8B6A if es3 => Value::Floats(floats(self, 12)), // MAT3x4, MAT4x3
            0x1405 | 0x8DC6..=0x8DC8 if es3 => {
                let v = self.with(|gl| gl.uniform_uints(program.0, location));
                if ty == 0x1405 { Value::Int(i64::from(v[0])) } else { Value::Uints(v[..(ty - 0x8DC6 + 2) as usize].to_vec()) }
            }
            // Сэмплеры WebGL2: 3D, 2D/CUBE_SHADOW, 2D_ARRAY(_SHADOW), целые.
            0x8B5F | 0x8B62 | 0x8DC1 | 0x8DC4 | 0x8DC5 | 0x8DCA..=0x8DCC | 0x8DCF | 0x8DD2..=0x8DD4 | 0x8DD7 if es3 => {
                Value::Int(i64::from(ints(self, 1)[0]))
            }
            _ => self.refuse(c::INVALID_VALUE),
        }
    }

    /// Номер атрибута меньше объявленного `MAX_VERTEX_ATTRIBS`, иначе `INVALID_VALUE`.
    pub fn valid_attrib_index(&mut self, index: u32) -> bool {
        if self.lost {
            return false;
        }
        let (declared, real) = self.limit(c::MAX_VERTEX_ATTRIBS);
        let index = i64::from(index);
        if index >= declared {
            self.synthesize(c::INVALID_VALUE);
        } else if index >= real {
            self.decoder_error(c::OUT_OF_MEMORY);
        }
        index < declared.min(real)
    }

    /// `getVertexAttrib` без `BUFFER_BINDING` (объект знает вызывающий); номер уже проверен.
    pub fn vertex_attrib_parameter(&mut self, index: u32, pname: u32) -> Value {
        if self.lost {
            return Value::Null;
        }
        let es3 = self.version == Version::WebGl2;
        let what = ObjectParam::VertexAttrib(index, pname);
        let attrib = self.attrib(index).copied().unwrap_or_default();
        match pname {
            0x8622 => Value::Bool(attrib.enabled),
            0x8623 => Value::Int(i64::from(attrib.size)),
            0x8624 => Value::Int(i64::from(attrib.stride)),
            0x8625 => Value::Int(i64::from(attrib.ty)),
            0x886A => Value::Bool(attrib.normalized),
            0x88FD if es3 => self.flag(what),           // INTEGER
            0x88FE if es3 || self.extension_enabled("ANGLE_instanced_arrays") => self.int(what), // DIVISOR
            0x8626 => self.current_vertex_attrib(index),
            _ => self.refuse(c::INVALID_ENUM),
        }
    }

    /// `getVertexAttribOffset`; у потерянного контекста 0.
    pub fn vertex_attrib_offset(&mut self, index: u32, pname: u32) -> i64 {
        if self.lost || self.attrib_over(index) {
            return 0;
        }
        if pname == VERTEX_ATTRIB_ARRAY_POINTER
            && let Some(a) = self.attrib(index)
        {
            return i64::from(a.offset);
        }
        self.with(|gl| gl.vertex_attrib_offset(index, pname)) as i64
    }

    /// `vertexAttrib{n}fv`: в `v` меньше `n` чисел — `INVALID_VALUE`.
    pub fn vertex_attrib(&mut self, index: u32, n: usize, v: &[f32]) {
        if self.lost {
            return;
        }
        match v.get(..n) {
            Some(v) => {
                self.with(|gl| gl.vertex_attrib(index, v));
                self.attrib_ints.remove(&index);
            }
            None => self.synthesize(c::INVALID_VALUE),
        }
    }
}
