//! Описание устройства (ADR 159): таблица умений против снимка Chrome и загруженного ANGLE, объявленное у
//! эталонов nvidia и amd, выбор контекста и замер точностей шейдеров.

use super::*;
use crate::consts as c;
use crate::limits::{LIMITS, RENDERER_PRECISION, renderer_extensions};

pub(crate) const SWIFTSHADER: &str = include_str!("../tests/chrome/swiftshader-params.json");
pub(crate) const NVIDIA: &str = include_str!("../../profile/examples/windows-x64-cft157-ref-nvidia-graphite.json");
pub(crate) const AMD: &str = include_str!("../../profile/examples/windows-x64-cft157-ref-amd-graphite.json");
pub(crate) const BOTH: [Version; 2] = [Version::WebGl1, Version::WebGl2];

pub(crate) fn backend() -> Backend {
    let dir = std::env::var_os("UNTRA_ANGLE_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| {
        let cargo = std::env::var_os("CARGO_HOME").expect("UNTRA_ANGLE_DIR или CARGO_HOME (source env.sh)");
        Path::new(&cargo).with_file_name("tools").join("angle/out/untra")
    });
    Backend::load(&dir).unwrap_or_else(|e| panic!("ANGLE из {}: {e}", dir.display()))
}

/// Всё после первого ключа `key` (вместе с двоеточием), без пробелов в начале.
pub(crate) fn after<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let k = format!("\"{key}\":");
    Some(json[json.find(&k)? + k.len()..].trim_start())
}

/// Снимок одного API в файле профиля или Chrome.
fn api_json(json: &str, version: Version) -> &str {
    let gpu = after(json, "gpu").unwrap_or(json);
    let (at, end) = match version {
        Version::WebGl1 => (after(gpu, "webgl").unwrap(), "\"webgl2\":"),
        Version::WebGl2 => (after(gpu, "webgl2").unwrap(), "\"webgpu\":"),
    };
    &at[..at.find(end).unwrap_or(at.len())]
}

/// Элементы первого списка в скобках.
fn items(json: &str) -> Vec<String> {
    let list = json.strip_prefix('[').expect("список");
    list[..list.find(']').unwrap()].split(',').map(|e| e.trim().trim_matches('"').to_string()).collect()
}

/// Число или список чисел параметра `name`; `None` — нет или `null`.
pub(crate) fn param(api: &str, name: &str) -> Option<Vec<f64>> {
    let v = after(after(api, "params").unwrap(), name)?;
    if v.starts_with('[') {
        return items(v).iter().map(|x| x.parse().ok()).collect();
    }
    v[..v.find([',', '\n', '}']).unwrap()].trim().parse().ok().map(|x| vec![x])
}

pub(crate) fn p(range_min: i32, range_max: i32, precision: i32) -> Precision {
    Precision { range_min, range_max, precision }
}

/// Точность `shader`, `name` (`LOW_FLOAT`): `vertex.LOW_FLOAT` у снимка Chrome, `vertex` → `low_float` у профиля.
fn precision(api: &str, shader: &str, name: &str) -> Precision {
    let (at, keys) = match after(api, &format!("{shader}.{name}")) {
        Some(at) => (at, ["rangeMin", "rangeMax", "precision"]),
        None => {
            let shader = after(after(api, "shader_precisions").unwrap(), shader).unwrap();
            (after(shader, &name.to_lowercase()).unwrap(), ["range_min", "range_max", "precision"])
        }
    };
    let [range_min, range_max, precision] = keys.map(|k| {
        let v = after(at, k).unwrap();
        v[..v.find([',', '\n', '}']).unwrap()].trim().parse().unwrap()
    });
    p(range_min, range_max, precision)
}

/// `internalformat_samples` снимка: имя формата и числа выборок.
fn samples(api: &str) -> Option<Vec<(String, Vec<i32>)>> {
    let at = after(api, "internalformat_samples")?;
    let lists = at[1..at.find('}').unwrap()].split_inclusive(']');
    let list = |l: &str| {
        let (name, list) = l.split_once(':')?;
        let numbers = items(list.trim_start()).iter().filter(|x| !x.is_empty()).map(|x| x.parse().unwrap()).collect();
        Some((name.split('"').nth(1)?.to_string(), numbers))
    };
    Some(lists.filter_map(list).collect())
}

/// Описание GPU из файла профиля или снимка Chrome.
pub(crate) fn config(json: &str) -> GpuConfig {
    let api = |version| {
        let api = api_json(json, version);
        ApiConfig {
            vendor: "WebKit".into(),
            renderer: "WebKit WebGL".into(),
            version: String::new(),
            shading_language_version: String::new(),
            params: LIMITS.iter().filter_map(|l| device_limit(version, l.name, &param(api, l.name)?)).collect(),
            extensions: items(after(api, "extensions").unwrap()),
            precisions: ["vertex", "fragment"].map(|shader| {
                ["LOW_FLOAT", "MEDIUM_FLOAT", "HIGH_FLOAT", "LOW_INT", "MEDIUM_INT", "HIGH_INT"].map(|n| precision(api, shader, n))
            }),
            samples: samples(api).map(|l| l.into_iter().filter_map(|(n, v)| Some((sampled_format(&n)?, v))).collect()),
        }
    };
    let string = |keys: [&str; 2]| {
        let at = after(json, keys[0]).or_else(|| after(after(json, "unmasked")?, keys[1])).unwrap();
        at.split('"').nth(1).unwrap().to_string()
    };
    GpuConfig {
        unmasked_vendor: string(["unmasked_vendor", "vendor"]),
        unmasked_renderer: string(["unmasked_renderer", "renderer"]),
        webgl1: api(Version::WebGl1),
        webgl2: api(Version::WebGl2),
    }
}

const FLOAT32: Precision = Precision { range_min: 127, range_max: 127, precision: 23 };
const INT32: Precision = Precision { range_min: 31, range_max: 30, precision: 0 };

pub(crate) fn nvidia() -> GpuConfig {
    config(NVIDIA)
}

pub(crate) fn amd() -> GpuConfig {
    config(AMD)
}

/// Таблица — это снимок Chrome на SwiftShader, и ни один предел снимка в ней не пропущен.
#[test]
fn table_is_the_chrome_snapshot() {
    for version in BOTH {
        let snap = api_json(SWIFTSHADER, version);
        for l in LIMITS.iter().filter(|l| !l.renderer(version).is_empty()) {
            assert_eq!(param(snap, l.name).as_deref(), Some(l.renderer(version)), "{version:?} {}", l.name);
        }
        let params = after(snap, "params").unwrap();
        for key in params[..params.find('}').unwrap()].split('"').filter(|k| k.starts_with("MAX_") || k.starts_with("MIN_")) {
            // Постоянная Blink (`kMaxClientWaitTimeout`), не предел устройства.
            let known = LIMITS.iter().any(|l| l.name == key && !l.renderer(version).is_empty());
            assert!(known || key == "MAX_CLIENT_WAIT_TIMEOUT_WEBGL", "{version:?} {key}");
        }
        assert_eq!(items(after(snap, "extensions").unwrap()), renderer_extensions(version), "{version:?}");
    }
}

/// Что у обоих эталонов работает не так, как объявлено; точности — по замеру ниже.
#[test]
fn reduced_of_the_reference_cards() {
    for gpu in [nvidia(), amd()] {
        let d = declare(&gpu);
        let line = |r: &Reduced| format!("{} {} {} {}", r.api, r.name, r.profile, r.works.as_deref().unwrap_or("-"));
        let have: Vec<String> = d.reduced.iter().map(line).collect();
        assert_eq!(
            have,
            [
                "webgl ALIASED_POINT_SIZE_RANGE [1, 1024] [1, 1023]",
                "webgl MAX_RENDERBUFFER_SIZE 16384 8192",
                "webgl MAX_TEXTURE_SIZE 16384 8192",
                "webgl MAX_VIEWPORT_DIMS [32767, 32767] [8192, 8192]",
                "webgl EXT_disjoint_timer_query supported -",
                "webgl KHR_parallel_shader_compile supported -",
                "webgl WEBGL_blend_func_extended supported -",
                "webgl getShaderPrecisionFormat(VERTEX_SHADER, LOW_FLOAT) 127/127/23 15/15/10",
                "webgl getShaderPrecisionFormat(VERTEX_SHADER, MEDIUM_FLOAT) 127/127/23 15/15/10",
                "webgl getShaderPrecisionFormat(FRAGMENT_SHADER, LOW_FLOAT) 127/127/23 15/15/10",
                "webgl getShaderPrecisionFormat(FRAGMENT_SHADER, MEDIUM_FLOAT) 127/127/23 15/15/10",
                "webgl2 ALIASED_POINT_SIZE_RANGE [1, 1024] [1, 1023]",
                "webgl2 MAX_RENDERBUFFER_SIZE 16384 8192",
                "webgl2 MAX_TEXTURE_SIZE 16384 8192",
                "webgl2 MAX_VIEWPORT_DIMS [32767, 32767] [8192, 8192]",
                "webgl2 MAX_ELEMENT_INDEX 4294967294 1073741823",
                "webgl2 MAX_SAMPLES 8 4",
                "webgl2 EXT_disjoint_timer_query_webgl2 supported -",
                "webgl2 EXT_render_snorm supported -",
                "webgl2 EXT_texture_norm16 supported -",
                "webgl2 KHR_parallel_shader_compile supported -",
                "webgl2 WEBGL_blend_func_extended supported -",
                "webgl2 WEBGL_provoking_vertex supported -",
                "webgl2 getShaderPrecisionFormat(VERTEX_SHADER, LOW_FLOAT) 127/127/23 15/15/10",
                "webgl2 getShaderPrecisionFormat(VERTEX_SHADER, MEDIUM_FLOAT) 127/127/23 15/15/10",
                "webgl2 getShaderPrecisionFormat(FRAGMENT_SHADER, LOW_FLOAT) 127/127/23 15/15/10",
                "webgl2 getShaderPrecisionFormat(FRAGMENT_SHADER, MEDIUM_FLOAT) 127/127/23 15/15/10",
            ]
        );
        assert_eq!((d.webgl1.extensions.len(), d.webgl2.extensions.len()), (32, 26));
        // Пределы и точности — как в профиле, и выше умений рендерера.
        for (have, profile) in [(&d.webgl1, &gpu.webgl1), (&d.webgl2, &gpu.webgl2)] {
            assert_eq!(have.params, profile.params);
            assert_eq!(have.precisions, profile.precisions);
            assert!(have.params.contains(&(c::MAX_TEXTURE_SIZE, Value::Int(16384))));
            assert_eq!(have.precisions[1][1], FLOAT32);
        }
    }
}

#[test]
fn swiftshader_is_not_reduced() {
    let gpu = config(SWIFTSHADER);
    let d = declare(&gpu);
    assert_eq!(d.reduced, []);
    assert_eq!((d.webgl1, d.webgl2), (gpu.webgl1, gpu.webgl2));
}

/// Ответы профиля SwiftShader прежние: пределы расширений WebGL2, которых он раньше не показывал, и после
/// `getExtension` — `INVALID_ENUM` и `null`; пределы `WEBGL_draw_buffers` до расширения — тоже, у всех.
#[test]
fn swiftshader_answers_stay() {
    let gpu = config(SWIFTSHADER);
    let backend = backend();
    let mut gl = backend.create_context(Version::WebGl2, ContextAttributes::default(), &gpu, 1, 1).unwrap();
    for name in ["WEBGL_clip_cull_distance", "OES_shader_multisample_interpolation"] {
        assert_eq!(gl.get_extension(name), Ok(true), "{name}");
    }
    for pname in [0x0D32, 0x82F9, 0x82FA, 0x8E5B, 0x8E5C] {
        assert_eq!((gl.get_parameter(pname), gl.get_error()), (Value::Null, c::INVALID_ENUM), "0x{pname:04X}");
    }
    let mut gl = backend.create_context(Version::WebGl1, ContextAttributes::default(), &gpu, 1, 1).unwrap();
    let mut card = backend.create_card_context(Version::WebGl1, ContextAttributes::default(), &nvidia(), 1, 1).unwrap();
    for gl in [&mut gl, &mut card] {
        for pname in [0x8824, 0x8CDF] {
            assert_eq!((gl.get_parameter(pname), gl.get_error()), (Value::Null, c::INVALID_ENUM), "0x{pname:04X}");
        }
        assert_eq!(gl.get_extension("WEBGL_draw_buffers"), Ok(true));
        assert_eq!((gl.get_parameter(0x8824), gl.get_error()), (Value::Int(8), c::NO_ERROR));
    }
}

/// Не заданное профилем берётся у рендерера, неизвестное не объявляется — и то и другое с записью; предел
/// ниже минимума Chrome объявляется как есть.
#[test]
fn incomplete_and_low_profiles() {
    let set = |api: &mut ApiConfig, pname, v| api.params.iter_mut().find(|(p, _)| *p == pname).unwrap().1 = Value::Int(v);
    let mut gpu = nvidia();
    gpu.webgl1.params.retain(|(p, _)| *p != c::MAX_VERTEX_ATTRIBS);
    gpu.webgl1.params.push((0x1234, Value::Int(5)));
    set(&mut gpu.webgl2, 0x8A2F, 23);
    set(&mut gpu.webgl1, c::MAX_TEXTURE_SIZE, 1024);
    let d = declare(&gpu);
    let has = |name: &str, profile: &str, works: Option<&str>| {
        d.reduced.iter().any(|r| r.name == name && r.profile == profile && r.works.as_deref() == works)
    };
    assert!(has("MAX_VERTEX_ATTRIBS", "not set", Some("16")), "{:?}", d.reduced);
    assert!(has("0x1234", "5", None), "{:?}", d.reduced);
    assert!(!d.webgl1.params.iter().any(|(p, _)| *p == 0x1234));
    let mut gl = backend().create_card_context(Version::WebGl1, ContextAttributes::default(), &gpu, 1, 1).unwrap();
    assert_eq!(gl.get_parameter(c::MAX_TEXTURE_SIZE), Value::Int(1024));
    assert_eq!(gl.get_parameter(c::MAX_VERTEX_ATTRIBS), Value::Int(16));
    let mut gl = backend().create_card_context(Version::WebGl2, ContextAttributes::default(), &gpu, 1, 1).unwrap();
    assert_eq!(gl.get_parameter(0x8A2F), Value::Int(23));
}

#[test]
fn context_class_follows_gpu_class_then_renderer() {
    const SW: &str = "ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (Subzero) (0x0000C0DE)), SwiftShader driver)";
    let card = Some("ANGLE (NVIDIA, NVIDIA GeForce RTX 5070 (0x00002F04) Direct3D11 vs_5_0 ps_5_0, D3D11)");
    for renderer in [None, card, Some(SW)] {
        assert_eq!(context_class(Some(("nogpu", false)), renderer), None);
        assert_eq!(context_class(Some(("nvidia-graphite", true)), renderer), Some(ContextClass::Card));
        assert_eq!(context_class(Some(("swiftshader", false)), renderer), Some(ContextClass::SwiftShader));
    }
    for class in [None, Some(("other", false))] {
        assert_eq!(context_class(class, Some(SW)), Some(ContextClass::SwiftShader));
        assert_eq!(context_class(class, card), None);
        assert_eq!(context_class(class, None), None);
    }
}

/// Контекст карты на загруженном ANGLE: таблица сошлась с ним, пределы и точности — из профиля.
#[test]
fn card_context_shows_the_profile() {
    let backend = backend();
    for gpu in [nvidia(), amd()] {
        for version in BOTH {
            let declared = declare(&gpu);
            let want = if version == Version::WebGl2 { declared.webgl2 } else { declared.webgl1 };
            let mut gl = backend.create_card_context(version, ContextAttributes::default(), &gpu, 4, 4).unwrap();
            assert_eq!(gl.supported_extensions().as_ref(), Some(&want.extensions), "{version:?}");
            for name in ["WEBGL_compressed_texture_astc", "KHR_parallel_shader_compile"] {
                assert_eq!(gl.get_extension(name), Ok(false), "{name}");
            }
            if version == Version::WebGl1 {
                assert_eq!(gl.get_parameter(0x8824), Value::Null, "MAX_DRAW_BUFFERS_WEBGL до getExtension");
                assert_eq!(gl.get_error(), c::INVALID_ENUM);
            }
            for name in &want.extensions {
                assert_eq!(gl.get_extension(name), Ok(true), "{version:?} {name}");
            }
            for (pname, v) in &want.params {
                assert_eq!(gl.get_parameter(*pname), *v, "{version:?} 0x{pname:04X}");
            }
            assert_eq!(gl.shader_precision_format(c::FRAGMENT_SHADER, c::MEDIUM_FLOAT), Some(want.precisions[1][1]));
            assert_eq!(gl.get_error(), c::NO_ERROR);
            // Блоков у профиля 32, у рендерера 64.
            assert!(gl.active_texture(GL_TEXTURE0 + 31));
            assert!(!gl.active_texture(GL_TEXTURE0 + 32));
            assert_eq!(gl.get_error(), c::INVALID_ENUM);
        }
    }
}

// ---------- замер точностей (порог — ADR 159, записан до замера) ----------

/// Входов у каждой операции.
const N: usize = 64;

/// Встроенные функции и операторы ESSL 1.00 (они же есть в 3.00). Переменные точности `q`: `x` — все
/// порядки, `y` и `z` — до ±130, `w` — от -1 до 1, `i` и `j` — все 32 бита, `j` не 0; `u` — координата
/// текселя `t` с теми же `x`, `y`, `w`.
const FLOAT_OPS: &[&str] = &[
    "x", "x + y", "x - y", "x * y", "x / y", "y + z", "y * z", "-x", "float(i)", "float(int(y))",
    "radians(y)", "degrees(y)", "sin(y)", "cos(y)", "tan(y)", "asin(w)", "acos(w)", "atan(y)", "atan(x)", "atan(w)",
    "atan(y, z)", "atan(x, y)", "pow(abs(x), 0.37)", "pow(abs(y), w)", "exp(y * 0.5)", "log(abs(x))", "exp2(y)",
    "log2(abs(x))", "sqrt(abs(x))", "inversesqrt(abs(x))", "abs(x)", "sign(y)", "floor(y)", "ceil(y)", "fract(y)",
    "mod(y, 3.7)", "mod(y, z)", "min(x, y)", "max(x, y)", "clamp(y, -10.5, 20.25)", "mix(y, z, w)", "step(y, z)",
    "smoothstep(-50.0, 70.0, y)", "length(vec3(y, z, w))", "distance(vec3(y, z, w), vec3(w, y, z))",
    "dot(vec2(x, y), vec2(z, y))", "dot(vec4(y, z, w, y), vec4(w, w, y, z))",
    "cross(vec3(y, z, w), vec3(w, y, z)).x", "normalize(vec3(y, z, w)).x", "faceforward(vec3(y), vec3(z), vec3(w)).x",
    "reflect(vec3(y, z, w), vec3(w, 0.6, 0.8)).x", "refract(normalize(vec3(y, z, w)), vec3(0.0, 0.6, 0.8), 0.7).y",
    "matrixCompMult(mat2(x, y, z, w), mat2(y, z, w, x))[0].x", "(mat2(y, z, w, y) * vec2(z, w)).x",
    "(vec3(y, z, w) * mat3(y, z, w, w, y, z, z, y, 0.5)).y", "(mat2(y, z, w, y) * mat2(w, y, z, z))[1].x",
    "float(lessThan(vec2(x, y), vec2(y, z)).y)", "float(lessThanEqual(vec2(x, y), vec2(y, z)).y)",
    "float(greaterThan(vec2(x, y), vec2(y, z)).y)", "float(greaterThanEqual(vec2(x, y), vec2(y, z)).y)",
    "float(any(equal(vec2(x, y), vec2(y, y))))", "float(all(notEqual(vec2(x, y), vec2(y, z))))",
    "float(not(lessThan(vec2(x, y), vec2(y, z))).x)",
];
/// Добавлено в ESSL 3.00.
const FLOAT_OPS_300: &[&str] = &[
    "sinh(y * 0.1)", "cosh(y * 0.1)", "tanh(y * 0.1)", "asinh(y)", "acosh(1.0 + abs(y))", "atanh(w)", "trunc(y)",
    "round(y)", "roundEven(y)", "modf(y, m)", "float(isnan(x))", "float(isinf(x))", "mix(y, z, w > 0.0)",
    "outerProduct(vec2(x, y), vec2(z, w))[1].x", "transpose(mat2(x, y, z, w))[0].y",
    "determinant(mat3(y, z, w, w, y, z, z, y, 0.5))", "inverse(mat2(y, z, w, 0.5))[0].x",
    "inverse(mat3(y, z, w, w, y, z, z, y, 0.5))[1].y", "intBitsToFloat(i)", "uintBitsToFloat(uint(j))",
    "unpackSnorm2x16(uint(i)).x", "unpackUnorm2x16(uint(i)).y", "unpackHalf2x16(uint(i)).x", "float(uint(i))",
    "texture(t, vec2(u, 0.5)).x", "textureProj(t, vec3(u, 0.5, 1.0)).y", "textureLod(t, vec2(u, 0.5), 0.0).x",
    "textureOffset(t, vec2(u, 0.5), ivec2(0)).x", "texelFetch(t, ivec2(n, 0), 0).x",
    "textureGrad(t, vec2(u, 0.5), vec2(0.0), vec2(0.0)).y",
];
const TEXTURE_OPS_100: &[&str] =
    &["texture2D(t, vec2(u, 0.5)).x", "texture2DProj(t, vec3(u, 0.5, 1.0)).y", "texture2DProj(t, vec4(u, 0.5, 0.0, 1.0)).x"];
const VERTEX_OPS_100: &[&str] = &["texture2DLod(t, vec2(u, 0.5), 0.0).x"];
/// Только во фрагментном шейдере; в ESSL 1.00 — `OES_standard_derivatives`.
const FRAGMENT_OPS: &[&str] = &["dFdx(y)", "dFdy(y * gl_FragCoord.y)", "fwidth(z)", "dFdx(x)"];
const INT_OPS: &[&str] = &["i", "i + j", "i - j", "i * j", "i / j", "-i", "int(y)", "(ivec2(i, j) * ivec2(j, 3)).y"];
const INT_OPS_300: &[&str] = &[
    "i % j", "i >> 3", "i << 3", "i & j", "i | j", "i ^ j", "~i", "abs(i)", "sign(i)", "min(i, j)", "max(i, j)",
    "clamp(i, -1000, 1000)", "int(uint(i) * uint(j))", "int(uint(i) / uint(j))", "int(uint(i) % uint(j))",
    "int(uint(i) >> 3u)", "int(min(uint(i), uint(j)))", "int(max(uint(i), uint(j)))", "floatBitsToInt(x)",
    "int(floatBitsToUint(x))", "int(packSnorm2x16(vec2(w, y)))", "int(packUnorm2x16(vec2(w, y)))",
    "int(packHalf2x16(vec2(y, z)))", "textureSize(t, 0).x",
];

/// Порядки от -126 до 126, все 23 бита мантиссы, оба знака.
fn wide() -> Vec<f32> {
    (0..N as u32).map(|i| f32::from_bits(((i & 1) << 31) | ((1 + i * 4) << 23) | (i.wrapping_mul(0x2F1B9B) & 0x7F_FFFF))).collect()
}

fn narrow() -> Vec<f32> {
    (0..N).map(|i| (i as f32 - 31.7) * 3.937_501 + i as f32 / 8191.0).collect()
}

/// От -1 до 1, гуще у нуля.
fn unit() -> Vec<f32> {
    (0..N).map(|i| ((i as f32 - 31.5) / 31.5).powi(3)).collect()
}

fn ints() -> Vec<i32> {
    (0..N as i32).map(|i| i.wrapping_mul(0x1234_5677).wrapping_add(0x7FFF_FFF1)).collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    Vertex,
    /// Хранение в varying: по точке на вход.
    Varying,
    /// Интерполяция varying по треугольнику на весь буфер, с перспективой.
    Interpolated,
    Fragment,
}

/// Операции этапа: вещественные, затем целые.
fn ops(version: Version, stage: Stage) -> (Vec<&'static str>, Vec<&'static str>) {
    let es3 = version == Version::WebGl2;
    match stage {
        Stage::Varying if es3 => return (vec!["x"], vec!["i"]),
        // Целых varying в ESSL 1.00 нет.
        Stage::Varying | Stage::Interpolated => return (vec!["x"], Vec::new()),
        _ => {}
    }
    let mut float = FLOAT_OPS.to_vec();
    let mut int = INT_OPS.to_vec();
    if es3 {
        float.extend(FLOAT_OPS_300);
        int.extend(INT_OPS_300);
    } else {
        float.extend(TEXTURE_OPS_100);
    }
    match stage {
        Stage::Fragment => float.extend(FRAGMENT_OPS),
        _ if !es3 => float.extend(VERTEX_OPS_100),
        _ => {}
    }
    (float, int)
}

/// Биты результатов: строка — операция, столбец — вход; `q` — точность всех переменных и сэмплера.
/// Входы — только uniform и текстура, результат — текстура `RGBA32F`: свернуть заранее нечего.
fn run(gl: &mut Context, version: Version, q: &str, stage: Stage) -> Vec<Vec<u32>> {
    let es3 = version == Version::WebGl2;
    let (float, int) = ops(version, stage);
    let rows = float.len() + int.len();
    let cases = |ops: &[&str], first: usize, var: &str| -> String {
        ops.iter().enumerate().map(|(k, e)| format!("  if (op == {}) {var} = {e};\n", first + k)).collect()
    };
    // Индекс uniform в ESSL 1.00 — только переменная цикла (приложение A).
    let body = format!(
        "uniform highp float a[{N}]; uniform highp float b[{N}]; uniform highp float c[{N}];
uniform highp int d[{N}]; uniform highp int e[{N}]; uniform {q} sampler2D t;
highp vec4 run(highp int op, highp int n) {{
  {q} float x = a[0]; {q} float y = b[0]; {q} float z = b[0]; {q} float w = c[0]; {q} int i = d[0]; {q} int j = e[0];
  {q} float m = 0.0; {q} float r = 0.0; {q} int s = 0;
  highp float u = (float(n) + 0.5) / {N}.0;
  for (int k = 0; k < {N}; k++) {{
    if (k == n) {{ x = a[k]; y = b[k]; w = c[k]; i = d[k]; j = e[k]; }}
    if (k == {N} - 1 - n) z = b[k];
  }}\n{}{}  highp int l = s; highp int h = l / 65536;
  return vec4(r, float(h), float(l - h * 65536), 1.0);
}}\n",
        cases(&float, 0, "r"),
        cases(&int, float.len(), "s"),
    );
    let precision = "precision highp float; precision highp int;\n";
    let (vs_head, fs_head, output, input, color) = if es3 {
        (
            format!("#version 300 es\n{precision}in highp float id;\n"),
            format!("#version 300 es\n{precision}out highp vec4 color;\n"),
            "flat out",
            "flat in",
            "color",
        )
    } else {
        (
            format!("{precision}attribute highp float id;\n"),
            format!("#extension GL_OES_standard_derivatives : enable\n{precision}"),
            "varying",
            "varying",
            "gl_FragColor",
        )
    };
    let place = format!(
        "highp int k = int(id); highp int op = k / {N}; highp int n = k - op * {N}; gl_PointSize = 1.0;
gl_Position = vec4((float(n) + 0.5) / {N}.0 * 2.0 - 1.0, (float(op) + 0.5) / {rows}.0 * 2.0 - 1.0, 0.0, 1.0);"
    );
    let (vs, fs) = match stage {
        Stage::Vertex => (
            format!("{vs_head}{body}{output} highp vec4 v; void main() {{ {place} v = run(op, n); }}"),
            format!("{fs_head}{input} highp vec4 v; void main() {{ {color} = v; }}"),
        ),
        Stage::Varying if es3 => (
            format!(
                "{vs_head}{body}{output} {q} float v; {output} {q} int s;
void main() {{ {place} highp vec4 all = run(op, n); v = all.x; s = int(all.y) * 65536 + int(all.z); }}"
            ),
            format!(
                "{fs_head}{input} {q} float v; {input} {q} int s;
void main() {{ highp int l = s; highp int h = l / 65536; {color} = vec4(v, float(h), float(l - h * 65536), 1.0); }}"
            ),
        ),
        Stage::Varying => (
            format!("{vs_head}{body}{output} {q} float v; void main() {{ {place} v = run(op, n).x; }}"),
            format!("{fs_head}{input} {q} float v; void main() {{ {color} = vec4(v, 0.0, 0.0, 1.0); }}"),
        ),
        Stage::Interpolated => (
            format!(
                "{vs_head}{} {q} vec2 v; void main() {{ highp vec2 at = vec2(id == 1.0 ? 3.0 : -1.0, id == 2.0 ? 3.0 : -1.0);
v = at * vec2(123.456, 0.00789) + 0.321; highp float depth = 1.0 + id * 0.7; gl_Position = vec4(at * depth, 0.0, depth); }}",
                output.trim_start_matches("flat ")
            ),
            format!(
                "{fs_head}{} {q} vec2 v; void main() {{ {color} = vec4(v.x + v.y, 0.0, 0.0, 1.0); }}",
                input.trim_start_matches("flat ")
            ),
        ),
        Stage::Fragment => (
            format!("{vs_head}void main() {{ {place} }}"),
            format!("{fs_head}{body}void main() {{ {color} = run(int(gl_FragCoord.y), int(gl_FragCoord.x)); }}"),
        ),
    };
    let program = link(gl, &vs, &fs);
    for (name, data) in [("a", wide()), ("b", narrow()), ("c", unit())] {
        if let Some(at) = gl.uniform_location(program, name) {
            gl.uniform_f(UniformKind::F(1), at, false, &data);
        }
    }
    let odd: Vec<i32> = ints().iter().rev().map(|v| v | 1).collect();
    for (name, data) in [("d", ints()), ("e", odd)] {
        if let Some(at) = gl.uniform_location(program, name) {
            gl.uniform_i(UniformKind::I(1), at, &data);
        }
    }
    let bytes = |v: Vec<f32>| v.iter().flat_map(|x| x.to_ne_bytes()).collect::<Vec<u8>>();
    let internal = if es3 { 0x8814 } else { c::RGBA as i32 }; // RGBA32F
    let mut texture = |w: usize, h: usize, data: Option<Vec<u8>>| {
        let t = gl.create_texture().unwrap();
        gl.bind_texture(TEXTURE_2D, Some(t));
        for (pname, v) in [(0x2800, 0x2600), (0x2801, 0x2600), (0x2802, 0x812F), (0x2803, 0x812F)] {
            gl.tex_parameter_i(TEXTURE_2D, pname, v); // NEAREST, CLAMP_TO_EDGE
        }
        gl.tex_image_2d(TEXTURE_2D, 0, internal, w as i32, h as i32, 0, c::RGBA, FLOAT, data.as_deref());
        t
    };
    let target = texture(N, rows, None);
    let texels = wide().iter().zip(narrow()).zip(unit()).flat_map(|((x, y), w)| [*x, y, w, 1.0]).collect();
    texture(N, 1, Some(bytes(texels)));
    let fb = gl.create_framebuffer().unwrap();
    gl.bind_framebuffer(FRAMEBUFFER, Some(fb));
    gl.framebuffer_texture_2d(FRAMEBUFFER, 0x8CE0, TEXTURE_2D, Some(target), 0);
    assert_eq!(gl.check_framebuffer_status(FRAMEBUFFER), 0x8CD5);
    let ids = gl.create_buffer().unwrap();
    gl.bind_buffer(c::ARRAY_BUFFER, Some(ids));
    gl.buffer_data(c::ARRAY_BUFFER, &bytes((0..N * rows).map(|v| v as f32).collect()), 0x88E4);
    let at = gl.attrib_location(program, "id") as u32;
    gl.enable_vertex_attrib_array(at);
    gl.vertex_attrib_pointer(at, 1, FLOAT, false, 0, 0);
    gl.viewport(0, 0, N as i32, rows as i32);
    gl.clear(c::COLOR_BUFFER_BIT);
    match stage {
        Stage::Interpolated => gl.draw_arrays(4, 0, 3), // TRIANGLES
        _ => gl.draw_arrays(0, 0, (N * rows) as i32),   // POINTS
    }
    let mut px = vec![0; N * rows * 16];
    gl.read_pixels(0, 0, N as i32, rows as i32, c::RGBA, FLOAT, ViewType::Float32, &mut px);
    assert_eq!(gl.get_error(), c::NO_ERROR, "{version:?} {q} {stage:?}");
    let texels: Vec<[u32; 4]> =
        px.as_chunks::<16>().0.iter().map(|t| std::array::from_fn(|k| u32::from_ne_bytes(t.as_chunks::<4>().0[k]))).collect();
    let int_bits = |t: &[u32; 4]| {
        let part = |v: u32| f32::from_bits(v) as i32;
        part(t[1]).wrapping_mul(65536).wrapping_add(part(t[2])) as u32
    };
    texels
        .chunks(N)
        .enumerate()
        .map(|(op, row)| row.iter().map(|t| if op < float.len() { t[0] } else { int_bits(t) }).collect())
        .collect()
}

const TEXTURE_2D: u32 = 0x0DE1;
const FRAMEBUFFER: u32 = 0x8D40;
const FLOAT: u32 = 0x1406;

fn link(gl: &mut Context, vs: &str, fs: &str) -> Program {
    let program = gl.create_program().unwrap();
    for (kind, src) in [(c::VERTEX_SHADER, vs), (c::FRAGMENT_SHADER, fs)] {
        let s = gl.create_shader(kind).unwrap();
        gl.shader_source(s, src);
        gl.compile_shader(s);
        assert!(gl.shader_compiled(s), "{}\n{src}", gl.shader_info_log(s));
        gl.attach_shader(program, s);
    }
    gl.link_program(program);
    assert!(gl.program_linked(program), "{}", gl.program_info_log(program));
    gl.use_program(Some(program));
    program
}

/// Наибольшая ошибка строки в единицах последнего разряда `f32`.
fn worst_ulp(row: &[u32], want: impl Fn(usize) -> f64) -> f64 {
    let ulp = |(i, have): (usize, &u32)| {
        let w = (want(i) as f32).abs();
        (f64::from(f32::from_bits(*have)) - want(i)).abs() / f64::from(f32::from_bits(w.to_bits() + 1) - w)
    };
    row.iter().enumerate().map(ulp).fold(0.0, f64::max)
}

/// Порог ADR 159 отдельно в WebGL1 и WebGL2: у lowp и mediump полная точность объявлена ровно тогда,
/// когда они хранят 32 бита и каждая операция даёт те же биты, что у highp; иначе — половинная.
#[test]
fn declared_precision_follows_the_threshold() {
    let backend = backend();
    for version in BOTH {
        let mut gl = backend.create_card_context(version, ContextAttributes::default(), &nvidia(), 1, 1).unwrap();
        let float_target: &[&str] = match version {
            Version::WebGl1 => &["OES_texture_float", "WEBGL_color_buffer_float", "OES_standard_derivatives"],
            Version::WebGl2 => &["EXT_color_buffer_float"],
        };
        for name in float_target {
            assert_eq!(gl.get_extension(name), Ok(true), "{name}");
        }
        let float_bits: Vec<u32> = wide().iter().map(|x| x.to_bits()).collect();
        let int_bits: Vec<u32> = ints().iter().map(|x| *x as u32).collect();
        for q in ["highp", "mediump", "lowp"] {
            let (mut float_differs, mut int_differs) = (Vec::new(), Vec::new());
            for stage in [Stage::Vertex, Stage::Varying, Stage::Interpolated, Stage::Fragment] {
                let (float, int) = ops(version, stage);
                let high = run(&mut gl, version, "highp", stage);
                let have = run(&mut gl, version, q, stage);
                if stage != Stage::Interpolated {
                    if have[0] != float_bits {
                        float_differs.push(format!("{stage:?}: хранение"));
                    }
                    if have.get(float.len()).is_some_and(|row| *row != int_bits) {
                        int_differs.push(format!("{stage:?}: хранение"));
                    }
                }
                for (k, op) in float.iter().chain(&int).enumerate() {
                    let n = have[k].iter().zip(&high[k]).filter(|(x, y)| x != y).count();
                    if n > 0 {
                        let list = if k < float.len() { &mut float_differs } else { &mut int_differs };
                        list.push(format!("{stage:?}: {op} ({n} из {N})"));
                    }
                }
                let at = |op: &str| float.iter().position(|o| *o == op);
                if let (Some(asin), Some(exp2), Some(log2)) = (at("asin(w)"), at("exp2(y)"), at("log2(abs(x))")) {
                    println!(
                        "{version:?} {q} {stage:?}: {} операций; ошибка, ULP: asin {:.1}, exp2 {:.1}, log2 {:.1}",
                        have.len(),
                        worst_ulp(&have[asin], |i| f64::from(unit()[i]).asin()),
                        worst_ulp(&have[exp2], |i| f64::from(narrow()[i]).exp2()),
                        worst_ulp(&have[log2], |i| f64::from(wide()[i]).abs().log2()),
                    );
                }
            }
            println!("{version:?} {q}: float {float_differs:?}, int {int_differs:?}");
            let slot = ["lowp", "mediump", "highp"].iter().position(|p| *p == q).unwrap();
            let float = if float_differs.is_empty() { FLOAT32 } else { p(15, 15, 10) };
            let int = if int_differs.is_empty() { INT32 } else { p(15, 14, 0) };
            assert_eq!([RENDERER_PRECISION[slot], RENDERER_PRECISION[slot + 3]], [float, int], "{version:?} {q}");
        }
    }
}

/// `getInternalformatParameter` называет числа карты, а не рендерера; список форматов с мультисэмплом — как у карты.
#[test]
fn format_samples_are_those_of_the_card() {
    const SAMPLES: u32 = 0x80A9;
    let backend = backend();
    let mut gl = backend.create_card_context(Version::WebGl2, ContextAttributes::default(), &nvidia(), 4, 4).unwrap();
    assert!(gl.get_extension("EXT_color_buffer_float").unwrap());
    let listed = samples(api_json(NVIDIA, Version::WebGl2)).expect("снято");
    assert_eq!(listed.len(), 46);
    for (name, list) in listed {
        let Some(format) = sampled_format(&name) else {
            assert!(list.is_empty(), "{name}");
            continue;
        };
        // R16, RG16, RGBA16: `EXT_texture_norm16` рендерер не даёт.
        let (want, err) = if matches!(format, 0x822A | 0x822C | 0x805B) { (Value::Null, c::INVALID_ENUM) } else { (Value::Ints(list), c::NO_ERROR) };
        assert_eq!((gl.internal_format_parameter(0x8D41, format, SAMPLES), gl.get_error()), (want, err), "{name}");
    }
    assert_eq!(gl.get_error(), c::NO_ERROR);
    // Не снято — отвечает рендерер, у него четыре выборки.
    let mut gl = backend.create_card_context(Version::WebGl2, ContextAttributes::default(), &amd(), 4, 4).unwrap();
    let Value::Ints(list) = gl.internal_format_parameter(0x8D41, sampled_format("RGBA8").unwrap(), SAMPLES) else { panic!("список") };
    assert_eq!(list.first(), Some(&4), "{list:?}");
}

/// Хранилище получает наименьшее число выборок карты, не меньшее запрошенного (снято у NVIDIA: 1, 2, 3, 5, 8, 9);
/// буфер кадра из хранилищ с разными числами неполон.
#[test]
fn multisample_storage_reports_the_samples_of_the_card() {
    const RENDERBUFFER: u32 = 0x8D41;
    const FRAMEBUFFER: u32 = 0x8D40;
    const RGBA8: u32 = 0x8058;
    let backend = backend();
    let mut gl = backend.create_card_context(Version::WebGl2, ContextAttributes::default(), &nvidia(), 4, 4).unwrap();
    let fb = gl.create_framebuffer();
    gl.bind_framebuffer(FRAMEBUFFER, fb);
    let at = |gl: &mut Context, attachment: u32, format: u32| {
        let rb = gl.create_renderbuffer();
        gl.bind_renderbuffer(rb);
        gl.renderbuffer_storage_multisample(RENDERBUFFER, 1, format, 4, 4);
        gl.framebuffer_renderbuffer(FRAMEBUFFER, attachment, RENDERBUFFER, rb);
        rb
    };
    let color = at(&mut gl, 0x8CE0, RGBA8);
    for (asked, given, err) in [(1, 1, 0), (2, 2, 0), (3, 4, 0), (5, 8, 0), (8, 8, 0), (9, 8, c::INVALID_OPERATION), (0, 0, 0), (4, 4, 0)] {
        gl.renderbuffer_storage_multisample(RENDERBUFFER, asked, RGBA8, 4, 4);
        assert_eq!((gl.renderbuffer_parameter(RENDERBUFFER, 0x8CAB), gl.get_error()), (Value::Int(given), err), "{asked}");
        assert_eq!((gl.check_framebuffer_status(FRAMEBUFFER), gl.get_parameter(c::SAMPLES)), (0x8CD5, Value::Int(given)), "{asked}");
    }
    at(&mut gl, 0x8D00, 0x81A5);
    assert_eq!((gl.check_framebuffer_status(FRAMEBUFFER), gl.get_parameter(c::SAMPLES)), (0x8D56, Value::Int(0)));
    gl.bind_renderbuffer(color);
    gl.renderbuffer_storage_multisample(RENDERBUFFER, 1, RGBA8, 4, 4);
    assert_eq!((gl.check_framebuffer_status(FRAMEBUFFER), gl.get_parameter(c::SAMPLES), gl.get_error()), (0x8CD5, Value::Int(1), 0));
}
