//! WebGL 1/2 поверх ANGLE + SwiftShader (Vulkan) ревизии Chrome 157 (ADR 071).
//!
//! Что страница может прочитать как описание устройства (строки, пределы, расширения, точности)
//! — из [`GpuConfig`], который вызывающий заполняет из `profile.gpu`; всё, что вычисляется
//! (пиксели, ошибки, состояние), — от настоящего контекста ANGLE (ADR 072). Пределы и точности
//! страница видит как в профиле, даже если рендерер умеет меньше; расширения — только те, что он
//! умеет; расхождения перечисляет [`declare`] (ADR 159).
#![deny(unsafe_code)]

mod extensions;
mod ffi;
mod gl2;
mod limits;
mod methods;
mod query;
mod shader_limits;

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::path::Path;
use std::rc::Rc;

use extensions::{ContextInfo, Kind, Util};

use ffi::{Angle, EGL_FALSE, EGL_TRUE, EglPtr, Get};
use limits::Read;
pub use query::Attached;
pub use ffi::UniformKind;
pub use gl2::{Volume, VolumeData, sampled_format, volume_size};
pub use limits::{ContextClass, Declared, Reduced, context_class, declare, device_limit};

/// Перечисления GL/WebGL, которые принимает или возвращает крейт.
pub mod consts {
    pub const NO_ERROR: u32 = 0;
    pub const INVALID_ENUM: u32 = 0x0500;
    pub const OUT_OF_MEMORY: u32 = 0x0505;
    pub const INVALID_VALUE: u32 = 0x0501;
    pub const INVALID_OPERATION: u32 = 0x0502;
    pub const DEPTH_BUFFER_BIT: u32 = 0x0100;
    pub const STENCIL_BUFFER_BIT: u32 = 0x0400;
    pub const COLOR_BUFFER_BIT: u32 = 0x4000;
    pub const TRIANGLES: u32 = 0x0004;
    pub const ARRAY_BUFFER: u32 = 0x8892;
    pub const ELEMENT_ARRAY_BUFFER: u32 = 0x8893;
    pub const STATIC_DRAW: u32 = 0x88E4;
    pub const FLOAT: u32 = 0x1406;
    pub const UNSIGNED_BYTE: u32 = 0x1401;
    pub const RGBA: u32 = 0x1908;
    pub const VERTEX_SHADER: u32 = 0x8B31;
    pub const FRAGMENT_SHADER: u32 = 0x8B30;
    pub const COMPILE_STATUS: u32 = 0x8B81;
    pub const LINK_STATUS: u32 = 0x8B82;
    pub const LOW_FLOAT: u32 = 0x8DF0;
    pub const MEDIUM_FLOAT: u32 = 0x8DF1;
    pub const HIGH_FLOAT: u32 = 0x8DF2;
    pub const LOW_INT: u32 = 0x8DF3;
    pub const MEDIUM_INT: u32 = 0x8DF4;
    pub const HIGH_INT: u32 = 0x8DF5;
    pub const VENDOR: u32 = 0x1F00;
    pub const RENDERER: u32 = 0x1F01;
    pub const VERSION: u32 = 0x1F02;
    pub const SHADING_LANGUAGE_VERSION: u32 = 0x8B8C;
    pub const UNMASKED_VENDOR_WEBGL: u32 = 0x9245;
    pub const UNMASKED_RENDERER_WEBGL: u32 = 0x9246;
    pub const MAX_TEXTURE_SIZE: u32 = 0x0D33;
    pub const MAX_CUBE_MAP_TEXTURE_SIZE: u32 = 0x851C;
    pub const MAX_RENDERBUFFER_SIZE: u32 = 0x84E8;
    pub const MAX_VERTEX_ATTRIBS: u32 = 0x8869;
    pub const MAX_VERTEX_UNIFORM_VECTORS: u32 = 0x8DFB;
    pub const MAX_FRAGMENT_UNIFORM_VECTORS: u32 = 0x8DFD;
    pub const MAX_VARYING_VECTORS: u32 = 0x8DFC;
    pub const MAX_COMBINED_TEXTURE_IMAGE_UNITS: u32 = 0x8B4D;
    pub const MAX_VERTEX_TEXTURE_IMAGE_UNITS: u32 = 0x8B4C;
    pub const MAX_TEXTURE_IMAGE_UNITS: u32 = 0x8872;
    pub const ALIASED_LINE_WIDTH_RANGE: u32 = 0x846E;
    pub const ALIASED_POINT_SIZE_RANGE: u32 = 0x846D;
    pub const MAX_VIEWPORT_DIMS: u32 = 0x0D3A;
    pub const VIEWPORT: u32 = 0x0BA2;
    pub const COLOR_CLEAR_VALUE: u32 = 0x0C22;
    pub const SAMPLES: u32 = 0x80A9;
    pub const MAX_SAMPLES: u32 = 0x8D57;
    pub const MAX_3D_TEXTURE_SIZE: u32 = 0x8073;
    pub const MAX_ARRAY_TEXTURE_LAYERS: u32 = 0x88FF;
    pub const MAX_TEXTURE_MAX_ANISOTROPY_EXT: u32 = 0x84FF;
}
use consts as c;

const GL_FRAMEBUFFER: u32 = 0x8D40;
const GL_READ_FRAMEBUFFER: u32 = 0x8CA8;
const GL_DRAW_FRAMEBUFFER: u32 = 0x8CA9;
const GL_FRAMEBUFFER_COMPLETE: u32 = 0x8CD5;
const GL_FRAMEBUFFER_UNSUPPORTED: u32 = 0x8CDD;
const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
const GL_DEPTH_STENCIL_ATTACHMENT: u32 = 0x821A;
const GL_UNSIGNED_INT: u32 = 0x1405;
const GL_RGBA8: u32 = 0x8058;
const GL_RGB8: u32 = 0x8051;
const GL_SRGB8_ALPHA8: u32 = 0x8C43;
const GL_RGBA16F: u32 = 0x881A;
const GL_RGB: u32 = 0x1907;
const GL_DEPTH24_STENCIL8: u32 = 0x88F0;
const GL_EXTENSIONS: u32 = 0x1F03;
const GL_SCISSOR_TEST: u32 = 0x0C11;
const GL_COLOR_WRITEMASK: u32 = 0x0C23;
const GL_DEPTH_WRITEMASK: u32 = 0x0B72;
const GL_STENCIL_WRITEMASK: u32 = 0x0B98;
const GL_DEPTH_CLEAR_VALUE: u32 = 0x0B73;
const GL_STENCIL_CLEAR_VALUE: u32 = 0x0B91;
const GL_FRONT: u32 = 0x0404;
const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_TEXTURE_CUBE_MAP: u32 = 0x8513;
const GL_TEXTURE_3D: u32 = 0x806F;
const GL_TEXTURE_2D_ARRAY: u32 = 0x8C1A;
const GL_TEXTURE0: u32 = 0x84C0;
const GL_RENDERBUFFER: u32 = 0x8D41;
const GL_PIXEL_UNPACK_BUFFER: u32 = 0x88EC;
const GL_PIXEL_UNPACK_BUFFER_BINDING: u32 = 0x88EF;
const GL_TEXTURE_BINDING_2D: u32 = 0x8069;
const GL_TEXTURE_BINDING_CUBE_MAP: u32 = 0x8514;
const GL_RENDERBUFFER_BINDING: u32 = 0x8CA7;
const GL_RASTERIZER_DISCARD: u32 = 0x8C89;
const GL_PIXEL_PACK_BUFFER: u32 = 0x88EB;
const GL_BROWSER_DEFAULT_WEBGL: u32 = 0x9244;
const GL_UNPACK_FLIP_Y_WEBGL: u32 = 0x9240;
const GL_UNPACK_PREMULTIPLY_ALPHA_WEBGL: u32 = 0x9241;
const GL_UNPACK_COLORSPACE_CONVERSION_WEBGL: u32 = 0x9243;
const GL_DEPTH_TEST: u32 = 0x0B71;
const GL_STENCIL_TEST: u32 = 0x0B90;
const GL_BACK: u32 = 0x0405;
const GL_NONE: u32 = 0;
const GL_DRAW_BUFFER0: u32 = 0x8825;
const GL_COMPLETION_STATUS_KHR: u32 = 0x91B1;
const GL_SHADER_TYPE: u32 = 0x8B4F;
const GL_VALIDATE_STATUS: u32 = 0x8B83;
const GL_ATTACHED_SHADERS: u32 = 0x8B85;
const GL_ACTIVE_UNIFORMS: u32 = 0x8B86;
const GL_ACTIVE_ATTRIBUTES: u32 = 0x8B89;
const GL_ACTIVE_UNIFORM_MAX_LENGTH: u32 = 0x8B87;
const GL_ACTIVE_ATTRIBUTE_MAX_LENGTH: u32 = 0x8B8A;
const GL_ACTIVE_UNIFORM_BLOCKS: u32 = 0x8A36;
const GL_TRANSFORM_FEEDBACK_VARYINGS: u32 = 0x8C83;
const GL_TRANSFORM_FEEDBACK_BUFFER_MODE: u32 = 0x8C7F;
const GL_PIXEL_PACK_BUFFER_BINDING: u32 = 0x88ED;
const GL_BUFFER_SIZE: u32 = 0x8764;
const GL_MAX_SAMPLES_ANGLE: u32 = 0x8D57;
/// `GL_CONTEXT_LOST_WEBGL`.
const CONTEXT_LOST_WEBGL: u32 = 0x9242;

// Атрибуты контекста EGL (`ui/gl/gl_context_egl.cc`, ANGLE `eglext_angle.h`).
const EGL_CONTEXT_MAJOR_VERSION: i32 = 0x3098;
const EGL_CONTEXT_MINOR_VERSION: i32 = 0x30FB;
const EGL_CONTEXT_OPENGL_ROBUST_ACCESS_EXT: i32 = 0x30BF;
const EGL_CONTEXT_OPENGL_RESET_NOTIFICATION_STRATEGY_EXT: i32 = 0x3138;
const EGL_LOSE_CONTEXT_ON_RESET_EXT: i32 = 0x31BF;
const EGL_CONTEXT_BIND_GENERATES_RESOURCE_CHROMIUM: i32 = 0x33AD;
const EGL_CONTEXT_WEBGL_COMPATIBILITY_ANGLE: i32 = 0x33AC;
const EGL_EXTENSIONS_ENABLED_ANGLE: i32 = 0x345F;
const EGL_CONTEXT_CLIENT_ARRAYS_ENABLED_ANGLE: i32 = 0x3452;
const EGL_ROBUST_RESOURCE_INITIALIZATION_ANGLE: i32 = 0x3453;
const EGL_CONTEXT_OPENGL_BACKWARDS_COMPATIBLE_ANGLE: i32 = 0x3483;

/// Ошибка создания бэкенда или контекста. Странице она видна только как `null` из `getContext`.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// ANGLE не загрузилась или дисплей/контекст EGL не создан.
    Backend(String),
    /// Таблица умений (`limits`) не сошлась с загруженным рендерером (ADR 159): поле и пара
    /// «таблица / рендерер».
    RendererMismatch { what: String, table: String, backend: String },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Backend(e) => write!(f, "ANGLE: {e}"),
            Error::RendererMismatch { what, table, backend } => {
                write!(f, "table of limits does not match the renderer: {what}: table {table}, renderer {backend}")
            }
        }
    }
}

impl std::error::Error for Error {}

/// Версия API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Version {
    WebGl1,
    WebGl2,
}

/// Значение `getParameter`.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    /// `Int32Array`.
    Ints(Vec<i32>),
    /// `Float32Array`.
    Floats(Vec<f32>),
    /// `sequence<boolean>` (`COLOR_WRITEMASK`).
    Bools(Vec<bool>),
    /// `Uint32Array` (`COMPRESSED_TEXTURE_FORMATS`).
    Uints(Vec<u32>),
}

/// Результат `getShaderPrecisionFormat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Precision {
    pub range_min: i32,
    pub range_max: i32,
    pub precision: i32,
}

/// Точности шейдеров: `[вершинный, фрагментный] × [LOW_FLOAT, MEDIUM_FLOAT, HIGH_FLOAT,
/// LOW_INT, MEDIUM_INT, HIGH_INT]`.
pub type Precisions = [[Precision; 6]; 2];

/// Что страница видит у одной версии API (WebGL1 или WebGL2) — из профиля.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiConfig {
    /// `VENDOR`, `RENDERER`, `VERSION`, `SHADING_LANGUAGE_VERSION`.
    pub vendor: String,
    pub renderer: String,
    pub version: String,
    pub shading_language_version: String,
    /// Пределы и диапазоны устройства: перечисление → значение (`MAX_*`, `ALIASED_*_RANGE`,
    /// `MAX_VIEWPORT_DIMS`, `MAX_TEXTURE_MAX_ANISOTROPY_EXT`, …).
    pub params: Vec<(u32, Value)>,
    /// `getSupportedExtensions()` в порядке Chrome.
    pub extensions: Vec<String>,
    pub precisions: Precisions,
    /// WebGL2: `SAMPLES` форматов буфера рисования по убыванию ([`sampled_format`]); `None` — не снято.
    pub samples: Option<Vec<(u32, Vec<i32>)>>,
}

/// Описание GPU из профиля (ADR 072).
#[derive(Debug, Clone, PartialEq)]
pub struct GpuConfig {
    /// `UNMASKED_VENDOR_WEBGL`/`UNMASKED_RENDERER_WEBGL` профиля; со строками ANGLE не сверяются (ADR 159).
    pub unmasked_vendor: String,
    pub unmasked_renderer: String,
    pub webgl1: ApiConfig,
    pub webgl2: ApiConfig,
}

/// `WebGLContextAttributes` (запрошенные; `get_context_attributes` отдаёт фактические).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextAttributes {
    pub alpha: bool,
    pub depth: bool,
    pub stencil: bool,
    pub antialias: bool,
    pub premultiplied_alpha: bool,
    pub preserve_drawing_buffer: bool,
    pub fail_if_major_performance_caveat: bool,
    pub desynchronized: bool,
    pub xr_compatible: bool,
}

impl Default for ContextAttributes {
    /// Значения по умолчанию словаря `WebGLContextAttributes`.
    fn default() -> Self {
        ContextAttributes {
            alpha: true,
            depth: true,
            stencil: false,
            antialias: true,
            premultiplied_alpha: true,
            preserve_drawing_buffer: false,
            fail_if_major_performance_caveat: false,
            desynchronized: false,
            xr_compatible: false,
        }
    }
}

/// Загруженная ANGLE (дисплей SwiftShader). Загружается по первому `getContext('webgl*')`
/// (ADR 068): страницы без WebGL её не касаются.
#[derive(Clone)]
pub struct Backend {
    angle: Rc<Angle>,
    /// Таблица умений (`limits`) сверена с этим ANGLE для WebGL1/WebGL2 ([`Backend::check_abilities`]).
    abilities_checked: Rc<RefCell<[bool; 2]>>,
}

impl Backend {
    /// Загружает `libEGL`/`libGLESv2` из `dir` (расширение по ОС хоста: `.so`, `.dylib`, `.dll`);
    /// рядом должны лежать Vulkan-загрузчик (`libvulkan.so.1` / `libvulkan.dylib` / `vulkan-1.dll`),
    /// SwiftShader (`libvk_swiftshader.so` / `.dylib` / `.dll`) и `vk_swiftshader_icd.json`
    /// с относительным `library_path` (сборка — ADR 071). Крейт сам переменные Vulkan не задаёт.
    pub fn load(dir: &Path) -> Result<Backend, Error> {
        let angle = Angle::load(dir).map_err(Error::Backend)?;
        if !angle.display_extensions().split(' ').any(|e| e == "EGL_KHR_surfaceless_context") {
            return Err(Error::Backend("EGL_KHR_surfaceless_context is missing".into()));
        }
        Ok(Backend { angle: Rc::new(angle), abilities_checked: Rc::default() })
    }

    /// Контекст WebGL профиля SwiftShader на холсте `width × height`: страница видит [`declare`] (ADR 159).
    pub fn create_context(&self, version: Version, attrs: ContextAttributes, gpu: &GpuConfig, width: u32, height: u32) -> Result<Context, Error> {
        self.create(false, version, attrs, gpu, (width, height))
    }

    /// То же для профиля настоящей карты.
    pub fn create_card_context(&self, version: Version, attrs: ContextAttributes, gpu: &GpuConfig, width: u32, height: u32) -> Result<Context, Error> {
        self.create(true, version, attrs, gpu, (width, height))
    }

    fn create(&self, card: bool, version: Version, attrs: ContextAttributes, gpu: &GpuConfig, canvas_size: (u32, u32)) -> Result<Context, Error> {
        self.check_abilities(version, gpu)?;
        let declared = declare(gpu);
        let api = if version == Version::WebGl2 { declared.webgl2 } else { declared.webgl1 };
        let unmasked = (gpu.unmasked_vendor.clone(), gpu.unmasked_renderer.clone());
        let mut context = self.open(version, attrs, api, unmasked, canvas_size)?;
        context.card = card;
        context.init_drawing_buffer()?;
        Ok(context)
    }

    /// Таблица умений рендерера — та же, что у загруженного ANGLE: иначе объявленное могло бы не
    /// работать. Отдельный контекст: пределы расширений видны только с включёнными расширениями.
    fn check_abilities(&self, version: Version, gpu: &GpuConfig) -> Result<(), Error> {
        let slot = version as usize;
        if self.abilities_checked.borrow()[slot] {
            return Ok(());
        }
        let mismatch = |what: &str, table: String, backend: String| {
            Err(Error::RendererMismatch { what: format!("{version:?} {what}"), table, backend })
        };
        let mut probe = self.open(version, ContextAttributes::default(), gpu.webgl1.clone(), Default::default(), (1, 1))?;
        let renderer = self.angle.get_string(c::RENDERER);
        if !renderer.contains(SWIFTSHADER_DEVICE) {
            return mismatch("renderer", SWIFTSHADER_DEVICE.into(), renderer);
        }
        let have: Vec<&'static str> = probe.available().collect();
        let table = limits::renderer_extensions(version);
        if have != table {
            return mismatch("extensions", table.join(", "), have.join(", "));
        }
        for ext in have {
            probe.enable(ext)?;
        }
        for l in limits::LIMITS.iter().filter(|l| !l.renderer(version).is_empty()) {
            let have = match l.read {
                Read::Int => self.angle.get(Get::Int(l.pname)),
                Read::Int64 => vec![self.angle.int64(l.pname) as f64],
                Read::Float => self.angle.get(Get::Float(l.pname)),
                Read::Int2 => self.angle.get(Get::Int2(l.pname)),
                Read::Float2 => self.angle.get(Get::Float2(l.pname)),
            };
            if have != l.renderer(version) {
                return mismatch(l.name, format!("{:?}", l.renderer(version)), format!("{have:?}"));
            }
        }
        self.abilities_checked.borrow_mut()[slot] = true;
        Ok(())
    }

    /// Контекст ANGLE с декодером, ещё без буфера рисования.
    fn open(
        &self,
        version: Version,
        attrs: ContextAttributes,
        api: ApiConfig,
        unmasked: (String, String),
        canvas_size: (u32, u32),
    ) -> Result<Context, Error> {
        let a = &self.angle;
        let ctx = a.create_context(&context_attribs(version)).map_err(Error::Backend)?;
        let util = match a.make_current(ctx).map_err(Error::Backend).and_then(|()| init_decoder(a, version)) {
            Ok(util) => util,
            Err(e) => {
                a.destroy_context(ctx);
                return Err(e);
            }
        };
        Ok(Context {
            angle: Rc::clone(a),
            ctx,
            version,
            api,
            card: false,
            unmasked,
            requested: attrs,
            actual: attrs,
            canvas_size,
            width: 0,
            height: 0,
            buffer: DrawingBuffer::default(),
            util,
            enabled_extensions: Vec::new(),
            lost: false,
            lost_mode: LostMode::Real,
            back_draw_buffer: GL_BACK,
            default_read_buffer: GL_BACK,
            storage_format: None,
            lost_context_errors: Vec::new(),
            synthetic_errors: Vec::new(),
            decoder_errors: BTreeSet::new(),
            clear_needed: false,
            contents_changed: false,
            front: None,
            depth_enabled: false,
            stencil_enabled: false,
            unpack_flip_y: false,
            unpack_premultiply_alpha: false,
            unpack_colorspace_conversion: GL_BROWSER_DEFAULT_WEBGL,
            framebuffer: 0,
            read_framebuffer: 0,
            shader_sources: HashMap::new(),
            compiled_sources: HashMap::new(),
            link_logs: HashMap::new(),
            array_buffer: 0,
            pixel_pack_buffer: 0,
            pixel_unpack_buffer: 0,
            vertex_array: 0,
            attribs: HashMap::new(),
            attrib_ints: HashMap::new(),
            program_in_use: false,
            depth_stencil_conflict: false,
            renderbuffer: 0,
            renderbuffer_formats: HashMap::new(),
            renderbuffer_samples: HashMap::new(),
        })
    }
}

/// Атрибуты контекста WebGL в Chrome (gl_context_egl.cc): SwiftShader — robust access
/// принудительно, сброс — потерей контекста, WebGL-совместимость, без генерации имён
/// при bind, без клиентских массивов, с инициализацией ресурсов, расширения по запросу.
fn context_attribs(version: Version) -> [i32; 20] {
    [
        EGL_CONTEXT_MAJOR_VERSION,
        if version == Version::WebGl2 { 3 } else { 2 },
        EGL_CONTEXT_MINOR_VERSION,
        0,
        EGL_CONTEXT_OPENGL_ROBUST_ACCESS_EXT,
        EGL_TRUE,
        EGL_CONTEXT_OPENGL_RESET_NOTIFICATION_STRATEGY_EXT,
        EGL_LOSE_CONTEXT_ON_RESET_EXT,
        EGL_CONTEXT_BIND_GENERATES_RESOURCE_CHROMIUM,
        EGL_FALSE,
        EGL_CONTEXT_WEBGL_COMPATIBILITY_ANGLE,
        EGL_TRUE,
        EGL_EXTENSIONS_ENABLED_ANGLE,
        EGL_FALSE,
        EGL_CONTEXT_CLIENT_ARRAYS_ENABLED_ANGLE,
        EGL_FALSE,
        EGL_ROBUST_RESOURCE_INITIALIZATION_ANGLE,
        EGL_TRUE,
        EGL_CONTEXT_OPENGL_BACKWARDS_COMPATIBLE_ANGLE,
        EGL_FALSE,
    ]
}

/// Инициализация командного декодера passthrough (`GLES2DecoderPassthroughImpl::Initialize`):
/// обязательные возможности ANGLE и расширения декодера ([`extensions`]).
fn init_decoder(gl: &Angle, version: Version) -> Result<Util, Error> {
    let info = ContextInfo::new(gl, version == Version::WebGl2)?;
    // FAIL_INIT_IF_NOT(angle_robust_client_memory): readPixels идёт через `*RobustANGLE`.
    if !gl.get_string(GL_EXTENSIONS).split(' ').any(|e| e == "GL_ANGLE_robust_client_memory") {
        return Err(Error::Backend("GL_ANGLE_robust_client_memory is missing".into()));
    }
    Ok(Util::init(gl, info))
}

/// Буфер рисования (как `blink::DrawingBuffer`): FBO, в который страница рисует при
/// `bindFramebuffer(null)`, и при мультисэмпле с явным разрешением — FBO разрешения.
#[derive(Default)]
struct DrawingBuffer {
    fbo: u32,
    color: u32,
    multisample_color: u32,
    depth_stencil: u32,
    resolve_fbo: u32,
    implicit_resolve: bool,
    /// Сэмплов мультисэмпла (0 — без него).
    samples: i32,
    /// Формат цвета выделенного хранилища.
    format: u32,
}

/// `LostContextMode` Blink.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LostMode {
    /// Сбой ANGLE или нехватка памяти (`kRealLostContext`).
    Real,
    /// `WEBGL_lose_context.loseContext()` (`kWebGLLoseContextLostContext`).
    Page,
    /// Вытеснение по пределу живых контекстов, уничтожение документа (`kSyntheticLostContext`).
    Synthetic,
}

/// Контекст WebGL. Не `Send`: контекст EGL текущий в потоке, где создан.
pub struct Context {
    angle: Rc<Angle>,
    ctx: EglPtr,
    version: Version,
    api: ApiConfig,
    /// Профиль карты (ADR 159): пределы расширений WebGL2, которых у профиля SwiftShader не видно ([`state_param`]).
    card: bool,
    unmasked: (String, String),
    requested: ContextAttributes,
    actual: ContextAttributes,
    /// Размер холста, под который выделен буфер рисования (`Host()->Size()` Blink).
    canvas_size: (u32, u32),
    /// Размер буфера рисования (`DrawingBuffer::Size`).
    width: i32,
    height: i32,
    buffer: DrawingBuffer,
    /// Расширения декодера и клиента командного буфера.
    util: Util,
    /// Включённые `getExtension` расширения WebGL (`extension_enabled_` Blink).
    enabled_extensions: Vec<String>,
    lost: bool,
    /// Чем вызвана потеря; имеет смысл только у потерянного.
    lost_mode: LostMode,
    /// `back_draw_buffer_`: `drawBuffersWEBGL` у буфера рисования — `BACK` или `NONE`.
    back_draw_buffer: u32,
    /// `read_buffer_of_default_framebuffer_`: `readBuffer` у буфера рисования — `BACK` или `NONE`.
    default_read_buffer: u32,
    /// Формат `drawingBufferStorage`; `None` — по атрибуту `alpha`.
    storage_format: Option<u32>,
    /// `lost_context_errors_` и `synthetic_errors_` Blink: без повторов, по порядку.
    lost_context_errors: Vec<u32>,
    synthetic_errors: Vec<u32>,
    /// `errors_` декодера passthrough: ошибки ANGLE, снятые `FlushErrors`; отдаются по
    /// возрастанию значения (`std::set`).
    decoder_errors: BTreeSet<u32>,
    /// `DrawingBuffer::buffer_clear_needed_`: буфер показан (композиция) без
    /// `preserveDrawingBuffer` — перед следующим рисованием или чтением его очищают.
    clear_needed: bool,
    /// `DrawingBuffer::contents_changed_`: после последнего показа в буфер рисовали.
    contents_changed: bool,
    /// Показанный кадр, если буфер после показа очищен, а нового рисования в него не было.
    front: Option<Snapshot>,
    /// `depth_enabled_`/`stencil_enabled_` Blink: в GL тест включён, только если у текущего
    /// буфера кадра есть такой буфер (`ApplyDepthAndStencilTest`).
    depth_enabled: bool,
    stencil_enabled: bool,
    /// Состояние распаковки, которое ведёт Blink (`pixelStorei` `UNPACK_*_WEBGL`).
    unpack_flip_y: bool,
    unpack_premultiply_alpha: bool,
    unpack_colorspace_conversion: u32,
    /// Объекты буфера кадра страницы (0 — буфер рисования): `framebuffer_binding_`
    /// (`DRAW_FRAMEBUFFER`) и `read_framebuffer_binding_` (`READ_FRAMEBUFFER`) Blink; у WebGL1
    /// привязка одна — оба поля равны.
    framebuffer: u32,
    read_framebuffer: u32,
    /// Исходники шейдеров по имени GL (`WebGLShader::Source`): ANGLE отдаёт их не дословно.
    shader_sources: HashMap<u32, String>,
    /// Скомпилированное (с числами профиля вместо `gl_Max*`) — только если профиль объявляет меньше
    /// рендерера; живёт и после `deleteShader`, пока имя GL не занято снова ([`shader_limits`]).
    compiled_sources: HashMap<u32, String>,
    /// Журналы программ, не уместившихся в пределы профиля.
    link_logs: HashMap<u32, String>,
    /// Привязки `ARRAY_BUFFER` и массива вершин, атрибуты каждого массива вершин (0 — по умолчанию).
    array_buffer: u32,
    vertex_array: u32,
    attribs: HashMap<u32, Vec<query::Attrib>>,
    /// Атрибуты, чьё текущее значение задано целыми (WebGL2).
    attrib_ints: HashMap<u32, gl2::AttribInt>,
    /// `bound_pixel_pack_buffer_`, `bound_pixel_unpack_buffer_` (WebGL2). После `deleteBuffer` расходятся с GL: буфер,
    /// который держит другой массив вершин, в GL остаётся привязанным.
    pixel_pack_buffer: u32,
    pixel_unpack_buffer: u32,
    /// Есть ли текущая программа (`current_program_`) и спорят ли вложения буфера кадра WebGL1.
    program_in_use: bool,
    depth_stencil_conflict: bool,
    /// Привязанный рендербуфер страницы.
    renderbuffer: u32,
    /// Запрошенные форматы рендербуферов по имени GL (`WebGLRenderbuffer::InternalFormat`).
    renderbuffer_formats: HashMap<u32, u32>,
    /// Объявленное число выборок рендербуфера: рендерер хранит меньше (ADR 159, п. 3) или числа формата снято.
    renderbuffer_samples: HashMap<u32, i64>,
}

/// Снимок буфера рисования (`PaintRenderingResultsToSnapshot` / `GetRGBAUnaccelerated…`):
/// строки сверху вниз (GL хранит снизу вверх), RGBA8 как в буфере — премультиплицированные,
/// если контекст создан с `premultipliedAlpha` (по умолчанию), иначе нет.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub premultiplied: bool,
}

/// Кто вызывает `ClearIfComposited` (Blink `ClearCaller`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum ClearCaller {
    DrawOrClear,
    Other,
    /// Хранилище буфера новое: показанного кадра в нём нет, сохранять нечего.
    Reallocated,
}

/// Исход `ClearIfComposited` (Blink `HowToClear`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum HowToClear {
    Skipped,
    JustClear,
    CombinedClear,
}

/// Имена объектов WebGL (каркас: имена ANGLE без обёрток `WebGLObject`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shader(u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Program(u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Buffer(u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Texture(u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Framebuffer(u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Renderbuffer(u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VertexArray(u32);

impl Context {
    fn make_current(&self) -> Result<(), Error> {
        self.angle.make_current(self.ctx).map_err(Error::Backend)
    }

    /// ANGLE с этим контекстом текущим (несколько контекстов в одном потоке); `None` — контекст
    /// потерян. Не удалось сделать текущим — потеря контекста, как у Chrome при сбое декодера.
    fn gl(&mut self) -> Option<Rc<Angle>> {
        if self.lost {
            return None;
        }
        if self.make_current().is_err() {
            self.lose();
            return None;
        }
        Some(Rc::clone(&self.angle))
    }

    /// Вызов GL; у потерянного контекста — ничего не делает и возвращает значение по умолчанию.
    fn with<R: Default>(&mut self, f: impl FnOnce(&Angle) -> R) -> R {
        self.gl().map(|gl| f(&gl)).unwrap_or_default()
    }

    /// `WebGLRenderingContextBase::LoseContextImpl` при настоящей потере.
    fn lose(&mut self) {
        if self.lost {
            return;
        }
        self.lost = true;
        // `DestroyContext`: контекст GPU и буфер рисования освобождаются сразу.
        self.angle.destroy_context(self.ctx);
        self.enabled_extensions.retain(|e| e == "WEBGL_lose_context");
        if !self.lost_context_errors.contains(&CONTEXT_LOST_WEBGL) {
            self.lost_context_errors.push(CONTEXT_LOST_WEBGL);
        }
    }

    /// `isContextLost()`.
    pub fn is_context_lost(&self) -> bool {
        self.lost
    }

    /// Буфер рисования нового контекста (`webgl_rendering_context_base.cc` `CreateDrawingBuffer`,
    /// `ClampedCanvasSize`; `drawing_buffer.cc` `DrawingBuffer::Initialize`): размер холста —
    /// в пределах 1..`MAX_VIEWPORT_DIMS`, дальше — [`Context::resize_framebuffer`]. Предела площади
    /// здесь у Blink нет, он только в `Reshape` ([`Context::resize`]). Мультисэмпл —
    /// `min(4, MAX_SAMPLES)`, пределы — объявленные; неявное разрешение, если ANGLE даёт
    /// `GL_EXT_multisampled_render_to_texture` (декодер запросил его при создании), иначе явное.
    fn init_drawing_buffer(&mut self) -> Result<(), Error> {
        self.make_current()?;
        let gl = Rc::clone(&self.angle);
        let implicit = self.util.angle_has("GL_EXT_multisampled_render_to_texture");
        let max_samples = if self.requested.antialias { gl.get(Get::Int(GL_MAX_SAMPLES_ANGLE))[0] as i32 } else { 0 };
        // `MAX_SAMPLES` есть только у WebGL2.
        let declared = if self.version == Version::WebGl2 { self.limit(c::MAX_SAMPLES).0 } else { 4 };
        let samples = i64::from(max_samples).min(declared).clamp(0, 4) as i32;
        self.actual.antialias = samples > 0;
        let mut b = DrawingBuffer { implicit_resolve: implicit && samples > 0, samples, ..Default::default() };
        b.fbo = gl.gen_framebuffer();
        b.color = gl.color_texture();
        if samples > 0 && !b.implicit_resolve {
            b.resolve_fbo = gl.gen_framebuffer();
            b.multisample_color = gl.gen_renderbuffer();
        }
        if self.requested.depth || self.requested.stencil {
            b.depth_stencil = gl.gen_renderbuffer();
        }
        self.buffer = b;
        let dims = self.viewport_dims();
        let (w, h) = self.canvas_size;
        if !self.resize_framebuffer(&gl, clamp_dimension(w, dims[0]), clamp_dimension(h, dims[1])) {
            return Err(Error::Backend(format!("drawing buffer {w}x{h} is not allocated, samples {samples}, implicit {}", self.buffer.implicit_resolve)));
        }
        gl.viewport(0, 0, self.width, self.height);
        gl.scissor(0, 0, self.width, self.height);
        while gl.get_error() != c::NO_ERROR {}
        Ok(())
    }

    /// Размер буфера рисования — общий для создания и `Reshape` (`drawing_buffer.cc`
    /// `DrawingBuffer::ResizeFramebufferInternal`): каждая сторона не больше `MAX_TEXTURE_SIZE`
    /// (`AdjustSize`, предел объявленный: сверх настоящего выделение не удастся), при неудаче выделения — [`allocate_adjusted`], новый буфер очищен
    /// (`ClearNewlyAllocatedFramebuffers`) и при прежнем размере; привязки страницы возвращаются.
    /// `false` — буфер не выделен (размер 0×0).
    fn resize_framebuffer(&mut self, gl: &Angle, w: i32, h: i32) -> bool {
        let max = clamp_limit(self.limit(c::MAX_TEXTURE_SIZE).0);
        let mut size = Some((w.min(max), h.min(max)));
        if size != Some((self.width, self.height)) || self.buffer.format != self.color_format() {
            let tex = gl.get(Get::Int(GL_TEXTURE_BINDING_2D))[0] as u32;
            let rb = gl.get(Get::Int(GL_RENDERBUFFER_BINDING))[0] as u32;
            let es3 = self.version == Version::WebGl2;
            size = methods::without_unpack_buffer(gl, es3, || allocate_adjusted((w.min(max), h.min(max)), |w, h| self.reallocate_framebuffer(gl, w, h)));
            self.buffer.format = self.color_format();
            gl.bind_texture(GL_TEXTURE_2D, tex);
            gl.bind_renderbuffer(rb);
            self.restore_framebuffer(gl);
            while gl.get_error() != c::NO_ERROR {}
        }
        (self.width, self.height) = size.unwrap_or_default();
        self.clear_needed = size.is_some();
        self.clear_if_composited(ClearCaller::Reallocated, 0);
        self.front = None;
        size.is_some()
    }

    /// `DrawingBuffer::ReallocateDefaultFramebuffer`: хранилища `w × h` — цвет RGBA8/RGB8,
    /// мультисэмпл явного разрешения, глубина+трафарет `DEPTH24_STENCIL8` — и их вложения; `false` —
    /// нет памяти или буфер кадра неполон. Привязки возвращает вызывающий.
    fn reallocate_framebuffer(&self, gl: &Angle, w: i32, h: i32) -> bool {
        #[cfg(feature = "testing")]
        if FAIL_ALLOCATION.get() {
            return false;
        }
        let es3 = self.version == Version::WebGl2;
        let b = &self.buffer;
        // Хранилище глубины или явного мультисэмпла за объявленным пределом у Chrome — ошибка и неполный буфер кадра.
        if (b.depth_stencil != 0 || b.resolve_fbo != 0) && i64::from(w.max(h)) > self.limit(c::MAX_RENDERBUFFER_SIZE).0 {
            return false;
        }
        let (internal, format, ty) = self.color_texture_format();
        while gl.get_error() != c::NO_ERROR {}
        gl.bind_texture(GL_TEXTURE_2D, b.color);
        gl.tex_image_2d(GL_TEXTURE_2D, 0, internal as i32, w, h, 0, format, ty, None);
        gl.bind_framebuffer(GL_FRAMEBUFFER, if b.resolve_fbo != 0 { b.resolve_fbo } else { b.fbo });
        gl.framebuffer_texture(GL_COLOR_ATTACHMENT0, b.color, if b.implicit_resolve { b.samples } else { 0 });
        if b.resolve_fbo != 0 {
            if gl.check_framebuffer_status(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE {
                return false;
            }
            gl.bind_framebuffer(GL_FRAMEBUFFER, b.fbo);
            gl.bind_renderbuffer(b.multisample_color);
            gl.renderbuffer_storage(b.samples, false, es3, self.color_format(), w, h);
            gl.framebuffer_renderbuffer(GL_COLOR_ATTACHMENT0, b.multisample_color);
        }
        if b.depth_stencil != 0 {
            gl.bind_renderbuffer(b.depth_stencil);
            gl.renderbuffer_storage(b.samples, b.implicit_resolve, es3, GL_DEPTH24_STENCIL8, w, h);
            gl.framebuffer_renderbuffer(GL_DEPTH_STENCIL_ATTACHMENT, b.depth_stencil);
        }
        gl.get_error() == c::NO_ERROR && gl.check_framebuffer_status(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE
    }

    pub fn version(&self) -> Version {
        self.version
    }

    /// Формат цвета буфера рисования (Blink `requested_format_`): `GL_RGBA8`, при `alpha: false` —
    /// `GL_RGB8` (`kRGBX_8888` без обходов драйвера — альфа не хранится, чтение даёт 1), после
    /// `drawingBufferStorage` — заданный ей.
    fn color_format(&self) -> u32 {
        self.storage_format.unwrap_or(if self.requested.alpha { GL_RGBA8 } else { GL_RGB8 })
    }

    /// Смена размера холста (`webgl_rendering_context_base.cc` `Reshape`): стороны ограничены
    /// объявленными `min(MAX_TEXTURE_SIZE, MAX_RENDERBUFFER_SIZE)` и `MAX_VIEWPORT_DIMS`, площадь — 5760² с
    /// сохранением пропорций; ожидающие ошибки GL переходят в порождённые; буфер рисования
    /// выделяется и очищается ([`Context::resize_framebuffer`]) и считается изменённым, состояние
    /// страницы (привязки, `viewport`, значения очистки) не меняется. Размер холста прежний —
    /// ничего (`html_canvas_element.cc` `HTMLCanvasElement::Reset`: `old_size != Size()`).
    pub fn resize(&mut self, width: u32, height: u32) {
        if (width, height) == self.canvas_size {
            return;
        }
        let Some(gl) = self.gl() else { return };
        self.canvas_size = (width, height);
        let max_size = clamp_limit(self.limit(c::MAX_TEXTURE_SIZE).0.min(self.limit(c::MAX_RENDERBUFFER_SIZE).0));
        let dims = self.viewport_dims();
        let mut w = clamp_dimension(width, max_size.min(dims[0]));
        let mut h = clamp_dimension(height, max_size.min(dims[1]));
        const MAX_AREA: i64 = 5760 * 5760;
        let area = i64::from(w) * i64::from(h);
        if area > MAX_AREA {
            let scale = (MAX_AREA as f32 / area as f32).sqrt();
            w = ((w as f32 * scale) as i32).max(1);
            h = ((h as f32 * scale) as i32).max(1);
        }
        loop {
            let err = gl.get_error();
            if err == c::NO_ERROR {
                break;
            }
            self.synthesize(err);
        }
        if !self.resize_framebuffer(&gl, w, h) {
            // Не выделяется и 1×1: ANGLE теряет контекст при нехватке памяти (`GL_OUT_OF_MEMORY`).
            self.lose();
            return;
        }
        self.contents_changed = true;
        self.front = None;
    }

    /// `drawingBufferWidth`/`drawingBufferHeight`.
    pub fn drawing_buffer_size(&self) -> (u32, u32) {
        (self.width as u32, self.height as u32)
    }

    /// `getContextAttributes()`: фактические атрибуты (`antialias` — был ли мультисэмпл).
    pub fn context_attributes(&self) -> ContextAttributes {
        self.actual
    }

    /// Расширения, которые Blink отдал бы на этом рендерере (`ExtensionSupportedAndAllowed`), в порядке
    /// регистрации. Черновые — только с `--enable-webgl-draft-extensions`, которого у Chrome по
    /// умолчанию нет; запросы времени (`EXT_disjoint_timer_query*`) — только при обходе драйвера
    /// `ENABLE_WEBGL_TIMER_QUERY_EXTENSIONS`, которого у SwiftShader нет.
    fn available(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.extension_table().iter().filter_map(|(name, _)| self.available_name(name))
    }

    fn extension_table(&self) -> &'static [(&'static str, Kind)] {
        if self.version == Version::WebGl2 { extensions::WEBGL2 } else { extensions::WEBGL1 }
    }

    fn available_name(&self, name: &str) -> Option<&'static str> {
        let (name, _) = self.extension_table().iter().find(|(n, kind)| *n == name && *kind == Kind::Approved)?;
        self.util.supported(name).then_some(*name)
    }

    /// Расширения страницы: объявленные профилем, в его порядке и без повторов, из доступных на рендерере.
    /// Имя обещает методы, поэтому неподдержанное не объявляется (ADR 159).
    fn registered(&self) -> impl Iterator<Item = &'static str> + '_ {
        let declared = &self.api.extensions;
        let first = declared.iter().enumerate().filter(|(i, e)| !declared[..*i].contains(e));
        first.filter_map(|(_, e)| self.available_name(e))
    }

    /// `getSupportedExtensions()`; `None` (`null`) у потерянного контекста.
    pub fn supported_extensions(&self) -> Option<Vec<String>> {
        (!self.lost).then(|| self.registered().map(String::from).collect())
    }

    /// `getExtension(name)`: `Ok(true)` — расширение есть и включено (регистр имени не важен);
    /// `Ok(false)` — `null`. Включение — как конструктор расширения Blink: запрос нужных
    /// расширений ANGLE и включение зависимых расширений WebGL. Ошибка — ANGLE отказалась
    /// включить расширение, которое сама предложила.
    pub fn get_extension(&mut self, name: &str) -> Result<bool, Error> {
        if self.lost {
            return Ok(false);
        }
        let Some(found) = self.registered().find(|e| e.eq_ignore_ascii_case(name)) else {
            return Ok(false);
        };
        self.enable(found)?;
        Ok(!self.lost)
    }

    fn enable(&mut self, ext: &'static str) -> Result<(), Error> {
        if self.extension_enabled(ext) {
            return Ok(());
        }
        let Some(gl) = self.gl() else { return Ok(()) };
        self.enabled_extensions.push(ext.to_string());
        let ctor = extensions::ctor(ext, self.version == Version::WebGl2);
        let mut first = None;
        for name in &ctor.ensure {
            // DoRequestExtensionCHROMIUM: ошибки ANGLE снимаются до перестройки FeatureInfo.
            self.flush_errors(&gl);
            let enabled = self.util.ensure(&gl, name)?;
            first.get_or_insert(enabled);
        }
        if !ctor.implies_if_first || first == Some(true) {
            for implied in ctor.implies {
                if self.registered().any(|e| e == *implied) {
                    self.enable(implied)?;
                }
            }
        }
        Ok(())
    }

    fn extension_enabled(&self, name: &str) -> bool {
        self.enabled_extensions.iter().any(|e| e == name)
    }

    /// `SynthesizeGLError`: одна ошибка каждого вида до `getError`.
    fn synthesize(&mut self, err: u32) {
        let errors = if self.lost { &mut self.lost_context_errors } else { &mut self.synthetic_errors };
        if !errors.contains(&err) {
            errors.push(err);
        }
    }

    /// `FlushErrors` декодера passthrough.
    fn flush_errors(&mut self, gl: &Angle) {
        loop {
            let err = gl.get_error();
            if err == c::NO_ERROR {
                break;
            }
            self.decoder_errors.insert(err);
        }
    }

    /// `getError()` как `WebGLRenderingContextBase::getError`: ошибки потери контекста, у
    /// потерянного — `NO_ERROR`, затем порождённые самим WebGL, затем декодер (`DoGetError`).
    pub fn get_error(&mut self) -> u32 {
        if !self.lost_context_errors.is_empty() {
            return self.lost_context_errors.remove(0);
        }
        if self.lost {
            return c::NO_ERROR;
        }
        if !self.synthetic_errors.is_empty() {
            return self.synthetic_errors.remove(0);
        }
        let Some(gl) = self.gl() else { return self.get_error() };
        self.flush_errors(&gl);
        self.decoder_errors.pop_first().unwrap_or(c::NO_ERROR)
    }

    /// `getParameter(pname)`. Описание устройства — из профиля; состояние — у ANGLE.
    /// Неизвестное перечисление — `INVALID_ENUM` и `null`, как в Blink; у потерянного контекста
    /// — `null`.
    pub fn get_parameter(&mut self, pname: u32) -> Value {
        if self.lost {
            return Value::Null;
        }
        match pname {
            c::VENDOR => return Value::Str(self.api.vendor.clone()),
            c::RENDERER => return Value::Str(self.api.renderer.clone()),
            c::VERSION => return Value::Str(self.api.version.clone()),
            c::SHADING_LANGUAGE_VERSION => return Value::Str(self.api.shading_language_version.clone()),
            c::UNMASKED_VENDOR_WEBGL if self.extension_enabled("WEBGL_debug_renderer_info") => {
                return Value::Str(self.unmasked.0.clone());
            }
            c::UNMASKED_RENDERER_WEBGL if self.extension_enabled("WEBGL_debug_renderer_info") => {
                return Value::Str(self.unmasked.1.clone());
            }
            c::MAX_TEXTURE_MAX_ANISOTROPY_EXT if !self.extension_enabled("EXT_texture_filter_anisotropic") => {
                self.synthesize(c::INVALID_ENUM);
                return Value::Null;
            }
            _ => {}
        }
        let es3 = self.version == Version::WebGl2;
        // `DRAW_BUFFERi` за `MAX_DRAW_BUFFERS`: выше объявленного перечисления нет, выше настоящего там `NONE`.
        let draw_buffer = i64::from(pname) - i64::from(GL_DRAW_BUFFER0);
        let over = if (0..16).contains(&draw_buffer) { self.over(GL_MAX_DRAW_BUFFERS, draw_buffer + 1) } else { None };
        let allowed = state_param(pname, es3, self.card).filter(|(_, ext)| match ext {
            _ if over == Some(c::INVALID_VALUE) => false,
            Gate::None => true,
            Gate::Ext(e) => self.extension_enabled(e),
            Gate::ExtOr2(e) => es3 || self.extension_enabled(e),
        });
        // Предел расширения (`MAX_DRAW_BUFFERS_WEBGL`) до `getExtension` не виден; анизотропия — выше.
        if (allowed.is_some() || pname == c::MAX_TEXTURE_MAX_ANISOTROPY_EXT)
            && let Some((_, v)) = self.api.params.iter().find(|(p, _)| *p == pname)
        {
            return v.clone();
        }
        let default_fb = self.framebuffer == 0;
        // Значения, которые Blink отдаёт сам, не спрашивая GL.
        match pname {
            GL_DEPTH_BITS if default_fb && !self.requested.depth => return Value::Int(0),
            GL_STENCIL_BITS if default_fb && !self.requested.stencil => return Value::Int(0),
            GL_DEPTH_TEST => return Value::Bool(self.depth_enabled),
            GL_STENCIL_TEST => return Value::Bool(self.stencil_enabled),
            GL_UNPACK_FLIP_Y_WEBGL => return Value::Bool(self.unpack_flip_y),
            GL_UNPACK_PREMULTIPLY_ALPHA_WEBGL => return Value::Bool(self.unpack_premultiply_alpha),
            GL_UNPACK_COLORSPACE_CONVERSION_WEBGL => return Value::Int(i64::from(self.unpack_colorspace_conversion)),
            GL_COMPRESSED_TEXTURE_FORMATS => return Value::Uints(self.compressed_texture_formats()),
            // `kMaxClientWaitTimeout` WebGL2.
            GL_MAX_CLIENT_WAIT_TIMEOUT_WEBGL if es3 => return Value::Int(0),
            GL_READ_BUFFER if es3 && self.read_framebuffer == 0 => return Value::Int(i64::from(self.default_read_buffer)),
            p if (es3 || self.extension_enabled("WEBGL_draw_buffers"))
                && default_fb
                && (GL_DRAW_BUFFER0..GL_DRAW_BUFFER0 + 16).contains(&p)
                && i64::from(p - GL_DRAW_BUFFER0) < self.limit(GL_MAX_DRAW_BUFFERS).0 =>
            {
                return Value::Int(i64::from(self.back_draw_buffer));
            }
            _ => {}
        }
        if pname == c::SAMPLES
            && let Some((n, _)) = self.declared_samples(GL_DRAW_FRAMEBUFFER)
        {
            let complete = self.with(|gl| gl.check_framebuffer_status(GL_DRAW_FRAMEBUFFER)) == GL_FRAMEBUFFER_COMPLETE;
            return Value::Int(if complete { n } else { 0 });
        }
        let Some(kind) = allowed else {
            self.synthesize(c::INVALID_ENUM);
            return Value::Null;
        };
        if over.is_some() {
            return Value::Int(0);
        }
        let Some(gl) = self.gl() else { return Value::Null };
        let v = match kind.0 {
            P::Bool => Value::Bool(gl.booleans::<1>(pname)[0]),
            P::Bools4 => Value::Bools(gl.booleans::<4>(pname).to_vec()),
            P::Int => {
                let v = gl.get(Get::Int(pname))[0] as i64;
                // GetIntParameter: 0 у формата/типа чтения — буфер кадра неполон (ошибка уже есть).
                if v == 0 && matches!(pname, GL_IMPLEMENTATION_COLOR_READ_FORMAT | GL_IMPLEMENTATION_COLOR_READ_TYPE) {
                    Value::Null
                } else {
                    Value::Int(v)
                }
            }
            P::Uint => Value::Int(i64::from(gl.get(Get::Int(pname))[0] as i32 as u32)),
            P::Int64 => Value::Int(gl.int64(pname)),
            P::Float => Value::Float(gl.get(Get::Float(pname))[0]),
            P::Floats(2) => value_of(Get::Float2(pname), gl.get(Get::Float2(pname))),
            P::Floats(_) => value_of(Get::Float4(pname), gl.get(Get::Float4(pname))),
            P::Ints(2) => value_of(Get::Int2(pname), gl.get(Get::Int2(pname))),
            P::Ints(_) => value_of(Get::Int4(pname), gl.get(Get::Int4(pname))),
        };
        self.flush_errors(&gl);
        v
    }

    /// Расширение WebGL включено `getExtension` (`ExtensionEnabled` Blink).
    pub fn is_extension_enabled(&self, name: &str) -> bool {
        self.extension_enabled(name)
    }

    /// `getShaderPrecisionFormat` — из профиля; неверные аргументы — `INVALID_ENUM` и `None`;
    /// у потерянного контекста — `None`.
    pub fn shader_precision_format(&mut self, shader_type: u32, precision_type: u32) -> Option<Precision> {
        if self.lost {
            return None;
        }
        let s = match shader_type {
            c::VERTEX_SHADER => 0,
            c::FRAGMENT_SHADER => 1,
            _ => {
                self.synthesize(c::INVALID_ENUM);
                return None;
            }
        };
        let Some(p) = PRECISIONS.iter().position(|&x| x == precision_type) else {
            self.synthesize(c::INVALID_ENUM);
            return None;
        };
        Some(self.api.precisions[s][p])
    }

    // ---------- подмножество GL каркаса (треугольник); у потерянного контекста — ничего ----------

    pub fn create_shader(&mut self, kind: u32) -> Option<Shader> {
        let id = self.with(|gl| gl.create_shader(kind));
        self.compiled_sources.remove(&id);
        (id != 0).then_some(Shader(id))
    }

    pub fn shader_source(&mut self, shader: Shader, src: &str) {
        self.shader_sources.insert(shader.0, src.to_string());
        self.with(|gl| gl.shader_source(shader.0, src));
    }

    /// `getShaderParameter(shader, COMPILE_STATUS)`.
    pub fn shader_compiled(&mut self, shader: Shader) -> bool {
        self.with(|gl| gl.shader_param(shader.0, c::COMPILE_STATUS) != 0)
    }

    pub fn shader_info_log(&mut self, shader: Shader) -> String {
        self.with(|gl| gl.shader_info_log(shader.0))
    }

    pub fn create_program(&mut self) -> Option<Program> {
        let id = self.with(|gl| gl.create_program());
        self.link_logs.remove(&id);
        (id != 0).then_some(Program(id))
    }

    pub fn attach_shader(&mut self, program: Program, shader: Shader) {
        self.with(|gl| gl.attach_shader(program.0, shader.0));
    }

    pub fn bind_attrib_location(&mut self, program: Program, index: u32, name: &str) {
        if self.attrib_over(index) {
            return;
        }
        self.with(|gl| gl.bind_attrib_location(program.0, index, name));
    }

    /// `getProgramParameter(program, LINK_STATUS)`.
    pub fn program_linked(&mut self, program: Program) -> bool {
        self.with(|gl| gl.program_param(program.0, c::LINK_STATUS) != 0)
    }

    pub fn use_program(&mut self, program: Option<Program>) {
        self.program_in_use = program.is_some();
        self.with(|gl| gl.use_program(program.map_or(0, |p| p.0)));
    }

    pub fn create_buffer(&mut self) -> Option<Buffer> {
        let id = self.with(|gl| gl.gen_buffer());
        (id != 0).then_some(Buffer(id))
    }

    pub fn bind_buffer(&mut self, target: u32, buffer: Option<Buffer>) {
        let name = buffer.map_or(0, |b| b.0);
        match target {
            c::ARRAY_BUFFER => self.array_buffer = name,
            GL_PIXEL_PACK_BUFFER => self.pixel_pack_buffer = name,
            GL_PIXEL_UNPACK_BUFFER => self.pixel_unpack_buffer = name,
            _ => {}
        }
        self.with(|gl| gl.bind_buffer(target, name));
    }

    pub fn buffer_data(&mut self, target: u32, data: &[u8], usage: u32) {
        self.with(|gl| gl.buffer_data(target, data, usage));
    }

    pub fn viewport(&mut self, x: i32, y: i32, w: i32, h: i32) {
        if self.lost {
            return;
        }
        if w < 0 || h < 0 {
            self.synthesize(c::INVALID_VALUE);
            return;
        }
        // Размер сверх объявленного GL молча обрезает; между настоящим и объявленным — нехватка памяти.
        let [max_w, max_h] = self.viewport_dims();
        let (w, h) = (w.min(max_w), h.min(max_h));
        let real = self.limit(c::MAX_VIEWPORT_DIMS).1;
        if i64::from(w.max(h)) > real && i64::from(max_w.max(max_h)) > real {
            self.decoder_error(c::OUT_OF_MEMORY);
            return;
        }
        self.with(|gl| gl.viewport(x, y, w, h));
    }

    /// Объявленный `MAX_VIEWPORT_DIMS`.
    fn viewport_dims(&self) -> [i32; 2] {
        match self.api.params.iter().find(|(p, _)| *p == c::MAX_VIEWPORT_DIMS) {
            Some((_, Value::Ints(v))) => [v[0].max(1), v[1].max(1)],
            _ => [clamp_limit(self.limit(c::MAX_VIEWPORT_DIMS).1); 2],
        }
    }

    pub fn clear_color(&mut self, r: f32, g: f32, b: f32, a: f32) {
        self.with(|gl| gl.clear_color(r, g, b, a));
    }

    /// `clear(mask)` как Blink: неверная маска — `INVALID_VALUE`; очистка после показа
    /// совмещается с запрошенной, если можно (`ClearIfComposited`); при неявном трафарете
    /// очистка глубины чистит и его.
    pub fn clear(&mut self, mask: u32) {
        if self.lost {
            return;
        }
        if mask & !(c::COLOR_BUFFER_BIT | c::DEPTH_BUFFER_BIT | c::STENCIL_BUFFER_BIT) != 0 {
            self.synthesize(c::INVALID_VALUE);
            return;
        }
        if self.attachments_refused() {
            return;
        }
        if self.clear_if_composited(ClearCaller::DrawOrClear, mask) != HowToClear::CombinedClear {
            let mut mask = mask;
            if self.has_implicit_stencil() && mask & c::DEPTH_BUFFER_BIT != 0 {
                mask |= c::STENCIL_BUFFER_BIT;
            }
            self.with(|gl| gl.clear(mask));
        }
        self.mark_contents_changed();
    }

    pub fn draw_arrays(&mut self, mode: u32, first: i32, count: i32) {
        if self.lost || self.draw_refused() {
            return;
        }
        self.before_draw();
        self.with(|gl| gl.draw_arrays(mode, first, count));
    }

    /// `OnBeforeDrawCall`: очистка после показа и отметка изменения.
    fn before_draw(&mut self) {
        self.clear_if_composited(ClearCaller::DrawOrClear, 0);
        self.mark_contents_changed();
    }

    /// `MarkContextChanged` для буфера рисования (`DrawingBuffer::MarkContentsChanged`).
    fn mark_contents_changed(&mut self) {
        // С объектом буфера кадра страницы буфер рисования не меняется.
        if !self.lost && self.framebuffer == 0 {
            self.contents_changed = true;
            self.front = None;
        }
    }

    /// Неявный трафарет (`DrawingBuffer::has_implicit_stencil_buffer_`): трафарет не просили, а
    /// глубина выделена упакованной `DEPTH24_STENCIL8`.
    fn has_implicit_stencil(&self) -> bool {
        self.buffer.depth_stencil != 0 && !self.requested.stencil
    }

    /// `ClearIfComposited`: буфер показан без `preserveDrawingBuffer` — очистить его в нули
    /// (глубина 1, трафарет 0) с маской записи цвета `true`, затем вернуть состояние страницы.
    /// `mask` — очистка, которую просит страница: её можно совместить (`CombinedClear`), если нет
    /// ножниц.
    fn clear_if_composited(&mut self, caller: ClearCaller, mask: u32) -> HowToClear {
        if self.lost || !self.clear_needed || (mask != 0 && self.framebuffer != 0) {
            return HowToClear::Skipped;
        }
        let Some(gl) = self.gl() else { return HowToClear::Skipped };
        // Blink: при `RASTERIZER_DISCARD` (WebGL2) рисование и `clear` буфер не трогают.
        let discard = self.version == Version::WebGl2 && gl.is_enabled(GL_RASTERIZER_DISCARD);
        if caller == ClearCaller::DrawOrClear && discard {
            return HowToClear::Skipped;
        }
        // Нового рисования в буфер за этой очисткой нет: на странице остаётся показанный кадр (у Chrome
        // он в отдельном буфере у композитора).
        if caller != ClearCaller::Reallocated && (caller == ClearCaller::Other || self.framebuffer != 0) {
            self.front = self.read_back();
        }
        let scissor = gl.is_enabled(GL_SCISSOR_TEST);
        let color_mask: [bool; 4] = gl.booleans(GL_COLOR_WRITEMASK);
        let depth_mask = gl.booleans::<1>(GL_DEPTH_WRITEMASK)[0];
        let stencil_mask = gl.get(Get::Int(GL_STENCIL_WRITEMASK))[0] as i64 as u32;
        let cc = gl.get(Get::Float4(c::COLOR_CLEAR_VALUE));
        let clear_color = [cc[0] as f32, cc[1] as f32, cc[2] as f32, cc[3] as f32];
        let clear_depth = gl.get(Get::Float(GL_DEPTH_CLEAR_VALUE))[0] as f32;
        let clear_stencil = gl.get(Get::Int(GL_STENCIL_CLEAR_VALUE))[0] as i32;
        let combined = mask != 0 && !scissor && self.back_draw_buffer == GL_BACK;
        gl.set_enabled(GL_SCISSOR_TEST, false);
        if combined && mask & c::COLOR_BUFFER_BIT != 0 {
            let m = |i: usize| if color_mask[i] { clear_color[i] } else { 0.0 };
            gl.clear_color(m(0), m(1), m(2), m(3));
        } else {
            gl.clear_color(0.0, 0.0, 0.0, 0.0);
        }
        let mut clear_mask = c::COLOR_BUFFER_BIT;
        let has_buffer = self.buffer.depth_stencil != 0;
        if self.requested.depth && has_buffer {
            if !combined || !depth_mask || mask & c::DEPTH_BUFFER_BIT == 0 {
                gl.clear_depth(1.0);
            }
            clear_mask |= c::DEPTH_BUFFER_BIT;
            gl.depth_mask(true);
        }
        if (self.requested.stencil && has_buffer) || self.has_implicit_stencil() {
            if combined && mask & c::STENCIL_BUFFER_BIT != 0 {
                gl.clear_stencil((clear_stencil as u32 & stencil_mask) as i32);
            } else {
                gl.clear_stencil(0);
            }
            clear_mask |= c::STENCIL_BUFFER_BIT;
            gl.stencil_mask_separate(GL_FRONT, u32::MAX);
        }
        gl.color_mask([true, true, true, true]);
        // DrawingBuffer::ClearFramebuffers(kClearAllFBOs): цвет буфера разрешения, затем `clear_mask`
        // буфера рисования.
        // `ScopedDisableRasterizerDiscard`.
        if discard {
            gl.set_enabled(GL_RASTERIZER_DISCARD, false);
        }
        if self.buffer.resolve_fbo != 0 {
            gl.bind_framebuffer(GL_FRAMEBUFFER, self.buffer.resolve_fbo);
            gl.clear(c::COLOR_BUFFER_BIT);
        }
        gl.bind_framebuffer(GL_FRAMEBUFFER, self.buffer.fbo);
        self.clear_back_buffer(&gl, clear_mask);
        if discard {
            gl.set_enabled(GL_RASTERIZER_DISCARD, true);
        }
        self.restore_framebuffer(&gl);
        // DrawingBufferClientRestoreScissorTest / …MaskAndClearValues.
        gl.set_enabled(GL_SCISSOR_TEST, scissor);
        gl.color_mask(color_mask);
        gl.depth_mask(depth_mask);
        gl.stencil_mask_separate(GL_FRONT, stencil_mask);
        gl.clear_color(clear_color[0], clear_color[1], clear_color[2], clear_color[3]);
        gl.clear_depth(clear_depth);
        gl.clear_stencil(clear_stencil);
        self.clear_needed = false;
        if combined { HowToClear::CombinedClear } else { HowToClear::JustClear }
    }

    /// Имя GL привязки страницы: без своего объекта — буфер рисования.
    fn framebuffer_name(&self, object: u32) -> u32 {
        if object != 0 { object } else { self.buffer.fbo }
    }

    /// Привязки буферов кадра страницы после внутренней операции (`RestoreCurrentFramebuffer`):
    /// WebGL1 — `FRAMEBUFFER` (`webgl_rendering_context_base.cc`), WebGL2 — отдельно
    /// `DRAW_FRAMEBUFFER` и `READ_FRAMEBUFFER` (`webgl2_rendering_context_base.cc`).
    fn restore_framebuffer(&self, gl: &Angle) {
        if self.version == Version::WebGl2 {
            gl.bind_framebuffer(GL_DRAW_FRAMEBUFFER, self.framebuffer_name(self.framebuffer));
            gl.bind_framebuffer(GL_READ_FRAMEBUFFER, self.framebuffer_name(self.read_framebuffer));
        } else {
            gl.bind_framebuffer(GL_FRAMEBUFFER, self.framebuffer_name(self.framebuffer));
        }
    }

    /// `GetFramebufferBinding(target)`: объект страницы, привязанный к `target` (0 — нет).
    fn framebuffer_binding(&self, target: u32) -> u32 {
        if target == GL_READ_FRAMEBUFFER { self.read_framebuffer } else { self.framebuffer }
    }

    /// Буфер показан (композиция кадра, Blink `PrepareTransferableResource` →
    /// `SetBufferClearNeeded(true)`): `true`, если после прошлого показа в него рисовали; без
    /// `preserveDrawingBuffer` следующее рисование или чтение начнётся с очистки.
    pub fn present(&mut self) -> bool {
        if self.lost || !self.contents_changed {
            return false;
        }
        self.contents_changed = false;
        if !self.actual.preserve_drawing_buffer {
            self.clear_needed = true;
        }
        true
    }

    /// В буфер рисовали после последнего показа ([`Context::present`]).
    pub fn contents_changed(&self) -> bool {
        !self.lost && self.contents_changed
    }

    /// Снимок буфера рисования для `toDataURL`/`toBlob`/`drawImage`
    /// (`PaintRenderingResultsToSnapshot`): сначала `ClearIfComposited`, разрешение мультисэмпла,
    /// чтение всего буфера, строки — сверху вниз. Размер — буфера рисования, а не холста, без
    /// масштабирования (`GetSharedImageResourceProvider`). `None` — контекст потерян
    /// (Blink: прозрачная картинка размера холста).
    pub fn snapshot(&mut self) -> Option<Snapshot> {
        if self.lost {
            return None;
        }
        self.clear_if_composited(ClearCaller::Other, 0);
        self.read_back()
    }

    /// Картинка холста на странице (съёмка кадра): нарисованное после последнего показа, иначе —
    /// показанный кадр. Буфер, состояние и ошибки страницы не меняются, показом это не считается.
    /// `None` — контекст потерян.
    pub fn displayed(&mut self) -> Option<Snapshot> {
        if self.lost {
            return None;
        }
        match &self.front {
            Some(front) => Some(front.clone()),
            None => self.read_back(),
        }
    }

    /// Весь буфер рисования как есть, строки — сверху вниз.
    fn read_back(&mut self) -> Option<Snapshot> {
        #[cfg(test)]
        READ_BACKS.set(READ_BACKS.get() + 1);
        let (w, h) = (self.width, self.height);
        let mut px = vec![0u8; w as usize * h as usize * 4];
        let es3 = self.version == Version::WebGl2;
        let gl = self.gl()?;
        // Ошибки страницы — в очередь декодера до служебного чтения; его ошибки странице не видны.
        self.flush_errors(&gl);
        let b = &self.buffer;
        if b.resolve_fbo != 0 {
            resolve(&gl, b, es3, w, h);
        } else {
            gl.bind_framebuffer(GL_FRAMEBUFFER, b.fbo);
        }
        // Буфер упаковки страницы (WebGL2) перенаправил бы чтение в себя; параметры упаковки
        // страницы — к умолчаниям на время чтения (`DrawingBuffer::ReadBackFramebuffer`).
        let pack = if es3 { gl.get(Get::Int(GL_PIXEL_PACK_BUFFER_BINDING))[0] as u32 } else { 0 };
        if pack != 0 {
            gl.bind_buffer(GL_PIXEL_PACK_BUFFER, 0);
        }
        let store: Vec<(u32, i32)> = PACK_PARAMS[..if es3 { 4 } else { 1 }]
            .iter()
            .map(|&(p, d)| (p, gl.get(Get::Int(p))[0] as i32, d))
            .filter(|&(_, v, d)| v != d)
            .map(|(p, v, d)| {
                gl.pixel_store(p, d);
                (p, v)
            })
            .collect();
        if self.color_format() == GL_RGBA16F {
            Self::read_half_float(&gl, w, h, &mut px);
        } else {
            gl.read_pixels(0, 0, w, h, c::RGBA, c::UNSIGNED_BYTE, &mut px);
        }
        for (p, v) in store {
            gl.pixel_store(p, v);
        }
        if pack != 0 {
            // `DrawingBufferClientRestorePixelPackBufferBinding`: возвращается привязка Blink, а не GL.
            gl.bind_buffer(GL_PIXEL_PACK_BUFFER, self.pixel_pack_buffer);
        }
        self.restore_framebuffer(&gl);
        while gl.get_error() != c::NO_ERROR {}
        let row = w as usize * 4;
        let rgba = px.chunks_exact(row).rev().flatten().copied().collect();
        Some(Snapshot { width: w as u32, height: h as u32, rgba, premultiplied: self.actual.premultiplied_alpha })
    }

    /// `readPixels(x, y, w, h, format, type, dst)` (Blink `ReadPixelsHelper` после проверки
    /// `null` и смещения): WebGL2 — привязанный `PIXEL_PACK_BUFFER` даёт `INVALID_OPERATION`;
    /// `ValidateReadPixelsFormatAndType` (формат, тип, вид представления `view`, расширения) и
    /// `ValidateReadPixelsFuncParameters` (размер по `ComputeImageSizeInBytes` с параметрами
    /// упаковки: отрицательный размер — `INVALID_VALUE`, `dst` меньше нужного — `INVALID_OPERATION`);
    /// затем `ClearIfComposited` и чтение ANGLE (`glReadPixelsRobustANGLE`, не больше `dst.len()`
    /// байт). Остальное (сочетание формата и типа, полнота буфера кадра) проверяет ANGLE. При явном
    /// разрешении мультисэмпла и привязке чтения к буферу рисования — сначала разрешение
    /// (`ScopedDrawingBufferBinder`, `ResolveAndBindForReadAndDraw`).
    #[allow(clippy::too_many_arguments)]
    pub fn read_pixels(&mut self, x: i32, y: i32, w: i32, h: i32, format: u32, ty: u32, view: ViewType, dst: &mut [u8]) {
        if self.lost {
            return;
        }
        if self.pixel_pack_buffer_bound() {
            self.synthesize(c::INVALID_OPERATION);
            return;
        }
        self.read_pixels_to([x, y, w, h], format, ty, PixelDst::View(view, dst));
    }

    /// `readPixels(…, offset)` (WebGL2): чтение в привязанный `PIXEL_PACK_BUFFER`. Проверки те же, место — размер
    /// буфера без `offset`, вида представления нет; отрицательное смещение — `INVALID_VALUE`, без привязанного
    /// буфера — `INVALID_OPERATION`.
    pub fn read_pixels_to_buffer(&mut self, rect: [i32; 4], format: u32, ty: u32, offset: i64) {
        if self.lost {
            return;
        }
        let Some(offset) = self.fit_int32(offset) else { return };
        if !self.pixel_pack_buffer_bound() {
            self.synthesize(c::INVALID_OPERATION);
            return;
        }
        self.read_pixels_to(rect, format, ty, PixelDst::Buffer(offset));
    }

    fn read_pixels_to(&mut self, rect: [i32; 4], format: u32, ty: u32, mut dst: PixelDst<'_>) {
        let es3 = self.version == Version::WebGl2;
        let view = match &dst {
            PixelDst::View(view, _) => Some(*view),
            PixelDst::Buffer(_) => None,
        };
        if self.attachments_refused() || !self.valid_read_format_and_type(format, ty, view) {
            return;
        }
        let Some(gl) = self.gl() else { return };
        let params = pack_params(&gl, es3);
        let required = match image_size(format, ty, rect[2], rect[3], params) {
            Ok(n) => i64::try_from(n).unwrap_or(i64::MAX),
            Err(e) => {
                self.synthesize(e);
                return;
            }
        };
        let room = match &dst {
            PixelDst::View(_, bytes) => bytes.len() as i64,
            PixelDst::Buffer(offset) => i64::from(gl.object_param(ffi::ObjectParam::Buffer(GL_PIXEL_PACK_BUFFER, GL_BUFFER_SIZE))) - i64::from(*offset),
        };
        if room < required {
            self.synthesize(c::INVALID_OPERATION);
            return;
        }
        self.clear_if_composited(ClearCaller::Other, 0);
        if self.default_read_buffer_off() {
            self.decoder_error(c::INVALID_OPERATION);
            return;
        }
        let [x, y, w, h] = rect;
        let mut read = || match &mut dst {
            PixelDst::View(_, bytes) => gl.read_pixels(x, y, w, h, format, ty, bytes),
            PixelDst::Buffer(offset) => gl.read_pixels_to_pack_buffer(rect, format, ty, *offset as usize, room as i32),
        };
        let b = &self.buffer;
        if b.resolve_fbo != 0 && self.read_framebuffer == 0 {
            resolve(&gl, b, es3, self.width, self.height);
            read();
            self.restore_framebuffer(&gl);
        } else {
            read();
        }
    }

    /// Привязан ли `PIXEL_PACK_BUFFER` (WebGL2; у WebGL1 — нет) по счёту Blink (`bound_pixel_pack_buffer_`).
    pub fn pixel_pack_buffer_bound(&self) -> bool {
        self.pixel_pack_buffer != 0
    }

    /// `ValidateReadPixelsFormatAndType` WebGL1/WebGL2; у чтения в буфер вида представления нет.
    fn valid_read_format_and_type(&mut self, format: u32, ty: u32, view: Option<ViewType>) -> bool {
        let es3 = self.version == Version::WebGl2;
        let format_ok = if es3 {
            matches!(format, 0x1903 | 0x8D94 | 0x8227 | 0x8228 | 0x1907 | 0x8D98 | 0x1908 | 0x8D99 | 0x190A | 0x1909 | 0x1906)
        } else {
            matches!(format, 0x1906..=0x1908) // ALPHA, RGB, RGBA
        };
        if !format_ok {
            self.synthesize(c::INVALID_ENUM);
            return false;
        }
        use ViewType as V;
        let want: &[ViewType] = match ty {
            c::UNSIGNED_BYTE => &[V::Uint8, V::Uint8Clamped],
            0x8363 | 0x8033 | 0x8034 => &[V::Uint16],
            0x1400 if es3 => &[V::Int8],
            0x140B if es3 => &[V::Uint16],
            0x1406 if es3 => &[V::Float32],
            0x1403 if es3 => &[V::Uint16],
            0x1402 if es3 => &[V::Int16],
            0x1405 | 0x8368 | 0x8C3B | 0x8C3E if es3 => &[V::Uint32],
            0x1404 if es3 => &[V::Int32],
            0x1406 if self.extension_enabled("OES_texture_float") || self.extension_enabled("OES_texture_half_float") => &[V::Float32],
            0x8D61 if !es3 && self.extension_enabled("OES_texture_half_float") => &[V::Uint16],
            _ => {
                self.synthesize(c::INVALID_ENUM);
                return false;
            }
        };
        if view.is_some_and(|view| !want.contains(&view)) {
            self.synthesize(c::INVALID_OPERATION);
            return false;
        }
        if es3 && ty == 0x1403 && format == c::RGBA && !self.extension_enabled("EXT_texture_norm16") {
            self.synthesize(c::INVALID_OPERATION);
            return false;
        }
        true
    }

    /// `finish()`.
    pub fn finish(&mut self) {
        self.with(|gl| gl.finish());
    }

    pub fn flush(&mut self) {
        self.with(|gl| gl.flush());
    }

    // ---------- состояние конвейера (Blink: проверки до GL, остальное проверяет ANGLE) ----------

    /// `ValidateCapability`.
    fn valid_capability(&mut self, cap: u32) -> bool {
        let ok = match cap {
            0x0BE2 | 0x0B44 | GL_DEPTH_TEST | 0x0BD0 | 0x8037 | 0x809E | 0x80A0 | GL_SCISSOR_TEST | GL_STENCIL_TEST => true,
            0x2A02 => self.extension_enabled("WEBGL_polygon_mode"),
            0x864F => self.extension_enabled("EXT_depth_clamp"),
            GL_RASTERIZER_DISCARD => self.version == Version::WebGl2,
            0x3000..=0x3007 => self.version == Version::WebGl2 && self.extension_enabled("WEBGL_clip_cull_distance"),
            _ => false,
        };
        if !ok {
            self.synthesize(c::INVALID_ENUM);
        }
        ok
    }

    /// `ApplyDepthAndStencilTest`: тесты глубины и трафарета включены в GL, только если у
    /// текущего буфера кадра есть такой буфер.
    fn apply_depth_and_stencil_test(&mut self, gl: &Angle) {
        let (have_depth, have_stencil) = if self.framebuffer == 0 {
            (self.requested.depth, self.requested.stencil)
        } else {
            (gl.get(Get::Int(GL_DEPTH_BITS))[0] > 0.0, gl.get(Get::Int(GL_STENCIL_BITS))[0] > 0.0)
        };
        gl.set_enabled(GL_DEPTH_TEST, self.depth_enabled && have_depth);
        gl.set_enabled(GL_STENCIL_TEST, self.stencil_enabled && have_stencil);
    }

    /// `enable(cap)`/`disable(cap)`.
    pub fn set_enabled(&mut self, cap: u32, on: bool) {
        if self.lost || !self.valid_capability(cap) {
            return;
        }
        let Some(gl) = self.gl() else { return };
        match cap {
            GL_DEPTH_TEST => {
                self.depth_enabled = on;
                self.apply_depth_and_stencil_test(&gl);
            }
            GL_STENCIL_TEST => {
                self.stencil_enabled = on;
                self.apply_depth_and_stencil_test(&gl);
            }
            _ => gl.set_enabled(cap, on),
        }
    }

    /// `isEnabled(cap)`.
    pub fn is_enabled(&mut self, cap: u32) -> bool {
        if self.lost || !self.valid_capability(cap) {
            return false;
        }
        match cap {
            GL_DEPTH_TEST => self.depth_enabled,
            GL_STENCIL_TEST => self.stencil_enabled,
            _ => self.with(|gl| gl.is_enabled(cap)),
        }
    }

    /// `ValidateBlendEquation`: `MIN`/`MAX` — только с `EXT_blend_minmax` или в WebGL2.
    fn valid_blend_equation(&mut self, mode: u32) -> bool {
        let ok = match mode {
            0x8006 | 0x800A | 0x800B => true,
            0x8007 | 0x8008 => self.version == Version::WebGl2 || self.extension_enabled("EXT_blend_minmax"),
            _ => false,
        };
        if !ok {
            self.synthesize(c::INVALID_ENUM);
        }
        ok
    }

    pub fn blend_equation(&mut self, rgb: u32, alpha: u32) {
        if self.lost || !self.valid_blend_equation(rgb) || !self.valid_blend_equation(alpha) {
            return;
        }
        self.with(|gl| gl.blend_equation_separate(rgb, alpha));
    }

    /// `ValidateBlendFuncFactors`: `CONSTANT_COLOR`/`ONE_MINUS_CONSTANT_COLOR` с
    /// `CONSTANT_ALPHA`/`ONE_MINUS_CONSTANT_ALPHA` одновременно — `INVALID_OPERATION`.
    pub fn blend_func(&mut self, src_rgb: u32, dst_rgb: u32, src_alpha: u32, dst_alpha: u32) {
        if self.lost {
            return;
        }
        let color = |f: u32| f == 0x8001 || f == 0x8002;
        let alpha = |f: u32| f == 0x8003 || f == 0x8004;
        if (color(src_rgb) && alpha(dst_rgb)) || (alpha(src_rgb) && color(dst_rgb)) {
            self.synthesize(c::INVALID_OPERATION);
            return;
        }
        self.with(|gl| gl.blend_func_separate(src_rgb, dst_rgb, src_alpha, dst_alpha));
    }

    pub fn blend_color(&mut self, r: f32, g: f32, b: f32, a: f32) {
        self.with(|gl| gl.blend_color(r, g, b, a));
    }

    pub fn color_mask(&mut self, r: bool, g: bool, b: bool, a: bool) {
        self.with(|gl| gl.color_mask([r, g, b, a]));
    }

    pub fn depth_func(&mut self, func: u32) {
        self.with(|gl| gl.depth_func(func));
    }

    pub fn depth_mask(&mut self, on: bool) {
        self.with(|gl| gl.depth_mask(on));
    }

    /// `depthRange`: `zNear > zFar` — `INVALID_OPERATION` (WebGL 1.0 §6.12).
    pub fn depth_range(&mut self, near: f32, far: f32) {
        if self.lost {
            return;
        }
        if near > far {
            self.synthesize(c::INVALID_OPERATION);
            return;
        }
        self.with(|gl| gl.depth_range(near, far));
    }

    pub fn clear_depth(&mut self, d: f32) {
        self.with(|gl| gl.clear_depth(d));
    }

    pub fn clear_stencil(&mut self, s: i32) {
        self.with(|gl| gl.clear_stencil(s));
    }

    /// `stencilFuncSeparate(face, …)`; `face` — `FRONT`, `BACK` или `FRONT_AND_BACK`.
    pub fn stencil_func(&mut self, face: u32, func: u32, r: i32, mask: u32) {
        self.with(|gl| gl.stencil_func_separate(face, func, r, mask));
    }

    pub fn stencil_op(&mut self, face: u32, fail: u32, zfail: u32, zpass: u32) {
        self.with(|gl| gl.stencil_op_separate(face, fail, zfail, zpass));
    }

    pub fn stencil_mask(&mut self, face: u32, mask: u32) {
        self.with(|gl| gl.stencil_mask_separate(face, mask));
    }

    pub fn cull_face(&mut self, mode: u32) {
        self.with(|gl| gl.cull_face(mode));
    }

    pub fn front_face(&mut self, mode: u32) {
        self.with(|gl| gl.front_face(mode));
    }

    pub fn line_width(&mut self, w: f32) {
        self.with(|gl| gl.line_width(w));
    }

    pub fn polygon_offset(&mut self, factor: f32, units: f32) {
        self.with(|gl| gl.polygon_offset(factor, units));
    }

    pub fn sample_coverage(&mut self, value: f32, invert: bool) {
        self.with(|gl| gl.sample_coverage(value, invert));
    }

    /// `hint`: цель — `GENERATE_MIPMAP_HINT` или (с `OES_standard_derivatives`/WebGL2)
    /// `FRAGMENT_SHADER_DERIVATIVE_HINT`, иначе `INVALID_ENUM`.
    pub fn hint(&mut self, target: u32, mode: u32) {
        if self.lost {
            return;
        }
        let ok = target == 0x8192
            || (target == 0x8B8B && (self.version == Version::WebGl2 || self.extension_enabled("OES_standard_derivatives")));
        if !ok {
            self.synthesize(c::INVALID_ENUM);
            return;
        }
        self.with(|gl| gl.hint(target, mode));
    }

    /// `scissor`/`viewport`: отрицательный размер — `INVALID_VALUE` (`ValidateSize`).
    pub fn scissor(&mut self, x: i32, y: i32, w: i32, h: i32) {
        if self.lost {
            return;
        }
        if w < 0 || h < 0 {
            self.synthesize(c::INVALID_VALUE);
            return;
        }
        self.with(|gl| gl.scissor(x, y, w, h));
    }

    /// `pixelStorei`: параметры `*_WEBGL` ведёт Blink; выравнивание — 1, 2, 4, 8; параметры
    /// WebGL2 — неотрицательные; прочее — ANGLE.
    pub fn pixel_store(&mut self, pname: u32, value: i32) {
        if self.lost {
            return;
        }
        match pname {
            GL_UNPACK_FLIP_Y_WEBGL => self.unpack_flip_y = value != 0,
            GL_UNPACK_PREMULTIPLY_ALPHA_WEBGL => self.unpack_premultiply_alpha = value != 0,
            GL_UNPACK_COLORSPACE_CONVERSION_WEBGL => {
                if value as u32 == GL_BROWSER_DEFAULT_WEBGL || value == 0 {
                    self.unpack_colorspace_conversion = value as u32;
                } else {
                    self.synthesize(c::INVALID_VALUE);
                }
            }
            0x0D05 | 0x0CF5 => {
                if matches!(value, 1 | 2 | 4 | 8) {
                    self.with(|gl| gl.pixel_store(pname, value));
                } else {
                    self.synthesize(c::INVALID_VALUE);
                }
            }
            0x0D02 | 0x0D04 | 0x0D03 | 0x806E | 0x0CF2 | 0x806D | 0x0CF4 | 0x0CF3 if self.version == Version::WebGl2 => {
                if value < 0 {
                    self.synthesize(c::INVALID_VALUE);
                } else {
                    self.with(|gl| gl.pixel_store(pname, value));
                }
            }
            _ => self.synthesize(c::INVALID_ENUM),
        }
    }

    // ---------- шейдеры и программы ----------

    /// `getShaderParameter` без `DELETE_STATUS` (его ведёт вызывающий): `COMPILE_STATUS`,
    /// `COMPLETION_STATUS_KHR` (с `KHR_parallel_shader_compile`) — `Bool`, `SHADER_TYPE` —
    /// `Int`; иное — `INVALID_ENUM` и `Null`.
    pub fn shader_parameter(&mut self, shader: Shader, pname: u32) -> Value {
        if self.lost {
            return Value::Null;
        }
        match pname {
            c::COMPILE_STATUS => Value::Bool(self.with(|gl| gl.shader_param(shader.0, pname)) != 0),
            GL_COMPLETION_STATUS_KHR if self.extension_enabled("KHR_parallel_shader_compile") => {
                Value::Bool(self.with(|gl| gl.shader_param(shader.0, pname)) != 0)
            }
            GL_SHADER_TYPE => Value::Int(i64::from(self.with(|gl| gl.shader_param(shader.0, pname)) as u32)),
            _ => {
                self.synthesize(c::INVALID_ENUM);
                Value::Null
            }
        }
    }

    /// `getProgramParameter` без `DELETE_STATUS`: статусы — `Bool`, счётчики — `Int`;
    /// `ACTIVE_UNIFORM_BLOCKS`/`TRANSFORM_FEEDBACK_*` — только WebGL2.
    pub fn program_parameter(&mut self, program: Program, pname: u32) -> Value {
        if self.lost {
            return Value::Null;
        }
        let es3 = self.version == Version::WebGl2;
        let get = |s: &mut Self| s.with(|gl| gl.program_param(program.0, pname));
        match pname {
            c::LINK_STATUS | GL_VALIDATE_STATUS => Value::Bool(get(self) != 0),
            GL_COMPLETION_STATUS_KHR if self.extension_enabled("KHR_parallel_shader_compile") => Value::Bool(get(self) != 0),
            GL_ATTACHED_SHADERS | GL_ACTIVE_ATTRIBUTES | GL_ACTIVE_UNIFORMS => Value::Int(i64::from(get(self))),
            GL_ACTIVE_UNIFORM_BLOCKS | GL_TRANSFORM_FEEDBACK_VARYINGS if es3 => Value::Int(i64::from(get(self))),
            GL_TRANSFORM_FEEDBACK_BUFFER_MODE if es3 => Value::Int(i64::from(get(self) as u32)),
            _ => {
                self.synthesize(c::INVALID_ENUM);
                Value::Null
            }
        }
    }

    pub fn validate_program(&mut self, program: Program) {
        self.link_logs.remove(&program.0);
        self.with(|gl| gl.validate_program(program.0));
    }

    /// Проверки имени `get*Location` до GL (`ValidateLocationLength`: длина в UTF-16 больше 256
    /// у WebGL1 и 1024 у WebGL2; `ValidateString`: каждая единица UTF-16, усечённая до байта, как
    /// `ValidateCharacter(unsigned char)` — печатные ASCII без `"$`@\'` и 9–13) — `INVALID_VALUE`;
    /// затем программа должна быть скомпонована (`INVALID_OPERATION`); имя с зарезервированным
    /// префиксом (`gl_`, `webgl_`, `_webgl_`) — ответ «нет» без ошибки. `false` — в GL не идти.
    fn location_query_ok(&mut self, program: Program, name: &str) -> bool {
        let max = if self.version == Version::WebGl2 { 1024 } else { 256 };
        let units: Vec<u16> = name.encode_utf16().collect();
        if units.len() > max || !units.iter().all(|&u| valid_glsl_char(u as u8)) {
            self.synthesize(c::INVALID_VALUE);
            return false;
        }
        if !self.program_linked(program) {
            self.synthesize(c::INVALID_OPERATION);
            return false;
        }
        !(name.starts_with("gl_") || name.starts_with("webgl_") || name.starts_with("_webgl_"))
    }

    /// `getUniformLocation`: `None` — `null`.
    pub fn uniform_location(&mut self, program: Program, name: &str) -> Option<i32> {
        if self.lost || !self.location_query_ok(program, name) {
            return None;
        }
        let loc = self.with(|gl| gl.uniform_location(program.0, name));
        (loc >= 0).then_some(loc)
    }

    /// `getAttribLocation`: нет — `-1`.
    pub fn attrib_location(&mut self, program: Program, name: &str) -> i32 {
        if self.lost || !self.location_query_ok(program, name) {
            return -1;
        }
        self.with(|gl| gl.attrib_location(program.0, name))
    }

    /// `getActiveUniform`/`getActiveAttrib`: `(size, type, name)`; активных нет —
    /// `INVALID_VALUE`; ошибка ANGLE (индекс) — `None`.
    pub fn active_info(&mut self, uniform: bool, program: Program, index: u32) -> Option<(i32, u32, String)> {
        if self.lost {
            return None;
        }
        let pname = if uniform { GL_ACTIVE_UNIFORM_MAX_LENGTH } else { GL_ACTIVE_ATTRIBUTE_MAX_LENGTH };
        let max = self.with(|gl| gl.program_param(program.0, pname));
        if max < 0 {
            return None;
        }
        if max == 0 {
            self.synthesize(c::INVALID_VALUE);
            return None;
        }
        let (size, ty, name) = self.gl()?.active_info(uniform, program.0, index, max);
        (size >= 0).then_some((size, ty, name))
    }

    /// `uniform*f[v]`/`uniformMatrix*fv` в `location` текущей программы (её сверяет вызывающий):
    /// длина не кратна размеру элемента или пустая — `INVALID_VALUE` (`ValidateUniformParameters`);
    /// `transpose` в WebGL1 — `INVALID_VALUE`.
    pub fn uniform_f(&mut self, kind: UniformKind, location: i32, transpose: bool, data: &[f32]) {
        if self.lost {
            return;
        }
        if transpose && self.version == Version::WebGl1 {
            self.synthesize(c::INVALID_VALUE);
            return;
        }
        if !self.uniform_len_ok(kind, data.len()) {
            return;
        }
        self.with(|gl| gl.uniform_f(kind, location, transpose, data));
    }

    pub fn uniform_i(&mut self, kind: UniformKind, location: i32, data: &[i32]) {
        if self.lost || !self.uniform_len_ok(kind, data.len()) || (kind.size() == 1 && self.sampler_unit_over(location, data)) {
            return;
        }
        self.with(|gl| gl.uniform_i(kind, location, data));
    }

    fn uniform_len_ok(&mut self, kind: UniformKind, len: usize) -> bool {
        let n = kind.size();
        if len < n || !len.is_multiple_of(n) {
            self.synthesize(c::INVALID_VALUE);
            return false;
        }
        true
    }

    /// `ValidateDrawElements` и проверка `DrawWrapper`: тип, смещение ([`Context::fit_int32`]), отказы рисования;
    /// отдаёт смещение.
    pub(crate) fn elements_offset(&mut self, ty: u32, offset: i64) -> Option<i32> {
        if self.lost {
            return None;
        }
        if ty == GL_UNSIGNED_INT && self.version == Version::WebGl1 && !self.extension_enabled("OES_element_index_uint") {
            self.synthesize(c::INVALID_ENUM);
            return None;
        }
        let offset = self.fit_int32(offset)?;
        (!self.draw_refused()).then_some(offset)
    }

    /// `drawElements`: `count < 0` отвергает уже клиент буфера команд (`GLES2Implementation::DrawElementsImpl`),
    /// выравнивание и границы — ANGLE.
    pub fn draw_elements(&mut self, mode: u32, count: i32, ty: u32, offset: i64) {
        let Some(offset) = self.elements_offset(ty, offset) else { return };
        self.before_draw();
        if count < 0 {
            self.decoder_error(c::INVALID_VALUE);
            return;
        }
        self.with(|gl| gl.draw_elements(mode, count, ty, offset as usize));
    }

    pub fn delete_shader(&mut self, shader: Shader) {
        self.shader_sources.remove(&shader.0);
        self.with(|gl| gl.delete_shader(shader.0));
    }

    pub fn delete_program(&mut self, program: Program) {
        self.with(|gl| gl.delete_program(program.0));
    }

    pub fn detach_shader(&mut self, program: Program, shader: Shader) {
        self.with(|gl| gl.detach_shader(program.0, shader.0));
    }

    pub fn delete_buffer(&mut self, buffer: Buffer) {
        self.forget_attrib_buffer(buffer);
        self.with(|gl| gl.delete_buffer(buffer.0));
    }

    /// `SynthesizeGLError` вызывающего (проверки Blink на его стороне: объекты, привязки).
    pub fn synthesize_error(&mut self, err: u32) {
        self.synthesize(err);
    }

    /// Цель `bindBuffer` (`ValidateAndUpdateBufferBindTarget`): WebGL1 — `ARRAY_BUFFER`,
    /// `ELEMENT_ARRAY_BUFFER`; WebGL2 ещё копирование, упаковка, обратная связь, uniform.
    pub fn valid_buffer_target(&mut self, target: u32) -> bool {
        let ok = matches!(target, c::ARRAY_BUFFER | c::ELEMENT_ARRAY_BUFFER)
            || (self.version == Version::WebGl2 && matches!(target, 0x8F36 | 0x8F37 | 0x88EB | 0x88EC | 0x8C8E | 0x8A11));
        if !ok {
            self.synthesize(c::INVALID_ENUM);
        }
        ok
    }

    /// Цель `texImage2D`: `TEXTURE_2D` и грани кубической карты, иначе `INVALID_ENUM`.
    pub fn valid_texture_target_2d(&mut self, target: u32) -> bool {
        let ok = target == GL_TEXTURE_2D || (0x8515..=0x851A).contains(&target);
        if !ok {
            self.synthesize(c::INVALID_ENUM);
        }
        ok
    }

    // ---------- текстуры ----------

    pub fn create_texture(&mut self) -> Option<Texture> {
        let id = self.with(|gl| gl.gen_texture());
        (id != 0).then_some(Texture(id))
    }

    /// Цель текстуры: `TEXTURE_2D`, `TEXTURE_CUBE_MAP`, у WebGL2 ещё `TEXTURE_3D`,
    /// `TEXTURE_2D_ARRAY`; иная — `INVALID_ENUM` (`ValidateTextureBinding`).
    pub fn valid_texture_target(&mut self, target: u32) -> bool {
        let ok = matches!(target, GL_TEXTURE_2D | GL_TEXTURE_CUBE_MAP)
            || (self.version == Version::WebGl2 && matches!(target, GL_TEXTURE_3D | GL_TEXTURE_2D_ARRAY));
        if !ok {
            self.synthesize(c::INVALID_ENUM);
        }
        ok
    }

    /// `bindTexture`; цель проверяет вызывающий ([`Context::valid_texture_target`]).
    pub fn bind_texture(&mut self, target: u32, texture: Option<Texture>) {
        self.with(|gl| gl.bind_texture(target, texture.map_or(0, |t| t.0)));
    }

    /// `activeTexture`: блок за объявленным `MAX_COMBINED_TEXTURE_IMAGE_UNITS` — `INVALID_ENUM`, между
    /// настоящим и объявленным — `OUT_OF_MEMORY`; `true` — блок сменился.
    pub fn active_texture(&mut self, unit: u32) -> bool {
        if self.lost {
            return false;
        }
        let (declared, real) = self.limit(c::MAX_COMBINED_TEXTURE_IMAGE_UNITS);
        let n = i64::from(unit.wrapping_sub(GL_TEXTURE0));
        if n >= declared {
            self.synthesize(c::INVALID_ENUM);
            return false;
        }
        if n >= real {
            self.decoder_error(c::OUT_OF_MEMORY);
            return false;
        }
        self.with(|gl| gl.active_texture(unit));
        true
    }

    pub fn tex_parameter_i(&mut self, target: u32, pname: u32, v: i32) {
        if self.anisotropy_over(pname, v as f32) {
            return;
        }
        self.with(|gl| gl.tex_parameter_i(target, pname, v));
    }

    pub fn tex_parameter_f(&mut self, target: u32, pname: u32, v: f32) {
        if self.anisotropy_over(pname, v) {
            return;
        }
        self.with(|gl| gl.tex_parameter_f(target, pname, v));
    }

    /// `texImage2D` с данными страницы (`None` — без данных). Отрицательные размеры —
    /// `INVALID_VALUE`; данные короче нужного — ошибка ANGLE (robust). Строки — как в данных: для
    /// `UNPACK_FLIP_Y_WEBGL`/`UNPACK_PREMULTIPLY_ALPHA_WEBGL` вызывающий преобразует их сам
    /// ([`Context::unpack_flags`]).
    #[allow(clippy::too_many_arguments)]
    pub fn tex_image_2d(&mut self, target: u32, level: i32, internal: i32, w: i32, h: i32, border: i32, format: u32, ty: u32, data: Option<&[u8]>) {
        if self.lost {
            return;
        }
        if w < 0 || h < 0 || level < 0 {
            self.synthesize(c::INVALID_VALUE);
            return;
        }
        let internal = self.tex_internal_format(internal, ty);
        if self.tex_image_over(target, level, w, h, |gl, level, side| gl.tex_image_2d(target, level, internal, side, side, border, format, ty, None)) {
            return;
        }
        // Состояние `UNPACK_*` GL не трогаем: данные уже в нужном порядке строк.
        self.with(|gl| gl.tex_image_2d(target, level, internal, w, h, border, format, ty, data));
    }

    /// `ConvertTexInternalFormat`: `RGBA`/`RGB` с `FLOAT` — размерный формат, в который можно рисовать. Только
    /// WebGL1: в ES 3 ANGLE этих расширений не даёт и само сочетание отвергает.
    fn tex_internal_format(&self, internal: i32, ty: u32) -> i32 {
        let (name, sized) = match u32::try_from(internal) {
            Ok(c::RGBA) => ("GL_CHROMIUM_color_buffer_float_rgba", 0x8814), // RGBA32F
            Ok(GL_RGB) => ("GL_CHROMIUM_color_buffer_float_rgb", 0x8815),   // RGB32F
            _ => return internal,
        };
        if self.version == Version::WebGl1 && ty == c::FLOAT && self.util.is_enabled(name) { sized } else { internal }
    }

    /// `texSubImage2D(target, level, x, y, w, h, format, type, data)`: отрицательные смещения и
    /// размеры — `INVALID_VALUE`, остальное проверяет ANGLE; данные — в состоянии `UNPACK_*` GL.
    #[allow(clippy::too_many_arguments)]
    pub fn tex_sub_image_2d(&mut self, target: u32, level: i32, x: i32, y: i32, w: i32, h: i32, format: u32, ty: u32, data: &[u8]) {
        if self.lost {
            return;
        }
        if w < 0 || h < 0 || level < 0 || x < 0 || y < 0 {
            self.synthesize(c::INVALID_VALUE);
            return;
        }
        self.with(|gl| gl.tex_sub_image_2d(target, level, x, y, w, h, format, ty, data));
    }

    /// Загрузка уже упакованных данных источника (`TexImageSource`, Blink `TexImageSkImage`):
    /// строки плотно (`ScopedUnpackParametersResetRestore` — `UNPACK_ALIGNMENT` 1, у WebGL2
    /// `UNPACK_ROW_LENGTH`/`SKIP_*`/`IMAGE_HEIGHT` 0 на время вызова). `sub` — `texSubImage2D`.
    #[allow(clippy::too_many_arguments)]
    pub fn tex_image_2d_packed(&mut self, sub: Option<(i32, i32)>, target: u32, level: i32, internal: i32, w: i32, h: i32, format: u32, ty: u32, data: &[u8]) {
        let internal = self.tex_internal_format(internal, ty);
        if sub.is_none() && self.tex_image_over(target, level, w, h, |gl, level, side| gl.tex_image_2d(target, level, internal, side, side, 0, format, ty, None)) {
            return;
        }
        self.packed_unpack(|gl| match sub {
            None => gl.tex_image_2d(target, level, internal, w, h, 0, format, ty, Some(data)),
            Some((x, y)) => gl.tex_sub_image_2d(target, level, x, y, w, h, format, ty, data),
        });
    }

    /// Загрузка `f` с раскладкой плотных данных (`ScopedUnpackParametersResetRestore`).
    fn packed_unpack(&mut self, f: impl FnOnce(&Angle)) {
        let Some(gl) = self.gl() else { return };
        let params: &[(u32, i32)] = if self.version == Version::WebGl2 { &UNPACK_PARAMS } else { &UNPACK_PARAMS[..1] };
        let saved: Vec<(u32, i32)> = params
            .iter()
            .map(|&(p, d)| (p, gl.get(Get::Int(p))[0] as i32, d))
            .filter(|&(_, v, d)| v != d)
            .map(|(p, v, d)| {
                gl.pixel_store(p, d);
                (p, v)
            })
            .collect();
        f(&gl);
        for (p, v) in saved {
            gl.pixel_store(p, v);
        }
    }

    /// WebGL2 `texImage2D`/`texSubImage2D(…, offset)` из `PIXEL_UNPACK_BUFFER` (Blink): без
    /// привязанного буфера, с `UNPACK_FLIP_Y_WEBGL` или `UNPACK_PREMULTIPLY_ALPHA_WEBGL` —
    /// `INVALID_OPERATION`, затем смещение ([`Context::fit_int32`]); остальное — ANGLE.
    #[allow(clippy::too_many_arguments)]
    pub fn tex_image_2d_from_unpack_buffer(&mut self, sub: Option<(i32, i32)>, target: u32, level: i32, internal: i32, w: i32, h: i32, border: i32, format: u32, ty: u32, offset: i64) {
        if self.lost {
            return;
        }
        if !self.pixel_unpack_buffer_bound() || self.unpack_flip_y || self.unpack_premultiply_alpha {
            self.synthesize(c::INVALID_OPERATION);
            return;
        }
        let Some(offset) = self.fit_int32(offset) else { return };
        let offset = offset as usize;
        let probe = |gl: &Angle, level, side| gl.tex_image_2d_from_unpack_buffer(None, target, level, internal, side, side, border, format, ty, offset);
        if sub.is_none() && self.tex_image_over(target, level, w, h, probe) {
            return;
        }
        self.with(|gl| gl.tex_image_2d_from_unpack_buffer(sub, target, level, internal, w, h, border, format, ty, offset));
    }

    /// `(UNPACK_SKIP_PIXELS, UNPACK_SKIP_ROWS)` (WebGL2; у WebGL1 их нет — нули).
    pub fn unpack_skip(&mut self) -> (i32, i32) {
        if self.version != Version::WebGl2 {
            return (0, 0);
        }
        self.with(|gl| (gl.get(Get::Int(0x0CF4))[0] as i32, gl.get(Get::Int(0x0CF3))[0] as i32))
    }

    /// Привязан ли `PIXEL_UNPACK_BUFFER` (WebGL2; у WebGL1 — нет) по счёту Blink (`bound_pixel_unpack_buffer_`).
    pub fn pixel_unpack_buffer_bound(&self) -> bool {
        self.pixel_unpack_buffer != 0
    }

    /// `(UNPACK_FLIP_Y_WEBGL, UNPACK_PREMULTIPLY_ALPHA_WEBGL)`.
    pub fn unpack_flags(&self) -> (bool, bool) {
        (self.unpack_flip_y, self.unpack_premultiply_alpha)
    }

    /// `UNPACK_ALIGNMENT` (выравнивание строк данных `texImage2D`).
    pub fn unpack_alignment(&mut self) -> usize {
        self.with(|gl| gl.get(Get::Int(0x0CF5))[0] as usize).max(1)
    }

    pub fn generate_mipmap(&mut self, target: u32) {
        self.with(|gl| gl.generate_mipmap(target));
    }

    pub fn delete_texture(&mut self, texture: Texture) {
        self.with(|gl| gl.delete_texture(texture.0));
    }

    // ---------- буферы кадра и рендербуферы ----------

    pub fn create_framebuffer(&mut self) -> Option<Framebuffer> {
        let id = self.with(|gl| gl.gen_framebuffer());
        (id != 0).then_some(Framebuffer(id))
    }

    /// Цель `FRAMEBUFFER` (у WebGL2 ещё `READ_`/`DRAW_FRAMEBUFFER`), иначе `INVALID_ENUM`.
    pub fn valid_framebuffer_target(&mut self, target: u32) -> bool {
        let ok = target == GL_FRAMEBUFFER
            || (self.version == Version::WebGl2 && matches!(target, GL_READ_FRAMEBUFFER | GL_DRAW_FRAMEBUFFER));
        if !ok {
            self.synthesize(c::INVALID_ENUM);
        }
        ok
    }

    /// `bindFramebuffer` (цель проверена): `None` — буфер рисования; `FRAMEBUFFER` — обе привязки
    /// (`WebGL2RenderingContextBase::bindFramebuffer`, `SetFramebuffer`).
    pub fn bind_framebuffer(&mut self, target: u32, fb: Option<Framebuffer>) {
        let Some(gl) = self.gl() else { return };
        let object = fb.map_or(0, |f| f.0);
        gl.bind_framebuffer(target, self.framebuffer_name(object));
        if target != GL_DRAW_FRAMEBUFFER {
            self.read_framebuffer = object;
        }
        if target != GL_READ_FRAMEBUFFER {
            self.framebuffer = object;
            self.apply_depth_and_stencil_test(&gl);
        }
    }

    /// `framebufferTexture2D`/`framebufferRenderbuffer`: без объекта буфера кадра у `target` —
    /// `INVALID_OPERATION`.
    pub fn framebuffer_texture_2d(&mut self, target: u32, attachment: u32, textarget: u32, texture: Option<Texture>, level: i32) {
        if self.lost {
            return;
        }
        if self.framebuffer_binding(target) == 0 {
            self.synthesize(c::INVALID_OPERATION);
            return;
        }
        let Some(gl) = self.gl() else { return };
        gl.framebuffer_texture_2d(target, attachment, textarget, texture.map_or(0, |t| t.0), level);
        self.apply_depth_and_stencil_test(&gl);
    }

    pub fn framebuffer_renderbuffer(&mut self, target: u32, attachment: u32, rb_target: u32, rb: Option<Renderbuffer>) {
        if self.lost {
            return;
        }
        if self.framebuffer_binding(target) == 0 {
            self.synthesize(c::INVALID_OPERATION);
            return;
        }
        let Some(gl) = self.gl() else { return };
        gl.framebuffer_renderbuffer_to(target, attachment, rb_target, rb.map_or(0, |r| r.0));
        self.apply_depth_and_stencil_test(&gl);
    }

    /// `checkFramebufferStatus`: без объекта у `target` — `FRAMEBUFFER_COMPLETE`; у потерянного —
    /// `FRAMEBUFFER_UNSUPPORTED`, неверная цель — 0.
    pub fn check_framebuffer_status(&mut self, target: u32) -> u32 {
        if self.lost {
            return GL_FRAMEBUFFER_UNSUPPORTED;
        }
        if !self.valid_framebuffer_target(target) {
            return 0;
        }
        if self.framebuffer_binding(target) == 0 {
            return GL_FRAMEBUFFER_COMPLETE;
        }
        let status = self.with(|gl| gl.check_framebuffer_status(target));
        // Хранилища урезаны до одного числа выборок, а объявлено разное.
        if status == GL_FRAMEBUFFER_COMPLETE && self.declared_samples(target).is_some_and(|(_, same)| !same) {
            return GL_FRAMEBUFFER_INCOMPLETE_MULTISAMPLE;
        }
        status
    }

    /// Удаление объекта буфера кадра: каждая привязка, где он был, возвращается к буферу рисования
    /// (`webgl_rendering_context_base.cc` и `webgl2_rendering_context_base.cc`, `deleteFramebuffer`);
    /// `ApplyDepthAndStencilTest` Blink здесь не зовёт.
    pub fn delete_framebuffer(&mut self, fb: Framebuffer) {
        let Some(gl) = self.gl() else { return };
        gl.delete_framebuffer(fb.0);
        if self.read_framebuffer == fb.0 {
            self.read_framebuffer = 0;
        }
        if self.framebuffer == fb.0 {
            self.framebuffer = 0;
        }
        self.restore_framebuffer(&gl);
    }

    pub fn create_renderbuffer(&mut self) -> Option<Renderbuffer> {
        let id = self.with(|gl| gl.gen_renderbuffer());
        (id != 0).then_some(Renderbuffer(id))
    }

    pub fn bind_renderbuffer(&mut self, rb: Option<Renderbuffer>) {
        self.renderbuffer = rb.map_or(0, |r| r.0);
        let name = self.renderbuffer;
        self.with(|gl| gl.bind_renderbuffer_to(GL_RENDERBUFFER, name));
    }

    /// `renderbufferStorage`: отрицательные размеры — `INVALID_VALUE`; `DEPTH_STENCIL` —
    /// `DEPTH24_STENCIL8` (`RenderbufferStorageImpl`).
    pub fn renderbuffer_storage(&mut self, target: u32, internal: u32, w: i32, h: i32) {
        if self.lost {
            return;
        }
        if w < 0 || h < 0 {
            self.synthesize(c::INVALID_VALUE);
            return;
        }
        let Some(format) = self.renderbuffer_format(internal) else { return };
        // Формат запоминается и тогда, когда GL откажет (`SetInternalFormat` ошибки не ждёт).
        self.renderbuffer_formats.insert(self.renderbuffer, internal);
        if self.renderbuffer_over(target, format, w, h) {
            return;
        }
        let Some(gl) = self.gl() else { return };
        gl.renderbuffer_storage_to(target, format, w, h);
        self.renderbuffer_samples.remove(&self.renderbuffer);
        if self.framebuffer != 0 {
            self.apply_depth_and_stencil_test(&gl);
        }
    }

    pub fn delete_renderbuffer(&mut self, rb: Renderbuffer) {
        self.renderbuffer_formats.remove(&rb.0);
        self.renderbuffer_samples.remove(&rb.0);
        if self.renderbuffer == rb.0 {
            self.renderbuffer = 0;
        }
        self.with(|gl| gl.delete_renderbuffer(rb.0));
    }

    // ---------- объекты массивов вершин (WebGL2, `OES_vertex_array_object`) ----------

    pub fn create_vertex_array(&mut self) -> Option<VertexArray> {
        let es3 = self.version == Version::WebGl2;
        let id = self.with(|gl| gl.gen_vertex_array(es3));
        (id != 0).then_some(VertexArray(id))
    }

    pub fn bind_vertex_array(&mut self, vao: Option<VertexArray>) {
        let es3 = self.version == Version::WebGl2;
        self.vertex_array = vao.map_or(0, |v| v.0);
        let name = self.vertex_array;
        self.with(|gl| gl.bind_vertex_array(es3, name));
    }

    pub fn delete_vertex_array(&mut self, vao: VertexArray) {
        let es3 = self.version == Version::WebGl2;
        self.attribs.remove(&vao.0);
        if self.vertex_array == vao.0 {
            self.vertex_array = 0;
        }
        self.with(|gl| gl.delete_vertex_array(es3, vao.0));
    }

    /// `ForceLostContext` (`WEBGL_lose_context.loseContext()`, уничтожение документа): контекст
    /// ANGLE уничтожается, `CONTEXT_LOST_WEBGL` в очередь ошибок, вызовы дальше ничего не делают;
    /// уже потерянный — `INVALID_OPERATION`. `false` — контекст уже был потерян. Восстановление —
    /// [`Context::restore`].
    pub fn lose_context(&mut self, mode: LostMode) -> bool {
        if self.lost {
            self.synthesize(c::INVALID_OPERATION);
            return false;
        }
        self.lose();
        self.lost_mode = mode;
        true
    }
}

#[cfg(feature = "testing")]
thread_local! {
    static FAIL_ALLOCATION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
thread_local! {
    /// Чтений всего буфера рисования на этом потоке.
    static READ_BACKS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Только для тестов (признак `testing`): выделение буфера рисования на этом потоке не удаётся.
#[cfg(feature = "testing")]
pub fn fail_allocation_for_testing(on: bool) {
    FAIL_ALLOCATION.set(on);
}

/// `Clamp(size, 1, max)` Blink для стороны холста.
fn clamp_dimension(size: u32, max: i32) -> i32 {
    i32::try_from(size).unwrap_or(i32::MAX).clamp(1, max.max(1))
}

/// Объявленный предел как сторона буфера: профиль может записать любое число.
fn clamp_limit(max: i64) -> i32 {
    max.clamp(1, i64::from(i32::MAX)) as i32
}

/// Выделение буфера рисования: не удалось — оба размера умножаются на `kResourceAdjustedRatio` (0.5)
/// с округлением вниз и попытка повторяется; `None` — размер дошёл до пустого (цикл Blink
/// `drawing_buffer.cc` `DrawingBuffer::ResizeFramebufferInternal`).
fn allocate_adjusted((mut w, mut h): (i32, i32), mut allocate: impl FnMut(i32, i32) -> bool) -> Option<(i32, i32)> {
    while w > 0 && h > 0 {
        if allocate(w, h) {
            return Some((w, h));
        }
        (w, h) = (w / 2, h / 2);
    }
    None
}

/// Явное разрешение мультисэмпла (Blink `ResolveMultisampleFramebufferInternal`): blit всего буфера
/// `fbo` → `resolve_fbo` без ножниц страницы (их Blink выключает, а `ScopedStateRestorer` потом
/// возвращает; маска цвета и прочие пофрагментные операции на blit не действуют — ES 3.0 §4.3.3);
/// после — `resolve_fbo` привязан к `GL_FRAMEBUFFER`.
fn resolve(gl: &Angle, b: &DrawingBuffer, es3: bool, w: i32, h: i32) {
    gl.bind_framebuffer(GL_READ_FRAMEBUFFER, b.fbo);
    gl.bind_framebuffer(GL_DRAW_FRAMEBUFFER, b.resolve_fbo);
    let scissor = gl.is_enabled(GL_SCISSOR_TEST);
    if scissor {
        gl.set_enabled(GL_SCISSOR_TEST, false);
    }
    gl.blit(es3, w, h);
    if scissor {
        gl.set_enabled(GL_SCISSOR_TEST, true);
    }
    gl.bind_framebuffer(GL_FRAMEBUFFER, b.resolve_fbo);
}

/// Вид `ArrayBufferView` приёмника `readPixels` (`DOMArrayBufferView::GetType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewType {
    Int8,
    Uint8,
    Uint8Clamped,
    Int16,
    Uint16,
    Int32,
    Uint32,
    Float32,
    /// Прочие (`Float16Array`, `Float64Array`, `BigInt64Array`, `DataView`, …).
    Other,
}

/// Приёмник `readPixels`.
enum PixelDst<'a> {
    View(ViewType, &'a mut [u8]),
    /// Смещение в `PIXEL_PACK_BUFFER`.
    Buffer(i32),
}

/// Параметры упаковки (имя, значение по умолчанию): `PACK_ALIGNMENT`, затем WebGL2 —
/// `PACK_ROW_LENGTH`, `PACK_SKIP_ROWS`, `PACK_SKIP_PIXELS`.
const PACK_PARAMS: [(u32, i32); 4] = [(0x0D05, 4), (0x0D02, 0), (0x0D03, 0), (0x0D04, 0)];

/// Параметры распаковки (имя, значение по умолчанию): `UNPACK_ALIGNMENT` (сброс Blink — 1), затем
/// WebGL2 — `UNPACK_ROW_LENGTH`, `UNPACK_SKIP_ROWS`, `UNPACK_SKIP_PIXELS`, `UNPACK_IMAGE_HEIGHT`,
/// `UNPACK_SKIP_IMAGES`.
const UNPACK_PARAMS: [(u32, i32); 6] = [(0x0CF5, 1), (0x0CF2, 0), (0x0CF3, 0), (0x0CF4, 0), (0x806E, 0), (0x806D, 0)];

/// Значения параметров упаковки у ANGLE: `[alignment, row_length, skip_rows, skip_pixels]`
/// (у WebGL1 — только выравнивание, прочие по умолчанию; Blink `GetPackPixelStoreParams`).
fn pack_params(gl: &Angle, es3: bool) -> [i32; 4] {
    let mut out = PACK_PARAMS.map(|(_, d)| d);
    for (i, &(p, _)) in PACK_PARAMS[..if es3 { 4 } else { 1 }].iter().enumerate() {
        out[i] = gl.get(Get::Int(p))[0] as i32;
    }
    out
}

/// Байт на пиксель данных `format`/`type` (Blink `ComputeFormatAndTypeParameters`); `None` —
/// неизвестное сочетание.
pub fn bytes_per_pixel(format: u32, ty: u32) -> Option<usize> {
    let components = match format {
        0x1903 | 0x1906 | 0x1909 | 0x1902 | 0x8D94 | 0x1901 => 1, // RED, ALPHA, LUMINANCE, DEPTH_COMPONENT, RED_INTEGER, STENCIL_INDEX
        0x190A | 0x8227 | 0x8228 | 0x84F9 => 2,                   // LUMINANCE_ALPHA, RG, RG_INTEGER, DEPTH_STENCIL
        0x1907 | 0x8D98 | 0x8C40 => 3,                            // RGB, RGB_INTEGER, SRGB
        0x1908 | 0x8D99 | 0x8C42 => 4,                            // RGBA, RGBA_INTEGER, SRGB_ALPHA
        _ => return None,
    };
    Some(match ty {
        0x1401 | 0x1400 => components,
        0x1403 | 0x1402 | 0x140B | 0x8D61 => components * 2,
        0x1404..=0x1406 => components * 4,
        // Упакованные типы: один элемент на пиксель.
        0x8033 | 0x8034 | 0x8363 => 2,
        0x84FA | 0x8368 | 0x8C3B | 0x8C3E => 4,
        0x8DAD => 8,
        _ => return None,
    })
}

/// Blink `WebGLImageConversion::ComputeImageSizeInBytes` (глубина 1) плюс пропуск: нужные байты
/// приёмника. Ошибка — код GL (`INVALID_VALUE` — отрицательный размер или переполнение,
/// `INVALID_ENUM` — неизвестные формат/тип).
pub fn image_size(format: u32, ty: u32, w: i32, h: i32, [alignment, row_length, skip_rows, skip_pixels]: [i32; 4]) -> Result<u64, u32> {
    if w < 0 || h < 0 {
        return Err(c::INVALID_VALUE);
    }
    if w == 0 || h == 0 {
        return Ok(0);
    }
    rows_size(format, ty, w, h as u64, [alignment, row_length, skip_pixels], skip_rows.max(0) as u64)
}

/// Общее у [`image_size`] и [`volume_size`]: `w` и `rows` больше нуля; строк у объёма бывает больше `i32::MAX`.
fn rows_size(format: u32, ty: u32, w: i32, rows: u64, [alignment, row_length, skip_pixels]: [i32; 3], skip_rows: u64) -> Result<u64, u32> {
    let group = bytes_per_pixel(format, ty).ok_or(c::INVALID_ENUM)? as u64;
    let row_len = if row_length > 0 { row_length } else { w } as u64;
    let row = row_len * group;
    let last_row = if row_length > 0 && row_length != w { w as u64 * group } else { row };
    let alignment = alignment.max(1) as u64;
    let padded = row.div_ceil(alignment) * alignment;
    // Blink считает в `uint32` с проверкой переполнения; здесь — u64 (множители < 2³⁶), итог
    // сверх `u32::MAX` — та же ошибка.
    let total = padded
        .checked_mul(rows - 1)
        .and_then(|n| n.checked_add(last_row))
        .and_then(|n| n.checked_add(padded.checked_mul(skip_rows)?))
        .and_then(|n| n.checked_add(group * skip_pixels.max(0) as u64))
        .filter(|&n| n <= u64::from(u32::MAX))
        .ok_or(c::INVALID_VALUE)?;
    Ok(total)
}

/// `ValidateString`/`IsValidGLSLCharacter`: печатные ASCII без `"`, `$`, `@`, `\`, `'`, `` ` ``
/// плюс пробельные `\t \n \v \f \r`.
fn valid_glsl_char(b: u8) -> bool {
    matches!(b, 0x20..=0x7E | 0x09..=0x0D) && !matches!(b, b'"' | b'$' | b'@' | b'\\' | b'\'' | b'`')
}

impl Drop for Context {
    fn drop(&mut self) {
        if !self.lost {
            self.angle.destroy_context(self.ctx);
        }
    }
}

const PRECISIONS: [u32; 6] = [c::LOW_FLOAT, c::MEDIUM_FLOAT, c::HIGH_FLOAT, c::LOW_INT, c::MEDIUM_INT, c::HIGH_INT];

/// Тип значения `getParameter` (как `Get*Parameter` Blink).
#[derive(Clone, Copy)]
enum P {
    Bool,
    Bools4,
    Int,
    Uint,
    Int64,
    Float,
    Floats(usize),
    Ints(usize),
}

/// Когда перечисление допустимо.
#[derive(Clone, Copy)]
enum Gate {
    None,
    Ext(&'static str),
    ExtOr2(&'static str),
}

const GL_DEPTH_BITS: u32 = 0x0D56;
const GL_STENCIL_BITS: u32 = 0x0D57;
const GL_IMPLEMENTATION_COLOR_READ_TYPE: u32 = 0x8B9A;
const GL_IMPLEMENTATION_COLOR_READ_FORMAT: u32 = 0x8B9B;
const GL_COMPRESSED_TEXTURE_FORMATS: u32 = 0x86A3;
const GL_MAX_CLIENT_WAIT_TIMEOUT_WEBGL: u32 = 0x9247;
const GL_READ_BUFFER: u32 = 0x0C02;
const GL_FRAMEBUFFER_INCOMPLETE_MULTISAMPLE: u32 = 0x8D56;
const GL_MAX_DRAW_BUFFERS: u32 = 0x8824;

/// Состояние и пределы, которые Blink читает у GL (`getParameter` WebGL1 и дополнения WebGL2,
/// `webgl_rendering_context_base.cc`/`webgl2_rendering_context_base.cc` Chromium 157). Объекты
/// привязок (`*_BINDING`, `CURRENT_PROGRAM`) ведёт вызывающий; строки и пределы из профиля —
/// [`Context::get_parameter`].
fn state_param(pname: u32, es3: bool, card: bool) -> Option<(P, Gate)> {
    use Gate::None as N;
    let v = match pname {
        0x84E0 => (P::Uint, N),                                   // ACTIVE_TEXTURE
        0x846E | 0x846D | 0x0B70 => (P::Floats(2), N),            // ALIASED_*_RANGE, DEPTH_RANGE
        0x0D52..=0x0D57 => (P::Int, N), // RED/GREEN/BLUE/ALPHA/DEPTH/STENCIL_BITS
        0x0BE2 | 0x0B44 | 0x0B72 | 0x0BD0 | 0x8037 | 0x809E | 0x80A0 | 0x80AB | 0x0C11 => (P::Bool, N),
        0x8005 | 0x0C22 => (P::Floats(4), N),                     // BLEND_COLOR, COLOR_CLEAR_VALUE
        0x80CA | 0x80C8 | 0x883D | 0x8009 | 0x80CB | 0x80C9 => (P::Uint, N), // BLEND_*
        0x0C23 => (P::Bools4, N),                                 // COLOR_WRITEMASK
        0x0B45 | 0x0B74 | 0x0B46 | 0x8192 => (P::Uint, N),        // CULL_FACE_MODE, DEPTH_FUNC, FRONT_FACE, GENERATE_MIPMAP_HINT
        0x0B73 | 0x0B21 | 0x8038 | 0x2A00 | 0x80AA => (P::Float, N),
        0x8B9B | 0x8B9A => (P::Int, N),                           // IMPLEMENTATION_COLOR_READ_*
        0x8B4D | 0x851C | 0x8DFD | 0x84E8 | 0x8872 | 0x0D33 | 0x8DFC | 0x8869 | 0x8B4C | 0x8DFB => (P::Int, N),
        0x0D3A | 0x0C10 | 0x0BA2 => (P::Ints(if pname == 0x0D3A { 2 } else { 4 }), N),
        0x0D05 | 0x80A8 | 0x80A9 | 0x0B91 | 0x0D50 | 0x0CF5 => (P::Int, N),
        0x8801 | 0x8800 | 0x8802 | 0x8803 | 0x8CA4 | 0x8CA5 => (P::Uint, N), // STENCIL_BACK_*
        0x8CA3 | 0x0B97 => (P::Int, N),                           // STENCIL_BACK_REF, STENCIL_REF
        0x0B94 | 0x0B92 | 0x0B95 | 0x0B96 | 0x0B93 | 0x0B98 => (P::Uint, N), // STENCIL_*
        0x8B8B => (P::Uint, Gate::ExtOr2("OES_standard_derivatives")), // FRAGMENT_SHADER_DERIVATIVE_HINT
        0x864F => (P::Bool, Gate::Ext("EXT_depth_clamp")),
        0x0B40 => (P::Uint, Gate::Ext("WEBGL_polygon_mode")),     // POLYGON_MODE_ANGLE
        0x2A02 => (P::Bool, Gate::Ext("WEBGL_polygon_mode")),     // POLYGON_OFFSET_LINE_ANGLE
        0x8E1B => (P::Float, Gate::Ext("EXT_polygon_offset_clamp")),
        0x935C | 0x935D => (P::Uint, Gate::Ext("EXT_clip_control")),
        0x88FC => (P::Uint, Gate::Ext("WEBGL_blend_func_extended")),
        0x8CDF | 0x8824 => (P::Int, Gate::ExtOr2("WEBGL_draw_buffers")), // MAX_COLOR_ATTACHMENTS, MAX_DRAW_BUFFERS
        0x9631 => (P::Int, Gate::Ext("OVR_multiview2")),
        0x8825..=0x8834 => (P::Uint, Gate::ExtOr2("WEBGL_draw_buffers")), // DRAW_BUFFERi у объекта буфера кадра
        _ if es3 => match pname {
            0x8073 | 0x88FF | 0x8A2E | 0x80E9 | 0x80E8 | 0x9125 | 0x8A2D | 0x8B49 | 0x8905 | 0x8D57 | 0x8C8A | 0x8C8B
            | 0x8C80 | 0x8A2F | 0x8B4B | 0x9122 | 0x8A2B | 0x8B4A | 0x8904 => (P::Int, N),
            0x8A33 | 0x8A31 | 0x8D6B | 0x9111 | 0x8A30 => (P::Int64, N),
            0x84FD => (P::Float, N),                              // MAX_TEXTURE_LOD_BIAS
            0x0D02 | 0x0D04 | 0x0D03 | 0x8A34 | 0x806E | 0x0CF2 | 0x806D | 0x0CF4 | 0x0CF3 => (P::Int, N),
            0x8C89 | 0x8E24 | 0x8E23 => (P::Bool, N),             // RASTERIZER_DISCARD, TRANSFORM_FEEDBACK_ACTIVE/PAUSED
            0x0C02 => (P::Uint, N),                               // READ_BUFFER у объекта буфера кадра
            0x8E4E => (P::Uint, Gate::Ext("WEBGL_provoking_vertex")),
            // MAX_*_DISTANCES_WEBGL и MIN/MAX_FRAGMENT_INTERPOLATION_OFFSET_OES. У профиля SwiftShader — `null`:
            // его ответы ADR 159 не меняет (долг: Chrome отдаёт числа и там).
            0x0D32 | 0x82F9 | 0x82FA if card => (P::Int, Gate::Ext("WEBGL_clip_cull_distance")),
            0x8E5B | 0x8E5C if card => (P::Float, Gate::Ext("OES_shader_multisample_interpolation")),
            _ => return None,
        },
        _ => return None,
    };
    Some(v)
}

fn value_of(get: Get, v: Vec<f64>) -> Value {
    match get {
        Get::Int(_) => Value::Int(v[0] as i64),
        Get::Float(_) => Value::Float(v[0]),
        Get::Int2(_) | Get::Int4(_) => Value::Ints(v.iter().map(|&x| x as i32).collect()),
        Get::Float2(_) | Get::Float4(_) => Value::Floats(v.iter().map(|&x| x as f32).collect()),
    }
}

const SWIFTSHADER_DEVICE: &str = "SwiftShader Device (";

#[cfg(test)]
mod declared_tests;
#[cfg(test)]
mod drawing_buffer_tests;

#[cfg(test)]
mod limits_tests;
