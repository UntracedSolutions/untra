//! Объявленное сверх умений рендерера (ADR 159): аргументы проверяются по объявленному, недоступное —
//! `OUT_OF_MEMORY`, контекст жив. И строгая сверка профилей SwiftShader каталога с загруженным рендерером.

use super::limits_tests::{BOTH, NVIDIA, SWIFTSHADER, amd, backend, config, nvidia};
use super::*;
use crate::consts as c;

const TEXTURE_2D: u32 = 0x0DE1;
const CUBE_POSITIVE_X: u32 = 0x8515;
const RGBA4: u32 = 0x8056;

pub(crate) fn set(gpu: &mut GpuConfig, pname: u32, v: Value) {
    for api in [&mut gpu.webgl1, &mut gpu.webgl2] {
        api.params.iter_mut().find(|(p, _)| *p == pname).unwrap().1 = v.clone();
    }
}

fn image(gl: &mut Context, target: u32, level: i32, w: i32, h: i32) -> u32 {
    gl.tex_image_2d(target, level, c::RGBA as i32, w, h, 0, c::RGBA, c::UNSIGNED_BYTE, None);
    gl.get_error()
}

/// Между пределом рендерера (8192) и объявленным (16384) — `OUT_OF_MEMORY`, выше — `INVALID_VALUE`; объект и
/// привязка прежние, контекст жив. Прочие ошибки вызова важнее нехватки памяти.
#[test]
fn storage_between_the_limits_is_out_of_memory() {
    let backend = backend();
    for gpu in [nvidia(), amd()] {
        for version in BOTH {
            let mut gl = backend.create_card_context(version, ContextAttributes::default(), &gpu, 4, 4).unwrap();
            assert_eq!(gl.get_parameter(c::MAX_TEXTURE_SIZE), Value::Int(16384));
            assert_eq!(gl.get_parameter(c::MAX_RENDERBUFFER_SIZE), Value::Int(16384));
            for (level, w, want) in [(0, 8192, false), (0, 8193, true), (0, 16385, true), (1, 4096, false), (1, 4097, true), (-1, 9000, false)] {
                assert_eq!(gl.tex_image_beyond(TEXTURE_2D, level, w, 1), want, "уровень {level}, сторона {w}");
            }
            let texture = gl.create_texture().unwrap();
            gl.bind_texture(TEXTURE_2D, Some(texture));
            assert_eq!(image(&mut gl, TEXTURE_2D, 0, 2, 2), c::NO_ERROR);
            assert_eq!(image(&mut gl, TEXTURE_2D, 0, 8193, 1), c::OUT_OF_MEMORY);
            assert_eq!(image(&mut gl, TEXTURE_2D, 0, 16384, 16384), c::OUT_OF_MEMORY);
            assert_eq!(image(&mut gl, TEXTURE_2D, 0, 16385, 1), c::INVALID_VALUE);
            assert_eq!(image(&mut gl, TEXTURE_2D, 15, 1, 1), c::INVALID_VALUE);
            gl.tex_image_2d(TEXTURE_2D, 0, c::RGBA as i32, 8193, 1, 0, 0x1234, c::UNSIGNED_BYTE, None);
            assert_eq!(gl.get_error(), c::INVALID_ENUM, "формат важнее размера");
            assert_eq!(gl.get_error(), c::NO_ERROR);
            // Привязка и хранилище 2 × 2 прежние.
            gl.tex_sub_image_2d(TEXTURE_2D, 0, 1, 1, 1, 1, c::RGBA, c::UNSIGNED_BYTE, &[1, 2, 3, 4]);
            assert_eq!(gl.get_error(), c::NO_ERROR);
            gl.tex_sub_image_2d(TEXTURE_2D, 0, 2, 0, 1, 1, c::RGBA, c::UNSIGNED_BYTE, &[1, 2, 3, 4]);
            assert_eq!(gl.get_error(), c::INVALID_VALUE);

            gl.renderbuffer_storage(GL_RENDERBUFFER, RGBA4, 8193, 1);
            assert_eq!(gl.get_error(), c::INVALID_OPERATION, "без привязки");
            let rb = gl.create_renderbuffer().unwrap();
            gl.bind_renderbuffer(Some(rb));
            gl.renderbuffer_storage(GL_RENDERBUFFER, RGBA4, 3, 5);
            assert_eq!(gl.get_error(), c::NO_ERROR);
            for (w, internal, want) in [
                (8193, RGBA4, c::OUT_OF_MEMORY),
                (16384, RGBA4, c::OUT_OF_MEMORY),
                (16385, RGBA4, c::INVALID_VALUE),
                (8193, 0x1234, c::INVALID_ENUM),
            ] {
                gl.renderbuffer_storage(GL_RENDERBUFFER, internal, w, 1);
                assert_eq!((gl.get_error(), gl.get_error()), (want, c::NO_ERROR), "{w}");
            }
            let angle = gl.gl().unwrap();
            assert_eq!(angle.get(Get::Int(GL_RENDERBUFFER_BINDING))[0] as u32, rb.0);
            assert!(!gl.is_context_lost());
            gl.clear(c::COLOR_BUFFER_BIT);
            assert_eq!(gl.get_error(), c::NO_ERROR);
        }
    }
}

/// Объявлено меньше, чем умеет рендерер: сверх объявленного — `INVALID_VALUE`, хотя рендерер смог бы.
#[test]
fn storage_above_a_low_limit_is_refused() {
    let mut gpu = config(SWIFTSHADER);
    set(&mut gpu, c::MAX_TEXTURE_SIZE, Value::Int(2048));
    set(&mut gpu, c::MAX_CUBE_MAP_TEXTURE_SIZE, Value::Int(1024));
    set(&mut gpu, c::MAX_RENDERBUFFER_SIZE, Value::Int(512));
    let backend = backend();
    for version in BOTH {
        // Буфер рисования — по объявленным: сторона цвета не больше `MAX_TEXTURE_SIZE`, а с глубиной за
        // `MAX_RENDERBUFFER_SIZE` Chrome делит размер пополам, пока хранилище не выделится.
        let flat = ContextAttributes { depth: false, stencil: false, antialias: false, ..Default::default() };
        let gl = backend.create_context(version, flat, &gpu, 4000, 1000).unwrap();
        assert_eq!(gl.drawing_buffer_size(), (2048, 1000));
        let mut gl = backend.create_context(version, ContextAttributes::default(), &gpu, 4000, 1000).unwrap();
        assert_eq!(gl.drawing_buffer_size(), (512, 250));
        let texture = gl.create_texture().unwrap();
        gl.bind_texture(TEXTURE_2D, Some(texture));
        assert_eq!(image(&mut gl, TEXTURE_2D, 0, 2048, 1), c::NO_ERROR);
        assert_eq!(image(&mut gl, TEXTURE_2D, 0, 2049, 1), c::INVALID_VALUE);
        let cube = gl.create_texture().unwrap();
        gl.bind_texture(0x8513, Some(cube));
        assert_eq!(image(&mut gl, CUBE_POSITIVE_X, 0, 1024, 1024), c::NO_ERROR);
        assert_eq!(image(&mut gl, CUBE_POSITIVE_X, 0, 1025, 1025), c::INVALID_VALUE);
        let rb = gl.create_renderbuffer().unwrap();
        gl.bind_renderbuffer(Some(rb));
        gl.renderbuffer_storage(GL_RENDERBUFFER, RGBA4, 513, 1);
        assert_eq!(gl.get_error(), c::INVALID_VALUE);
    }
}

/// Правленый профиль SwiftShader (движок его от каталожного не отличает) — тот же путь: значение читается
/// как записано, контекст жив.
#[test]
fn edited_swiftshader_profile_keeps_the_context() {
    let mut gpu = config(SWIFTSHADER);
    gpu.unmasked_renderer = "ANGLE (Other, Other Device, D3D11)".into();
    set(&mut gpu, c::MAX_VERTEX_ATTRIBS, Value::Int(20));
    set(&mut gpu, c::MAX_COMBINED_TEXTURE_IMAGE_UNITS, Value::Int(80));
    set(&mut gpu, c::MAX_VIEWPORT_DIMS, Value::Ints(vec![10000, 10000]));
    set(&mut gpu, c::MAX_TEXTURE_MAX_ANISOTROPY_EXT, Value::Float(4.0));
    let backend = backend();
    for version in BOTH {
        let mut gl = backend.create_context(version, ContextAttributes::default(), &gpu, 4, 4).unwrap();
        assert_eq!(gl.get_extension("WEBGL_debug_renderer_info"), Ok(true));
        assert_eq!(gl.get_parameter(c::UNMASKED_RENDERER_WEBGL), Value::Str(gpu.unmasked_renderer.clone()));
        for (index, want) in [(15, c::NO_ERROR), (16, c::OUT_OF_MEMORY), (19, c::OUT_OF_MEMORY), (20, c::INVALID_VALUE)] {
            gl.enable_vertex_attrib_array(index);
            assert_eq!(gl.get_error(), want, "enable {index}");
            gl.disable_vertex_attrib_array(index);
            assert_eq!(gl.get_error(), want, "disable {index}");
        }
        for (unit, want) in [(63, c::NO_ERROR), (64, c::OUT_OF_MEMORY), (80, c::INVALID_ENUM)] {
            assert_eq!(gl.active_texture(GL_TEXTURE0 + unit), want == c::NO_ERROR);
            assert_eq!(gl.get_error(), want, "activeTexture {unit}");
        }
        assert_eq!(gl.get_parameter(0x84E0), Value::Int(i64::from(GL_TEXTURE0) + 63));
        gl.viewport(0, 0, 9000, 1);
        assert_eq!((gl.get_error(), gl.get_parameter(c::VIEWPORT)), (c::OUT_OF_MEMORY, Value::Ints(vec![0, 0, 4, 4])));
        gl.viewport(0, 0, 8192, 1);
        assert_eq!((gl.get_error(), gl.get_parameter(c::VIEWPORT)), (c::NO_ERROR, Value::Ints(vec![0, 0, 8192, 1])));
        let texture = gl.create_texture().unwrap();
        gl.bind_texture(TEXTURE_2D, Some(texture));
        assert_eq!(gl.get_extension("EXT_texture_filter_anisotropic"), Ok(true));
        for (v, want) in [(4, c::NO_ERROR), (5, c::INVALID_VALUE)] {
            gl.tex_parameter_i(TEXTURE_2D, 0x84FE, v);
            assert_eq!(gl.get_error(), want, "anisotropy {v}");
        }
    }
}

/// `getSupportedExtensions` и `getExtension` согласованы: порядок профиля без повторов минус недоступное;
/// каждое недоступное имя — отдельная запись, опечатка тоже.
#[test]
fn extensions_are_what_the_renderer_can_do() {
    let mut gpu = nvidia();
    for api in [&mut gpu.webgl1, &mut gpu.webgl2] {
        api.extensions.reverse();
        api.extensions.insert(1, "WEBGL_lose_contxt".into());
        api.extensions.push(api.extensions[0].clone());
    }
    let declared = declare(&gpu);
    let backend = backend();
    for version in BOTH {
        let (api, name) = if version == Version::WebGl2 { (&gpu.webgl2, "webgl2") } else { (&gpu.webgl1, "webgl") };
        let mut gl = backend.create_card_context(version, ContextAttributes::default(), &gpu, 1, 1).unwrap();
        let listed = gl.supported_extensions().unwrap();
        let mut unique = api.extensions.clone();
        assert_eq!(unique.pop().as_ref(), unique.first(), "повтор");
        let have: Vec<&String> = unique.iter().filter(|e| listed.contains(e)).collect();
        assert_eq!(listed.iter().collect::<Vec<_>>(), have, "порядок профиля");
        for e in &unique {
            assert_eq!(gl.get_extension(e), Ok(listed.contains(e)), "{e}");
            let notes = declared.reduced.iter().filter(|r| r.api == name && r.name == *e && r.works.is_none()).count();
            assert_eq!(notes, usize::from(!listed.contains(e)), "{e}");
        }
        assert!(unique.iter().any(|e| e == "WEBGL_lose_contxt"));
        // Включённые расширения список не меняют.
        assert_eq!(gl.supported_extensions(), Some(listed));
    }
}

/// Отличия профиля SwiftShader от загруженного рендерера: строки, все пределы, точности, расширения. У
/// профиля каталога их быть не должно (прежде это проверял движок, ADR 072).
fn differences(backend: &Backend, json: &str) -> Vec<String> {
    let gpu = config(json);
    let mut out = Vec::new();
    for version in BOTH {
        let api = if version == Version::WebGl2 { &gpu.webgl2 } else { &gpu.webgl1 };
        // Таблицу пределов и расширений с самим рендерером сверяет `check_abilities`.
        let mut gl = backend.create_context(version, ContextAttributes::default(), &gpu, 1, 1).unwrap();
        let angle = gl.gl().unwrap();
        let (vendor, renderer) = (angle.get_string(c::VENDOR), angle.get_string(c::RENDERER));
        if vendor != gpu.unmasked_vendor || !renderer_matches(&gpu.unmasked_renderer, &renderer) {
            out.push(format!("{version:?} unmasked {renderer}"));
        }
        for l in limits::LIMITS.iter().filter(|l| !l.renderer(version).is_empty()) {
            let want = (l.pname, limits::value(l.read, l.renderer(version)));
            if !api.params.contains(&want) {
                out.push(format!("{version:?} {}", l.name));
            }
        }
        if api.extensions != limits::renderer_extensions(version) {
            out.push(format!("{version:?} extensions"));
        }
        for (s, shader) in [c::VERTEX_SHADER, c::FRAGMENT_SHADER].into_iter().enumerate() {
            for (i, prec) in PRECISIONS.into_iter().enumerate() {
                let (range_min, range_max, precision) = angle.shader_precision_format(shader, prec);
                if api.precisions[s][i] != (Precision { range_min, range_max, precision }) {
                    out.push(format!("{version:?} precision 0x{shader:04X} 0x{prec:04X}"));
                }
            }
        }
    }
    out
}

#[test]
fn swiftshader_profiles_are_the_loaded_renderer() {
    let backend = backend();
    assert_eq!(differences(&backend, SWIFTSHADER), Vec::<String>::new());
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../profile/examples");
    for file in std::fs::read_dir(examples).unwrap() {
        let path = file.unwrap().path();
        let Some(json) = std::fs::read_to_string(&path).ok().filter(|_| path.extension().is_some_and(|e| e == "json")) else { continue };
        if json.contains(SWIFTSHADER_DEVICE) || json.contains("\"name\": \"swiftshader\"") {
            assert_eq!(differences(&backend, &json), Vec::<String>::new(), "{}", path.display());
        }
    }
    // Сверка видит каждое изменённое поле и чужую карту.
    for (from, to, want) in [
        ("\"MAX_TEXTURE_SIZE\":8192", "\"MAX_TEXTURE_SIZE\":4096", "MAX_TEXTURE_SIZE"),
        ("\"SUBPIXEL_BITS\":4", "\"SUBPIXEL_BITS\":8", "SUBPIXEL_BITS"),
        ("\"EXT_blend_minmax\",", "", "extensions"),
        ("0x0000C0DE", "0x0000BEEF", "unmasked"),
        ("\"rangeMin\":15,\"rangeMax\":15", "\"rangeMin\":14,\"rangeMax\":15", "precision"),
    ] {
        let edited = SWIFTSHADER.replace(from, to);
        assert_ne!(edited, SWIFTSHADER, "{from}");
        let have = differences(&backend, &edited);
        assert!(!have.is_empty() && have.iter().all(|d| d.contains(want)), "{from}: {have:?}");
    }
    assert!(differences(&backend, NVIDIA).len() > 20);
}

/// Известные метки JIT Reactor в имени устройства SwiftShader.
const JIT_LABELS: [&str; 2] = ["Subzero", "LLVM 10.0.0"];

/// Сверка `UNMASKED_RENDERER_WEBGL` профиля с рендерером бэкенда (ADR 144). SwiftShader на
/// ARM64 собирается с JIT Reactor LLVM, на x86 — с Subzero; единственное отличие от Chrome x86 —
/// метка JIT в имени устройства (`SwiftShader Device (LLVM 10.0.0)` против
/// `SwiftShader Device (Subzero)`). Измерено: растры четырёх сцен треугольника, пределы,
/// точности и расширения побитово совпадают. Поэтому у строк, где с обеих сторон есть
/// `SwiftShader Device (` сразу следует одна из известных меток (`JIT_LABELS`) и `)`, метки
/// могут различаться, остальное — точно. Любая иная метка (произвольная, пустая, со скобкой)
/// не нормализуется: строки сверяются точно. Прочие рендереры сверяются точно. Страница по-прежнему видит строку профиля.
fn renderer_matches(profile: &str, backend: &str) -> bool {
    if profile == backend {
        return true;
    }
    match (swiftshader_split(profile), swiftshader_split(backend)) {
        (Some(p), Some(b)) => p == b,
        _ => false,
    }
}

/// Строка без метки JIT: (до метки включая префикс, после закрывающей скобки метки).
fn swiftshader_split(s: &str) -> Option<(&str, &str)> {
    let at = s.find(SWIFTSHADER_DEVICE)? + SWIFTSHADER_DEVICE.len();
    let tail = &s[at..];
    let label = JIT_LABELS.iter().find(|l| {
        tail.strip_prefix(**l).is_some_and(|r| r.starts_with(')'))
    })?;
    Some((&s[..at], &tail[label.len()..]))
}

const SUBZERO: &str = "ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (Subzero) (0x0000C0DE)), SwiftShader driver)";

#[test]
fn jit_label_is_normalized() {
    let llvm = SUBZERO.replace("Subzero", "LLVM 10.0.0");
    assert!(renderer_matches(SUBZERO, SUBZERO));
    assert!(renderer_matches(SUBZERO, &llvm));
    assert!(renderer_matches(&llvm, SUBZERO));
}

#[test]
fn other_differences_are_refused() {
    let llvm = SUBZERO.replace("Subzero", "LLVM 10.0.0");
    assert!(!renderer_matches(SUBZERO, &llvm.replace("0x0000C0DE", "0x0000BEEF")));
    assert!(!renderer_matches(SUBZERO, &llvm.replace("Vulkan 1.3.0", "Vulkan 1.2.0")));
    assert!(!renderer_matches(SUBZERO, &llvm.replace("Google,", "Other,")));
    assert!(!renderer_matches(SUBZERO, &llvm.replace("SwiftShader driver", "other driver")));
}

#[test]
fn unknown_label_is_refused() {
    let fake = |l: &str| SUBZERO.replace("Subzero", l);
    for l in ["Foo", "", "Fake (GPU", "Subzero (x", "subzero"] {
        assert!(!renderer_matches(SUBZERO, &fake(l)), "{l:?}");
        assert!(!renderer_matches(&fake(l), SUBZERO), "{l:?}");
    }
    let llvm = fake("LLVM 10.0.0");
    assert!(!renderer_matches(&llvm, &fake("Foo")));
    let evil = "ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (Fake (GPU) (0x0000C0DE)), SwiftShader driver)";
    assert!(!renderer_matches(SUBZERO, evil));
    assert!(!renderer_matches(evil, SUBZERO));
    assert!(renderer_matches(evil, evil));
}

#[test]
fn non_swiftshader_is_exact() {
    let nv = "ANGLE (NVIDIA, NVIDIA GeForce RTX 3080 (Subzero), OpenGL 4.5)";
    assert!(renderer_matches(nv, nv));
    assert!(!renderer_matches(nv, &nv.replace("Subzero", "LLVM 10.0.0")));
    assert!(!renderer_matches(nv, SUBZERO));
    assert!(!renderer_matches(SUBZERO, "ANGLE (Google, Vulkan 1.3.0 (Other Device (Subzero)))"));
}
