//! Единственный модуль крейта с `unsafe` (ADR 071): загрузка ANGLE (`libEGL`, `libGLESv2` с расширением хоста: `.so`/`.dylib`/`.dll`)
//! и безопасные обёртки над вызовами EGL/GLES.
//!
//! Почему обёртки безопасны:
//! - указатели на функции берутся из библиотек, которые живут в той же структуре
//!   (`_egl_lib`/`_gl_lib` удаляются последними; указатели не покидают модуль);
//! - все буферы, которые ANGLE читает или пишет, — срезы Rust с длиной, проверенной здесь;
//!   параметры `glGet*`, пишущие в память, ограничены перечислением `Get` с известным числом
//!   значений;
//! - контекст создаётся без клиентских массивов (`EGL_CONTEXT_CLIENT_ARRAYS_ENABLED_ANGLE = false`)
//!   и с проверкой WebGL (`EGL_CONTEXT_WEBGL_COMPATIBILITY_ANGLE`), поэтому смещения
//!   `glVertexAttribPointer` никогда не разыменовываются как указатели процесса, а выход за
//!   границы буферов при отрисовке ANGLE отклоняет сам;
//! - пиксели читаются `glReadPixelsRobustANGLE` (как `DoReadPixels` декодера Chrome) с `bufSize` =
//!   длине среза: ANGLE не пишет больше `bufSize` и при нехватке места даёт `INVALID_OPERATION`;
//!   Вызов GL без текущего контекста в ANGLE — пустая операция, не порча памяти.
#![allow(unsafe_code)]

use std::ffi::{CStr, CString, c_char, c_void};
use std::path::Path;
use std::sync::Mutex;

use libloading::Library;

pub(crate) type EglPtr = *mut c_void;

pub(crate) const EGL_NONE: i32 = 0x3038;
pub(crate) const EGL_TRUE: i32 = 1;
pub(crate) const EGL_FALSE: i32 = 0;
const EGL_PLATFORM_ANGLE_ANGLE: u32 = 0x3202;
const EGL_PLATFORM_ANGLE_TYPE_ANGLE: isize = 0x3203;
const EGL_PLATFORM_ANGLE_TYPE_VULKAN_ANGLE: isize = 0x3450;
const EGL_PLATFORM_ANGLE_DEVICE_TYPE_ANGLE: isize = 0x3209;
const EGL_PLATFORM_ANGLE_DEVICE_TYPE_SWIFTSHADER_ANGLE: isize = 0x3487;
const EGL_PLATFORM_ANGLE_DEBUG_LAYERS_ENABLED_ANGLE: isize = 0x3451;
const EGL_ATTRIB_NONE: isize = 0x3038;

macro_rules! fns {
    ($name:ident { $( $(#[$m:meta])* $field:ident = $sym:literal : fn($($a:ty),*) $(-> $r:ty)? ; )* }) => {
        #[allow(non_snake_case)]
        pub(super) struct $name { $( $(#[$m])* $field: unsafe extern "C" fn($($a),*) $(-> $r)?, )* }
        impl $name {
            pub(super) fn load(lib: &Library) -> Result<Self, String> {
                Ok(Self { $(
                    $(#[$m])*
                    // SAFETY: сигнатура — из заголовков Khronos/ANGLE для этого символа; указатель
                    // хранится рядом с `Library` и не переживает её.
                    $field: unsafe {
                        *lib.get::<unsafe extern "C" fn($($a),*) $(-> $r)?>(concat!($sym, "\0").as_bytes())
                            .map_err(|e| format!("{}: {e}", $sym))?
                    },
                )* })
            }
        }
    };
}

// Темы WebGL 2: после макроса, чтобы видеть его.
mod buffers;
mod draw;
mod framebuffer;
mod textures;

fns!(EglFns {
    get_platform_display = "eglGetPlatformDisplay": fn(u32, *mut c_void, *const isize) -> EglPtr;
    initialize = "eglInitialize": fn(EglPtr, *mut i32, *mut i32) -> u32;
    terminate = "eglTerminate": fn(EglPtr) -> u32;
    choose_config = "eglChooseConfig": fn(EglPtr, *const i32, *mut EglPtr, i32, *mut i32) -> u32;
    create_context = "eglCreateContext": fn(EglPtr, EglPtr, EglPtr, *const i32) -> EglPtr;
    destroy_context = "eglDestroyContext": fn(EglPtr, EglPtr) -> u32;
    make_current = "eglMakeCurrent": fn(EglPtr, EglPtr, EglPtr, EglPtr) -> u32;
    get_error = "eglGetError": fn() -> i32;
    query_string = "eglQueryString": fn(EglPtr, i32) -> *const c_char;
});

fns!(GlFns {
    get_string = "glGetString": fn(u32) -> *const u8;
    get_integerv = "glGetIntegerv": fn(u32, *mut i32);
    get_floatv = "glGetFloatv": fn(u32, *mut f32);
    get_error = "glGetError": fn() -> u32;
    #[cfg(test)]
    get_shader_precision_format = "glGetShaderPrecisionFormat": fn(u32, u32, *mut i32, *mut i32);
    request_extension = "glRequestExtensionANGLE": fn(*const c_char);
    gen_framebuffers = "glGenFramebuffers": fn(i32, *mut u32);
    bind_framebuffer = "glBindFramebuffer": fn(u32, u32);
    check_framebuffer_status = "glCheckFramebufferStatus": fn(u32) -> u32;
    gen_renderbuffers = "glGenRenderbuffers": fn(i32, *mut u32);
    bind_renderbuffer = "glBindRenderbuffer": fn(u32, u32);
    renderbuffer_storage = "glRenderbufferStorage": fn(u32, u32, i32, i32);
    renderbuffer_storage_multisample = "glRenderbufferStorageMultisampleANGLE": fn(u32, i32, u32, i32, i32);
    renderbuffer_storage_multisample_ext = "glRenderbufferStorageMultisampleEXT": fn(u32, i32, u32, i32, i32);
    framebuffer_renderbuffer = "glFramebufferRenderbuffer": fn(u32, u32, u32, u32);
    gen_textures = "glGenTextures": fn(i32, *mut u32);
    bind_texture = "glBindTexture": fn(u32, u32);
    tex_image_2d = "glTexImage2D": fn(u32, i32, i32, i32, i32, i32, u32, u32, *const c_void);
    tex_parameteri = "glTexParameteri": fn(u32, u32, i32);
    framebuffer_texture_2d = "glFramebufferTexture2D": fn(u32, u32, u32, u32, i32);
    framebuffer_texture_2d_multisample = "glFramebufferTexture2DMultisampleEXT": fn(u32, u32, u32, u32, i32, i32);
    blit_framebuffer = "glBlitFramebufferANGLE": fn(i32, i32, i32, i32, i32, i32, i32, i32, u32, u32);
    blit_framebuffer_es3 = "glBlitFramebuffer": fn(i32, i32, i32, i32, i32, i32, i32, i32, u32, u32);
    renderbuffer_storage_multisample_es3 = "glRenderbufferStorageMultisample": fn(u32, i32, u32, i32, i32);
    viewport = "glViewport": fn(i32, i32, i32, i32);
    scissor = "glScissor": fn(i32, i32, i32, i32);
    clear_color = "glClearColor": fn(f32, f32, f32, f32);
    clear_depth = "glClearDepthf": fn(f32);
    clear_stencil = "glClearStencil": fn(i32);
    clear = "glClear": fn(u32);
    create_shader = "glCreateShader": fn(u32) -> u32;
    shader_source = "glShaderSource": fn(u32, i32, *const *const c_char, *const i32);
    compile_shader = "glCompileShader": fn(u32);
    get_shaderiv = "glGetShaderiv": fn(u32, u32, *mut i32);
    get_shader_info_log = "glGetShaderInfoLog": fn(u32, i32, *mut i32, *mut c_char);
    create_program = "glCreateProgram": fn() -> u32;
    attach_shader = "glAttachShader": fn(u32, u32);
    bind_attrib_location = "glBindAttribLocation": fn(u32, u32, *const c_char);
    link_program = "glLinkProgram": fn(u32);
    get_programiv = "glGetProgramiv": fn(u32, u32, *mut i32);
    get_program_info_log = "glGetProgramInfoLog": fn(u32, i32, *mut i32, *mut c_char);
    use_program = "glUseProgram": fn(u32);
    gen_buffers = "glGenBuffers": fn(i32, *mut u32);
    bind_buffer = "glBindBuffer": fn(u32, u32);
    buffer_data = "glBufferData": fn(u32, isize, *const c_void, u32);
    enable_vertex_attrib_array = "glEnableVertexAttribArray": fn(u32);
    vertex_attrib_pointer = "glVertexAttribPointer": fn(u32, i32, u32, u8, i32, *const c_void);
    draw_arrays = "glDrawArrays": fn(u32, i32, i32);
    read_pixels_robust = "glReadPixelsRobustANGLE": fn(i32, i32, i32, i32, u32, u32, i32, *mut i32, *mut i32, *mut i32, *mut c_void);
    delete_textures = "glDeleteTextures": fn(i32, *const u32);
    delete_framebuffers = "glDeleteFramebuffers": fn(i32, *const u32);
    finish = "glFinish": fn();
    enable = "glEnable": fn(u32);
    disable = "glDisable": fn(u32);
    is_enabled = "glIsEnabled": fn(u32) -> u8;
    color_mask = "glColorMask": fn(u8, u8, u8, u8);
    depth_mask = "glDepthMask": fn(u8);
    stencil_mask_separate = "glStencilMaskSeparate": fn(u32, u32);
    get_booleanv = "glGetBooleanv": fn(u32, *mut u8);
    get_integer64v = "glGetInteger64v": fn(u32, *mut i64);
    blend_func_separate = "glBlendFuncSeparate": fn(u32, u32, u32, u32);
    blend_equation_separate = "glBlendEquationSeparate": fn(u32, u32);
    blend_color = "glBlendColor": fn(f32, f32, f32, f32);
    depth_func = "glDepthFunc": fn(u32);
    depth_rangef = "glDepthRangef": fn(f32, f32);
    stencil_func_separate = "glStencilFuncSeparate": fn(u32, u32, i32, u32);
    stencil_op_separate = "glStencilOpSeparate": fn(u32, u32, u32, u32);
    cull_face = "glCullFace": fn(u32);
    front_face = "glFrontFace": fn(u32);
    line_width = "glLineWidth": fn(f32);
    polygon_offset = "glPolygonOffset": fn(f32, f32);
    buffer_sub_data = "glBufferSubData": fn(u32, isize, isize, *const c_void);
    get_buffer_parameteriv = "glGetBufferParameteriv": fn(u32, u32, *mut i32);
    get_renderbuffer_parameteriv = "glGetRenderbufferParameteriv": fn(u32, u32, *mut i32);
    get_attachment_parameteriv = "glGetFramebufferAttachmentParameteriv": fn(u32, u32, u32, *mut i32);
    get_tex_parameteriv = "glGetTexParameteriv": fn(u32, u32, *mut i32);
    get_tex_parameterfv = "glGetTexParameterfv": fn(u32, u32, *mut f32);
    get_uniformfv = "glGetUniformfv": fn(u32, i32, *mut f32);
    get_uniformiv = "glGetUniformiv": fn(u32, i32, *mut i32);
    get_uniformuiv = "glGetUniformuiv": fn(u32, i32, *mut u32);
    get_vertex_attribiv = "glGetVertexAttribiv": fn(u32, u32, *mut i32);
    get_vertex_attribfv = "glGetVertexAttribfv": fn(u32, u32, *mut f32);
    get_vertex_attrib_pointerv = "glGetVertexAttribPointerv": fn(u32, u32, *mut *mut c_void);
    vertex_attrib1fv = "glVertexAttrib1fv": fn(u32, *const f32);
    vertex_attrib2fv = "glVertexAttrib2fv": fn(u32, *const f32);
    vertex_attrib3fv = "glVertexAttrib3fv": fn(u32, *const f32);
    vertex_attrib4fv = "glVertexAttrib4fv": fn(u32, *const f32);
    sample_coverage = "glSampleCoverage": fn(f32, u8);
    hint = "glHint": fn(u32, u32);
    pixel_storei = "glPixelStorei": fn(u32, i32);
    disable_vertex_attrib_array = "glDisableVertexAttribArray": fn(u32);
    draw_elements = "glDrawElements": fn(u32, i32, u32, *const c_void);
    flush = "glFlush": fn();
    validate_program = "glValidateProgram": fn(u32);
    get_attached_shaders = "glGetAttachedShaders": fn(u32, i32, *mut i32, *mut u32);
    delete_shader = "glDeleteShader": fn(u32);
    delete_program = "glDeleteProgram": fn(u32);
    detach_shader = "glDetachShader": fn(u32, u32);
    delete_buffers = "glDeleteBuffers": fn(i32, *const u32);
    delete_renderbuffers = "glDeleteRenderbuffers": fn(i32, *const u32);
    get_uniform_location = "glGetUniformLocation": fn(u32, *const c_char) -> i32;
    get_attrib_location = "glGetAttribLocation": fn(u32, *const c_char) -> i32;
    get_active_uniform = "glGetActiveUniform": fn(u32, u32, i32, *mut i32, *mut i32, *mut u32, *mut c_char);
    get_active_attrib = "glGetActiveAttrib": fn(u32, u32, i32, *mut i32, *mut i32, *mut u32, *mut c_char);
    uniform1fv = "glUniform1fv": fn(i32, i32, *const f32);
    uniform2fv = "glUniform2fv": fn(i32, i32, *const f32);
    uniform3fv = "glUniform3fv": fn(i32, i32, *const f32);
    uniform4fv = "glUniform4fv": fn(i32, i32, *const f32);
    uniform1iv = "glUniform1iv": fn(i32, i32, *const i32);
    uniform2iv = "glUniform2iv": fn(i32, i32, *const i32);
    uniform3iv = "glUniform3iv": fn(i32, i32, *const i32);
    uniform4iv = "glUniform4iv": fn(i32, i32, *const i32);
    uniform_matrix2fv = "glUniformMatrix2fv": fn(i32, i32, u8, *const f32);
    uniform_matrix3fv = "glUniformMatrix3fv": fn(i32, i32, u8, *const f32);
    uniform_matrix4fv = "glUniformMatrix4fv": fn(i32, i32, u8, *const f32);
    active_texture = "glActiveTexture": fn(u32);
    tex_parameterf = "glTexParameterf": fn(u32, u32, f32);
    tex_image_2d_robust = "glTexImage2DRobustANGLE": fn(u32, i32, i32, i32, i32, i32, u32, u32, i32, *const c_void);
    tex_sub_image_2d = "glTexSubImage2D": fn(u32, i32, i32, i32, i32, i32, u32, u32, *const c_void);
    tex_sub_image_2d_robust = "glTexSubImage2DRobustANGLE": fn(u32, i32, i32, i32, i32, i32, u32, u32, i32, *const c_void);
    generate_mipmap = "glGenerateMipmap": fn(u32);
    gen_vertex_arrays = "glGenVertexArrays": fn(i32, *mut u32);
    bind_vertex_array = "glBindVertexArray": fn(u32);
    delete_vertex_arrays = "glDeleteVertexArrays": fn(i32, *const u32);
    gen_vertex_arrays_oes = "glGenVertexArraysOES": fn(i32, *mut u32);
    bind_vertex_array_oes = "glBindVertexArrayOES": fn(u32);
    delete_vertex_arrays_oes = "glDeleteVertexArraysOES": fn(i32, *const u32);
    compressed_tex_image_2d = "glCompressedTexImage2D": fn(u32, i32, u32, i32, i32, i32, i32, *const c_void);
    compressed_tex_sub_image_2d = "glCompressedTexSubImage2D": fn(u32, i32, i32, i32, i32, i32, u32, i32, *const c_void);
    copy_tex_image_2d = "glCopyTexImage2D": fn(u32, i32, u32, i32, i32, i32, i32, i32);
    copy_tex_sub_image_2d = "glCopyTexSubImage2D": fn(u32, i32, i32, i32, i32, i32, i32, i32);
    draw_arrays_instanced = "glDrawArraysInstancedANGLE": fn(u32, i32, i32, i32);
    draw_elements_instanced = "glDrawElementsInstancedANGLE": fn(u32, i32, u32, *const c_void, i32);
    vertex_attrib_divisor = "glVertexAttribDivisorANGLE": fn(u32, u32);
    draw_buffers = "glDrawBuffersEXT": fn(i32, *const u32);
    get_translated_shader_source = "glGetTranslatedShaderSourceANGLE": fn(u32, i32, *mut i32, *mut c_char);
    multi_draw_arrays = "glMultiDrawArraysANGLE": fn(u32, *const i32, *const i32, i32);
    multi_draw_arrays_instanced = "glMultiDrawArraysInstancedANGLE": fn(u32, *const i32, *const i32, *const i32, i32);
    multi_draw_elements = "glMultiDrawElementsANGLE": fn(u32, *const i32, u32, *const *const c_void, i32);
    multi_draw_elements_instanced = "glMultiDrawElementsInstancedANGLE": fn(u32, *const i32, u32, *const *const c_void, *const i32, i32);
    polygon_mode = "glPolygonModeANGLE": fn(u32, u32);
    polygon_offset_clamp = "glPolygonOffsetClampEXT": fn(f32, f32, f32);
    clip_control = "glClipControlEXT": fn(u32, u32);
});

/// Вид `glUniform*` (`Uniform{N}{f,i,ui}v`, `UniformMatrix{N}fv`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UniformKind {
    F(usize),
    I(usize),
    U(usize),
    Matrix(usize),
    /// `UniformMatrix{столбцы}x{строки}fv` (WebGL2).
    Rect(usize, usize),
}

impl UniformKind {
    /// Число значений одного элемента.
    pub fn size(self) -> usize {
        match self {
            UniformKind::F(n) | UniformKind::I(n) | UniformKind::U(n) => n,
            UniformKind::Matrix(n) => n * n,
            UniformKind::Rect(c, r) => c * r,
        }
    }
}

/// Целый параметр объекта GL: цель или номер и имя параметра.
#[derive(Clone, Copy)]
pub(crate) enum ObjectParam {
    Buffer(u32, u32),
    /// Привязанного `RENDERBUFFER`.
    Renderbuffer(u32),
    /// Цель, вложение, параметр.
    Attachment(u32, u32, u32),
    Texture(u32, u32),
    VertexAttrib(u32, u32),
}

/// Параметры `glGet*`, которые крейт читает у ANGLE; число значений известно заранее.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Get {
    /// Одно целое значение.
    Int(u32),
    /// Одно float (`MAX_TEXTURE_MAX_ANISOTROPY_EXT`).
    Float(u32),
    /// Два целых (`MAX_VIEWPORT_DIMS`).
    Int2(u32),
    /// Два float (`ALIASED_*_RANGE`).
    Float2(u32),
    /// Четыре float (`COLOR_CLEAR_VALUE`).
    Float4(u32),
    /// Четыре целых (`VIEWPORT`, `SCISSOR_BOX`).
    Int4(u32),
}

/// Загруженные EGL и GLES ANGLE и инициализированный дисплей SwiftShader (Vulkan).
pub(crate) struct Angle {
    egl: EglFns,
    gl: GlFns,
    draw: draw::DrawFns,
    buffers: buffers::BufferFns,
    textures: textures::TextureFns,
    framebuffers: framebuffer::FramebufferFns,
    display: EglPtr,
    config: EglPtr,
    // Порядок важен: библиотеки удаляются после `Drop::drop` (там `eglTerminate`).
    _gl_lib: Library,
    _egl_lib: Library,
}

/// Имена библиотек ANGLE по ОС хоста (одинаковый код загрузки на Linux, macOS и Windows).
#[cfg(target_os = "linux")]
const EGL_LIB: &str = "libEGL.so";
#[cfg(target_os = "linux")]
const GLES_LIB: &str = "libGLESv2.so";
#[cfg(target_os = "macos")]
const EGL_LIB: &str = "libEGL.dylib";
#[cfg(target_os = "macos")]
const GLES_LIB: &str = "libGLESv2.dylib";
#[cfg(target_os = "windows")]
const EGL_LIB: &str = "libEGL.dll";
#[cfg(target_os = "windows")]
const GLES_LIB: &str = "libGLESv2.dll";

impl Angle {
    /// Загружает [`EGL_LIB`] и [`GLES_LIB`] из `dir` и открывает дисплей так же, как Chrome
    /// для `--use-angle=swiftshader[-webgl]` на Linux (`ui/gl/gl_display.cc`): платформа ANGLE,
    /// тип Vulkan, устройство SwiftShader, без отладочных слоёв, без переопределений свойств.
    pub(crate) fn load(dir: &Path) -> Result<Angle, String> {
        // SAFETY: загрузка ANGLE исполняет её статические конструкторы; библиотеки — сборка ANGLE
        // ревизии Chrome 157 (ADR 071), путь задаёт вызывающий.
        let egl_lib = unsafe { Library::new(dir.join(EGL_LIB)) }.map_err(|e| format!("{EGL_LIB}: {e}"))?;
        let gl_lib = unsafe { Library::new(dir.join(GLES_LIB)) }.map_err(|e| format!("{GLES_LIB}: {e}"))?;
        let egl = EglFns::load(&egl_lib)?;
        let gl = GlFns::load(&gl_lib)?;
        let draw = draw::DrawFns::load(&gl_lib)?;
        let buffers = buffers::BufferFns::load(&gl_lib)?;
        let textures = textures::TextureFns::load(&gl_lib)?;
        let framebuffers = framebuffer::FramebufferFns::load(&gl_lib)?;
        let attribs = [
            EGL_PLATFORM_ANGLE_TYPE_ANGLE,
            EGL_PLATFORM_ANGLE_TYPE_VULKAN_ANGLE,
            EGL_PLATFORM_ANGLE_DEVICE_TYPE_ANGLE,
            EGL_PLATFORM_ANGLE_DEVICE_TYPE_SWIFTSHADER_ANGLE,
            EGL_PLATFORM_ANGLE_DEBUG_LAYERS_ENABLED_ANGLE,
            EGL_FALSE as isize,
            EGL_ATTRIB_NONE,
        ];
        // SAFETY: список атрибутов завершён EGL_NONE и живёт до конца вызова.
        let display =
            unsafe { (egl.get_platform_display)(EGL_PLATFORM_ANGLE_ANGLE, std::ptr::null_mut(), attribs.as_ptr()) };
        if display.is_null() {
            return Err(format!("eglGetPlatformDisplay: 0x{:x}", unsafe { (egl.get_error)() }));
        }
        let (mut major, mut minor) = (0, 0);
        let mut users = DISPLAY_USERS.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: дисплей получен выше, указатели — на локальные переменные.
        if unsafe { (egl.initialize)(display, &mut major, &mut minor) } == 0 {
            return Err(format!("eglInitialize: 0x{:x}", unsafe { (egl.get_error)() }));
        }
        *users += 1;
        drop(users);
        let mut angle = Angle { egl, gl, draw, buffers, textures, framebuffers, display, config: std::ptr::null_mut(), _gl_lib: gl_lib, _egl_lib: egl_lib };
        angle.config = angle.choose_config()?;
        Ok(angle)
    }

    /// Конфигурация для внеэкранных контекстов: RGBA8, ES2|ES3. Сам контекст рисует только
    /// во framebuffer-объекты буфера рисования, поверхность EGL не создаётся.
    fn choose_config(&self) -> Result<EglPtr, String> {
        const EGL_RED_SIZE: i32 = 0x3024;
        const EGL_GREEN_SIZE: i32 = 0x3023;
        const EGL_BLUE_SIZE: i32 = 0x3022;
        const EGL_ALPHA_SIZE: i32 = 0x3021;
        const EGL_RENDERABLE_TYPE: i32 = 0x3040;
        const EGL_OPENGL_ES2_BIT: i32 = 0x4;
        const EGL_OPENGL_ES3_BIT: i32 = 0x40;
        let attribs = [
            EGL_RED_SIZE,
            8,
            EGL_GREEN_SIZE,
            8,
            EGL_BLUE_SIZE,
            8,
            EGL_ALPHA_SIZE,
            8,
            EGL_RENDERABLE_TYPE,
            EGL_OPENGL_ES2_BIT | EGL_OPENGL_ES3_BIT,
            EGL_NONE,
        ];
        let mut config: EglPtr = std::ptr::null_mut();
        let mut n = 0;
        // SAFETY: атрибуты завершены EGL_NONE; места — ровно на одну конфигурацию.
        let ok = unsafe { (self.egl.choose_config)(self.display, attribs.as_ptr(), &mut config, 1, &mut n) };
        if ok == 0 || n < 1 {
            return Err(format!("eglChooseConfig: 0x{:x}", self.egl_error()));
        }
        Ok(config)
    }

    pub(crate) fn egl_error(&self) -> i32 {
        // SAFETY: без аргументов.
        unsafe { (self.egl.get_error)() }
    }

    pub(crate) fn display_extensions(&self) -> String {
        const EGL_EXTENSIONS: i32 = 0x3055;
        // SAFETY: дисплей инициализирован; строка принадлежит EGL и копируется сразу.
        unsafe { cstr((self.egl.query_string)(self.display, EGL_EXTENSIONS).cast()) }
    }

    /// `eglCreateContext` с атрибутами, завершёнными здесь `EGL_NONE`.
    pub(crate) fn create_context(&self, attribs: &[i32]) -> Result<EglPtr, String> {
        let mut a = attribs.to_vec();
        a.push(EGL_NONE);
        // SAFETY: дисплей и конфигурация живы; список атрибутов завершён EGL_NONE.
        let ctx = unsafe { (self.egl.create_context)(self.display, self.config, std::ptr::null_mut(), a.as_ptr()) };
        if ctx.is_null() {
            return Err(format!("eglCreateContext: 0x{:x}", self.egl_error()));
        }
        Ok(ctx)
    }

    pub(crate) fn destroy_context(&self, ctx: EglPtr) {
        // SAFETY: контекст создан этим дисплеем и больше не используется вызывающим.
        unsafe {
            (self.egl.make_current)(self.display, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
            (self.egl.destroy_context)(self.display, ctx);
        }
    }

    /// Делает контекст текущим без поверхности (EGL_KHR_surfaceless_context).
    pub(crate) fn make_current(&self, ctx: EglPtr) -> Result<(), String> {
        // SAFETY: контекст создан этим дисплеем.
        if unsafe { (self.egl.make_current)(self.display, std::ptr::null_mut(), std::ptr::null_mut(), ctx) } == 0 {
            return Err(format!("eglMakeCurrent: 0x{:x}", self.egl_error()));
        }
        Ok(())
    }

    // ---------- GLES (текущий контекст) ----------

    pub(crate) fn get_string(&self, name: u32) -> String {
        // SAFETY: строка принадлежит ANGLE и копируется сразу; NULL даёт пустую строку.
        unsafe { cstr((self.gl.get_string)(name).cast()) }
    }

    pub(crate) fn get(&self, what: Get) -> Vec<f64> {
        match what {
            Get::Int(p) => self.ints::<1>(p).iter().map(|&v| f64::from(v)).collect(),
            Get::Float(p) => self.floats::<1>(p).iter().map(|&v| f64::from(v)).collect(),
            Get::Int2(p) => self.ints::<2>(p).iter().map(|&v| f64::from(v)).collect(),
            Get::Int4(p) => self.ints::<4>(p).iter().map(|&v| f64::from(v)).collect(),
            Get::Float2(p) => self.floats::<2>(p).iter().map(|&v| f64::from(v)).collect(),
            Get::Float4(p) => self.floats::<4>(p).iter().map(|&v| f64::from(v)).collect(),
        }
    }

    fn ints<const N: usize>(&self, pname: u32) -> [i32; N] {
        // Запас против параметра, который пишет больше значений, чем объявлено в `Get`.
        let mut v = [0i32; 64];
        // SAFETY: `Get` перечисляет параметры с ≤ 4 значениями; буфер — 64.
        unsafe { (self.gl.get_integerv)(pname, v.as_mut_ptr()) };
        let mut out = [0; N];
        out.copy_from_slice(&v[..N]);
        out
    }

    fn floats<const N: usize>(&self, pname: u32) -> [f32; N] {
        let mut v = [0f32; 64];
        // SAFETY: как в `ints`.
        unsafe { (self.gl.get_floatv)(pname, v.as_mut_ptr()) };
        let mut out = [0.0; N];
        out.copy_from_slice(&v[..N]);
        out
    }

    pub(crate) fn get_error(&self) -> u32 {
        // SAFETY: без аргументов.
        unsafe { (self.gl.get_error)() }
    }

    /// `(rangeMin, rangeMax, precision)` по словам ANGLE; только для сверки профилей SwiftShader: на деле
    /// точность рендерера другая (`limits::RENDERER_PRECISION` — замер).
    #[cfg(test)]
    pub(crate) fn shader_precision_format(&self, shader: u32, precision: u32) -> (i32, i32, i32) {
        let mut range = [0i32; 2];
        let mut p = 0;
        // SAFETY: два значения диапазона и одно точности — по спецификации ES 2.0.
        unsafe { (self.gl.get_shader_precision_format)(shader, precision, range.as_mut_ptr(), &mut p) };
        (range[0], range[1], p)
    }

    pub(crate) fn request_extension(&self, name: &str) {
        let Ok(c) = CString::new(name) else { return };
        // SAFETY: строка завершена нулём и живёт до конца вызова.
        unsafe { (self.gl.request_extension)(c.as_ptr()) }
    }

    pub(crate) fn gen_framebuffer(&self) -> u32 {
        let mut id = 0;
        // SAFETY: одно имя в локальную переменную.
        unsafe { (self.gl.gen_framebuffers)(1, &mut id) };
        id
    }

    pub(crate) fn bind_framebuffer(&self, target: u32, fb: u32) {
        // SAFETY: только перечисления и имена.
        unsafe { (self.gl.bind_framebuffer)(target, fb) }
    }

    pub(crate) fn check_framebuffer_status(&self, target: u32) -> u32 {
        // SAFETY: только перечисление.
        unsafe { (self.gl.check_framebuffer_status)(target) }
    }

    pub(crate) fn gen_renderbuffer(&self) -> u32 {
        let mut id = 0;
        // SAFETY: одно имя в локальную переменную.
        unsafe { (self.gl.gen_renderbuffers)(1, &mut id) };
        id
    }

    pub(crate) fn bind_renderbuffer(&self, rb: u32) {
        const GL_RENDERBUFFER: u32 = 0x8D41;
        // SAFETY: только перечисления и имена.
        unsafe { (self.gl.bind_renderbuffer)(GL_RENDERBUFFER, rb) }
    }

    /// `samples == 0` — обычное хранилище; иначе `glRenderbufferStorageMultisample` (ES3) или
    /// `...ANGLE` (ES2) при явном разрешении, `...EXT` — при неявном.
    pub(crate) fn renderbuffer_storage(&self, samples: i32, implicit: bool, es3: bool, format: u32, w: i32, h: i32) {
        const GL_RENDERBUFFER: u32 = 0x8D41;
        // SAFETY: только числа и перечисления.
        unsafe {
            if samples == 0 {
                (self.gl.renderbuffer_storage)(GL_RENDERBUFFER, format, w, h)
            } else if implicit {
                (self.gl.renderbuffer_storage_multisample_ext)(GL_RENDERBUFFER, samples, format, w, h)
            } else if es3 {
                (self.gl.renderbuffer_storage_multisample_es3)(GL_RENDERBUFFER, samples, format, w, h)
            } else {
                (self.gl.renderbuffer_storage_multisample)(GL_RENDERBUFFER, samples, format, w, h)
            }
        }
    }

    pub(crate) fn framebuffer_renderbuffer(&self, attachment: u32, rb: u32) {
        const GL_FRAMEBUFFER: u32 = 0x8D40;
        const GL_RENDERBUFFER: u32 = 0x8D41;
        // SAFETY: только перечисления и имена.
        unsafe { (self.gl.framebuffer_renderbuffer)(GL_FRAMEBUFFER, attachment, GL_RENDERBUFFER, rb) }
    }

    /// Текстура цвета буфера рисования без хранилища (фильтры `LINEAR`); привязка 2D — 0.
    pub(crate) fn color_texture(&self) -> u32 {
        const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
        const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
        const GL_LINEAR: i32 = 0x2601;
        let id = self.gen_texture();
        self.bind_texture_2d(id);
        self.tex_parameter_2d(GL_TEXTURE_MIN_FILTER, GL_LINEAR);
        self.tex_parameter_2d(GL_TEXTURE_MAG_FILTER, GL_LINEAR);
        self.bind_texture_2d(0);
        id
    }

    /// Текстура — цветовое вложение `GL_FRAMEBUFFER`; `samples > 0` — неявное разрешение
    /// (`EXT_multisampled_render_to_texture`).
    pub(crate) fn framebuffer_texture(&self, attachment: u32, tex: u32, samples: i32) {
        const GL_FRAMEBUFFER: u32 = 0x8D40;
        const GL_TEXTURE_2D: u32 = 0x0DE1;
        // SAFETY: только перечисления и имена.
        unsafe {
            if samples > 0 {
                (self.gl.framebuffer_texture_2d_multisample)(GL_FRAMEBUFFER, attachment, GL_TEXTURE_2D, tex, 0, samples)
            } else {
                (self.gl.framebuffer_texture_2d)(GL_FRAMEBUFFER, attachment, GL_TEXTURE_2D, tex, 0)
            }
        }
    }

    /// Разрешение мультисэмпла: `glBlitFramebuffer` (ES3) или `glBlitFramebufferANGLE` (ES2),
    /// весь буфер, только цвет, NEAREST — как `DrawingBuffer::ResolveMultisampleFramebufferInternal`.
    pub(crate) fn blit(&self, es3: bool, w: i32, h: i32) {
        const GL_COLOR_BUFFER_BIT: u32 = 0x4000;
        const GL_NEAREST: u32 = 0x2600;
        let f = if es3 { self.gl.blit_framebuffer_es3 } else { self.gl.blit_framebuffer };
        // SAFETY: только числа и перечисления.
        unsafe { f(0, 0, w, h, 0, 0, w, h, GL_COLOR_BUFFER_BIT, GL_NEAREST) }
    }

    pub(crate) fn viewport(&self, x: i32, y: i32, w: i32, h: i32) {
        // SAFETY: только числа.
        unsafe { (self.gl.viewport)(x, y, w, h) }
    }

    pub(crate) fn scissor(&self, x: i32, y: i32, w: i32, h: i32) {
        // SAFETY: только числа.
        unsafe { (self.gl.scissor)(x, y, w, h) }
    }

    pub(crate) fn clear_color(&self, r: f32, g: f32, b: f32, a: f32) {
        // SAFETY: только числа.
        unsafe { (self.gl.clear_color)(r, g, b, a) }
    }

    pub(crate) fn clear_depth(&self, d: f32) {
        // SAFETY: только числа.
        unsafe { (self.gl.clear_depth)(d) }
    }

    pub(crate) fn clear_stencil(&self, s: i32) {
        // SAFETY: только числа.
        unsafe { (self.gl.clear_stencil)(s) }
    }

    pub(crate) fn clear(&self, mask: u32) {
        // SAFETY: только число.
        unsafe { (self.gl.clear)(mask) }
    }

    pub(crate) fn create_shader(&self, kind: u32) -> u32 {
        // SAFETY: только перечисление.
        unsafe { (self.gl.create_shader)(kind) }
    }

    pub(crate) fn shader_source(&self, shader: u32, src: &str) {
        let ptr = src.as_ptr().cast::<c_char>();
        let Ok(len) = i32::try_from(src.len()) else { return };
        // SAFETY: одна строка с явной длиной (без завершающего нуля), живёт до конца вызова.
        unsafe { (self.gl.shader_source)(shader, 1, &ptr, &len) }
    }

    pub(crate) fn compile_shader(&self, shader: u32) {
        // SAFETY: только имя.
        unsafe { (self.gl.compile_shader)(shader) }
    }

    pub(crate) fn shader_param(&self, shader: u32, pname: u32) -> i32 {
        let mut v = 0;
        // SAFETY: параметры шейдера — одно целое.
        unsafe { (self.gl.get_shaderiv)(shader, pname, &mut v) };
        v
    }

    pub(crate) fn shader_info_log(&self, shader: u32) -> String {
        const GL_INFO_LOG_LENGTH: u32 = 0x8B84;
        let n = self.shader_param(shader, GL_INFO_LOG_LENGTH).max(0);
        let mut buf = vec![0u8; n as usize + 1];
        let mut len = 0;
        // SAFETY: буфер на `n + 1` байт, ANGLE пишет не больше `bufSize`.
        unsafe { (self.gl.get_shader_info_log)(shader, n + 1, &mut len, buf.as_mut_ptr().cast()) };
        buf.truncate(len.clamp(0, n) as usize);
        String::from_utf8_lossy(&buf).into_owned()
    }

    pub(crate) fn create_program(&self) -> u32 {
        // SAFETY: без аргументов.
        unsafe { (self.gl.create_program)() }
    }

    pub(crate) fn attach_shader(&self, program: u32, shader: u32) {
        // SAFETY: только имена.
        unsafe { (self.gl.attach_shader)(program, shader) }
    }

    /// Шейдеры программы: не больше двух, вершинный и фрагментный.
    pub(crate) fn attached_shaders(&self, program: u32) -> Vec<u32> {
        let (mut n, mut ids) = (0, [0; 2]);
        // SAFETY: буфер на два имени, ANGLE пишет не больше `maxCount`.
        unsafe { (self.gl.get_attached_shaders)(program, 2, &mut n, ids.as_mut_ptr()) };
        ids[..n.clamp(0, 2) as usize].to_vec()
    }

    pub(crate) fn bind_attrib_location(&self, program: u32, index: u32, name: &str) {
        let Ok(c) = CString::new(name) else { return };
        // SAFETY: строка завершена нулём и живёт до конца вызова.
        unsafe { (self.gl.bind_attrib_location)(program, index, c.as_ptr()) }
    }

    pub(crate) fn link_program(&self, program: u32) {
        // SAFETY: только имя.
        unsafe { (self.gl.link_program)(program) }
    }

    pub(crate) fn program_param(&self, program: u32, pname: u32) -> i32 {
        let mut v = 0;
        // SAFETY: параметры программы, которые читает крейт, — одно целое.
        unsafe { (self.gl.get_programiv)(program, pname, &mut v) };
        v
    }

    pub(crate) fn program_info_log(&self, program: u32) -> String {
        const GL_INFO_LOG_LENGTH: u32 = 0x8B84;
        let n = self.program_param(program, GL_INFO_LOG_LENGTH).max(0);
        let mut buf = vec![0u8; n as usize + 1];
        let mut len = 0;
        // SAFETY: буфер на `n + 1` байт, ANGLE пишет не больше `bufSize`.
        unsafe { (self.gl.get_program_info_log)(program, n + 1, &mut len, buf.as_mut_ptr().cast()) };
        buf.truncate(len.clamp(0, n) as usize);
        String::from_utf8_lossy(&buf).into_owned()
    }

    pub(crate) fn use_program(&self, program: u32) {
        // SAFETY: только имя.
        unsafe { (self.gl.use_program)(program) }
    }

    pub(crate) fn gen_buffer(&self) -> u32 {
        let mut id = 0;
        // SAFETY: одно имя в локальную переменную.
        unsafe { (self.gl.gen_buffers)(1, &mut id) };
        id
    }

    pub(crate) fn bind_buffer(&self, target: u32, buffer: u32) {
        // SAFETY: только перечисление и имя.
        unsafe { (self.gl.bind_buffer)(target, buffer) }
    }

    pub(crate) fn buffer_data(&self, target: u32, data: &[u8], usage: u32) {
        let Ok(len) = isize::try_from(data.len()) else { return };
        // SAFETY: ANGLE читает ровно `len` байт среза.
        unsafe { (self.gl.buffer_data)(target, len, data.as_ptr().cast(), usage) }
    }

    pub(crate) fn enable_vertex_attrib_array(&self, index: u32) {
        // SAFETY: только число.
        unsafe { (self.gl.enable_vertex_attrib_array)(index) }
    }

    /// `offset` — смещение в привязанном `ARRAY_BUFFER`: клиентские массивы выключены при
    /// создании контекста, указатель как адрес не используется.
    pub(crate) fn vertex_attrib_pointer(&self, index: u32, size: i32, ty: u32, normalized: bool, stride: i32, offset: usize) {
        // SAFETY: см. комментарий к функции и к модулю.
        unsafe { (self.gl.vertex_attrib_pointer)(index, size, ty, u8::from(normalized), stride, offset as *const c_void) }
    }

    pub(crate) fn draw_arrays(&self, mode: u32, first: i32, count: i32) {
        // SAFETY: границы вершинных буферов проверяет ANGLE (контекст WebGL, robust access).
        unsafe { (self.gl.draw_arrays)(mode, first, count) }
    }

    /// `glReadPixelsRobustANGLE(x, y, w, h, format, type)` в `dst`; `bufSize` = `dst.len()`
    /// (больше `i32::MAX` — `i32::MAX`): ANGLE пишет не больше этого и сама проверяет, хватает ли
    /// места с учётом состояния `PACK_*`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn read_pixels(&self, x: i32, y: i32, w: i32, h: i32, format: u32, ty: u32, dst: &mut [u8]) {
        let buf_size = i32::try_from(dst.len()).unwrap_or(i32::MAX);
        let (mut length, mut columns, mut rows) = (0, 0, 0);
        // SAFETY: `dst` доступен на запись на `buf_size ≤ dst.len()` байт; ANGLE (robust client
        // memory) не пишет за `bufSize`; выходные длины — локальные переменные.
        unsafe {
            (self.gl.read_pixels_robust)(
                x,
                y,
                w,
                h,
                format,
                ty,
                buf_size,
                &mut length,
                &mut columns,
                &mut rows,
                dst.as_mut_ptr().cast(),
            )
        };
    }

    /// То же в привязанный `PIXEL_PACK_BUFFER`: `offset` — смещение в нём, `room` — место за ним; границы буфера
    /// проверяет ANGLE.
    pub(crate) fn read_pixels_to_pack_buffer(&self, [x, y, w, h]: [i32; 4], format: u32, ty: u32, offset: usize, room: i32) {
        let (mut length, mut columns, mut rows) = (0, 0, 0);
        // SAFETY: при привязанном буфере упаковки указатель — число, память клиента не пишется; вызывающий
        // проверил привязку. Выходные длины — локальные переменные.
        unsafe {
            (self.gl.read_pixels_robust)(x, y, w, h, format, ty, room, &mut length, &mut columns, &mut rows, offset as *mut c_void)
        };
    }

    pub(crate) fn gen_texture(&self) -> u32 {
        let mut id = 0;
        // SAFETY: одно имя в локальную переменную.
        unsafe { (self.gl.gen_textures)(1, &mut id) };
        id
    }

    pub(crate) fn delete_texture(&self, tex: u32) {
        // SAFETY: одно имя из локальной переменной.
        unsafe { (self.gl.delete_textures)(1, &tex) }
    }

    pub(crate) fn delete_framebuffer(&self, fb: u32) {
        // SAFETY: одно имя из локальной переменной.
        unsafe { (self.gl.delete_framebuffers)(1, &fb) }
    }

    /// `glBindTexture(GL_TEXTURE_2D, tex)`.
    pub(crate) fn bind_texture_2d(&self, tex: u32) {
        const GL_TEXTURE_2D: u32 = 0x0DE1;
        // SAFETY: только перечисление и имя.
        unsafe { (self.gl.bind_texture)(GL_TEXTURE_2D, tex) }
    }

    pub(crate) fn tex_parameter_2d(&self, pname: u32, value: i32) {
        const GL_TEXTURE_2D: u32 = 0x0DE1;
        // SAFETY: только числа и перечисления.
        unsafe { (self.gl.tex_parameteri)(GL_TEXTURE_2D, pname, value) }
    }

    /// `glTexImage2D(GL_TEXTURE_2D, 0, internal, w, h, 0, format, ty, NULL)` — хранилище без данных
    /// (`NULL` не читается из памяти процесса; при привязанном `PIXEL_UNPACK_BUFFER` это смещение 0).
    pub(crate) fn tex_image_2d_empty(&self, internal: u32, w: i32, h: i32, format: u32, ty: u32) {
        const GL_TEXTURE_2D: u32 = 0x0DE1;
        // SAFETY: данные `NULL`.
        unsafe { (self.gl.tex_image_2d)(GL_TEXTURE_2D, 0, internal as i32, w, h, 0, format, ty, std::ptr::null()) }
    }

    pub(crate) fn finish(&self) {
        // SAFETY: без аргументов.
        unsafe { (self.gl.finish)() }
    }

    /// `glEnable`/`glDisable`.
    pub(crate) fn set_enabled(&self, cap: u32, on: bool) {
        // SAFETY: только перечисление.
        unsafe {
            if on {
                (self.gl.enable)(cap)
            } else {
                (self.gl.disable)(cap)
            }
        }
    }

    pub(crate) fn is_enabled(&self, cap: u32) -> bool {
        // SAFETY: только перечисление.
        unsafe { (self.gl.is_enabled)(cap) != 0 }
    }

    pub(crate) fn color_mask(&self, m: [bool; 4]) {
        // SAFETY: только числа.
        unsafe { (self.gl.color_mask)(u8::from(m[0]), u8::from(m[1]), u8::from(m[2]), u8::from(m[3])) }
    }

    pub(crate) fn depth_mask(&self, on: bool) {
        // SAFETY: только число.
        unsafe { (self.gl.depth_mask)(u8::from(on)) }
    }

    pub(crate) fn stencil_mask_separate(&self, face: u32, mask: u32) {
        // SAFETY: только числа.
        unsafe { (self.gl.stencil_mask_separate)(face, mask) }
    }

    pub(crate) fn int64(&self, pname: u32) -> i64 {
        let mut v = [0i64; 16];
        // SAFETY: как в `ints`; параметры `GetInteger64v`, которые читает крейт, — одно значение.
        unsafe { (self.gl.get_integer64v)(pname, v.as_mut_ptr()) };
        v[0]
    }

    pub(crate) fn blend_func_separate(&self, src_rgb: u32, dst_rgb: u32, src_a: u32, dst_a: u32) {
        // SAFETY: только перечисления.
        unsafe { (self.gl.blend_func_separate)(src_rgb, dst_rgb, src_a, dst_a) }
    }

    pub(crate) fn blend_equation_separate(&self, rgb: u32, alpha: u32) {
        // SAFETY: только перечисления.
        unsafe { (self.gl.blend_equation_separate)(rgb, alpha) }
    }

    pub(crate) fn blend_color(&self, r: f32, g: f32, b: f32, a: f32) {
        // SAFETY: только числа.
        unsafe { (self.gl.blend_color)(r, g, b, a) }
    }

    pub(crate) fn depth_func(&self, func: u32) {
        // SAFETY: только перечисление.
        unsafe { (self.gl.depth_func)(func) }
    }

    pub(crate) fn depth_range(&self, near: f32, far: f32) {
        // SAFETY: только числа.
        unsafe { (self.gl.depth_rangef)(near, far) }
    }

    pub(crate) fn stencil_func_separate(&self, face: u32, func: u32, r: i32, mask: u32) {
        // SAFETY: только числа.
        unsafe { (self.gl.stencil_func_separate)(face, func, r, mask) }
    }

    pub(crate) fn stencil_op_separate(&self, face: u32, fail: u32, zfail: u32, zpass: u32) {
        // SAFETY: только перечисления.
        unsafe { (self.gl.stencil_op_separate)(face, fail, zfail, zpass) }
    }

    pub(crate) fn cull_face(&self, mode: u32) {
        // SAFETY: только перечисление.
        unsafe { (self.gl.cull_face)(mode) }
    }

    pub(crate) fn front_face(&self, mode: u32) {
        // SAFETY: только перечисление.
        unsafe { (self.gl.front_face)(mode) }
    }

    pub(crate) fn line_width(&self, w: f32) {
        // SAFETY: только число.
        unsafe { (self.gl.line_width)(w) }
    }

    pub(crate) fn buffer_sub_data(&self, target: u32, offset: isize, data: &[u8]) {
        let Ok(len) = isize::try_from(data.len()) else { return };
        // SAFETY: ANGLE читает ровно `len` байт среза; место в буфере проверяет сама.
        unsafe { (self.gl.buffer_sub_data)(target, offset, len, data.as_ptr().cast()) }
    }

    /// Целый параметр объекта; ошибка GL — 0.
    pub(crate) fn object_param(&self, what: ObjectParam) -> i32 {
        // Запас против параметра, который пишет больше одного значения (`CURRENT_VERTEX_ATTRIB`).
        let mut v = [0i32; 16];
        let out = v.as_mut_ptr();
        // SAFETY: перечисления, номер атрибута и буфер, которого хватает любому параметру.
        unsafe {
            match what {
                ObjectParam::Buffer(target, pname) => (self.gl.get_buffer_parameteriv)(target, pname, out),
                ObjectParam::Renderbuffer(pname) => (self.gl.get_renderbuffer_parameteriv)(0x8D41, pname, out),
                ObjectParam::Attachment(target, attachment, pname) => (self.gl.get_attachment_parameteriv)(target, attachment, pname, out),
                ObjectParam::Texture(target, pname) => (self.gl.get_tex_parameteriv)(target, pname, out),
                ObjectParam::VertexAttrib(index, pname) => (self.gl.get_vertex_attribiv)(index, pname, out),
            }
        }
        v[0]
    }

    pub(crate) fn tex_parameter_float(&self, target: u32, pname: u32) -> f32 {
        let mut v = [0f32; 16];
        // SAFETY: как в `object_param`.
        unsafe { (self.gl.get_tex_parameterfv)(target, pname, v.as_mut_ptr()) };
        v[0]
    }

    /// Значение uniform; у `uniform_i` и `uniform_u` — то же для целых. Наибольший тип — `mat4`, 16 чисел.
    pub(crate) fn uniform_floats(&self, program: u32, location: i32) -> [f32; 16] {
        let mut v = [0f32; 16];
        // SAFETY: место принадлежит программе (проверяет ANGLE); одно значение — не больше 16 чисел.
        unsafe { (self.gl.get_uniformfv)(program, location, v.as_mut_ptr()) };
        v
    }

    pub(crate) fn uniform_ints(&self, program: u32, location: i32) -> [i32; 16] {
        let mut v = [0i32; 16];
        // SAFETY: как в `uniform_floats`.
        unsafe { (self.gl.get_uniformiv)(program, location, v.as_mut_ptr()) };
        v
    }

    pub(crate) fn uniform_uints(&self, program: u32, location: i32) -> [u32; 16] {
        let mut v = [0u32; 16];
        // SAFETY: как в `uniform_floats`.
        unsafe { (self.gl.get_uniformuiv)(program, location, v.as_mut_ptr()) };
        v
    }

    /// `CURRENT_VERTEX_ATTRIB`.
    pub(crate) fn current_vertex_attrib(&self, index: u32) -> [f32; 4] {
        let mut v = [0f32; 4];
        // SAFETY: у этого параметра четыре значения.
        unsafe { (self.gl.get_vertex_attribfv)(index, 0x8626, v.as_mut_ptr()) };
        v
    }

    /// `VERTEX_ATTRIB_ARRAY_POINTER`: смещение в буфере, как адрес не используется.
    pub(crate) fn vertex_attrib_offset(&self, index: u32, pname: u32) -> usize {
        let mut p = std::ptr::null_mut();
        // SAFETY: пишется один указатель.
        unsafe { (self.gl.get_vertex_attrib_pointerv)(index, pname, &mut p) };
        p as usize
    }

    /// `glVertexAttrib{1,2,3,4}fv` по длине `v`.
    pub(crate) fn vertex_attrib(&self, index: u32, v: &[f32]) {
        let f = match v.len() {
            1 => self.gl.vertex_attrib1fv,
            2 => self.gl.vertex_attrib2fv,
            3 => self.gl.vertex_attrib3fv,
            4 => self.gl.vertex_attrib4fv,
            _ => return,
        };
        // SAFETY: функция читает ровно `v.len()` чисел.
        unsafe { f(index, v.as_ptr()) }
    }

    pub(crate) fn polygon_offset(&self, factor: f32, units: f32) {
        // SAFETY: только числа.
        unsafe { (self.gl.polygon_offset)(factor, units) }
    }

    pub(crate) fn sample_coverage(&self, value: f32, invert: bool) {
        // SAFETY: только числа.
        unsafe { (self.gl.sample_coverage)(value, u8::from(invert)) }
    }

    pub(crate) fn hint(&self, target: u32, mode: u32) {
        // SAFETY: только перечисления.
        unsafe { (self.gl.hint)(target, mode) }
    }

    pub(crate) fn pixel_store(&self, pname: u32, value: i32) {
        // SAFETY: только числа; состояние упаковки ANGLE проверяет при чтении/записи (robust).
        unsafe { (self.gl.pixel_storei)(pname, value) }
    }

    pub(crate) fn disable_vertex_attrib_array(&self, index: u32) {
        // SAFETY: только число.
        unsafe { (self.gl.disable_vertex_attrib_array)(index) }
    }

    /// `offset` — смещение в привязанном `ELEMENT_ARRAY_BUFFER` (клиентских массивов нет — см.
    /// `vertex_attrib_pointer`); границы индексов и вершин проверяет ANGLE (WebGL, robust access).
    pub(crate) fn draw_elements(&self, mode: u32, count: i32, ty: u32, offset: usize) {
        // SAFETY: см. комментарий к функции и к модулю.
        unsafe { (self.gl.draw_elements)(mode, count, ty, offset as *const c_void) }
    }

    pub(crate) fn validate_program(&self, program: u32) {
        // SAFETY: только имя.
        unsafe { (self.gl.validate_program)(program) }
    }

    pub(crate) fn flush(&self) {
        // SAFETY: без аргументов.
        unsafe { (self.gl.flush)() }
    }

    pub(crate) fn delete_shader(&self, id: u32) {
        // SAFETY: только имя.
        unsafe { (self.gl.delete_shader)(id) }
    }

    pub(crate) fn delete_program(&self, id: u32) {
        // SAFETY: только имя.
        unsafe { (self.gl.delete_program)(id) }
    }

    pub(crate) fn detach_shader(&self, program: u32, shader: u32) {
        // SAFETY: только имена.
        unsafe { (self.gl.detach_shader)(program, shader) }
    }

    pub(crate) fn delete_buffer(&self, id: u32) {
        // SAFETY: одно имя из локальной переменной.
        unsafe { (self.gl.delete_buffers)(1, &id) }
    }

    pub(crate) fn delete_renderbuffer(&self, id: u32) {
        // SAFETY: одно имя из локальной переменной.
        unsafe { (self.gl.delete_renderbuffers)(1, &id) }
    }

    pub(crate) fn uniform_location(&self, program: u32, name: &str) -> i32 {
        let Ok(c) = CString::new(name) else { return -1 };
        // SAFETY: строка завершена нулём и живёт до конца вызова.
        unsafe { (self.gl.get_uniform_location)(program, c.as_ptr()) }
    }

    pub(crate) fn attrib_location(&self, program: u32, name: &str) -> i32 {
        let Ok(c) = CString::new(name) else { return -1 };
        // SAFETY: строка завершена нулём и живёт до конца вызова.
        unsafe { (self.gl.get_attrib_location)(program, c.as_ptr()) }
    }

    /// `glGetActiveUniform`/`glGetActiveAttrib` с буфером имени `max_len` (> 0) байт:
    /// `(size, type, name)`; `size` < 0 — ANGLE ничего не записала (её ошибка).
    pub(crate) fn active_info(&self, uniform: bool, program: u32, index: u32, max_len: i32) -> (i32, u32, String) {
        let n = max_len.max(1);
        let mut buf = vec![0u8; n as usize];
        let (mut len, mut size, mut ty) = (0i32, -1i32, 0u32);
        let f = if uniform { self.gl.get_active_uniform } else { self.gl.get_active_attrib };
        // SAFETY: буфер на `n` байт, ANGLE пишет не больше `bufSize`; прочие выходы — локальные.
        unsafe { f(program, index, n, &mut len, &mut size, &mut ty, buf.as_mut_ptr().cast()) };
        buf.truncate(len.clamp(0, n - 1) as usize);
        (size, ty, String::from_utf8_lossy(&buf).into_owned())
    }

    /// `glUniform*`: `count` элементов вида `kind` из `data` (длина — ровно `count × size`,
    /// проверено здесь).
    pub(crate) fn uniform_f(&self, kind: UniformKind, location: i32, transpose: bool, data: &[f32]) {
        let n = kind.size();
        if n == 0 || data.is_empty() || !data.len().is_multiple_of(n) {
            return;
        }
        let Ok(count) = i32::try_from(data.len() / n) else { return };
        let p = data.as_ptr();
        // SAFETY: ANGLE читает `count × size` значений — это вся длина среза.
        unsafe {
            match kind {
                UniformKind::F(1) => (self.gl.uniform1fv)(location, count, p),
                UniformKind::F(2) => (self.gl.uniform2fv)(location, count, p),
                UniformKind::F(3) => (self.gl.uniform3fv)(location, count, p),
                UniformKind::F(4) => (self.gl.uniform4fv)(location, count, p),
                UniformKind::Matrix(2) => (self.gl.uniform_matrix2fv)(location, count, u8::from(transpose), p),
                UniformKind::Matrix(3) => (self.gl.uniform_matrix3fv)(location, count, u8::from(transpose), p),
                UniformKind::Matrix(4) => (self.gl.uniform_matrix4fv)(location, count, u8::from(transpose), p),
                UniformKind::Rect(c, r) => {
                    if let Some(f) = self.draw.uniform_matrix(c, r) {
                        f(location, count, u8::from(transpose), p);
                    }
                }
                _ => {}
            }
        }
    }

    pub(crate) fn uniform_i(&self, kind: UniformKind, location: i32, data: &[i32]) {
        let n = kind.size();
        if n == 0 || data.is_empty() || !data.len().is_multiple_of(n) {
            return;
        }
        let Ok(count) = i32::try_from(data.len() / n) else { return };
        let p = data.as_ptr();
        // SAFETY: ANGLE читает `count × size` значений — это вся длина среза.
        unsafe {
            match kind {
                UniformKind::I(1) => (self.gl.uniform1iv)(location, count, p),
                UniformKind::I(2) => (self.gl.uniform2iv)(location, count, p),
                UniformKind::I(3) => (self.gl.uniform3iv)(location, count, p),
                UniformKind::I(4) => (self.gl.uniform4iv)(location, count, p),
                _ => {}
            }
        }
    }

    pub(crate) fn active_texture(&self, unit: u32) {
        // SAFETY: только перечисление.
        unsafe { (self.gl.active_texture)(unit) }
    }

    pub(crate) fn bind_texture(&self, target: u32, tex: u32) {
        // SAFETY: только перечисление и имя.
        unsafe { (self.gl.bind_texture)(target, tex) }
    }

    pub(crate) fn tex_parameter_i(&self, target: u32, pname: u32, v: i32) {
        // SAFETY: только числа.
        unsafe { (self.gl.tex_parameteri)(target, pname, v) }
    }

    pub(crate) fn tex_parameter_f(&self, target: u32, pname: u32, v: f32) {
        // SAFETY: только числа.
        unsafe { (self.gl.tex_parameterf)(target, pname, v) }
    }

    /// `glTexImage2DRobustANGLE` (как декодер passthrough): ANGLE читает не больше `data.len()`
    /// байт и при нехватке даёт ошибку; `None` — без данных (`NULL`; ANGLE инициализирует нулями).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn tex_image_2d(&self, target: u32, level: i32, internal: i32, w: i32, h: i32, border: i32, format: u32, ty: u32, data: Option<&[u8]>) {
        let (size, ptr) = match data {
            Some(d) => (i32::try_from(d.len()).unwrap_or(i32::MAX), d.as_ptr().cast::<c_void>()),
            None => (0, std::ptr::null()),
        };
        // SAFETY: ANGLE (robust client memory) читает не больше `bufSize ≤ data.len()` байт.
        unsafe { (self.gl.tex_image_2d_robust)(target, level, internal, w, h, border, format, ty, size, ptr) }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn tex_sub_image_2d(&self, target: u32, level: i32, x: i32, y: i32, w: i32, h: i32, format: u32, ty: u32, data: &[u8]) {
        let size = i32::try_from(data.len()).unwrap_or(i32::MAX);
        // SAFETY: ANGLE (robust client memory) читает не больше `bufSize ≤ data.len()` байт.
        unsafe { (self.gl.tex_sub_image_2d_robust)(target, level, x, y, w, h, format, ty, size, data.as_ptr().cast()) }
    }

    /// `texImage2D`/`texSubImage2D` из `PIXEL_UNPACK_BUFFER` со смещения `offset` (`sub` — смещение
    /// в текстуре для `texSubImage2D`). Без привязанного буфера ничего не делает: тогда GL читал бы
    /// указатель как память клиента.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn tex_image_2d_from_unpack_buffer(
        &self,
        sub: Option<(i32, i32)>,
        target: u32,
        level: i32,
        internal: i32,
        w: i32,
        h: i32,
        border: i32,
        format: u32,
        ty: u32,
        offset: usize,
    ) {
        const GL_PIXEL_UNPACK_BUFFER_BINDING: u32 = 0x88EF;
        if self.ints::<1>(GL_PIXEL_UNPACK_BUFFER_BINDING)[0] == 0 {
            return;
        }
        let ptr = std::ptr::without_provenance::<c_void>(offset);
        // SAFETY: привязан `PIXEL_UNPACK_BUFFER` — `ptr` GL понимает как смещение в нём (ES 3.0
        // §3.7.1) и память клиента не читает; проверки границ буфера — у ANGLE.
        unsafe {
            match sub {
                None => (self.gl.tex_image_2d)(target, level, internal, w, h, border, format, ty, ptr),
                Some((x, y)) => (self.gl.tex_sub_image_2d)(target, level, x, y, w, h, format, ty, ptr),
            }
        }
    }

    pub(crate) fn generate_mipmap(&self, target: u32) {
        // SAFETY: только перечисление.
        unsafe { (self.gl.generate_mipmap)(target) }
    }

    pub(crate) fn framebuffer_texture_2d(&self, target: u32, attachment: u32, textarget: u32, tex: u32, level: i32) {
        // SAFETY: только перечисления и имена.
        unsafe { (self.gl.framebuffer_texture_2d)(target, attachment, textarget, tex, level) }
    }

    pub(crate) fn framebuffer_renderbuffer_to(&self, target: u32, attachment: u32, rb_target: u32, rb: u32) {
        // SAFETY: только перечисления и имена.
        unsafe { (self.gl.framebuffer_renderbuffer)(target, attachment, rb_target, rb) }
    }

    pub(crate) fn renderbuffer_storage_to(&self, target: u32, format: u32, w: i32, h: i32) {
        // SAFETY: только числа.
        unsafe { (self.gl.renderbuffer_storage)(target, format, w, h) }
    }

    pub(crate) fn bind_renderbuffer_to(&self, target: u32, rb: u32) {
        // SAFETY: только перечисление и имя.
        unsafe { (self.gl.bind_renderbuffer)(target, rb) }
    }

    /// Объект массива вершин: ES3 — ядро, ES2 — `OES_vertex_array_object`.
    pub(crate) fn gen_vertex_array(&self, es3: bool) -> u32 {
        let mut id = 0;
        // SAFETY: одно имя в локальную переменную.
        unsafe {
            if es3 {
                (self.gl.gen_vertex_arrays)(1, &mut id)
            } else {
                (self.gl.gen_vertex_arrays_oes)(1, &mut id)
            }
        };
        id
    }

    pub(crate) fn bind_vertex_array(&self, es3: bool, id: u32) {
        // SAFETY: только имя.
        unsafe {
            if es3 {
                (self.gl.bind_vertex_array)(id)
            } else {
                (self.gl.bind_vertex_array_oes)(id)
            }
        }
    }

    pub(crate) fn delete_vertex_array(&self, es3: bool, id: u32) {
        // SAFETY: одно имя из локальной переменной.
        unsafe {
            if es3 {
                (self.gl.delete_vertex_arrays)(1, &id)
            } else {
                (self.gl.delete_vertex_arrays_oes)(1, &id)
            }
        }
    }

    /// `glGetBooleanv` параметра с `N ≤ 4` значениями.
    pub(crate) fn booleans<const N: usize>(&self, pname: u32) -> [bool; N] {
        let mut v = [0u8; 64];
        // SAFETY: как в `ints`: буфер с запасом против параметра с большим числом значений.
        unsafe { (self.gl.get_booleanv)(pname, v.as_mut_ptr()) };
        let mut out = [false; N];
        for (o, b) in out.iter_mut().zip(v) {
            *o = b != 0;
        }
        out
    }
}

/// Число живых `Angle`. Дисплей EGL с одними атрибутами — один на процесс (ANGLE отдаёт тот же
/// `EGLDisplay`), а `eglTerminate` закрывает его сразу для всех: завершаем, только когда уходит
/// последний пользователь, иначе контексты другого потока остались бы на закрытом дисплее.
static DISPLAY_USERS: Mutex<usize> = Mutex::new(0);

impl Drop for Angle {
    fn drop(&mut self) {
        let mut users = DISPLAY_USERS.lock().unwrap_or_else(|e| e.into_inner());
        *users -= 1;
        if *users == 0 {
            // SAFETY: дисплей инициализирован в `load`; контексты этого `Angle` удалены (их владельцы
            // держат `Rc<Angle>`), других пользователей дисплея нет.
            unsafe { (self.egl.terminate)(self.display) };
        }
    }
}

/// Копия C-строки; `NULL` — пустая строка.
///
/// # Safety
/// `p` — `NULL` или указатель на строку, завершённую нулём.
unsafe fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: по контракту функции.
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

/// Методы расширений и загрузок (`methods.rs`).
impl Angle {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn compressed_tex_image_2d(&self, target: u32, level: i32, format: u32, w: i32, h: i32, border: i32, data: &[u8]) {
        let size = i32::try_from(data.len()).unwrap_or(i32::MAX);
        // SAFETY: ANGLE отвергает вызов, если `imageSize` не равен размеру изображения, и читает не больше него.
        unsafe { (self.gl.compressed_tex_image_2d)(target, level, format, w, h, border, size, data.as_ptr().cast()) }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn compressed_tex_sub_image_2d(&self, target: u32, level: i32, x: i32, y: i32, w: i32, h: i32, format: u32, data: &[u8]) {
        let size = i32::try_from(data.len()).unwrap_or(i32::MAX);
        // SAFETY: как в `compressed_tex_image_2d`.
        unsafe { (self.gl.compressed_tex_sub_image_2d)(target, level, x, y, w, h, format, size, data.as_ptr().cast()) }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn copy_tex_image_2d(&self, target: u32, level: i32, internal: u32, x: i32, y: i32, w: i32, h: i32, border: i32) {
        // SAFETY: только числа.
        unsafe { (self.gl.copy_tex_image_2d)(target, level, internal, x, y, w, h, border) }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn copy_tex_sub_image_2d(&self, target: u32, level: i32, to: (i32, i32), x: i32, y: i32, w: i32, h: i32) {
        // SAFETY: только числа.
        unsafe { (self.gl.copy_tex_sub_image_2d)(target, level, to.0, to.1, x, y, w, h) }
    }

    pub(crate) fn draw_arrays_instanced(&self, mode: u32, first: i32, count: i32, instances: i32) {
        // SAFETY: границы вершинных буферов проверяет ANGLE (контекст WebGL, robust access).
        unsafe { (self.gl.draw_arrays_instanced)(mode, first, count, instances) }
    }

    pub(crate) fn draw_elements_instanced(&self, mode: u32, count: i32, ty: u32, offset: usize, instances: i32) {
        // SAFETY: `offset` — смещение в `ELEMENT_ARRAY_BUFFER`: клиентские массивы выключены, границы проверяет ANGLE.
        unsafe { (self.gl.draw_elements_instanced)(mode, count, ty, offset as *const c_void, instances) }
    }

    pub(crate) fn vertex_attrib_divisor(&self, index: u32, divisor: u32) {
        // SAFETY: только числа.
        unsafe { (self.gl.vertex_attrib_divisor)(index, divisor) }
    }

    pub(crate) fn draw_buffers(&self, buffers: &[u32]) {
        // SAFETY: читается ровно `buffers.len()` чисел; длину ограничил вызывающий.
        unsafe { (self.gl.draw_buffers)(buffers.len() as i32, buffers.as_ptr()) }
    }

    pub(crate) fn translated_shader_source(&self, shader: u32) -> String {
        const GL_TRANSLATED_SHADER_SOURCE_LENGTH_ANGLE: u32 = 0x93A0;
        let n = self.shader_param(shader, GL_TRANSLATED_SHADER_SOURCE_LENGTH_ANGLE).max(0);
        let mut buf = vec![0u8; n as usize + 1];
        let mut len = 0;
        // SAFETY: буфер на `n + 1` байт, ANGLE пишет не больше `bufSize`.
        unsafe { (self.gl.get_translated_shader_source)(shader, n + 1, &mut len, buf.as_mut_ptr().cast()) };
        buf.truncate(len.clamp(0, n) as usize);
        String::from_utf8_lossy(&buf).into_owned()
    }

    /// `counts` и `instances` — той же длины, что `firsts`.
    pub(crate) fn multi_draw_arrays(&self, mode: u32, firsts: &[i32], counts: &[i32], instances: Option<&[i32]>) {
        assert!(counts.len() == firsts.len() && instances.is_none_or(|i| i.len() == firsts.len()));
        let n = firsts.len() as i32;
        // SAFETY: в каждом срезе `n` чисел (проверено выше); границы вершинных буферов проверяет ANGLE.
        unsafe {
            match instances {
                None => (self.gl.multi_draw_arrays)(mode, firsts.as_ptr(), counts.as_ptr(), n),
                Some(i) => (self.gl.multi_draw_arrays_instanced)(mode, firsts.as_ptr(), counts.as_ptr(), i.as_ptr(), n),
            }
        }
    }

    /// `offsets` и `instances` — той же длины, что `counts`.
    pub(crate) fn multi_draw_elements(&self, mode: u32, counts: &[i32], ty: u32, offsets: &[i32], instances: Option<&[i32]>) {
        assert!(offsets.len() == counts.len() && instances.is_none_or(|i| i.len() == counts.len()));
        let n = counts.len() as i32;
        let offsets: Vec<*const c_void> = offsets.iter().map(|&o| o as isize as *const c_void).collect();
        // SAFETY: в каждом срезе `n` чисел (проверено выше); `offsets` — смещения в `ELEMENT_ARRAY_BUFFER`, границы проверяет ANGLE.
        unsafe {
            match instances {
                None => (self.gl.multi_draw_elements)(mode, counts.as_ptr(), ty, offsets.as_ptr(), n),
                Some(i) => (self.gl.multi_draw_elements_instanced)(mode, counts.as_ptr(), ty, offsets.as_ptr(), i.as_ptr(), n),
            }
        }
    }

    pub(crate) fn polygon_mode(&self, face: u32, mode: u32) {
        // SAFETY: только числа.
        unsafe { (self.gl.polygon_mode)(face, mode) }
    }

    pub(crate) fn polygon_offset_clamp(&self, factor: f32, units: f32, clamp: f32) {
        // SAFETY: только числа.
        unsafe { (self.gl.polygon_offset_clamp)(factor, units, clamp) }
    }

    pub(crate) fn clip_control(&self, origin: u32, depth: u32) {
        // SAFETY: только числа.
        unsafe { (self.gl.clip_control)(origin, depth) }
    }
}
