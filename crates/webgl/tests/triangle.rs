//! Треугольник побайтно против Chrome 157 headless Linux (`--use-angle=swiftshader-webgl`).
//!
//! Эталон — `tests/chrome/triangle.json`: вывод страницы `tests/chrome/triangle.html` в Chrome
//! (две прогонки совпали); описание устройства — `tests/chrome/swiftshader-params.json`, снятое
//! там же. Сцена здесь повторяет страницу вызов в вызов.
//!
//! ANGLE — сборка ADR 071: каталог из `UNTRA_ANGLE_DIR`, по умолчанию
//! `/Volumes/Untra/tools/angle/out/untra`.
//!
//! Запускается и на x86_64, и на ARM64: ворота по архитектуре сняты. На ARM64 SwiftShader
//! собирается с JIT LLVM вместо Subzero, и единственное отличие от эталона x86 — метка JIT в
//! имени устройства (`LLVM 10.0.0` вместо `Subzero`); растр, пределы, точности и расширения
//! побитово равны, поэтому сверка рендерера нормализует эту метку (ADR 144).

use std::path::PathBuf;

use sha2::{Digest, Sha256};
use untra_webgl::consts as c;
use untra_webgl::{ApiConfig, Backend, ContextAttributes, Error, GpuConfig, Precision, Value, Version, ViewType};

const CHROME_TRIANGLE: &str = include_str!("chrome/triangle.json");
const CHROME_PARAMS: &str = include_str!("chrome/swiftshader-params.json");

fn backend() -> Backend {
    let dir = std::env::var_os("UNTRA_ANGLE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/Volumes/Untra/tools/angle/out/untra"));
    Backend::load(&dir).unwrap_or_else(|e| panic!("ANGLE из {}: {e}", dir.display()))
}

fn p(range_min: i32, range_max: i32, precision: i32) -> Precision {
    Precision { range_min, range_max, precision }
}

/// `getSupportedExtensions()` в Chrome для `api` (`"webgl"`/`"webgl2"`) из `swiftshader-params.json`.
fn chrome_extensions(api: &str) -> Vec<String> {
    let at = CHROME_PARAMS.find(&format!("\"{api}\":{{")).expect("API в swiftshader-params.json");
    let list = &CHROME_PARAMS[at..];
    let list = &list[list.find("\"extensions\":[").expect("extensions") + 14..];
    let list = &list[..list.find(']').expect("конец списка")];
    list.split(',').map(|e| e.trim_matches('"').to_string()).collect()
}

/// Описание SwiftShader из `swiftshader-params.json` (то, что профиль класса SwiftShader
/// передаёт крейту).
fn swiftshader() -> GpuConfig {
    let shader = [p(15, 15, 10), p(15, 15, 10), p(127, 127, 23), p(15, 14, 0), p(15, 14, 0), p(31, 30, 0)];
    let common = vec![
        (c::MAX_TEXTURE_SIZE, Value::Int(8192)),
        (c::MAX_CUBE_MAP_TEXTURE_SIZE, Value::Int(16384)),
        (c::MAX_RENDERBUFFER_SIZE, Value::Int(8192)),
        (c::MAX_VERTEX_ATTRIBS, Value::Int(16)),
        (c::MAX_VERTEX_UNIFORM_VECTORS, Value::Int(4096)),
        (c::MAX_FRAGMENT_UNIFORM_VECTORS, Value::Int(4096)),
        (c::MAX_VARYING_VECTORS, Value::Int(31)),
        (c::MAX_COMBINED_TEXTURE_IMAGE_UNITS, Value::Int(64)),
        (c::MAX_VERTEX_TEXTURE_IMAGE_UNITS, Value::Int(32)),
        (c::MAX_TEXTURE_IMAGE_UNITS, Value::Int(32)),
        (c::ALIASED_LINE_WIDTH_RANGE, Value::Floats(vec![1.0, 1.0])),
        (c::ALIASED_POINT_SIZE_RANGE, Value::Floats(vec![1.0, 1023.0])),
        (c::MAX_VIEWPORT_DIMS, Value::Ints(vec![8192, 8192])),
        (c::MAX_TEXTURE_MAX_ANISOTROPY_EXT, Value::Float(16.0)),
    ];
    let mut webgl2_params = common.clone();
    webgl2_params.push((c::MAX_SAMPLES, Value::Int(4)));
    webgl2_params.push((c::MAX_3D_TEXTURE_SIZE, Value::Int(2048)));
    GpuConfig {
        unmasked_vendor: "Google Inc. (Google)".into(),
        unmasked_renderer: "ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (Subzero) (0x0000C0DE)), SwiftShader driver)"
            .into(),
        webgl1: ApiConfig {
            vendor: "WebKit".into(),
            renderer: "WebKit WebGL".into(),
            version: "WebGL 1.0 (OpenGL ES 2.0 Chromium)".into(),
            shading_language_version: "WebGL GLSL ES 1.0 (OpenGL ES GLSL ES 1.0 Chromium)".into(),
            params: common,
            extensions: chrome_extensions("webgl"),
            precisions: [shader, shader],
        },
        webgl2: ApiConfig {
            vendor: "WebKit".into(),
            renderer: "WebKit WebGL".into(),
            version: "WebGL 2.0 (OpenGL ES 3.0 Chromium)".into(),
            shading_language_version: "WebGL GLSL ES 3.00 (OpenGL ES GLSL ES 3.0 Chromium)".into(),
            params: webgl2_params,
            extensions: chrome_extensions("webgl2"),
            precisions: [shader, shader],
        },
    }
}

/// Хеш сцены `key` из вывода страницы в Chrome (`"key":{"hash":"…"`).
fn chrome_hash(key: &str) -> &'static str {
    let at = CHROME_TRIANGLE.find(&format!("\"{key}\":{{\"hash\":\"")).expect("сцена в triangle.json") + key.len() + 12;
    &CHROME_TRIANGLE[at..at + 64]
}

fn f32_bytes(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// Сцена `triangle.html`: возвращает sha256 пикселей и пиксели.
fn scene(backend: &Backend, version: Version, antialias: bool) -> (String, Vec<u8>) {
    let attrs = ContextAttributes { antialias, ..ContextAttributes::default() };
    let mut gl = backend.create_context(version, attrs, &swiftshader(), 64, 64).expect("контекст");
    let vs = gl.create_shader(c::VERTEX_SHADER).unwrap();
    gl.shader_source(
        vs,
        "attribute vec2 p; attribute vec3 c; varying vec3 v; void main(){ v = c; gl_Position = vec4(p, 0.0, 1.0); }",
    );
    gl.compile_shader(vs);
    assert!(gl.shader_compiled(vs), "{}", gl.shader_info_log(vs));
    let fs = gl.create_shader(c::FRAGMENT_SHADER).unwrap();
    gl.shader_source(fs, "precision mediump float; varying vec3 v; void main(){ gl_FragColor = vec4(v, 1.0); }");
    gl.compile_shader(fs);
    assert!(gl.shader_compiled(fs), "{}", gl.shader_info_log(fs));
    let pr = gl.create_program().unwrap();
    gl.attach_shader(pr, vs);
    gl.attach_shader(pr, fs);
    gl.bind_attrib_location(pr, 0, "p");
    gl.bind_attrib_location(pr, 1, "c");
    gl.link_program(pr);
    assert!(gl.program_linked(pr), "{}", gl.program_info_log(pr));
    gl.use_program(Some(pr));
    let b = gl.create_buffer().unwrap();
    gl.bind_buffer(c::ARRAY_BUFFER, Some(b));
    let verts = [-0.8, -0.7, 1.0, 0.0, 0.0, 0.9, -0.3, 0.0, 1.0, 0.0, -0.1, 0.85, 0.0, 0.0, 1.0];
    gl.buffer_data(c::ARRAY_BUFFER, &f32_bytes(&verts), c::STATIC_DRAW);
    gl.enable_vertex_attrib_array(0);
    gl.vertex_attrib_pointer(0, 2, c::FLOAT, false, 20, 0);
    gl.enable_vertex_attrib_array(1);
    gl.vertex_attrib_pointer(1, 3, c::FLOAT, false, 20, 8);
    gl.viewport(0, 0, 64, 64);
    gl.clear_color(0.2, 0.3, 0.4, 1.0);
    gl.clear(c::COLOR_BUFFER_BIT);
    gl.draw_arrays(c::TRIANGLES, 0, 3);
    let mut px = vec![0; 64 * 64 * 4];
    gl.read_pixels(0, 0, 64, 64, c::RGBA, c::UNSIGNED_BYTE, ViewType::Uint8, &mut px);
    assert_eq!(gl.get_error(), c::NO_ERROR);
    assert_eq!(gl.context_attributes().antialias, antialias);
    let hash = Sha256::digest(&px).iter().map(|b| format!("{b:02x}")).collect();
    (hash, px)
}

#[test]
fn triangle_matches_chrome() {
    let backend = backend();
    for (version, name) in [(Version::WebGl1, "webgl"), (Version::WebGl2, "webgl2")] {
        for antialias in [false, true] {
            let key = if antialias { format!("{name}_aa") } else { name.to_string() };
            let (hash, px) = scene(&backend, version, antialias);
            let center = (32 * 64 + 32) * 4;
            assert_eq!(
                hash,
                chrome_hash(&key),
                "{key}: центр {:?}, угол {:?}",
                &px[center..center + 4],
                &px[..4]
            );
        }
    }
}

#[test]
fn parameters_come_from_profile_and_state_from_angle() {
    let backend = backend();
    let gpu = swiftshader();
    let mut gl = backend.create_context(Version::WebGl1, ContextAttributes::default(), &gpu, 300, 150).unwrap();
    assert_eq!(gl.get_parameter(c::VERSION), Value::Str("WebGL 1.0 (OpenGL ES 2.0 Chromium)".into()));
    assert_eq!(gl.get_parameter(c::MAX_TEXTURE_SIZE), Value::Int(8192));
    assert_eq!(gl.get_parameter(c::VIEWPORT), Value::Ints(vec![0, 0, 300, 150]));
    assert_eq!(gl.get_parameter(c::SAMPLES), Value::Int(4));
    assert_eq!(gl.get_parameter(c::COLOR_CLEAR_VALUE), Value::Floats(vec![0.0; 4]));
    // UNMASKED_* и анизотропия — только после getExtension, иначе INVALID_ENUM и null.
    assert_eq!(gl.get_parameter(c::UNMASKED_RENDERER_WEBGL), Value::Null);
    assert_eq!(gl.get_error(), c::INVALID_ENUM);
    assert_eq!(gl.get_parameter(c::MAX_TEXTURE_MAX_ANISOTROPY_EXT), Value::Null);
    assert_eq!(gl.get_error(), c::INVALID_ENUM);
    assert_eq!(gl.get_extension("webgl_debug_renderer_info"), Ok(true));
    assert_eq!(gl.get_extension("WEBGL_no_such_extension"), Ok(false));
    assert_eq!(gl.get_parameter(c::UNMASKED_RENDERER_WEBGL), Value::Str(gpu.unmasked_renderer.clone()));
    assert_eq!(gl.get_extension("EXT_texture_filter_anisotropic"), Ok(true));
    assert_eq!(gl.get_parameter(c::MAX_TEXTURE_MAX_ANISOTROPY_EXT), Value::Float(16.0));
    assert_eq!(gl.supported_extensions().as_deref(), Some(&gpu.webgl1.extensions[..]));
    assert_eq!(gl.shader_precision_format(c::FRAGMENT_SHADER, c::MEDIUM_FLOAT), Some(p(15, 15, 10)));
    assert_eq!(gl.shader_precision_format(c::FRAGMENT_SHADER, c::RGBA), None);
    assert_eq!(gl.get_error(), c::INVALID_ENUM);
    assert_eq!(gl.get_error(), c::NO_ERROR);
    let mut gl2 = backend.create_context(Version::WebGl2, ContextAttributes::default(), &gpu, 1, 1).unwrap();
    assert_eq!(gl2.get_parameter(c::MAX_3D_TEXTURE_SIZE), Value::Int(2048));
    assert_eq!(gl2.supported_extensions().as_deref(), Some(&gpu.webgl2.extensions[..]));
}

/// Каждое расширение из списка включается, и список после этого тот же, что у Chrome.
#[test]
fn every_supported_extension_enables() {
    let backend = backend();
    let gpu = swiftshader();
    for (version, list) in [(Version::WebGl1, &gpu.webgl1.extensions), (Version::WebGl2, &gpu.webgl2.extensions)] {
        let mut gl = backend.create_context(version, ContextAttributes::default(), &gpu, 1, 1).unwrap();
        for name in list {
            assert_eq!(gl.get_extension(name), Ok(true), "{version:?} {name}");
        }
        assert_eq!(gl.supported_extensions().as_ref(), Some(list), "{version:?}");
        assert_eq!(gl.get_error(), c::NO_ERROR, "{version:?}");
    }
}

#[test]
fn read_pixels_validates_like_blink() {
    let backend = backend();
    let mut gl = backend.create_context(Version::WebGl1, ContextAttributes::default(), &swiftshader(), 4, 4).unwrap();
    let mut px = vec![7; 4 * 4 * 4 - 1];
    gl.read_pixels(0, 0, -1, 4, c::RGBA, c::UNSIGNED_BYTE, ViewType::Uint8, &mut px);
    assert_eq!(gl.get_error(), c::INVALID_VALUE);
    gl.read_pixels(0, 0, 4, 4, c::RGBA, c::UNSIGNED_BYTE, ViewType::Uint8, &mut px);
    assert_eq!(gl.get_error(), c::INVALID_OPERATION);
    assert!(px.iter().all(|&b| b == 7), "при ошибке буфер не тронут");
    gl.read_pixels(0, 0, i32::MAX, i32::MAX, c::RGBA, c::UNSIGNED_BYTE, ViewType::Uint8, &mut px);
    assert_eq!(gl.get_error(), c::INVALID_VALUE);
    // Каждая порождённая ошибка — один раз до getError.
    gl.read_pixels(0, 0, -1, 0, c::RGBA, c::UNSIGNED_BYTE, ViewType::Uint8, &mut px);
    gl.read_pixels(0, 0, 0, -1, c::RGBA, c::UNSIGNED_BYTE, ViewType::Uint8, &mut px);
    assert_eq!(gl.get_error(), c::INVALID_VALUE);
    assert_eq!(gl.get_error(), c::NO_ERROR);
    let mut px = vec![7; 4 * 4 * 4];
    gl.read_pixels(0, 0, 4, 4, c::RGBA, c::UNSIGNED_BYTE, ViewType::Uint8, &mut px);
    assert_eq!(gl.get_error(), c::NO_ERROR);
    assert!(px.iter().all(|&b| b == 0), "новый буфер рисования — нули");
    // ValidateReadPixelsFormatAndType WebGL1: формат вне ALPHA/RGB/RGBA и тип FLOAT без
    // OES_texture_float — INVALID_ENUM; вид представления не по типу — INVALID_OPERATION.
    gl.read_pixels(0, 0, 1, 1, 0x1903, c::UNSIGNED_BYTE, ViewType::Uint8, &mut px);
    assert_eq!(gl.get_error(), c::INVALID_ENUM);
    gl.read_pixels(0, 0, 1, 1, c::RGBA, c::FLOAT, ViewType::Float32, &mut px);
    assert_eq!(gl.get_error(), c::INVALID_ENUM);
    gl.read_pixels(0, 0, 1, 1, c::RGBA, c::UNSIGNED_BYTE, ViewType::Uint16, &mut px);
    assert_eq!(gl.get_error(), c::INVALID_OPERATION);
    // Размер по ComputeImageSizeInBytes: PACK_ALIGNMENT 8, 1×2 RGBA — 8 + 4 = 12 байт.
    gl.pixel_store(0x0D05, 8);
    let mut px = vec![7; 11];
    gl.read_pixels(0, 0, 1, 2, c::RGBA, c::UNSIGNED_BYTE, ViewType::Uint8, &mut px);
    assert_eq!(gl.get_error(), c::INVALID_OPERATION);
    let mut px = vec![7; 12];
    gl.read_pixels(0, 0, 1, 2, c::RGBA, c::UNSIGNED_BYTE, ViewType::Uint8, &mut px);
    assert_eq!(gl.get_error(), c::NO_ERROR);
    assert_eq!(px, [0, 0, 0, 0, 7, 7, 7, 7, 0, 0, 0, 0], "строки с выравниванием 8");
}

#[test]
fn profile_of_other_device_is_refused() {
    let backend = backend();
    let mut gpu = swiftshader();
    gpu.unmasked_renderer = "ANGLE (NVIDIA, NVIDIA GeForce GTX 1660 Direct3D11 vs_5_0 ps_5_0, D3D11)".into();
    let err = backend.create_context(Version::WebGl1, ContextAttributes::default(), &gpu, 1, 1).err().unwrap();
    assert!(matches!(err, Error::ProfileMismatch { ref what, .. } if what == "UNMASKED_RENDERER_WEBGL"), "{err}");
    let mut gpu = swiftshader();
    gpu.webgl1.precisions[1][1] = p(127, 127, 23);
    let err = backend.create_context(Version::WebGl1, ContextAttributes::default(), &gpu, 1, 1).err().unwrap();
    assert!(matches!(err, Error::ProfileMismatch { .. }), "{err}");
    let mut gpu = swiftshader();
    gpu.webgl2.extensions.retain(|e| e != "OVR_multiview2");
    let err = backend.create_context(Version::WebGl2, ContextAttributes::default(), &gpu, 1, 1).err().unwrap();
    assert!(matches!(err, Error::ProfileMismatch { ref what, .. } if what == "getSupportedExtensions"), "{err}");
    let mut gpu = swiftshader();
    gpu.webgl1.params.push((c::VIEWPORT, Value::Ints(vec![0, 0, 1, 1])));
    let err = backend.create_context(Version::WebGl1, ContextAttributes::default(), &gpu, 1, 1).err().unwrap();
    assert!(matches!(err, Error::ProfileMismatch { ref what, .. } if what == "0x0BA2"), "{err}");
    let mut gpu = swiftshader();
    gpu.webgl1.params.retain(|(p, _)| *p != c::MAX_TEXTURE_MAX_ANISOTROPY_EXT);
    gpu.webgl1.params.push((c::MAX_TEXTURE_MAX_ANISOTROPY_EXT, Value::Float(8.0)));
    let err = backend.create_context(Version::WebGl1, ContextAttributes::default(), &gpu, 1, 1).err().unwrap();
    assert!(matches!(err, Error::ProfileMismatch { ref what, .. } if what == "0x84FF"), "{err}");
}
