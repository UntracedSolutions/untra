//! Класс карты (ADR 159): что объявить странице, если профиль описывает настоящую видеокарту, а
//! рисует ANGLE + SwiftShader. Объявляется худшее из профиля и рендерера; всё, что от профиля
//! осталось не полностью, перечислено в [`Declared::reduced`]. Функции здесь чистые: умения
//! рендерера — таблица, её сверяет с загруженным ANGLE `Backend::check_abilities`.

use crate::{ApiConfig, GpuConfig, Precision, Precisions, Value, Version, consts as c};

/// Какой контекст WebGL у профиля.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextClass {
    /// Профиль описывает сам рендерер: строгая сверка, [`crate::Backend::create_context`].
    SwiftShader,
    /// Настоящая видеокарта: [`crate::Backend::create_card_context`].
    Card,
}

/// Единственное место выбора контекста; `None` — `getContext` даёт `null`. `gpu_class` профиля —
/// имя и «растр Graphite»: `nogpu` — без контекста, растр Graphite — карта, строка рендерера тут не
/// важна (её может задать пользователь). Остальное, в том числе без класса, — прежнее правило:
/// SwiftShader узнаётся по строке, иначе `null`.
pub fn context_class(gpu_class: Option<(&str, bool)>, unmasked_renderer: Option<&str>) -> Option<ContextClass> {
    match gpu_class {
        Some(("nogpu", _)) => None,
        Some((_, true)) => Some(ContextClass::Card),
        _ => unmasked_renderer?.contains(crate::SWIFTSHADER_DEVICE).then_some(ContextClass::SwiftShader),
    }
}

/// Значение профиля, которое странице объявлено не полностью.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reduced {
    /// `webgl` или `webgl2`.
    pub api: &'static str,
    /// Параметр, расширение, `getShaderPrecisionFormat(…)` или `getContext`.
    pub name: String,
    pub profile: String,
    /// `None` — не объявляется совсем.
    pub declared: Option<String>,
}

/// Описание карты для страницы. `None` у API — контекста нет: объявленный предел ниже минимума Chrome.
#[derive(Debug, Clone, PartialEq)]
pub struct Declared {
    pub webgl1: Option<ApiConfig>,
    pub webgl2: Option<ApiConfig>,
    pub reduced: Vec<Reduced>,
}

/// Как прочитать предел у GL; от этого зависит и вид [`Value`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Read {
    Int,
    Int64,
    Float,
    Int2,
    Float2,
}

/// Какое значение не превышает умений обоих.
#[derive(Clone, Copy)]
enum Fit {
    /// Меньшее (`MAX_*`).
    Low,
    /// Большее (`MIN_*`, выравнивание).
    High,
    /// Пересечение диапазонов `[min, max]`.
    Range,
}

/// Предел устройства: имя, перечисление, чтение, правило, умения рендерера в WebGL1 и WebGL2
/// (пусто — в этом API параметра нет).
pub(crate) struct Limit {
    pub(crate) name: &'static str,
    pub(crate) pname: u32,
    pub(crate) read: Read,
    fit: Fit,
    webgl1: &'static [f64],
    webgl2: &'static [f64],
}

impl Limit {
    pub(crate) fn renderer(&self, version: Version) -> &'static [f64] {
        if version == Version::WebGl2 { self.webgl2 } else { self.webgl1 }
    }
}

const fn row(name: &'static str, pname: u32, read: Read, fit: Fit, webgl1: &'static [f64], webgl2: &'static [f64]) -> Limit {
    Limit { name, pname, read, fit, webgl1, webgl2 }
}

/// Пределы ANGLE + SwiftShader (`tests/chrome/swiftshader-params.json`).
#[rustfmt::skip]
pub(crate) const LIMITS: &[Limit] = {
    use Fit::*;
    use Read::*;
    &[
        row("ALIASED_LINE_WIDTH_RANGE", c::ALIASED_LINE_WIDTH_RANGE, Float2, Range, &[1.0, 1.0], &[1.0, 1.0]),
        row("ALIASED_POINT_SIZE_RANGE", c::ALIASED_POINT_SIZE_RANGE, Float2, Range, &[1.0, 1023.0], &[1.0, 1023.0]),
        row("MAX_COMBINED_TEXTURE_IMAGE_UNITS", c::MAX_COMBINED_TEXTURE_IMAGE_UNITS, Int, Low, &[64.0], &[64.0]),
        row("MAX_CUBE_MAP_TEXTURE_SIZE", c::MAX_CUBE_MAP_TEXTURE_SIZE, Int, Low, &[16384.0], &[16384.0]),
        row("MAX_FRAGMENT_UNIFORM_VECTORS", c::MAX_FRAGMENT_UNIFORM_VECTORS, Int, Low, &[4096.0], &[4096.0]),
        row("MAX_RENDERBUFFER_SIZE", c::MAX_RENDERBUFFER_SIZE, Int, Low, &[8192.0], &[8192.0]),
        row("MAX_TEXTURE_IMAGE_UNITS", c::MAX_TEXTURE_IMAGE_UNITS, Int, Low, &[32.0], &[32.0]),
        row("MAX_TEXTURE_MAX_ANISOTROPY_EXT", c::MAX_TEXTURE_MAX_ANISOTROPY_EXT, Float, Low, &[16.0], &[16.0]),
        row("MAX_TEXTURE_SIZE", c::MAX_TEXTURE_SIZE, Int, Low, &[8192.0], &[8192.0]),
        row("MAX_VARYING_VECTORS", c::MAX_VARYING_VECTORS, Int, Low, &[31.0], &[31.0]),
        row("MAX_VERTEX_ATTRIBS", c::MAX_VERTEX_ATTRIBS, Int, Low, &[16.0], &[16.0]),
        row("MAX_VERTEX_TEXTURE_IMAGE_UNITS", c::MAX_VERTEX_TEXTURE_IMAGE_UNITS, Int, Low, &[32.0], &[32.0]),
        row("MAX_VERTEX_UNIFORM_VECTORS", c::MAX_VERTEX_UNIFORM_VECTORS, Int, Low, &[4096.0], &[4096.0]),
        row("MAX_VIEWPORT_DIMS", c::MAX_VIEWPORT_DIMS, Int2, Low, &[8192.0, 8192.0], &[8192.0, 8192.0]),
        row("SUBPIXEL_BITS", 0x0D50, Int, Low, &[4.0], &[4.0]),
        // С расширениями (`WEBGL_draw_buffers`; в WebGL2 те же перечисления — без него).
        row("MAX_COLOR_ATTACHMENTS_WEBGL", 0x8CDF, Int, Low, &[8.0], &[]),
        row("MAX_DRAW_BUFFERS_WEBGL", 0x8824, Int, Low, &[8.0], &[]),
        row("MAX_COLOR_ATTACHMENTS", 0x8CDF, Int, Low, &[], &[8.0]),
        row("MAX_DRAW_BUFFERS", 0x8824, Int, Low, &[], &[8.0]),
        row("MAX_3D_TEXTURE_SIZE", c::MAX_3D_TEXTURE_SIZE, Int, Low, &[], &[2048.0]),
        row("MAX_ARRAY_TEXTURE_LAYERS", 0x88FF, Int, Low, &[], &[2048.0]),
        row("MAX_COMBINED_FRAGMENT_UNIFORM_COMPONENTS", 0x8A33, Int64, Low, &[], &[245760.0]),
        row("MAX_COMBINED_UNIFORM_BLOCKS", 0x8A2E, Int, Low, &[], &[60.0]),
        row("MAX_COMBINED_VERTEX_UNIFORM_COMPONENTS", 0x8A31, Int64, Low, &[], &[245760.0]),
        row("MAX_ELEMENTS_INDICES", 0x80E9, Int, Low, &[], &[2147483647.0]),
        row("MAX_ELEMENTS_VERTICES", 0x80E8, Int, Low, &[], &[2147483647.0]),
        row("MAX_ELEMENT_INDEX", 0x8D6B, Int64, Low, &[], &[1073741823.0]),
        row("MAX_FRAGMENT_INPUT_COMPONENTS", 0x9125, Int, Low, &[], &[128.0]),
        row("MAX_FRAGMENT_UNIFORM_BLOCKS", 0x8A2D, Int, Low, &[], &[14.0]),
        row("MAX_FRAGMENT_UNIFORM_COMPONENTS", 0x8B49, Int, Low, &[], &[16384.0]),
        row("MAX_PROGRAM_TEXEL_OFFSET", 0x8905, Int, Low, &[], &[7.0]),
        row("MAX_SAMPLES", c::MAX_SAMPLES, Int, Low, &[], &[4.0]),
        row("MAX_SERVER_WAIT_TIMEOUT", 0x9111, Int64, Low, &[], &[0.0]),
        row("MAX_TEXTURE_LOD_BIAS", 0x84FD, Float, Low, &[], &[15.0]),
        row("MAX_TRANSFORM_FEEDBACK_INTERLEAVED_COMPONENTS", 0x8C8A, Int, Low, &[], &[128.0]),
        row("MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS", 0x8C8B, Int, Low, &[], &[4.0]),
        row("MAX_TRANSFORM_FEEDBACK_SEPARATE_COMPONENTS", 0x8C80, Int, Low, &[], &[4.0]),
        row("MAX_UNIFORM_BLOCK_SIZE", 0x8A30, Int64, Low, &[], &[65536.0]),
        row("MAX_UNIFORM_BUFFER_BINDINGS", 0x8A2F, Int, Low, &[], &[72.0]),
        row("MAX_VARYING_COMPONENTS", 0x8B4B, Int, Low, &[], &[124.0]),
        row("MAX_VERTEX_OUTPUT_COMPONENTS", 0x9122, Int, Low, &[], &[128.0]),
        row("MAX_VERTEX_UNIFORM_BLOCKS", 0x8A2B, Int, Low, &[], &[14.0]),
        row("MAX_VERTEX_UNIFORM_COMPONENTS", 0x8B4A, Int, Low, &[], &[16384.0]),
        row("MIN_PROGRAM_TEXEL_OFFSET", 0x8904, Int, High, &[], &[-8.0]),
        row("UNIFORM_BUFFER_OFFSET_ALIGNMENT", 0x8A34, Int, High, &[], &[256.0]),
        // С расширениями WebGL2: `WEBGL_clip_cull_distance`, `OES_shader_multisample_interpolation`,
        // `OVR_multiview2`.
        row("MAX_CLIP_DISTANCES_WEBGL", 0x0D32, Int, Low, &[], &[8.0]),
        row("MAX_CULL_DISTANCES_WEBGL", 0x82F9, Int, Low, &[], &[8.0]),
        row("MAX_COMBINED_CLIP_AND_CULL_DISTANCES_WEBGL", 0x82FA, Int, Low, &[], &[16.0]),
        row("MIN_FRAGMENT_INTERPOLATION_OFFSET_OES", 0x8E5B, Float, High, &[], &[-0.5]),
        row("MAX_FRAGMENT_INTERPOLATION_OFFSET_OES", 0x8E5C, Float, Low, &[], &[0.5]),
        row("MAX_VIEWS_OVR", 0x9631, Int, Low, &[], &[4.0]),
    ]
};

/// `getSupportedExtensions()` рендерера, в порядке регистрации.
#[rustfmt::skip]
const EXTENSIONS1: &[&str] = &[
    "ANGLE_instanced_arrays", "EXT_blend_minmax", "EXT_clip_control", "EXT_color_buffer_half_float",
    "EXT_depth_clamp", "EXT_float_blend", "EXT_frag_depth", "EXT_polygon_offset_clamp",
    "EXT_shader_texture_lod", "EXT_texture_compression_bptc", "EXT_texture_compression_rgtc",
    "EXT_texture_filter_anisotropic", "EXT_texture_mirror_clamp_to_edge", "EXT_sRGB",
    "OES_element_index_uint", "OES_fbo_render_mipmap", "OES_standard_derivatives", "OES_texture_float",
    "OES_texture_float_linear", "OES_texture_half_float", "OES_texture_half_float_linear",
    "OES_vertex_array_object", "WEBGL_color_buffer_float", "WEBGL_compressed_texture_astc",
    "WEBGL_compressed_texture_etc", "WEBGL_compressed_texture_etc1", "WEBGL_compressed_texture_s3tc",
    "WEBGL_compressed_texture_s3tc_srgb", "WEBGL_debug_renderer_info", "WEBGL_debug_shaders",
    "WEBGL_depth_texture", "WEBGL_draw_buffers", "WEBGL_lose_context", "WEBGL_multi_draw", "WEBGL_polygon_mode",
];
#[rustfmt::skip]
const EXTENSIONS2: &[&str] = &[
    "EXT_clip_control", "EXT_color_buffer_float", "EXT_color_buffer_half_float", "EXT_conservative_depth",
    "EXT_depth_clamp", "EXT_float_blend", "EXT_polygon_offset_clamp", "EXT_texture_compression_bptc",
    "EXT_texture_compression_rgtc", "EXT_texture_filter_anisotropic", "EXT_texture_mirror_clamp_to_edge",
    "NV_shader_noperspective_interpolation", "OES_draw_buffers_indexed", "OES_sample_variables",
    "OES_shader_multisample_interpolation", "OES_texture_float_linear", "OVR_multiview2",
    "WEBGL_clip_cull_distance", "WEBGL_compressed_texture_astc", "WEBGL_compressed_texture_etc",
    "WEBGL_compressed_texture_etc1", "WEBGL_compressed_texture_s3tc", "WEBGL_compressed_texture_s3tc_srgb",
    "WEBGL_debug_renderer_info", "WEBGL_debug_shaders", "WEBGL_lose_context", "WEBGL_multi_draw",
    "WEBGL_polygon_mode", "WEBGL_stencil_texturing",
];

pub(crate) fn renderer_extensions(version: Version) -> &'static [&'static str] {
    if version == Version::WebGl2 { EXTENSIONS2 } else { EXTENSIONS1 }
}

/// Точности рендерера по порогу ADR 159 и его замеру. `lowp` и `mediump` хранят 32 бита, но `asin` у
/// вещественных SwiftShader считает короче, чем у `highp`, поэтому у них половинная точность; целые
/// дают те же биты, что `highp`.
pub(crate) const RENDERER_PRECISION: [Precision; 6] = [FLOAT16, FLOAT16, FLOAT32, INT32, INT32, INT32];
const FLOAT16: Precision = p(15, 15, 10);
const FLOAT32: Precision = p(127, 127, 23);
const INT32: Precision = p(31, 30, 0);

const fn p(range_min: i32, range_max: i32, precision: i32) -> Precision {
    Precision { range_min, range_max, precision }
}

/// Минимумы, без которых Chrome не создаёт контекст (`gpu/command_buffer/service/context_group.cc`
/// `ContextGroup::Initialize`): перечисление, минимум, только WebGL2.
const MINIMUMS: &[(u32, f64, bool)] = &[
    (c::MAX_RENDERBUFFER_SIZE, 512.0, false),
    (c::MAX_VERTEX_ATTRIBS, 8.0, false),
    (c::MAX_COMBINED_TEXTURE_IMAGE_UNITS, 8.0, false),
    (c::MAX_TEXTURE_SIZE, 2048.0, false),
    (c::MAX_CUBE_MAP_TEXTURE_SIZE, 256.0, false),
    (c::MAX_TEXTURE_IMAGE_UNITS, 8.0, false),
    (c::MAX_FRAGMENT_UNIFORM_VECTORS, 16.0, false),
    (c::MAX_VARYING_VECTORS, 8.0, false),
    (c::MAX_VERTEX_UNIFORM_VECTORS, 128.0, false),
    (c::MAX_3D_TEXTURE_SIZE, 256.0, true),
    (0x88FF, 256.0, true), // MAX_ARRAY_TEXTURE_LAYERS
    (0x8C8B, 4.0, true),   // MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS
    (0x8A2F, 24.0, true),  // MAX_UNIFORM_BUFFER_BINDINGS
    (0x9122, 64.0, true),  // MAX_VERTEX_OUTPUT_COMPONENTS
    (0x9125, 60.0, true),  // MAX_FRAGMENT_INPUT_COMPONENTS
    (0x8905, 7.0, true),   // MAX_PROGRAM_TEXEL_OFFSET
];

/// Что объявить странице у профиля карты `gpu`.
pub fn declare(gpu: &GpuConfig) -> Declared {
    let mut reduced = Vec::new();
    let webgl1 = declare_api(&gpu.webgl1, Version::WebGl1, &mut reduced);
    let webgl2 = declare_api(&gpu.webgl2, Version::WebGl2, &mut reduced);
    Declared { webgl1, webgl2, reduced }
}

fn declare_api(profile: &ApiConfig, version: Version, reduced: &mut Vec<Reduced>) -> Option<ApiConfig> {
    let api = if version == Version::WebGl2 { "webgl2" } else { "webgl" };
    let mut note = |name: String, profile: String, declared: Option<String>| {
        reduced.push(Reduced { api, name, profile, declared });
    };
    let limits = || LIMITS.iter().filter(|l| !l.renderer(version).is_empty());
    let mut params = Vec::new();
    for l in limits() {
        let have = l.renderer(version);
        let want = profile.params.iter().find(|(p, _)| *p == l.pname).map(|(_, v)| numbers(v)).filter(|v| v.len() == have.len());
        let fitted = want.as_deref().map_or(have.to_vec(), |w| fit(l.fit, w, have));
        if want.as_ref() != Some(&fitted) {
            note(l.name.into(), want.as_deref().map_or("not set".into(), show), Some(show(&fitted)));
        }
        params.push((l.pname, value(l.read, &fitted)));
    }
    for (pname, v) in &profile.params {
        if !limits().any(|l| l.pname == *pname) {
            note(format!("0x{pname:04X}"), show(&numbers(v)), None);
        }
    }
    let mut extensions = Vec::new();
    for e in &profile.extensions {
        if renderer_extensions(version).contains(&e.as_str()) {
            extensions.push(e.clone());
        } else {
            note(e.clone(), "supported".into(), None);
        }
    }
    let mut precisions: Precisions = profile.precisions;
    for (s, shader) in ["VERTEX_SHADER", "FRAGMENT_SHADER"].into_iter().enumerate() {
        for (i, name) in ["LOW_FLOAT", "MEDIUM_FLOAT", "HIGH_FLOAT", "LOW_INT", "MEDIUM_INT", "HIGH_INT"].into_iter().enumerate() {
            let (want, have) = (profile.precisions[s][i], RENDERER_PRECISION[i]);
            let min = p(
                want.range_min.min(have.range_min),
                want.range_max.min(have.range_max),
                want.precision.min(have.precision),
            );
            if min != want {
                let show = |p: Precision| format!("{}/{}/{}", p.range_min, p.range_max, p.precision);
                note(format!("getShaderPrecisionFormat({shader}, {name})"), show(want), Some(show(min)));
            }
            precisions[s][i] = min;
        }
    }
    for &(pname, min, webgl2_only) in MINIMUMS {
        let Some(l) = limits().find(|l| l.pname == pname && (version == Version::WebGl2 || !webgl2_only)) else { continue };
        let v = params.iter().find(|(p, _)| *p == pname).map_or(0.0, |(_, v)| numbers(v)[0]);
        if v < min {
            note("getContext".into(), format!("{} = {v}, Chrome requires {min}", l.name), None);
            return None;
        }
    }
    Some(ApiConfig { params, extensions, precisions, ..profile.clone() })
}

fn fit(rule: Fit, want: &[f64], have: &[f64]) -> Vec<f64> {
    want.iter()
        .zip(have)
        .enumerate()
        .map(|(i, (&w, &h))| match rule {
            Fit::Low => w.min(h),
            Fit::High => w.max(h),
            Fit::Range if i == 0 => w.max(h),
            Fit::Range => w.min(h),
        })
        .collect()
}

fn numbers(v: &Value) -> Vec<f64> {
    match v {
        Value::Int(x) => vec![*x as f64],
        Value::Float(x) => vec![*x],
        Value::Ints(x) => x.iter().map(|&x| f64::from(x)).collect(),
        Value::Floats(x) => x.iter().map(|&x| f64::from(x)).collect(),
        _ => Vec::new(),
    }
}

pub(crate) fn value(read: Read, v: &[f64]) -> Value {
    match read {
        Read::Int | Read::Int64 => Value::Int(v[0] as i64),
        Read::Float => Value::Float(v[0]),
        Read::Int2 => Value::Ints(v.iter().map(|&x| x as i32).collect()),
        Read::Float2 => Value::Floats(v.iter().map(|&x| x as f32).collect()),
    }
}

fn show(v: &[f64]) -> String {
    match v {
        [x] => x.to_string(),
        _ => format!("[{}]", v.iter().map(f64::to_string).collect::<Vec<_>>().join(", ")),
    }
}
