use super::*;
use crate::declared_tests::set;
use crate::limits_tests::{BOTH, SWIFTSHADER, amd, backend, config, nvidia};
use crate::{ContextAttributes, Value};

/// Программа версии `version`: объявления и тело каждого этапа.
fn build(gl: &mut Context, vs: (&str, &str), fs: (&str, &str)) -> (Program, bool) {
    let es3 = gl.version == Version::WebGl2;
    let head = if es3 { "#version 300 es\n" } else { "" };
    let out = if es3 { "out highp vec4 o;\n" } else { "#define o gl_FragColor\n" };
    let program = gl.create_program().unwrap();
    for (kind, src) in [
        (
            c::VERTEX_SHADER,
            format!("{head}{}\nvoid main() {{ gl_Position = vec4(0.0, 0.0, 0.0, 1.0); {} }}", vs.0, vs.1),
        ),
        (c::FRAGMENT_SHADER, format!("{head}precision highp float;\n{out}{}\nvoid main() {{ o = vec4(1.0); {} }} // конец", fs.0, fs.1)),
    ] {
        let shader = gl.create_shader(kind).unwrap();
        gl.shader_source(shader, &src);
        gl.compile_shader(shader);
        assert!(gl.shader_compiled(shader), "{}\n{src}", gl.shader_info_log(shader));
        assert_eq!(gl.shader_source_text(shader), src, "getShaderSource — исходник страницы");
        gl.attach_shader(program, shader);
        // Удалённый шейдер живёт, пока прикреплён.
        gl.delete_shader(shader);
    }
    gl.link_program(program);
    let linked = gl.program_linked(program);
    (program, linked)
}

/// Ровно объявленное компонуется, на единицу больше — отказ с числом профиля в журнале.
#[test]
fn programs_are_held_to_the_declared_limits() {
    let backend = backend();
    for gpu in [nvidia(), amd()] {
        for version in BOTH {
            let mut gl = backend.create_card_context(version, ContextAttributes::default(), &gpu, 4, 4).unwrap();
            let es3 = version == Version::WebGl2;
            let texture = if es3 { "texture" } else { "texture2D" };
            let uniforms = |n: i64| format!("uniform highp vec4 a[{n}];");
            let textures = |n: i64| format!("uniform sampler2D t[{n}];");
            let sample = format!("+= {texture}(t[0], vec2(0.0));");
            for (stage, (pname, name)) in UNIFORMS.into_iter().enumerate() {
                let (declared, real) = gl.limit(pname);
                assert!(declared <= real);
                for (n, ok) in [(declared, true), (declared + 1, false)] {
                    let decl = uniforms(n);
                    let (program, linked) = if stage == 0 {
                        build(&mut gl, (&decl, "gl_Position += a[0];"), ("", ""))
                    } else {
                        build(&mut gl, ("", ""), (&decl, "o += a[0];"))
                    };
                    assert_eq!(linked, ok, "{version:?} {name} {n}");
                    let log = gl.program_info_log(program);
                    assert_eq!(log.contains(&format!("exceeds {name}({declared})")), !ok, "{log}");
                    if ok {
                        assert_eq!(gl.program_parameter(program, GL_ACTIVE_UNIFORMS), Value::Int(1), "добавки не видно");
                    }
                }
            }
            for (stage, (pname, name)) in SAMPLERS.into_iter().enumerate() {
                let declared = gl.limit(pname).0;
                assert_eq!(declared, 16);
                for (n, ok) in [(16, true), (17, false)] {
                    let decl = textures(n);
                    let (program, linked) = if stage == 0 {
                        build(&mut gl, (&decl, &format!("gl_Position {sample}")), ("", ""))
                    } else {
                        build(&mut gl, ("", ""), (&decl, &format!("o {sample}")))
                    };
                    assert_eq!(linked, ok, "{version:?} {name} {n}");
                    assert_eq!(gl.program_info_log(program).contains(&format!("exceeds {name}(16)")), !ok);
                }
            }
            // Этапы считаются порознь: 16 и 16 — можно.
            let (vs, fs) = (textures(16), textures(16).replace("t[", "t2["));
            let read = sample.replace("t[", "t2[");
            assert!(build(&mut gl, (&vs, &format!("gl_Position {sample}")), (&fs, &format!("o {read}"))).1);
            let (declared, _) = gl.limit(c::MAX_VARYING_VECTORS);
            assert_eq!(declared, 30);
            let (out, inp) = if es3 { ("out", "in") } else { ("varying", "varying") };
            for (n, ok) in [(30, true), (31, false)] {
                let decl = |q: &str| format!("{q} highp vec4 y[{n}];");
                let (program, linked) = build(&mut gl, (&decl(out), "y[0] = vec4(0.0);"), (&decl(inp), "o += y[0];"));
                assert_eq!(linked, ok, "{version:?} varying {n}");
                let log = gl.program_info_log(program);
                assert_eq!(log.contains("Could not pack varying y"), !ok, "{log}");
                assert!(!log.contains("untra"), "{log}");
            }
            // Встроенные занимают те же строки (`VaryingPacking.cpp`): тридцатая — у `gl_PointSize`.
            for (n, ok) in [(29, true), (30, false)] {
                let decl = |q: &str| format!("{q} highp vec4 y[{n}];");
                let (program, linked) = build(&mut gl, (&decl(out), "y[0] = vec4(0.0); gl_PointSize = 1.0;"), (&decl(inp), "o += y[0];"));
                assert_eq!(linked, ok, "{version:?} varying {n} и gl_PointSize");
                assert_eq!(gl.program_info_log(program).contains("Could not pack varying gl_PointSize"), !ok);
            }
            if es3 {
                for (n, ok) in [(12, true), (13, false)] {
                    let decl = format!("uniform B {{ highp vec4 v; }} b[{n}];");
                    let (program, linked) = build(&mut gl, (&decl, "gl_Position += b[0].v;"), ("", ""));
                    assert_eq!(linked, ok, "{version:?} блоки {n}");
                    assert_eq!(gl.program_info_log(program).contains("exceeds GL_MAX_VERTEX_UNIFORM_BUFFERS (12)"), !ok);
                }
            }
            assert_eq!(gl.get_error(), c::NO_ERROR);
        }
    }
}

/// Отдельные `vec4` и встроенные переменные у предела: что компонуется и кого называет журнал — по Chrome 157
/// с картой, у `webgl` и `webgl2` одинаково.
#[test]
fn separate_varyings_and_builtins_match_chrome() {
    let backend = backend();
    for version in BOTH {
        let mut gl = backend.create_card_context(version, ContextAttributes::default(), &nvidia(), 4, 4).unwrap();
        let (out, inp) = if version == Version::WebGl2 { ("out", "in") } else { ("varying", "varying") };
        let size = "gl_PointSize = 1.0;";
        let coord = "o += gl_PointCoord.xyxy;";
        for (vertex, fragment, over) in [
            ("", "", [None, None, Some("v30"), Some("v30")]),
            (size, "", [None, Some("gl_PointSize"), Some("v30"), Some("v30")]),
            (size, coord, [None, Some("gl_PointCoord"), Some("v30"), Some("v30")]),
        ] {
            for (n, name) in (29..).zip(over) {
                let decl = |q: &str| (0..n).map(|i| format!("{q} highp vec4 v{i};\n")).collect::<String>();
                let write: String = (0..n).map(|i| format!("v{i} = vec4({i}.0);")).collect();
                let read: String = (0..n).map(|i| format!("o += v{i};")).collect();
                let (program, linked) = build(&mut gl, (&decl(out), &(write + vertex)), (&decl(inp), &(read + fragment)));
                let log = name.map(|v| format!("Could not pack varying {v}\n")).unwrap_or_default();
                assert_eq!((linked, gl.program_info_log(program)), (name.is_none(), log), "{version:?} {n} {vertex} {fragment}");
            }
        }
    }
}

/// Номер блока в `uniform1i` текстуры — по объявленному `MAX_COMBINED_TEXTURE_IMAGE_UNITS` (32 у карты, 64 умеет
/// рендерер); целому uniform предел не указ.
#[test]
fn sampler_units_are_held_to_the_declared_limit() {
    let backend = backend();
    let mut edited = config(SWIFTSHADER);
    set(&mut edited, c::MAX_COMBINED_TEXTURE_IMAGE_UNITS, Value::Int(80));
    for version in BOTH {
        let card = backend.create_card_context(version, ContextAttributes::default(), &nvidia(), 4, 4).unwrap();
        let edited = backend.create_context(version, ContextAttributes::default(), &edited, 4, 4).unwrap();
        let (over, memory) = (c::INVALID_VALUE, c::OUT_OF_MEMORY);
        for (mut gl, cases) in [
            (card, [(31, c::NO_ERROR), (32, over), (63, over), (64, over), (-1, over)]),
            (edited, [(63, c::NO_ERROR), (64, memory), (79, memory), (80, over), (-1, over)]),
        ] {
            let texture = if version == Version::WebGl2 { "texture" } else { "texture2D" };
            let body = format!("o += {texture}(t, vec2(0.0)) + {texture}(a[0], vec2(0.0)) + {texture}(a[1], vec2(0.0)) + vec4(n);");
            let (program, linked) = build(&mut gl, ("", ""), ("uniform sampler2D t, a[2]; uniform int n;", &body));
            assert!(linked);
            gl.use_program(Some(program));
            let mut at = |name: &str| gl.uniform_location(program, name).unwrap();
            let (t, a1, n) = (at("t"), at("a[1]"), at("n"));
            for (unit, want) in cases {
                for location in [t, a1] {
                    gl.uniform_i(crate::UniformKind::I(1), location, &[unit]);
                    assert_eq!((gl.get_error(), gl.get_error()), (want, c::NO_ERROR), "{version:?} блок {unit}");
                }
                gl.uniform_i(crate::UniformKind::I(1), n, &[unit]);
                assert_eq!(gl.get_error(), c::NO_ERROR, "целый uniform {unit}");
            }
            gl.uniform_i(crate::UniformKind::I(1), t, &[0, 70]);
            assert_eq!(gl.get_error(), c::INVALID_OPERATION, "два значения не массиву");
        }
    }
}

/// Правленый профиль SwiftShader с пределами ниже рендерера: программа держится чисел профиля, как у карт.
#[test]
fn edited_swiftshader_programs_are_held_to_the_profile() {
    let backend = backend();
    let mut edited = config(SWIFTSHADER);
    set(&mut edited, c::MAX_TEXTURE_IMAGE_UNITS, Value::Int(9));
    set(&mut edited, c::MAX_FRAGMENT_UNIFORM_VECTORS, Value::Int(300));
    set(&mut edited, c::MAX_VARYING_VECTORS, Value::Int(17));
    for version in BOTH {
        let mut gl = backend.create_context(version, ContextAttributes::default(), &edited, 4, 4).unwrap();
        let es3 = version == Version::WebGl2;
        let (texture, out, inp) = if es3 { ("texture", "out", "in") } else { ("texture2D", "varying", "varying") };
        for (extra, ok) in [(0, true), (1, false)] {
            let textures = format!("uniform sampler2D t[{}];", 9 + extra);
            assert_eq!(build(&mut gl, ("", ""), (&textures, &format!("o += {texture}(t[0], vec2(0.0));"))).1, ok, "{version:?} текстуры");
            let uniforms = format!("uniform highp vec4 a[{}];", 300 + extra);
            assert_eq!(build(&mut gl, ("", ""), (&uniforms, "o += a[0];")).1, ok, "{version:?} векторы uniform");
            let varying = |q: &str| format!("{q} highp vec4 y[{}];", 17 + extra);
            assert_eq!(build(&mut gl, (&varying(out), "y[0] = vec4(0.0);"), (&varying(inp), "o += y[0];")).1, ok, "{version:?} varying");
        }
    }
}

/// Отказ не портит шейдеры: после него программа с теми же шейдерами компонуется, если предел не превышен.
#[test]
fn refused_program_leaves_shaders_as_they_were() {
    let mut gl = backend().create_card_context(Version::WebGl1, ContextAttributes::default(), &nvidia(), 4, 4).unwrap();
    let shader = |gl: &mut Context, kind, src: &str| {
        let s = gl.create_shader(kind).unwrap();
        gl.shader_source(s, src);
        gl.compile_shader(s);
        s
    };
    let vs = shader(&mut gl, c::VERTEX_SHADER, "void main() { gl_Position = vec4(0.0); }");
    let small = "precision mediump float; uniform vec4 a; void main() { gl_FragColor = a; }";
    let fs = shader(&mut gl, c::FRAGMENT_SHADER, "precision mediump float; uniform vec4 a[1025]; void main() { gl_FragColor = a[0]; }");
    // Новый исходник ещё не скомпилирован: действует прежний.
    gl.shader_source(fs, small);
    let program = gl.create_program().unwrap();
    gl.attach_shader(program, vs);
    gl.attach_shader(program, fs);
    for _ in 0..2 {
        gl.link_program(program);
        assert!(!gl.program_linked(program));
    }
    gl.compile_shader(fs);
    gl.link_program(program);
    assert!(gl.program_linked(program), "{}", gl.program_info_log(program));
    assert_eq!(gl.program_info_log(program), "");
}

/// Константы `gl_Max*` в шейдере — числа профиля (сравнение внутри шейдера, чтение пикселя).
#[test]
fn shader_constants_are_the_profile() {
    let backend = backend();
    let mut edited = config(SWIFTSHADER);
    set(&mut edited, c::MAX_TEXTURE_IMAGE_UNITS, Value::Int(24));
    let edited_contexts = BOTH.map(|v| backend.create_context(v, ContextAttributes::default(), &edited, 4, 4).unwrap());
    let cards = BOTH.map(|v| backend.create_card_context(v, ContextAttributes::default(), &nvidia(), 4, 4).unwrap());
    for mut gl in edited_contexts.into_iter().chain(cards) {
        let es3 = gl.version == Version::WebGl2;
        let mut names = vec![
            ("gl_MaxVertexAttribs", c::MAX_VERTEX_ATTRIBS, 1),
            ("gl_MaxVertexUniformVectors", c::MAX_VERTEX_UNIFORM_VECTORS, 1),
            ("gl_MaxVertexTextureImageUnits", c::MAX_VERTEX_TEXTURE_IMAGE_UNITS, 1),
            ("gl_MaxCombinedTextureImageUnits", c::MAX_COMBINED_TEXTURE_IMAGE_UNITS, 1),
            ("gl_MaxTextureImageUnits", c::MAX_TEXTURE_IMAGE_UNITS, 1),
            ("gl_MaxFragmentUniformVectors", c::MAX_FRAGMENT_UNIFORM_VECTORS, 1),
        ];
        if es3 {
            names.extend([
                ("gl_MaxVertexOutputVectors", MAX_VERTEX_OUTPUT_COMPONENTS, 4),
                ("gl_MaxFragmentInputVectors", MAX_FRAGMENT_INPUT_COMPONENTS, 4),
                ("gl_MinProgramTexelOffset", MIN_PROGRAM_TEXEL_OFFSET, 1),
                ("gl_MaxProgramTexelOffset", MAX_PROGRAM_TEXEL_OFFSET, 1),
            ]);
        } else {
            names.push(("gl_MaxVaryingVectors", c::MAX_VARYING_VECTORS, 1));
        }
        for (name, pname, per_vector) in names {
            let want = gl.limit(pname).0 / per_vector;
            let body = format!("#define N {name}\nconst int n = N;");
            let (program, linked) = build(&mut gl, ("", "gl_PointSize = 1.0;"), (&body, &format!("if (n != {want} || {name} != {want}) o = vec4(0.0);")));
            assert!(linked);
            gl.use_program(Some(program));
            gl.viewport(0, 0, 1, 1);
            gl.draw_arrays(0, 0, 1);
            let mut px = [0; 4];
            gl.read_pixels(0, 0, 1, 1, c::RGBA, c::UNSIGNED_BYTE, crate::ViewType::Uint8, &mut px);
            assert_eq!(px, [255; 4], "{:?} {name} = {want}", gl.version);
        }
    }
}

#[test]
fn constants_are_replaced_only_in_code() {
    let value = |name: &str, _: bool, clip: bool| match name {
        "gl_MaxA" => Some(7),
        "gl_MinB" => Some(-8),
        "gl_MaxClip" if clip => Some(3),
        _ => None,
    };
    let replace = |src: &str| substitute(src, value).unwrap_or_else(|| src.to_string());
    for (src, want) in [
        ("int a=gl_MaxA;", "int a=7;"),
        ("x-gl_MinB", "x-(-8)"),
        ("gl_MaxAB xgl_MaxA", "gl_MaxAB xgl_MaxA"),
        ("// gl_MaxA\n/* gl_MaxA\n */gl_MaxA", "// gl_MaxA\n/* gl_MaxA\n */7"),
        ("// ж \\\ngl_MaxA\ngl_MaxA", "// ж \\\ngl_MaxA\n7"),
        (
            "#if gl_MaxA > 1\n#define gl_MaxA gl_MaxA\n#define N \\\n gl_MaxA\n#endif",
            "#if gl_MaxA > 1\n#define gl_MaxA 7\n#define N \\\n 7\n#endif",
        ),
        (
            "gl_MaxClip\n#extension GL_ANGLE_clip_cull_distance : enable\ngl_MaxClip",
            "gl_MaxClip\n#extension GL_ANGLE_clip_cull_distance : enable\n3",
        ),
    ] {
        assert_eq!(replace(src), want);
    }
}

/// Оценка varying — сверху; чего без препроцессора не посчитать, то `None`.
#[test]
fn varying_estimate_is_an_upper_bound() {
    for (src, want) in [
        ("varying vec2 a, b[3]; varying highp mat3 m;", Some(7)),
        ("#version 300 es\n#define varying out\nvarying vec4[2] a, b; void f(out vec3 x) {}", Some(5)),
        ("#version 300 es\nflat out ivec2 a; in vec4 b;", Some(1)),
        ("varying vec4 a[N];", None),
        ("#define V(x) varying vec4 x;\nV(a)", None),
        ("out vec4 a;", Some(0)),
    ] {
        assert_eq!(varying_rows(&tokens(src)).map(|(n, _)| n), want, "{src}");
    }
}

/// Текущая программа, чья новая компоновка не удалась: рисовать ею нельзя (`ValidateDrawStates` ANGLE, `kProgramNotLinked`)
/// до удачной. Отказ по пределу профиля в этом не отличается от прочих.
#[test]
fn failed_relink_of_the_program_in_use_refuses_draws() {
    let backend = backend();
    for version in BOTH {
        let mut gl = backend.create_card_context(version, ContextAttributes::default(), &nvidia(), 4, 4).unwrap();
        let declared = gl.limit(c::MAX_FRAGMENT_UNIFORM_VECTORS).0;
        let (program, linked) = build(&mut gl, ("", "gl_PointSize = 9.0;"), ("", "o = vec4(0.0, 1.0, 0.0, 1.0);"));
        assert!(linked, "{}", gl.program_info_log(program));
        gl.use_program(Some(program));
        let drawn = |gl: &mut Context| {
            gl.clear_color(0.0, 0.0, 0.0, 0.0);
            gl.clear(c::COLOR_BUFFER_BIT);
            gl.draw_arrays(0, 0, 1);
            let mut px = [9; 4];
            gl.read_pixels(1, 1, 1, 1, c::RGBA, c::UNSIGNED_BYTE, crate::ViewType::Uint8, &mut px);
            (gl.get_error(), px)
        };
        assert_eq!(drawn(&mut gl), (c::NO_ERROR, [0, 255, 0, 255]), "{version:?}: до новой компоновки");
        let es3 = version == Version::WebGl2;
        let (head, out, varying) = if es3 { ("#version 300 es\n", "out highp vec4 o;\n", "in") } else { ("", "#define o gl_FragColor\n", "varying") };
        let fragment = Shader(gl.gl().unwrap().attached_shaders(program.0)[1]);
        let refused = (c::INVALID_OPERATION, [0; 4]);
        for (case, decl, value, want) in [
            ("предел профиля", format!("uniform vec4 a[{}];", declared + 1), "a[0]", refused),
            ("ровно предел", format!("uniform vec4 a[{declared}];"), "a[0] + vec4(0.0, 0.0, 1.0, 1.0)", (c::NO_ERROR, [0, 0, 255, 255])),
            ("varying без пары", format!("{varying} vec4 v;"), "v", refused),
        ] {
            gl.shader_source(fragment, &format!("{head}precision highp float;\n{out}{decl}\nvoid main() {{ o = {value}; }}"));
            gl.compile_shader(fragment);
            gl.link_program(program);
            assert_eq!(gl.program_linked(program), want != refused, "{version:?} {case}: {}", gl.program_info_log(program));
            assert_eq!(drawn(&mut gl), want, "{version:?} {case}");
        }
    }
}
