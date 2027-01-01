//! Расширения WebGL так, как их видит Blink в Chrome 157 с командным декодером passthrough.
//!
//! Три слоя, каждый — перенос кода Chromium (`refs/chromium-157.0.8103.78`):
//! - декодер (`gpu/command_buffer/service/gles2_cmd_decoder_passthrough.cc`): при создании
//!   контекста запрашивает у ANGLE `kRequiredFunctionalityExtensions` и
//!   `kOptionalFunctionalityExtensions`; клиенту отдаёт как «включённые» набор `FeatureInfo`, как
//!   «запрашиваемые» — `kValidRequestableExtensions ∩ GL_REQUESTABLE_EXTENSIONS_ANGLE`; после
//!   каждого запроса пересчитывает оба;
//! - `FeatureInfo` (`gpu/command_buffer/service/feature_info.cc`): какие имена GL видит клиент
//!   при данных расширениях ANGLE. Перенесены правила для всех имён, которые спрашивает Blink
//!   (см. [`feature_info`]), включая пробы буферов кадра;
//! - Blink (`third_party/blink/renderer/modules/webgl/*.cc`, `Extensions3DUtil`): списки
//!   `RegisterContextExtensions`, `Supported()` каждого расширения и что включает его конструктор.
use std::collections::BTreeSet;

use crate::ffi::{Angle, Get};
use crate::{Error, GL_PIXEL_UNPACK_BUFFER, GL_PIXEL_UNPACK_BUFFER_BINDING, GL_READ_FRAMEBUFFER};

const GL_EXTENSIONS: u32 = 0x1F03;
const GL_VERSION: u32 = 0x1F02;
const GL_REQUESTABLE_EXTENSIONS_ANGLE: u32 = 0x93A8;

/// `kRequiredFunctionalityExtensions` (сборка Linux).
pub(crate) const REQUIRED: &[&str] = &[
    "GL_ANGLE_blob_cache",
    "GL_ANGLE_framebuffer_blit",
    "GL_ANGLE_memory_size",
    "GL_ANGLE_native_id",
    "GL_ANGLE_texture_storage_external",
    "GL_ANGLE_texture_usage",
    "GL_ANGLE_trim_memory",
    "GL_CHROMIUM_bind_uniform_location",
    "GL_CHROMIUM_sync_query",
    "GL_EXT_debug_marker",
    "GL_EXT_memory_object",
    "GL_EXT_memory_object_fd",
    "GL_EXT_semaphore",
    "GL_EXT_semaphore_fd",
    "GL_KHR_debug",
    "GL_NV_fence",
    "GL_EXT_EGL_image_array",
    "GL_EXT_EGL_image_storage",
    "GL_OES_EGL_image",
    "GL_OES_EGL_image_external",
    "GL_OES_EGL_image_external_essl3",
    "GL_ANGLE_vulkan_image",
];

/// `kOptionalFunctionalityExtensions` (сборка Linux, не ChromeOS).
pub(crate) const OPTIONAL: &[&str] = &[
    "GL_ANGLE_depth_texture",
    "GL_ANGLE_framebuffer_multisample",
    "GL_ANGLE_get_tex_level_parameter",
    "GL_ANGLE_instanced_arrays",
    "GL_ANGLE_memory_object_flags",
    "GL_ANGLE_pack_reverse_row_order",
    "GL_ANGLE_translated_shader_source",
    "GL_EXT_blend_minmax",
    "GL_EXT_discard_framebuffer",
    "GL_EXT_disjoint_timer_query",
    "GL_EXT_map_buffer_range",
    "GL_EXT_multisampled_render_to_texture",
    "GL_EXT_occlusion_query_boolean",
    "GL_EXT_sRGB",
    "GL_EXT_sRGB_write_control",
    "GL_EXT_texture_format_BGRA8888",
    "GL_EXT_texture_norm16",
    "GL_EXT_texture_rg",
    "GL_EXT_texture_sRGB_decode",
    "GL_EXT_texture_storage",
    "GL_EXT_unpack_subimage",
    "GL_KHR_parallel_shader_compile",
    "GL_KHR_robust_buffer_access_behavior",
    "GL_OES_mapbuffer",
    "GL_NV_pack_subimage",
    "GL_NV_pixel_buffer_object",
    "GL_OES_depth32",
    "GL_OES_packed_depth_stencil",
    "GL_OES_rgb8_rgba8",
    "GL_OES_vertex_array_object",
    "NV_EGL_stream_consumer_external",
];

/// `kValidRequestableExtensions` (черновые `kValidRequestableWebGLDraftExtensions` — только при
/// `--enable-webgl-draft-extensions`, которого у Chrome по умолчанию нет).
const VALID_REQUESTABLE: &[&str] = &[
    "GL_ANGLE_clip_cull_distance",
    "GL_ANGLE_compressed_texture_etc",
    "GL_ANGLE_instanced_arrays",
    "GL_ANGLE_multi_draw",
    "GL_ANGLE_polygon_mode",
    "GL_ANGLE_provoking_vertex",
    "GL_ANGLE_stencil_texturing",
    "GL_ANGLE_texture_compression_dxt1",
    "GL_ANGLE_texture_compression_dxt3",
    "GL_ANGLE_texture_compression_dxt5",
    "GL_ANGLE_translated_shader_source",
    "GL_CHROMIUM_color_buffer_float_rgb",
    "GL_CHROMIUM_color_buffer_float_rgba",
    "GL_CHROMIUM_depth_texture",
    "GL_CHROMIUM_framebuffer_multisample",
    "GL_EXT_blend_func_extended",
    "GL_EXT_blend_minmax",
    "GL_EXT_clip_control",
    "GL_EXT_color_buffer_float",
    "GL_EXT_color_buffer_half_float",
    "GL_EXT_conservative_depth",
    "GL_EXT_depth_clamp",
    "GL_EXT_discard_framebuffer",
    "GL_EXT_disjoint_timer_query",
    "GL_EXT_disjoint_timer_query_webgl2",
    "GL_EXT_draw_buffers",
    "GL_EXT_float_blend",
    "GL_EXT_frag_depth",
    "GL_EXT_multisampled_render_to_texture",
    "GL_EXT_polygon_offset_clamp",
    "GL_EXT_render_snorm",
    "GL_EXT_sRGB",
    "GL_EXT_shader_texture_lod",
    "GL_EXT_texture_compression_bptc",
    "GL_EXT_texture_compression_dxt1",
    "GL_EXT_texture_compression_rgtc",
    "GL_EXT_texture_compression_s3tc",
    "GL_EXT_texture_compression_s3tc_srgb",
    "GL_EXT_texture_filter_anisotropic",
    "GL_EXT_texture_mirror_clamp_to_edge",
    "GL_EXT_texture_norm16",
    "GL_IMG_texture_compression_pvrtc",
    "GL_KHR_parallel_shader_compile",
    "GL_KHR_texture_compression_astc_hdr",
    "GL_KHR_texture_compression_astc_ldr",
    "GL_NV_shader_noperspective_interpolation",
    "GL_OES_compressed_ETC1_RGB8_texture",
    "GL_OES_draw_buffers_indexed",
    "GL_OES_element_index_uint",
    "GL_OES_fbo_render_mipmap",
    "GL_OES_packed_depth_stencil",
    "GL_OES_rgb8_rgba8",
    "GL_OES_sample_variables",
    "GL_OES_shader_multisample_interpolation",
    "GL_OES_standard_derivatives",
    "GL_OES_texture_float",
    "GL_OES_texture_float_linear",
    "GL_OES_texture_half_float",
    "GL_OES_texture_half_float_linear",
    "GL_OES_vertex_array_object",
    "GL_OVR_multiview2",
    "GL_QCOM_render_shared_exponent",
];

/// Флаг регистрации расширения в Blink (`ExtensionFlags`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    Approved,
    /// `kDraftExtension`: только при `WebGLDraftExtensionsEnabled` (по умолчанию выключено).
    Draft,
    /// `EXTDisjointTimerQuery*`: `kApprovedExtension` при обходе драйвера
    /// `ENABLE_WEBGL_TIMER_QUERY_EXTENSIONS`, иначе `kDeveloperExtension`.
    TimerQuery,
}

/// `WebGLRenderingContext::RegisterContextExtensions` — порядок `getSupportedExtensions()`.
pub(crate) const WEBGL1: &[(&str, Kind)] = &[
    ("ANGLE_instanced_arrays", Kind::Approved),
    ("EXT_blend_minmax", Kind::Approved),
    ("EXT_clip_control", Kind::Approved),
    ("EXT_color_buffer_half_float", Kind::Approved),
    ("EXT_depth_clamp", Kind::Approved),
    ("EXT_disjoint_timer_query", Kind::TimerQuery),
    ("EXT_float_blend", Kind::Approved),
    ("EXT_frag_depth", Kind::Approved),
    ("EXT_polygon_offset_clamp", Kind::Approved),
    ("EXT_shader_texture_lod", Kind::Approved),
    ("EXT_texture_compression_bptc", Kind::Approved),
    ("EXT_texture_compression_rgtc", Kind::Approved),
    ("EXT_texture_filter_anisotropic", Kind::Approved),
    ("EXT_texture_mirror_clamp_to_edge", Kind::Approved),
    ("EXT_sRGB", Kind::Approved),
    ("KHR_parallel_shader_compile", Kind::Approved),
    ("OES_element_index_uint", Kind::Approved),
    ("OES_fbo_render_mipmap", Kind::Approved),
    ("OES_standard_derivatives", Kind::Approved),
    ("OES_texture_float", Kind::Approved),
    ("OES_texture_float_linear", Kind::Approved),
    ("OES_texture_half_float", Kind::Approved),
    ("OES_texture_half_float_linear", Kind::Approved),
    ("OES_vertex_array_object", Kind::Approved),
    ("WEBGL_blend_func_extended", Kind::Approved),
    ("WEBGL_color_buffer_float", Kind::Approved),
    ("WEBGL_compressed_texture_astc", Kind::Approved),
    ("WEBGL_compressed_texture_etc", Kind::Approved),
    ("WEBGL_compressed_texture_etc1", Kind::Approved),
    ("WEBGL_compressed_texture_pvrtc", Kind::Approved),
    ("WEBGL_compressed_texture_s3tc", Kind::Approved),
    ("WEBGL_compressed_texture_s3tc_srgb", Kind::Approved),
    ("WEBGL_debug_renderer_info", Kind::Approved),
    ("WEBGL_debug_shaders", Kind::Approved),
    ("WEBGL_depth_texture", Kind::Approved),
    ("WEBGL_draw_buffers", Kind::Approved),
    ("WEBGL_lose_context", Kind::Approved),
    ("WEBGL_multi_draw", Kind::Approved),
    ("WEBGL_polygon_mode", Kind::Approved),
];

/// `WebGL2RenderingContext::RegisterContextExtensions`.
pub(crate) const WEBGL2: &[(&str, Kind)] = &[
    ("EXT_clip_control", Kind::Approved),
    ("EXT_color_buffer_float", Kind::Approved),
    ("EXT_color_buffer_half_float", Kind::Approved),
    ("EXT_conservative_depth", Kind::Approved),
    ("EXT_depth_clamp", Kind::Approved),
    ("EXT_disjoint_timer_query_webgl2", Kind::TimerQuery),
    ("EXT_float_blend", Kind::Approved),
    ("EXT_polygon_offset_clamp", Kind::Approved),
    ("EXT_render_snorm", Kind::Approved),
    ("EXT_texture_compression_bptc", Kind::Approved),
    ("EXT_texture_compression_rgtc", Kind::Approved),
    ("EXT_texture_filter_anisotropic", Kind::Approved),
    ("EXT_texture_mirror_clamp_to_edge", Kind::Approved),
    ("EXT_texture_norm16", Kind::Approved),
    ("KHR_parallel_shader_compile", Kind::Approved),
    ("NV_shader_noperspective_interpolation", Kind::Approved),
    ("OES_draw_buffers_indexed", Kind::Approved),
    ("OES_sample_variables", Kind::Approved),
    ("OES_shader_multisample_interpolation", Kind::Approved),
    ("OES_texture_float_linear", Kind::Approved),
    ("OVR_multiview2", Kind::Approved),
    ("WEBGL_blend_func_extended", Kind::Approved),
    ("WEBGL_clip_cull_distance", Kind::Approved),
    ("WEBGL_compressed_texture_astc", Kind::Approved),
    ("WEBGL_compressed_texture_etc", Kind::Approved),
    ("WEBGL_compressed_texture_etc1", Kind::Approved),
    ("WEBGL_compressed_texture_pvrtc", Kind::Approved),
    ("WEBGL_compressed_texture_s3tc", Kind::Approved),
    ("WEBGL_compressed_texture_s3tc_srgb", Kind::Approved),
    ("WEBGL_debug_renderer_info", Kind::Approved),
    ("WEBGL_debug_shaders", Kind::Approved),
    ("WEBGL_draw_instanced_base_vertex_base_instance", Kind::Draft),
    ("WEBGL_lose_context", Kind::Approved),
    ("WEBGL_multi_draw", Kind::Approved),
    ("WEBGL_multi_draw_instanced_base_vertex_base_instance", Kind::Draft),
    ("WEBGL_polygon_mode", Kind::Approved),
    ("WEBGL_provoking_vertex", Kind::Approved),
    ("WEBGL_render_shared_exponent", Kind::Approved),
    ("WEBGL_shader_pixel_local_storage", Kind::Draft),
    ("WEBGL_stencil_texturing", Kind::Approved),
];

/// Контекст для правил `FeatureInfo`.
#[derive(Clone, Copy)]
pub(crate) struct ContextInfo {
    /// `CONTEXT_TYPE_WEBGL2` (иначе `WEBGL1`).
    pub(crate) webgl2: bool,
    /// Версия ES контекста ANGLE (`gl::GLVersionInfo`).
    pub(crate) es: (u32, u32),
}

impl ContextInfo {
    pub(crate) fn new(gl: &Angle, webgl2: bool) -> Result<ContextInfo, Error> {
        // "OpenGL ES 3.0.0 (ANGLE …)" — как `GLVersionInfo::ParseVersionString`.
        let v = gl.get_string(GL_VERSION);
        let num = v.strip_prefix("OpenGL ES ").and_then(|r| r.split(' ').next()).unwrap_or("");
        let mut it = num.split('.').map(|x| x.parse::<u32>());
        match (it.next(), it.next()) {
            (Some(Ok(major)), Some(Ok(minor))) => Ok(ContextInfo { webgl2, es: (major, minor) }),
            _ => Err(Error::Backend(format!("cannot parse GL_VERSION: {v:?}"))),
        }
    }

    fn es3(&self) -> bool {
        self.es.0 >= 3
    }
}

type Set = BTreeSet<String>;

fn split(s: &str) -> Set {
    s.split(' ').filter(|e| !e.is_empty()).map(String::from).collect()
}

/// Что клиент командного буфера знает о расширениях (`blink::Extensions3DUtil` поверх декодера).
pub(crate) struct Util {
    info: ContextInfo,
    /// `GL_EXTENSIONS` ANGLE.
    angle: Set,
    /// `GL_EXTENSIONS` декодера (`FeatureInfo`).
    enabled: Set,
    /// `GetRequestableExtensionsCHROMIUM`.
    requestable: Set,
}

impl Util {
    /// Инициализация декодера: запрос обязательных и необязательных расширений (каждое — если
    /// ANGLE его предлагает), затем наборы для клиента.
    pub(crate) fn init(gl: &Angle, info: ContextInfo) -> Util {
        let requestable = split(&gl.get_string(GL_REQUESTABLE_EXTENSIONS_ANGLE));
        for e in REQUIRED.iter().chain(OPTIONAL) {
            if requestable.contains(*e) {
                gl.request_extension(e);
            }
        }
        let mut util = Util { info, angle: Set::new(), enabled: Set::new(), requestable: Set::new() };
        util.reload(gl);
        util
    }

    /// `FeatureInfo::ForceReinitialize` + `BuildRequestableExtensionString` +
    /// `Extensions3DUtil::InitializeExtensions`.
    fn reload(&mut self, gl: &Angle) {
        self.angle = split(&gl.get_string(GL_EXTENSIONS));
        self.enabled = feature_info(gl, &self.angle, self.info);
        let angle_requestable = split(&gl.get_string(GL_REQUESTABLE_EXTENSIONS_ANGLE));
        self.requestable =
            VALID_REQUESTABLE.iter().filter(|e| angle_requestable.contains(**e)).map(|e| e.to_string()).collect();
    }

    /// `Extensions3DUtil::SupportsExtension`.
    pub(crate) fn supports(&self, name: &str) -> bool {
        self.enabled.contains(name) || self.requestable.contains(name)
    }

    /// `Extensions3DUtil::IsExtensionEnabled`.
    pub(crate) fn is_enabled(&self, name: &str) -> bool {
        self.enabled.contains(name)
    }

    /// `GL_EXTENSIONS` ANGLE.
    pub(crate) fn angle_has(&self, name: &str) -> bool {
        self.angle.contains(name)
    }

    /// `Extensions3DUtil::EnsureExtensionEnabled`. Результат — как в Blink (включено ли имя у
    /// клиента; для имён, которые `FeatureInfo` переименовывает, это `false` и в Chrome). Ошибка —
    /// если ANGLE предложила расширение, но после запроса его не включила.
    pub(crate) fn ensure(&mut self, gl: &Angle, name: &str) -> Result<bool, Error> {
        if self.enabled.contains(name) {
            return Ok(true);
        }
        if self.requestable.contains(name) {
            gl.request_extension(name);
            self.reload(gl);
            if !self.angle.contains(name) {
                return Err(Error::Backend(format!("ANGLE did not enable requested {name}")));
            }
        }
        Ok(self.enabled.contains(name))
    }

    /// `Supported()` расширения Blink.
    pub(crate) fn supported(&self, ext: &str) -> bool {
        let s = |n: &str| self.supports(n);
        match ext {
            "WEBGL_debug_renderer_info" | "WEBGL_lose_context" => true,
            "EXT_blend_minmax" => s("GL_EXT_blend_minmax"),
            "EXT_color_buffer_half_float" => s("GL_OES_texture_half_float") && s("GL_EXT_color_buffer_half_float"),
            "EXT_disjoint_timer_query" | "EXT_disjoint_timer_query_webgl2" => s("GL_EXT_disjoint_timer_query"),
            "EXT_sRGB" => s("GL_EXT_sRGB"),
            "EXT_texture_norm16" => s("GL_EXT_texture_norm16"),
            "WEBGL_blend_func_extended" => s("GL_EXT_blend_func_extended"),
            "WEBGL_clip_cull_distance" => s("GL_ANGLE_clip_cull_distance"),
            "WEBGL_color_buffer_float" => s("GL_OES_texture_float") && s("GL_CHROMIUM_color_buffer_float_rgba"),
            "WEBGL_compressed_texture_astc" => s("GL_KHR_texture_compression_astc_ldr"),
            "WEBGL_compressed_texture_etc" => s("GL_ANGLE_compressed_texture_etc"),
            "WEBGL_compressed_texture_etc1" => s("GL_OES_compressed_ETC1_RGB8_texture"),
            "WEBGL_compressed_texture_pvrtc" => s("GL_IMG_texture_compression_pvrtc"),
            "WEBGL_compressed_texture_s3tc" => {
                s("GL_EXT_texture_compression_s3tc")
                    || ((s("GL_EXT_texture_compression_dxt1") || s("GL_ANGLE_texture_compression_dxt1"))
                        && s("GL_ANGLE_texture_compression_dxt3")
                        && s("GL_ANGLE_texture_compression_dxt5"))
            }
            "WEBGL_compressed_texture_s3tc_srgb" => s("GL_EXT_texture_compression_s3tc_srgb"),
            "WEBGL_debug_shaders" => s("GL_ANGLE_translated_shader_source"),
            "WEBGL_depth_texture" => s("GL_OES_packed_depth_stencil") && s("GL_CHROMIUM_depth_texture"),
            "WEBGL_draw_buffers" => s("GL_EXT_draw_buffers"),
            "WEBGL_draw_instanced_base_vertex_base_instance" => s("GL_WEBGL_draw_instanced_base_vertex_base_instance"),
            "WEBGL_multi_draw" => {
                s("GL_WEBGL_multi_draw") || (s("GL_ANGLE_multi_draw") && s("GL_ANGLE_instanced_arrays"))
            }
            "WEBGL_multi_draw_instanced_base_vertex_base_instance" => {
                s("GL_WEBGL_multi_draw_instanced_base_vertex_base_instance")
            }
            "WEBGL_polygon_mode" => s("GL_ANGLE_polygon_mode"),
            "WEBGL_provoking_vertex" => s("GL_ANGLE_provoking_vertex"),
            "WEBGL_render_shared_exponent" => s("GL_QCOM_render_shared_exponent"),
            "WEBGL_shader_pixel_local_storage" => s("GL_ANGLE_shader_pixel_local_storage"),
            "WEBGL_stencil_texturing" => s("GL_ANGLE_stencil_texturing"),
            // Остальные проверяют одно имя GL того же вида: `OES_x` → `GL_OES_x`.
            other => s(&format!("GL_{other}")),
        }
    }
}

/// Что делает конструктор расширения Blink: какие имена GL он включает (`EnsureExtensionEnabled`,
/// по порядку) и какие расширения WebGL включает следом (`EnableExtensionIfSupported`).
/// `implies_if_first` — только если первое `Ensure` вернуло `true` (`OESTextureFloat`).
pub(crate) struct Ctor {
    pub(crate) ensure: Vec<String>,
    pub(crate) implies: &'static [&'static str],
    pub(crate) implies_if_first: bool,
}

pub(crate) fn ctor(ext: &str, webgl2: bool) -> Ctor {
    let (ensure, implies, implies_if_first): (Vec<&str>, &'static [&'static str], bool) = match ext {
        "WEBGL_debug_renderer_info" | "WEBGL_lose_context" => (vec![], &[], false),
        "EXT_color_buffer_float" => (vec!["GL_EXT_color_buffer_float"], &["EXT_float_blend"], false),
        "EXT_disjoint_timer_query_webgl2" => (vec!["GL_EXT_disjoint_timer_query_webgl2"], &[], false),
        "OES_texture_float" => (vec!["GL_OES_texture_float"], &["WEBGL_color_buffer_float", "EXT_float_blend"], true),
        "OES_texture_half_float" => (vec!["GL_OES_texture_half_float", "GL_EXT_color_buffer_half_float"], &[], false),
        "WEBGL_color_buffer_float" => (
            vec!["GL_CHROMIUM_color_buffer_float_rgba", "GL_CHROMIUM_color_buffer_float_rgb"],
            &["EXT_float_blend"],
            false,
        ),
        "WEBGL_compressed_texture_astc" => {
            (vec!["GL_KHR_texture_compression_astc_ldr", "GL_KHR_texture_compression_astc_hdr"], &[], false)
        }
        "WEBGL_compressed_texture_s3tc" => (
            vec![
                "GL_EXT_texture_compression_s3tc",
                "GL_EXT_texture_compression_dxt1",
                "GL_ANGLE_texture_compression_dxt1",
                "GL_ANGLE_texture_compression_dxt3",
                "GL_ANGLE_texture_compression_dxt5",
            ],
            &[],
            false,
        ),
        "WEBGL_depth_texture" => (vec!["GL_CHROMIUM_depth_texture"], &[], false),
        "WEBGL_multi_draw" => (
            vec!["GL_WEBGL_multi_draw", "GL_ANGLE_multi_draw"],
            if webgl2 { &[] } else { &["ANGLE_instanced_arrays"] },
            false,
        ),
        _ => return Ctor { ensure: supported_names(ext), implies: &[], implies_if_first: false },
    };
    Ctor { ensure: ensure.into_iter().map(String::from).collect(), implies, implies_if_first }
}

/// Конструкторы с одним `EnsureExtensionEnabled` того же имени, что проверяет `Supported()`.
fn supported_names(ext: &str) -> Vec<String> {
    let gl = match ext {
        "EXT_color_buffer_half_float" => "GL_EXT_color_buffer_half_float",
        "WEBGL_blend_func_extended" => "GL_EXT_blend_func_extended",
        "WEBGL_clip_cull_distance" => "GL_ANGLE_clip_cull_distance",
        "WEBGL_compressed_texture_etc" => "GL_ANGLE_compressed_texture_etc",
        "WEBGL_compressed_texture_etc1" => "GL_OES_compressed_ETC1_RGB8_texture",
        "WEBGL_compressed_texture_pvrtc" => "GL_IMG_texture_compression_pvrtc",
        "WEBGL_compressed_texture_s3tc_srgb" => "GL_EXT_texture_compression_s3tc_srgb",
        "WEBGL_debug_shaders" => "GL_ANGLE_translated_shader_source",
        "WEBGL_draw_buffers" => "GL_EXT_draw_buffers",
        "WEBGL_polygon_mode" => "GL_ANGLE_polygon_mode",
        "WEBGL_provoking_vertex" => "GL_ANGLE_provoking_vertex",
        "WEBGL_render_shared_exponent" => "GL_QCOM_render_shared_exponent",
        "WEBGL_stencil_texturing" => "GL_ANGLE_stencil_texturing",
        other => return vec![format!("GL_{other}")],
    };
    vec![gl.to_string()]
}

// Перечисления для проб `FeatureInfo`.
const GL_FRAMEBUFFER: u32 = 0x8D40;
const GL_FRAMEBUFFER_BINDING: u32 = 0x8CA6;
const GL_READ_FRAMEBUFFER_BINDING: u32 = 0x8CAA;
const GL_TEXTURE_BINDING_2D: u32 = 0x8069;
const GL_FRAMEBUFFER_COMPLETE: u32 = 0x8CD5;
const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
const GL_DEPTH_ATTACHMENT: u32 = 0x8D00;
const GL_DEPTH_STENCIL_ATTACHMENT: u32 = 0x821A;
const GL_MAX_DRAW_BUFFERS: u32 = 0x8824;
const GL_MAX_COLOR_ATTACHMENTS: u32 = 0x8CDF;
const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
const GL_NEAREST: i32 = 0x2600;
const GL_NONE: u32 = 0;
const GL_RGBA: u32 = 0x1908;
const GL_RGB: u32 = 0x1907;
const GL_RED: u32 = 0x1903;
const GL_RG: u32 = 0x8227;
const GL_UNSIGNED_BYTE: u32 = 0x1401;
const GL_UNSIGNED_INT: u32 = 0x1405;
const GL_FLOAT: u32 = 0x1406;
const GL_HALF_FLOAT: u32 = 0x140B;
const GL_UNSIGNED_INT_24_8: u32 = 0x84FA;
const GL_DEPTH_COMPONENT: u32 = 0x1902;
const GL_DEPTH_STENCIL: u32 = 0x84F9;
const GL_DEPTH24_STENCIL8: u32 = 0x88F0;
const GL_RGBA32F: u32 = 0x8814;
const GL_RGB32F: u32 = 0x8815;
const GL_RGBA16F: u32 = 0x881A;
const GL_R16F: u32 = 0x822D;
const GL_RG16F: u32 = 0x822F;
const GL_R32F: u32 = 0x822E;
const GL_RG32F: u32 = 0x8230;
const GL_R11F_G11F_B10F: u32 = 0x8C3A;

fn int(gl: &Angle, pname: u32) -> i32 {
    gl.get(Get::Int(pname))[0] as i32
}

/// `FeatureInfo::InitializeFeatures` для decoder passthrough без запрещённых возможностей и без
/// обходов драйвера (у SwiftShader их нет): имена GL, которые спрашивает Blink, при данных
/// расширениях ANGLE `x`. Номера строк — `feature_info.cc` Chrome 157.
pub(crate) fn feature_info(gl: &Angle, x: &Set, info: ContextInfo) -> Set {
    let has = |e: &str| x.contains(e);
    let es3 = info.es3();
    let mut out = Set::new();
    let mut add = |e: &str| {
        out.insert(e.to_string());
    };
    // 579–593.
    add("GL_OES_vertex_array_object");
    if has("GL_ANGLE_translated_shader_source") {
        add("GL_ANGLE_translated_shader_source");
    }
    // 597–650: S3TC отдаётся именами ANGLE_dxt*.
    let have_s3tc = has("GL_EXT_texture_compression_s3tc");
    if has("GL_EXT_texture_compression_dxt1") || has("GL_ANGLE_texture_compression_dxt1") || have_s3tc {
        add("GL_ANGLE_texture_compression_dxt1");
    }
    if have_s3tc || has("GL_ANGLE_texture_compression_dxt3") {
        add("GL_ANGLE_texture_compression_dxt3");
    }
    if have_s3tc || has("GL_ANGLE_texture_compression_dxt5") {
        add("GL_ANGLE_texture_compression_dxt5");
    }
    // 653–710.
    for e in ["GL_EXT_texture_compression_bptc", "GL_EXT_texture_compression_rgtc"] {
        if has(e) {
            add(e);
        }
    }
    if has("GL_KHR_texture_compression_astc_ldr") {
        add("GL_KHR_texture_compression_astc_ldr");
        if has("GL_KHR_texture_compression_astc_hdr") {
            add("GL_KHR_texture_compression_astc_hdr");
        }
    }
    // 742–747.
    if has("GL_EXT_texture_filter_anisotropic") {
        add("GL_EXT_texture_filter_anisotropic");
    }
    // 759–800.
    let depth_texture = has("GL_OES_depth_texture") || has("GL_ANGLE_depth_texture");
    if depth_texture {
        add("GL_CHROMIUM_depth_texture");
    }
    let mut depth_stencil_texture_format = GL_NONE;
    if has("GL_EXT_packed_depth_stencil") || has("GL_OES_packed_depth_stencil") || es3 {
        add("GL_OES_packed_depth_stencil");
        if depth_texture {
            depth_stencil_texture_format = if es3 { GL_DEPTH24_STENCIL8 } else { GL_DEPTH_STENCIL };
        }
    }
    // 828–850.
    if es3 || has("GL_OES_element_index_uint") {
        add("GL_OES_element_index_uint");
    }
    if has("GL_OES_draw_buffers_indexed") {
        add("GL_OES_draw_buffers_indexed");
    }
    if es3 || has("GL_OES_fbo_render_mipmap") || has("GL_EXT_framebuffer_object") {
        add("GL_OES_fbo_render_mipmap");
    }
    // 856–863: только WebGL1/ES2.
    if (es3 || has("GL_OES_rgb8_rgba8")) && has("GL_EXT_sRGB") && !info.webgl2 {
        add("GL_EXT_sRGB");
    }
    // 902–907.
    if has("GL_NV_sRGB_formats") || has("GL_EXT_texture_compression_s3tc_srgb") {
        add("GL_EXT_texture_compression_s3tc_srgb");
    }
    // 1038–1041.
    if has("GL_EXT_disjoint_timer_query") {
        add("GL_EXT_disjoint_timer_query");
    }
    // 1057: InitializeFloatAndHalfFloatFeatures (1717–1930).
    float_features(gl, x, info, &mut add);
    // 1107–1110.
    if es3 || has("GL_OES_standard_derivatives") {
        add("GL_OES_standard_derivatives");
    }
    // 1145–1163 (ANGLE: `is_angle`, поэтому ETC — только если ANGLE его даёт).
    for e in ["GL_OES_compressed_ETC1_RGB8_texture", "GL_ANGLE_compressed_texture_etc", "GL_IMG_texture_compression_pvrtc"]
    {
        if has(e) {
            add(e);
        }
    }
    // 1259: EnableANGLEInstancedArrayIfPossible.
    let instanced = has("GL_ANGLE_instanced_arrays") || es3;
    if instanced {
        add("GL_ANGLE_instanced_arrays");
    }
    // 1261–1283: WEBGL_draw_buffers только для WebGL1, после пробы буфера кадра.
    let es2_draw_buffers = has("GL_EXT_draw_buffers") || (es3 && has("GL_NV_draw_buffers"));
    if es2_draw_buffers
        && !info.webgl2
        && draw_buffers_probe(gl, depth_texture.then_some(GL_DEPTH_COMPONENT), depth_stencil_texture_format)
    {
        add("GL_EXT_draw_buffers");
    }
    // 1316–1333.
    if es3 || has("GL_EXT_blend_minmax") {
        add("GL_EXT_blend_minmax");
    }
    for e in ["GL_EXT_frag_depth", "GL_EXT_shader_texture_lod"] {
        if has(e) {
            add(e);
        }
    }
    // 1424–1431.
    if info.webgl2 && has("GL_EXT_texture_norm16") {
        add("GL_EXT_texture_norm16");
    }
    // 1489–1495, 1551–1560, 1575 (EnableWEBGLMultiDrawIfPossible), 1620–1697: passthrough
    // отдаёт эти имена, если их даёт ANGLE.
    for e in [
        "GL_EXT_blend_func_extended",
        "GL_OVR_multiview2",
        "GL_KHR_parallel_shader_compile",
        "GL_ANGLE_provoking_vertex",
        "GL_ANGLE_clip_cull_distance",
        "GL_ANGLE_polygon_mode",
        "GL_ANGLE_stencil_texturing",
        "GL_EXT_clip_control",
        "GL_EXT_conservative_depth",
        "GL_EXT_depth_clamp",
        "GL_EXT_polygon_offset_clamp",
        "GL_EXT_render_snorm",
        "GL_EXT_texture_mirror_clamp_to_edge",
        "GL_NV_shader_noperspective_interpolation",
        "GL_OES_sample_variables",
        "GL_OES_shader_multisample_interpolation",
        "GL_QCOM_render_shared_exponent",
    ] {
        if has(e) {
            add(e);
        }
    }
    if has("GL_ANGLE_multi_draw") && instanced {
        add("GL_WEBGL_multi_draw");
    }
    out
}

/// `FeatureInfo::InitializeFloatAndHalfFloatFeatures`.
fn float_features(gl: &Angle, x: &Set, info: ContextInfo, add: &mut impl FnMut(&str)) {
    let has = |e: &str| x.contains(e);
    let enable_es3 = info.webgl2;
    let mut ext_color_buffer_float = has("GL_EXT_color_buffer_float");
    let mut ext_color_buffer_half_float = has("GL_EXT_color_buffer_half_float");
    let texture_float = has("GL_OES_texture_float");
    let may_enable_chromium_color_buffer_float = texture_float && ext_color_buffer_float;
    for e in ["GL_OES_texture_float", "GL_OES_texture_float_linear", "GL_OES_texture_half_float"] {
        if has(e) {
            add(e);
        }
    }
    if has("GL_OES_texture_half_float_linear") {
        add("GL_OES_texture_half_float_linear");
    }
    let mut had_native = false;
    for e in ["GL_CHROMIUM_color_buffer_float_rgb", "GL_CHROMIUM_color_buffer_float_rgba"] {
        if has(e) {
            had_native = true;
            add(e);
        }
    }
    if info.es >= (3, 2) || has("GL_EXT_float_blend") {
        add("GL_EXT_float_blend");
    }
    if may_enable_chromium_color_buffer_float && !had_native {
        let probe = color_buffer_float_probe(gl, enable_es3, !info.webgl2 && info.es3() && !ext_color_buffer_half_float);
        if let Some(full) = probe.full_float {
            ext_color_buffer_float = full;
        }
        if let Some(half) = probe.half_float {
            ext_color_buffer_half_float = half;
        }
        if probe.rgba {
            add("GL_CHROMIUM_color_buffer_float_rgba");
        }
        if probe.rgb {
            add("GL_CHROMIUM_color_buffer_float_rgb");
        }
    }
    if ext_color_buffer_float && enable_es3 {
        add("GL_EXT_color_buffer_float");
    }
    if ext_color_buffer_half_float {
        add("GL_EXT_color_buffer_half_float");
    }
}

pub(crate) struct FloatProbe {
    pub(crate) rgba: bool,
    rgb: bool,
    pub(crate) full_float: Option<bool>,
    half_float: Option<bool>,
}

/// Привязки страницы, которые меняют пробы: буферы кадра, текстура 2D текущего блока, у WebGL2 ещё
/// отдельная привязка чтения и `PIXEL_UNPACK_BUFFER` (с ним `texImage2D` с `NULL` читал бы из буфера).
struct Bindings {
    framebuffer: u32,
    texture: u32,
    /// `(READ_FRAMEBUFFER, PIXEL_UNPACK_BUFFER)` WebGL2.
    webgl2: Option<(u32, u32)>,
}

impl Bindings {
    /// Запоминает привязки и отвязывает `PIXEL_UNPACK_BUFFER`.
    fn take(gl: &Angle, webgl2: bool) -> Bindings {
        let get = |p| int(gl, p) as u32;
        let webgl2 = webgl2.then(|| (get(GL_READ_FRAMEBUFFER_BINDING), get(GL_PIXEL_UNPACK_BUFFER_BINDING)));
        if webgl2.is_some() {
            gl.bind_buffer(GL_PIXEL_UNPACK_BUFFER, 0);
        }
        Bindings { framebuffer: get(GL_FRAMEBUFFER_BINDING), texture: get(GL_TEXTURE_BINDING_2D), webgl2 }
    }

    fn restore(self, gl: &Angle) {
        gl.bind_framebuffer(GL_FRAMEBUFFER, self.framebuffer);
        if let Some((read, unpack)) = self.webgl2 {
            gl.bind_framebuffer(GL_READ_FRAMEBUFFER, read);
            gl.bind_buffer(GL_PIXEL_UNPACK_BUFFER, unpack);
        }
        gl.bind_texture_2d(self.texture);
    }
}

/// Проба 1849–1925: полны ли буферы кадра с плавающей точкой. Привязки восстанавливаются.
pub(crate) fn color_buffer_float_probe(gl: &Angle, enable_es3: bool, probe_half: bool) -> FloatProbe {
    let bindings = Bindings::take(gl, enable_es3);
    let width = 16;
    let tex = gl.gen_texture();
    let fb = gl.gen_framebuffer();
    gl.bind_texture_2d(tex);
    gl.tex_parameter_2d(GL_TEXTURE_MIN_FILTER, GL_NEAREST);
    gl.tex_image_2d_empty(GL_RGBA32F, width, width, GL_RGBA, GL_FLOAT);
    gl.bind_framebuffer(GL_FRAMEBUFFER, fb);
    gl.framebuffer_texture(GL_COLOR_ATTACHMENT0, tex, 0);
    let rgba = gl.check_framebuffer_status(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE;
    gl.tex_image_2d_empty(GL_RGB32F, width, width, GL_RGB, GL_FLOAT);
    let rgb = gl.check_framebuffer_status(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE;
    let mut full_float = None;
    if rgba && enable_es3 {
        let mut full = true;
        for (internal, format) in [
            (GL_R16F, GL_RED),
            (GL_RG16F, GL_RG),
            (GL_RGBA16F, GL_RGBA),
            (GL_R32F, GL_RED),
            (GL_RG32F, GL_RG),
            (GL_R11F_G11F_B10F, GL_RGB),
        ] {
            gl.tex_image_2d_empty(internal, width, width, format, GL_FLOAT);
            full &= gl.check_framebuffer_status(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE;
        }
        full_float = Some(full);
    }
    let mut half_float = None;
    if probe_half {
        gl.tex_image_2d_empty(GL_RGBA16F, width, width, GL_RGBA, GL_HALF_FLOAT);
        half_float = Some(gl.check_framebuffer_status(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE);
    }
    gl.delete_framebuffer(fb);
    gl.delete_texture(tex);
    bindings.restore(gl);
    FloatProbe { rgba, rgb, full_float, half_float }
}

/// `IsWebGLDrawBuffersSupported` (96–200) для контекста WebGL-совместимости. Привязки
/// восстанавливаются.
fn draw_buffers_probe(gl: &Angle, depth_format: Option<u32>, depth_stencil_format: u32) -> bool {
    let max_draw_buffers = int(gl, GL_MAX_DRAW_BUFFERS);
    let max_color_attachments = int(gl, GL_MAX_COLOR_ATTACHMENTS);
    if max_draw_buffers < 4 || max_color_attachments < 4 {
        return false;
    }
    let bindings = Bindings::take(gl, false);
    let fbo = gl.gen_framebuffer();
    gl.bind_framebuffer(GL_FRAMEBUFFER, fbo);
    let mut depth_stencil = 0;
    if depth_stencil_format != GL_NONE {
        depth_stencil = gl.gen_texture();
        gl.bind_texture_2d(depth_stencil);
        gl.tex_image_2d_empty(depth_stencil_format, 1, 1, GL_DEPTH_STENCIL, GL_UNSIGNED_INT_24_8);
    }
    let mut depth = 0;
    if let Some(format) = depth_format {
        depth = gl.gen_texture();
        gl.bind_texture_2d(depth);
        gl.tex_image_2d_empty(format, 1, 1, GL_DEPTH_COMPONENT, GL_UNSIGNED_INT);
    }
    let complete = || gl.check_framebuffer_status(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE;
    let max_allowed = max_draw_buffers.min(max_color_attachments) as u32;
    let colors: Vec<u32> = (0..max_allowed).map(|_| gl.gen_texture()).collect();
    let mut result = true;
    for (i, &color) in colors.iter().enumerate() {
        gl.bind_texture_2d(color);
        gl.tex_image_2d_empty(GL_RGBA, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE);
        gl.framebuffer_texture(GL_COLOR_ATTACHMENT0 + i as u32, color, 0);
        if !complete() {
            result = false;
            break;
        }
        if depth != 0 {
            gl.framebuffer_texture(GL_DEPTH_ATTACHMENT, depth, 0);
            if !complete() {
                result = false;
                break;
            }
            gl.framebuffer_texture(GL_DEPTH_ATTACHMENT, 0, 0);
        }
        if depth_stencil != 0 {
            gl.framebuffer_texture(GL_DEPTH_STENCIL_ATTACHMENT, depth_stencil, 0);
            if !complete() {
                result = false;
                break;
            }
            gl.framebuffer_texture(GL_DEPTH_STENCIL_ATTACHMENT, 0, 0);
        }
    }
    bindings.restore(gl);
    gl.delete_framebuffer(fbo);
    for t in colors.into_iter().chain([depth, depth_stencil]) {
        if t != 0 {
            gl.delete_texture(t);
        }
    }
    result
}
