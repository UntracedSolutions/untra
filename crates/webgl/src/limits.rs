//! Описание устройства для страницы (ADR 159): пределы и точности — из профиля, даже если рендерер
//! (ANGLE + SwiftShader) умеет меньше; расширения — только те, что он умеет. Что работает не так, как
//! объявлено, перечислено в [`Declared::reduced`]. Умения рендерера — таблица, её сверяет с загруженным
//! ANGLE `Backend::check_abilities`.

use crate::ffi::{Angle, Get};
use crate::{ApiConfig, Context, GpuConfig, Precision, Value, Version, Volume, consts as c};
use crate::{GL_RENDERBUFFER_BINDING, GL_TEXTURE_2D, GL_TEXTURE_2D_ARRAY, GL_TEXTURE_3D, GL_TEXTURE_BINDING_2D, GL_TEXTURE_BINDING_CUBE_MAP, GL_TEXTURE_CUBE_MAP};

/// Какой контекст WebGL у профиля.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextClass {
    /// Профиль описывает SwiftShader: [`crate::Backend::create_context`].
    SwiftShader,
    /// Настоящая видеокарта: [`crate::Backend::create_card_context`].
    Card,
}

/// Единственное место выбора контекста; `None` — `getContext` даёт `null`. `gpu_class` профиля —
/// имя и «растр Graphite»: `nogpu` — без контекста, `swiftshader` — SwiftShader, растр Graphite — карта;
/// строка рендерера тут не важна (её может задать пользователь). Остальное, в том числе без класса, —
/// прежнее правило: SwiftShader узнаётся по строке, иначе `null`.
pub fn context_class(gpu_class: Option<(&str, bool)>, unmasked_renderer: Option<&str>) -> Option<ContextClass> {
    match gpu_class {
        Some(("nogpu", _)) => None,
        Some(("swiftshader", _)) => Some(ContextClass::SwiftShader),
        Some((_, true)) => Some(ContextClass::Card),
        _ => unmasked_renderer?.contains(crate::SWIFTSHADER_DEVICE).then_some(ContextClass::SwiftShader),
    }
}

/// Объявленное профилем, которое работает не полностью.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reduced {
    /// `webgl` или `webgl2`.
    pub api: &'static str,
    /// Параметр, расширение или `getShaderPrecisionFormat(…)`.
    pub name: String,
    /// Значение профиля: пределы и точности страница видит такими.
    pub profile: String,
    /// Что работает на деле; `None` — не работает совсем (расширение странице не объявлено).
    pub works: Option<String>,
}

/// Описание устройства для страницы.
#[derive(Debug, Clone, PartialEq)]
pub struct Declared {
    pub webgl1: ApiConfig,
    pub webgl2: ApiConfig,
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

/// Какая часть объявленного работает.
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
        row("MAX_ARRAY_TEXTURE_LAYERS", c::MAX_ARRAY_TEXTURE_LAYERS, Int, Low, &[], &[2048.0]),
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

/// Что объявить странице у профиля `gpu`.
pub fn declare(gpu: &GpuConfig) -> Declared {
    let mut reduced = Vec::new();
    let webgl1 = declare_api(&gpu.webgl1, Version::WebGl1, &mut reduced);
    let webgl2 = declare_api(&gpu.webgl2, Version::WebGl2, &mut reduced);
    Declared { webgl1, webgl2, reduced }
}

fn declare_api(profile: &ApiConfig, version: Version, reduced: &mut Vec<Reduced>) -> ApiConfig {
    let api = if version == Version::WebGl2 { "webgl2" } else { "webgl" };
    let mut note = |name: String, profile: String, works: Option<String>| {
        reduced.push(Reduced { api, name, profile, works });
    };
    let limits = || LIMITS.iter().filter(|l| !l.renderer(version).is_empty());
    let mut params = Vec::new();
    for l in limits() {
        let have = l.renderer(version);
        let want = profile.params.iter().find(|(p, _)| *p == l.pname).map(|(_, v)| numbers(v)).filter(|v| v.len() == have.len());
        // Не задан профилем — страница получает предел рендерера.
        let Some(want) = want else {
            note(l.name.into(), "not set".into(), Some(show(have)));
            continue;
        };
        let works = fit(l.fit, &want, have);
        if works != want {
            note(l.name.into(), show(&want), Some(show(&works)));
        }
        params.push((l.pname, value(l.read, &want)));
    }
    for (pname, v) in &profile.params {
        if !limits().any(|l| l.pname == *pname) {
            note(format!("0x{pname:04X}"), show(&numbers(v)), None);
        }
    }
    let (extensions, missing): (Vec<_>, Vec<_>) =
        profile.extensions.iter().cloned().partition(|e| renderer_extensions(version).contains(&e.as_str()));
    for e in missing {
        note(e, "supported".into(), None);
    }
    for (s, shader) in ["VERTEX_SHADER", "FRAGMENT_SHADER"].into_iter().enumerate() {
        for (i, name) in ["LOW_FLOAT", "MEDIUM_FLOAT", "HIGH_FLOAT", "LOW_INT", "MEDIUM_INT", "HIGH_INT"].into_iter().enumerate() {
            let (want, have) = (profile.precisions[s][i], RENDERER_PRECISION[i]);
            let works = p(
                want.range_min.min(have.range_min),
                want.range_max.min(have.range_max),
                want.precision.min(have.precision),
            );
            if works != want {
                let show = |p: Precision| format!("{}/{}/{}", p.range_min, p.range_max, p.precision);
                note(format!("getShaderPrecisionFormat({shader}, {name})"), show(want), Some(show(works)));
            }
        }
    }
    ApiConfig { params, extensions, ..profile.clone() }
}

/// Предел `name` версии `version` со значением `v` из профиля — параметр для [`ApiConfig::params`];
/// `None` — не предел устройства (состояние ведёт рендерер) или значение не той формы.
pub fn device_limit(version: Version, name: &str, v: &[f64]) -> Option<(u32, Value)> {
    let l = LIMITS.iter().find(|l| l.name == name && !l.renderer(version).is_empty())?;
    let whole = matches!(l.read, Read::Float | Read::Float2) || v.iter().all(|x| x.fract() == 0.0);
    (whole && v.len() == l.renderer(version).len()).then(|| (l.pname, value(l.read, v)))
}

/// Проверка аргументов по объявленному пределу. Рендерер может уметь меньше: значение между его пределом
/// и объявленным — `OUT_OF_MEMORY`, как при нехватке памяти, а объект страницы остаётся прежним.
impl Context {
    /// Предел: (объявленный странице, настоящий); у двухкомпонентного — по первому числу.
    pub(crate) fn limit(&self, pname: u32) -> (i64, i64) {
        let row = LIMITS.iter().find(|l| l.pname == pname && !l.renderer(self.version).is_empty());
        let real = row.map_or(0, |l| l.renderer(self.version)[0] as i64);
        let declared = self.api.params.iter().find(|(p, _)| *p == pname).map(|(_, v)| numbers(v)[0] as i64);
        (declared.unwrap_or(real), real)
    }

    /// `value` за пределом: выше объявленного — `INVALID_VALUE`, выше настоящего — `OUT_OF_MEMORY`.
    /// `None` — допустимо; объявленный равен настоящему — тоже: ответит сам ANGLE.
    pub(crate) fn over(&self, pname: u32, value: i64) -> Option<u32> {
        let (declared, real) = self.limit(pname);
        match () {
            () if declared == real => None,
            () if value > declared => Some(c::INVALID_VALUE),
            () if value > real => Some(c::OUT_OF_MEMORY),
            () => None,
        }
    }

    /// Номер атрибута вершины за пределом у вызовов, где Blink его не сверяет (`bindAttribLocation`,
    /// `getVertexAttribOffset`), — ошибка декодера; `true` — вызов дальше не идёт.
    pub(crate) fn attrib_over(&mut self, index: u32) -> bool {
        let over = self.over(c::MAX_VERTEX_ATTRIBS, i64::from(index) + 1);
        over.is_some_and(|err| self.decoder_error(err))
    }

    /// `TEXTURE_MAX_ANISOTROPY_EXT` за пределом — ошибка декодера; `true` — вызов дальше не идёт.
    pub(crate) fn anisotropy_over(&mut self, pname: u32, v: f32) -> bool {
        const TEXTURE_MAX_ANISOTROPY_EXT: u32 = 0x84FE;
        pname == TEXTURE_MAX_ANISOTROPY_EXT
            && self.extension_enabled("EXT_texture_filter_anisotropic")
            && self.over(c::MAX_TEXTURE_MAX_ANISOTROPY_EXT, v.ceil() as i64).is_some_and(|err| self.decoder_error(err))
    }

    /// Ошибка, которую у Chrome дал бы декодер; `true` — она записана (контекст жив).
    pub(crate) fn decoder_error(&mut self, err: u32) -> bool {
        let Some(gl) = self.gl() else { return false };
        self.flush_errors(&gl);
        self.decoder_errors.insert(err);
        true
    }

    /// Объявленный и настоящий пределы стороны текстуры `target`.
    fn texture_limit(&self, target: u32) -> (i64, i64) {
        self.limit(if target == GL_TEXTURE_2D { c::MAX_TEXTURE_SIZE } else { c::MAX_CUBE_MAP_TEXTURE_SIZE })
    }

    /// `texImage2D` уровня `level` `w × h` не дойдёт до хранилища: он за пределом, и данные не понадобятся.
    pub fn tex_image_beyond(&self, target: u32, level: i32, w: i32, h: i32) -> bool {
        let (declared, real) = self.texture_limit(target);
        // Отрицательное отвергает вызывающий или ANGLE.
        level >= 0 && w >= 0 && h >= 0 && declared != real && !level_fits(declared.min(real), level, w, h)
    }

    /// Уровень `level` текстуры `w × h` за пределом (`ValidateTexFuncLevel`, `ValidateTexFuncDimensions`);
    /// `true` — вызов дальше не идёт. Выше настоящего предела прочие ошибки `texImage2D` важнее нехватки
    /// памяти: их даёт `probe` — тот же вызов с малыми уровнем и стороной на временной текстуре.
    pub(crate) fn tex_image_over(&mut self, target: u32, level: i32, w: i32, h: i32, probe: impl FnOnce(&Angle, i32, i32)) -> bool {
        let cube = target != GL_TEXTURE_2D;
        if !self.tex_image_beyond(target, level, w, h) {
            return false;
        }
        if !level_fits(self.texture_limit(target).0, level, w, h) || (cube && w != h) {
            self.synthesize(c::INVALID_VALUE);
            return true;
        }
        // У WebGL1 сторона не степень двойки и ненулевой уровень — свои проверки ANGLE.
        let side = if w & (w - 1) == 0 && h & (h - 1) == 0 { 1 } else { 3 };
        self.texture_probe(if cube { GL_TEXTURE_CUBE_MAP } else { GL_TEXTURE_2D }, |gl| probe(gl, level.min(1), side));
        true
    }

    /// Нехватка памяти, если малый вызов `probe` не даёт другой ошибки. Он идёт на временной текстуре цели
    /// `kind`, а без привязки или с неизменяемым хранилищем — на самой привязке: там его отвергает ANGLE.
    fn texture_probe(&mut self, kind: u32, probe: impl FnOnce(&Angle)) {
        const GL_TEXTURE_IMMUTABLE_FORMAT: u32 = 0x912F;
        let binding = match kind {
            GL_TEXTURE_2D => GL_TEXTURE_BINDING_2D,
            GL_TEXTURE_CUBE_MAP => GL_TEXTURE_BINDING_CUBE_MAP,
            GL_TEXTURE_3D => 0x806A, // TEXTURE_BINDING_3D
            _ => 0x8C1D,             // TEXTURE_BINDING_2D_ARRAY
        };
        let Some(gl) = self.gl() else { return };
        self.flush_errors(&gl);
        let bound = gl.get(Get::Int(binding))[0] as u32;
        let refused = bound == 0 || (self.version == Version::WebGl2 && gl.tex_parameter_float(kind, GL_TEXTURE_IMMUTABLE_FORMAT) != 0.0);
        let temporary = if refused { 0 } else { gl.gen_texture() };
        if !refused {
            gl.bind_texture(kind, temporary);
        }
        probe(&gl);
        let err = gl.get_error();
        self.decoder_errors.insert(if err == c::NO_ERROR { c::OUT_OF_MEMORY } else { err });
        self.flush_errors(&gl);
        if !refused {
            gl.bind_texture(kind, bound);
            gl.delete_texture(temporary);
        }
    }

    /// Пределы объёма `target` (сторона, слои): у `TEXTURE_3D` глубина — такая же сторона.
    fn volume_fits(&self, target: u32, level: i32, [w, h, d]: [i32; 3], real: bool) -> bool {
        let limit = |pname| {
            let (declared, renderer) = self.limit(pname);
            if real { declared.min(renderer) } else { declared }
        };
        if target == GL_TEXTURE_3D {
            level_fits(limit(c::MAX_3D_TEXTURE_SIZE), level, w.max(d), h)
        } else {
            level_fits(limit(c::MAX_TEXTURE_SIZE), level, w, h) && i64::from(d) <= limit(c::MAX_ARRAY_TEXTURE_LAYERS)
        }
    }

    /// Уровень `texImage3D`/`texStorage*` за пределом рендерера, данные не понадобятся.
    pub fn volume_beyond(&self, v: &Volume) -> bool {
        v.at.is_none() && v.level >= 0 && v.size.iter().all(|&n| n >= 0) && !self.volume_fits(v.target, v.level, v.size, true)
    }

    /// [`Context::tex_image_over`] для объёма.
    pub(crate) fn volume_over(&mut self, v: &Volume, probe: impl FnOnce(&Angle, &Volume)) -> bool {
        if !self.volume_beyond(v) {
            return false;
        }
        if !self.volume_fits(v.target, v.level, v.size, false) {
            self.synthesize(c::INVALID_VALUE);
            return true;
        }
        let small = Volume { level: v.level.min(1), size: [1; 3], ..*v };
        self.texture_probe(v.target, |gl| probe(gl, &small));
        true
    }

    /// `texStorage*` за пределом: прочие ошибки — у ANGLE, поэтому число уровней и цель сверяет он же.
    pub(crate) fn tex_storage_over(&mut self, target: u32, levels: i32, internal: u32, size: (i32, i32, Option<i32>)) -> bool {
        let (w, h, depth) = size;
        let d = depth.unwrap_or(1);
        let known = match depth {
            None => matches!(target, GL_TEXTURE_2D | GL_TEXTURE_CUBE_MAP),
            Some(_) => matches!(target, GL_TEXTURE_3D | GL_TEXTURE_2D_ARRAY),
        };
        let side = if target == GL_TEXTURE_3D { w.max(h).max(d) } else { w.max(h) };
        if !known || w < 1 || h < 1 || d < 1 || levels < 1 || i64::from(levels) > i64::from(side.ilog2()) + 1 {
            return false;
        }
        let fits = |real| match depth {
            Some(_) => self.volume_fits(target, 0, [w, h, d], real),
            None => {
                let (declared, renderer) = self.texture_limit(target);
                level_fits(if real { declared.min(renderer) } else { declared }, 0, w, h)
            }
        };
        if fits(true) {
            return false;
        }
        if !fits(false) {
            return self.decoder_error(c::INVALID_VALUE);
        }
        self.texture_probe(target, |gl| gl.tex_storage(target, 1, internal, (1, 1, depth.map(|_| 1))));
        true
    }

    /// Хранилище `w × h` за `MAX_RENDERBUFFER_SIZE`; `true` — вызов дальше не идёт. Прочие ошибки важнее,
    /// как в [`Context::tex_image_over`].
    pub(crate) fn renderbuffer_over(&mut self, target: u32, internal: u32, w: i32, h: i32) -> bool {
        let Some(over) = self.over(c::MAX_RENDERBUFFER_SIZE, i64::from(w.max(h))) else { return false };
        let Some(gl) = self.gl() else { return true };
        self.flush_errors(&gl);
        let bound = gl.get(Get::Int(GL_RENDERBUFFER_BINDING))[0] as u32;
        let temporary = gl.gen_renderbuffer();
        if bound != 0 {
            gl.bind_renderbuffer(temporary);
        }
        gl.renderbuffer_storage_to(target, internal, 1, 1);
        let err = gl.get_error();
        self.decoder_errors.insert(if err == c::NO_ERROR { over } else { err });
        self.flush_errors(&gl);
        gl.bind_renderbuffer(bound);
        gl.delete_renderbuffer(temporary);
        true
    }
}

/// Есть ли у текстуры со стороной до `max` уровень `level` размером `w × h`.
fn level_fits(max: i64, level: i32, w: i32, h: i32) -> bool {
    i64::from(level) <= i64::from(max.max(1).ilog2()) && i64::from(w.max(h)) <= max >> level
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
