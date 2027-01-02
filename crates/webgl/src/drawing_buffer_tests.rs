//! Буфер рисования: размер при создании и изменении (Blink `ClampedCanvasSize`, `Reshape`,
//! `DrawingBuffer::ResizeFramebufferInternal`) и сохранность состояния страницы после внутренних
//! операций (`DrawingBuffer::ScopedStateRestorer`, `RestoreCurrentFramebuffer` WebGL1/WebGL2).

use super::*;
use crate::consts as c;

const PARAMS: &str = include_str!("../tests/chrome/swiftshader-params.json");
/// `MAX_TEXTURE_SIZE` и `MAX_VIEWPORT_DIMS` SwiftShader в Chrome (`swiftshader-params.json`).
const MAX_SIZE: u32 = 8192;
const BOTH: [Version; 2] = [Version::WebGl1, Version::WebGl2];
const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const GL_DEPTH_ATTACHMENT: u32 = 0x8D00;

fn backend() -> Backend {
    // Без `UNTRA_ANGLE_DIR` — `tools/` рядом с `CARGO_HOME` (`env.sh`).
    let dir = std::env::var_os("UNTRA_ANGLE_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| {
        let cargo = std::env::var_os("CARGO_HOME").expect("UNTRA_ANGLE_DIR или CARGO_HOME (source env.sh)");
        Path::new(&cargo).with_file_name("tools").join("angle/out/untra")
    });
    Backend::load(&dir).unwrap_or_else(|e| panic!("ANGLE из {}: {e}", dir.display()))
}

fn gpu() -> GpuConfig {
    let api = |name: &str| {
        let at = &PARAMS[PARAMS.find(&format!("\"{name}\":{{")).expect("API")..];
        let list = &at[at.find("\"extensions\":[").expect("extensions") + 14..];
        let list = &list[..list.find(']').expect("конец списка")];
        let p = |range_min, range_max, precision| Precision { range_min, range_max, precision };
        let shader = [p(15, 15, 10), p(15, 15, 10), p(127, 127, 23), p(15, 14, 0), p(15, 14, 0), p(31, 30, 0)];
        ApiConfig {
            vendor: "WebKit".into(),
            renderer: "WebKit WebGL".into(),
            version: String::new(),
            shading_language_version: String::new(),
            params: Vec::new(),
            extensions: list.split(',').map(|e| e.trim_matches('"').to_string()).collect(),
            precisions: [shader, shader],
            samples: None,
        }
    };
    GpuConfig {
        unmasked_vendor: "Google Inc. (Google)".into(),
        unmasked_renderer: "ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (Subzero) (0x0000C0DE)), SwiftShader driver)".into(),
        webgl1: api("webgl"),
        webgl2: api("webgl2"),
    }
}

/// `antialias` — мультисэмпл; у ANGLE со SwiftShader неявного разрешения нет, поэтому с ним у буфера
/// рисования отдельный буфер кадра разрешения.
fn context(b: &Backend, version: Version, w: u32, h: u32, antialias: bool) -> Context {
    let attrs = ContextAttributes { antialias, stencil: true, ..Default::default() };
    b.create_context(version, attrs, &gpu(), w, h).expect("контекст")
}

fn pixel(ctx: &mut Context, x: i32, y: i32) -> [u8; 4] {
    let mut px = [9; 4];
    ctx.read_pixels(x, y, 1, 1, c::RGBA, c::UNSIGNED_BYTE, ViewType::Uint8, &mut px);
    px
}

fn fill(ctx: &mut Context, color: [u8; 4]) {
    let [r, g, b, a] = color.map(|v| f32::from(v) / 255.0);
    ctx.clear_color(r, g, b, a);
    ctx.clear(c::COLOR_BUFFER_BIT);
}

/// Буфер кадра страницы 4×4 с текстурой, залитой `color`; привязки после — буфер рисования.
fn page_framebuffer(ctx: &mut Context, color: [u8; 4]) -> Framebuffer {
    let tex = ctx.create_texture().unwrap();
    ctx.bind_texture(GL_TEXTURE_2D, Some(tex));
    ctx.tex_image_2d(GL_TEXTURE_2D, 0, c::RGBA as i32, 4, 4, 0, c::RGBA, c::UNSIGNED_BYTE, None);
    let fb = ctx.create_framebuffer().unwrap();
    ctx.bind_framebuffer(GL_FRAMEBUFFER, Some(fb));
    ctx.framebuffer_texture_2d(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, Some(tex), 0);
    fill(ctx, color);
    ctx.bind_framebuffer(GL_FRAMEBUFFER, None);
    assert_eq!(ctx.get_error(), c::NO_ERROR);
    fb
}

/// Создание: `ClampedCanvasSize` (1..`MAX_VIEWPORT_DIMS`), затем `DrawingBuffer::AdjustSize`
/// (`MAX_TEXTURE_SIZE`), без сохранения пропорций; `viewport` и ножницы — по размеру буфера.
#[test]
fn creation_clamps_size() {
    let b = backend();
    for version in BOTH {
        for antialias in [false, true] {
            for (canvas, want) in [((100_000, 2), (MAX_SIZE, 2)), ((2, 8193), (2, MAX_SIZE)), ((0, 0), (1, 1)), ((u32::MAX, 1), (MAX_SIZE, 1))] {
                let mut ctx = context(&b, version, canvas.0, canvas.1, antialias);
                assert_eq!(ctx.drawing_buffer_size(), want, "{version:?} {canvas:?}");
                let (w, h) = (want.0 as i32, want.1 as i32);
                assert_eq!(ctx.get_parameter(c::VIEWPORT), Value::Ints(vec![0, 0, w, h]));
                assert_eq!(ctx.get_parameter(0x0C10), Value::Ints(vec![0, 0, w, h]));
                assert_eq!(pixel(&mut ctx, 0, 0), [0; 4]);
                fill(&mut ctx, BLUE);
                assert_eq!(pixel(&mut ctx, w - 1, h - 1), BLUE);
                assert_eq!(pixel(&mut ctx, w, 0), [9; 4], "вне буфера приёмник не меняется");
                let s = ctx.snapshot().unwrap();
                assert_eq!((s.width, s.height), want, "снимок — размера буфера, не холста");
                assert!(s.rgba.chunks(4).all(|p| p == BLUE));
                assert_eq!(ctx.get_error(), c::NO_ERROR);
            }
        }
    }
}

/// Предел площади 5760² — только в `Reshape`: при создании Blink его не применяет.
#[test]
fn area_limit_is_reshape_only() {
    let b = backend();
    // Только цвет без мультисэмпла: большой буфер без лишней памяти.
    let attrs = ContextAttributes { antialias: false, depth: false, ..Default::default() };
    let mut ctx = b.create_context(Version::WebGl1, attrs, &gpu(), 8192, 4097).unwrap();
    assert_eq!(ctx.drawing_buffer_size(), (8192, 4097));
    // sqrtf(33177600 / (8192·4096 = 33554432)) = 0.994369 → 8145.87 × 4072.93.
    ctx.resize(8192, 4096);
    assert_eq!(ctx.drawing_buffer_size(), (8145, 4072));
    ctx.resize(5760, 5760);
    assert_eq!(ctx.drawing_buffer_size(), (5760, 5760));
}

/// `HTMLCanvasElement::Reset` зовёт `Reshape`, только если сменился размер холста; сам `Reshape`
/// очищает буфер всегда, даже если урезанный размер остался прежним.
#[test]
fn reshape_clears_when_canvas_size_changes() {
    let b = backend();
    for version in BOTH {
        for antialias in [false, true] {
            let mut ctx = context(&b, version, 9000, 1, antialias);
            fill(&mut ctx, RED);
            ctx.resize(9000, 1);
            assert_eq!(pixel(&mut ctx, 0, 0), RED, "размер холста прежний");
            ctx.resize(10_000, 1);
            assert_eq!(ctx.drawing_buffer_size(), (MAX_SIZE, 1));
            assert_eq!(pixel(&mut ctx, 0, 0), [0; 4]);
            assert!(ctx.contents_changed(), "`MarkContentsChanged` после `Resize`");
        }
    }
}

/// Не удалось выделить — размер вдвое меньше (`kResourceAdjustedRatio` 0.5, вниз) до успеха или нуля.
#[test]
fn failed_allocation_halves_size() {
    let mut tried = Vec::new();
    let got = allocate_adjusted((8192, 4097), |w, h| {
        tried.push((w, h));
        w <= 2048
    });
    assert_eq!(got, Some((2048, 1024)));
    assert_eq!(tried, [(8192, 4097), (4096, 2048), (2048, 1024)]);
    assert_eq!(allocate_adjusted((8, 2), |_, _| false), None, "8×2, 4×1, затем пусто");
}

/// Состояние GL, видимое странице через `getParameter` и рисование.
fn gl_state(ctx: &mut Context) -> Vec<(u32, Vec<f64>)> {
    let es3 = ctx.version == Version::WebGl2;
    let gl = ctx.gl().unwrap();
    let mut out = Vec::new();
    // FRAMEBUFFER_BINDING, RENDERBUFFER_BINDING, TEXTURE_BINDING_2D/CUBE_MAP, ACTIVE_TEXTURE, ARRAY_BUFFER_BINDING,
    // SCISSOR_TEST, DEPTH_TEST, STENCIL_TEST, STENCIL_(BACK_)WRITEMASK, STENCIL_CLEAR_VALUE, PACK/UNPACK_ALIGNMENT, DEPTH_WRITEMASK.
    for p in [0x8CA6, 0x8CA7, 0x8069, 0x8514, 0x84E0, 0x8894, 0x0C11, 0x0B71, 0x0B90, 0x0B98, 0x8CA5, 0x0B91, 0x0D05, 0x0CF5, 0x0B72] {
        out.push((p, gl.get(Get::Int(p))));
    }
    out.push((0x0B73, gl.get(Get::Float(0x0B73)))); // DEPTH_CLEAR_VALUE
    out.push((0x0C22, gl.get(Get::Float4(0x0C22)))); // COLOR_CLEAR_VALUE
    for p in [0x0C10, 0x0BA2, 0x0C23] {
        out.push((p, gl.get(Get::Int4(p)))); // SCISSOR_BOX, VIEWPORT, COLOR_WRITEMASK
    }
    if es3 {
        // READ_FRAMEBUFFER_BINDING, PIXEL_(UN)PACK_BUFFER_BINDING, RASTERIZER_DISCARD, READ_BUFFER, PACK_*, UNPACK_*.
        for p in [0x8CAA, 0x88ED, 0x88EF, 0x8C89, 0x0C02, 0x0D02, 0x0D03, 0x0D04, 0x0CF2, 0x0CF3, 0x0CF4, 0x806D, 0x806E] {
            out.push((p, gl.get(Get::Int(p))));
        }
    }
    assert_eq!(gl.get_error(), c::NO_ERROR);
    out
}

/// Ни одна внутренняя операция не меняет состояние страницы — при любом сочетании привязок
/// рисования и чтения, с разрешением мультисэмпла и без.
#[test]
fn internal_operations_keep_page_state() {
    let b = backend();
    for version in BOTH {
        let es3 = version == Version::WebGl2;
        for (antialias, discard) in [(false, false), (true, false), (true, true)] {
            for (draw, read) in [(false, false), (true, true), (true, false), (false, true)] {
                if !es3 && (draw != read || discard) {
                    continue;
                }
                let what = format!("{version:?} antialias={antialias} discard={discard} draw={draw} read={read}");
                let mut ctx = context(&b, version, 8, 8, antialias);
                let fbs = [page_framebuffer(&mut ctx, RED), page_framebuffer(&mut ctx, GREEN)];
                if es3 {
                    ctx.bind_framebuffer(GL_DRAW_FRAMEBUFFER, draw.then_some(fbs[0]));
                    ctx.bind_framebuffer(GL_READ_FRAMEBUFFER, read.then_some(fbs[1]));
                } else {
                    ctx.bind_framebuffer(GL_FRAMEBUFFER, draw.then_some(fbs[0]));
                }
                ctx.active_texture(GL_TEXTURE0 + 3);
                for target in [GL_TEXTURE_2D, GL_TEXTURE_CUBE_MAP] {
                    let tex = ctx.create_texture();
                    ctx.bind_texture(target, tex);
                }
                let rb = ctx.create_renderbuffer();
                ctx.bind_renderbuffer(rb);
                let buffer = ctx.create_buffer();
                ctx.bind_buffer(c::ARRAY_BUFFER, buffer);
                ctx.set_enabled(GL_SCISSOR_TEST, true);
                ctx.set_enabled(GL_DEPTH_TEST, true);
                ctx.set_enabled(GL_STENCIL_TEST, true);
                ctx.scissor(1, 2, 3, 4);
                ctx.viewport(4, 3, 2, 1);
                ctx.color_mask(false, true, false, true);
                ctx.depth_mask(false);
                ctx.stencil_mask(GL_FRONT, 0x0F);
                ctx.stencil_mask(GL_BACK, 0xF0);
                ctx.clear_color(0.25, 0.5, 0.75, 1.0);
                ctx.clear_depth(0.5);
                ctx.clear_stencil(3);
                ctx.pixel_store(0x0D05, 2);
                ctx.pixel_store(0x0CF5, 8);
                if es3 {
                    for (p, v) in [(0x0D02, 20), (0x0D03, 1), (0x0D04, 2), (0x0CF2, 21), (0x0CF3, 3), (0x0CF4, 4), (0x806D, 5), (0x806E, 22)] {
                        ctx.pixel_store(p, v);
                    }
                    let unpack = ctx.create_buffer();
                    ctx.bind_buffer(GL_PIXEL_UNPACK_BUFFER, unpack);
                    ctx.buffer_data(GL_PIXEL_UNPACK_BUFFER, &[0; 4], c::STATIC_DRAW);
                    ctx.set_enabled(GL_RASTERIZER_DISCARD, discard);
                }
                let names = ctx.supported_extensions().unwrap();
                let mut want = gl_state(&mut ctx);
                let check = |ctx: &mut Context, op: &str| {
                    assert_eq!(ctx.get_error(), c::NO_ERROR, "{what}: {op}");
                    assert_eq!(gl_state(ctx), want, "{what}: {op}");
                    // Буфер показан: следующая операция начнётся с `ClearIfComposited`.
                    ctx.contents_changed = true;
                    assert!(ctx.present());
                };
                check(&mut ctx, "present");
                let mut px = vec![0; 4096];
                ctx.read_pixels(0, 0, 1, 1, c::RGBA, c::UNSIGNED_BYTE, ViewType::Uint8, &mut px);
                check(&mut ctx, "readPixels");
                ctx.clear(c::COLOR_BUFFER_BIT | c::DEPTH_BUFFER_BIT | c::STENCIL_BUFFER_BIT);
                check(&mut ctx, "clear");
                ctx.snapshot().unwrap();
                check(&mut ctx, "snapshot");
                ctx.resize(16, 4);
                check(&mut ctx, "resize");
                if es3 {
                    let pack = ctx.create_buffer();
                    ctx.bind_buffer(GL_PIXEL_PACK_BUFFER, pack);
                    want = gl_state(&mut ctx);
                    ctx.snapshot().unwrap();
                    assert_eq!(gl_state(&mut ctx), want, "{what}: snapshot с PIXEL_PACK_BUFFER");
                }
                for name in &names {
                    assert_eq!(ctx.get_extension(name), Ok(true), "{what}: {name}");
                    assert_eq!(gl_state(&mut ctx), want, "{what}: {name}");
                }
                assert_eq!(ctx.get_error(), c::NO_ERROR, "{what}: getExtension");
                assert_eq!(ctx.supported_extensions().as_ref(), Some(&names), "{what}");
            }
        }
    }
}

/// Проба буферов кадра с плавающей точкой при включении расширений (у этой ANGLE не нужна — есть
/// `GL_CHROMIUM_color_buffer_float_*`): не зависит от привязок страницы и не меняет их.
#[test]
fn float_probe_keeps_bindings() {
    let mut ctx = context(&backend(), Version::WebGl2, 4, 4, true);
    assert_eq!(ctx.get_extension("EXT_color_buffer_float"), Ok(true));
    let fb = page_framebuffer(&mut ctx, GREEN);
    ctx.bind_framebuffer(GL_READ_FRAMEBUFFER, Some(fb));
    let unpack = ctx.create_buffer();
    ctx.bind_buffer(GL_PIXEL_UNPACK_BUFFER, unpack);
    ctx.buffer_data(GL_PIXEL_UNPACK_BUFFER, &[0; 4], c::STATIC_DRAW);
    let want = gl_state(&mut ctx);
    let probe = extensions::color_buffer_float_probe(&ctx.gl().unwrap(), true, false);
    assert!(probe.rgba && probe.full_float == Some(true));
    assert_eq!(gl_state(&mut ctx), want);
}

/// `ConvertTexInternalFormat`: в WebGL1 `OES_texture_float` включает и рисование в `RGBA` и `RGB` с `FLOAT`; обе
/// загрузки меняют формат одинаково, значения вне `[0, 1]` хранятся.
#[test]
fn float_texture_is_renderable_in_webgl1() {
    let mut ctx = context(&backend(), Version::WebGl1, 4, 4, true);
    assert_eq!(ctx.get_extension("OES_texture_float"), Ok(true));
    let bytes = |v: &[f32]| v.iter().flat_map(|v| v.to_ne_bytes()).collect::<Vec<u8>>();
    for (format, packed) in [(c::RGBA, false), (c::RGBA, true), (GL_RGB, false), (GL_RGB, true)] {
        let alpha = if format == c::RGBA { 0.1 } else { 1.0 };
        let want = bytes(&[2.5, -3.0, 1e20, alpha]);
        let data = if format == c::RGBA { &want[..] } else { &want[..12] };
        let t = ctx.create_texture();
        ctx.bind_texture(0x0DE1, t);
        if packed {
            ctx.tex_image_2d_packed(None, 0x0DE1, 0, format as i32, 1, 1, format, c::FLOAT, data);
        } else {
            ctx.tex_image_2d(0x0DE1, 0, format as i32, 1, 1, 0, format, c::FLOAT, Some(data));
        }
        let fb = ctx.create_framebuffer();
        ctx.bind_framebuffer(0x8D40, fb);
        ctx.framebuffer_texture_2d(0x8D40, 0x8CE0, 0x0DE1, t, 0);
        assert_eq!(ctx.check_framebuffer_status(0x8D40), 0x8CD5, "0x{format:04X} packed: {packed}");
        let mut px = vec![0; 16];
        ctx.read_pixels(0, 0, 1, 1, c::RGBA, c::FLOAT, ViewType::Float32, &mut px);
        assert_eq!((ctx.get_error(), &px), (c::NO_ERROR, &want), "0x{format:04X} packed: {packed}");
    }
}

/// `readPixels` WebGL2 читает из `READ_FRAMEBUFFER` — буфера рисования (разрешённого) или объекта
/// страницы, — и повторно тоже (`GetReadFramebufferBinding`, `ScopedDrawingBufferBinder`).
#[test]
fn read_pixels_uses_read_framebuffer() {
    let b = backend();
    for antialias in [false, true] {
        let mut ctx = context(&b, Version::WebGl2, 4, 4, antialias);
        let red = page_framebuffer(&mut ctx, RED);
        let green = page_framebuffer(&mut ctx, GREEN);
        fill(&mut ctx, BLUE);
        for (draw, read, want) in [
            (None, None, BLUE),
            (Some(red), None, BLUE),
            (None, Some(green), GREEN),
            (Some(red), Some(green), GREEN),
            (Some(green), Some(red), RED),
        ] {
            ctx.bind_framebuffer(GL_DRAW_FRAMEBUFFER, draw);
            ctx.bind_framebuffer(GL_READ_FRAMEBUFFER, read);
            for i in 0..3 {
                assert_eq!(pixel(&mut ctx, 1, 1), want, "antialias={antialias} {draw:?}/{read:?}, чтение {i}");
                assert_eq!(&ctx.snapshot().unwrap().rgba[..4], &BLUE, "снимок — всегда буфер рисования");
            }
        }
        // `clear` после показа — в буфер рисования, чтение остаётся у объекта страницы.
        ctx.bind_framebuffer(GL_DRAW_FRAMEBUFFER, None);
        ctx.bind_framebuffer(GL_READ_FRAMEBUFFER, Some(green));
        assert!(ctx.present());
        fill(&mut ctx, RED);
        assert_eq!(pixel(&mut ctx, 0, 0), GREEN);
        assert_eq!(&ctx.snapshot().unwrap().rgba[..4], &RED);
        // FRAMEBUFFER меняет обе привязки.
        ctx.bind_framebuffer(GL_FRAMEBUFFER, None);
        assert_eq!(pixel(&mut ctx, 0, 0), RED);
        assert_eq!(ctx.get_error(), c::NO_ERROR);
    }
}

/// Вложения, статус, `READ_BUFFER` и удаление — по привязке своей цели (`GetFramebufferBinding`,
/// `WebGL2RenderingContextBase::deleteFramebuffer`).
#[test]
fn framebuffer_calls_follow_target_binding() {
    let b = backend();
    for antialias in [false, true] {
        let mut ctx = context(&b, Version::WebGl2, 4, 4, antialias);
        let green = page_framebuffer(&mut ctx, GREEN);
        fill(&mut ctx, BLUE);
        let tex = ctx.create_texture().unwrap();
        ctx.bind_texture(GL_TEXTURE_2D, Some(tex));
        ctx.tex_image_2d(GL_TEXTURE_2D, 0, c::RGBA as i32, 4, 4, 0, c::RGBA, c::UNSIGNED_BYTE, None);
        let rb = ctx.create_renderbuffer();
        ctx.bind_renderbuffer(rb);
        ctx.renderbuffer_storage(GL_RENDERBUFFER, 0x81A5, 4, 4);
        let empty = ctx.create_framebuffer().unwrap();
        const INCOMPLETE_MISSING_ATTACHMENT: u32 = 0x8CD7;
        // Объект — только для чтения: вложение в него можно, в буфер рисования — нельзя.
        for (own, other) in [(GL_READ_FRAMEBUFFER, GL_DRAW_FRAMEBUFFER), (GL_DRAW_FRAMEBUFFER, GL_READ_FRAMEBUFFER)] {
            ctx.bind_framebuffer(GL_FRAMEBUFFER, None);
            ctx.bind_framebuffer(own, Some(empty));
            assert_eq!(ctx.check_framebuffer_status(own), INCOMPLETE_MISSING_ATTACHMENT);
            assert_eq!(ctx.check_framebuffer_status(other), GL_FRAMEBUFFER_COMPLETE);
            ctx.framebuffer_texture_2d(other, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, Some(tex), 0);
            assert_eq!(ctx.get_error(), c::INVALID_OPERATION);
            ctx.framebuffer_renderbuffer(other, GL_DEPTH_ATTACHMENT, GL_RENDERBUFFER, rb);
            assert_eq!(ctx.get_error(), c::INVALID_OPERATION);
            ctx.framebuffer_texture_2d(own, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, Some(tex), 0);
            ctx.framebuffer_renderbuffer(own, GL_DEPTH_ATTACHMENT, GL_RENDERBUFFER, rb);
            assert_eq!(ctx.get_error(), c::NO_ERROR);
            assert_eq!(ctx.check_framebuffer_status(own), GL_FRAMEBUFFER_COMPLETE);
            ctx.framebuffer_texture_2d(own, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, None, 0);
            ctx.framebuffer_renderbuffer(own, GL_DEPTH_ATTACHMENT, GL_RENDERBUFFER, None);
        }
        // READ_BUFFER: буфер рисования — BACK, объект — COLOR_ATTACHMENT0.
        ctx.bind_framebuffer(GL_FRAMEBUFFER, Some(green));
        ctx.bind_framebuffer(GL_READ_FRAMEBUFFER, None);
        assert_eq!(ctx.get_parameter(GL_READ_BUFFER), Value::Int(i64::from(GL_BACK)));
        ctx.bind_framebuffer(GL_FRAMEBUFFER, None);
        ctx.bind_framebuffer(GL_READ_FRAMEBUFFER, Some(green));
        assert_eq!(ctx.get_parameter(GL_READ_BUFFER), Value::Int(i64::from(GL_COLOR_ATTACHMENT0)));
        // Удалён объект, привязанный только для чтения, — чтение возвращается к буферу рисования.
        assert_eq!(pixel(&mut ctx, 0, 0), GREEN);
        ctx.delete_framebuffer(green);
        assert_eq!(pixel(&mut ctx, 0, 0), BLUE);
        // Удалён объект рисования — привязка чтения прежняя.
        let red = page_framebuffer(&mut ctx, RED);
        ctx.bind_framebuffer(GL_DRAW_FRAMEBUFFER, Some(empty));
        ctx.bind_framebuffer(GL_READ_FRAMEBUFFER, Some(red));
        ctx.delete_framebuffer(empty);
        assert_eq!(pixel(&mut ctx, 0, 0), RED);
        fill(&mut ctx, GREEN);
        assert_eq!(&ctx.snapshot().unwrap().rgba[..4], &GREEN, "рисование — снова в буфер рисования");
        assert_eq!(ctx.get_error(), c::NO_ERROR);
    }
}

/// `WebGLRenderingContextBase::deleteFramebuffer` и WebGL2 `deleteFramebuffer` только возвращают
/// привязку (`DrawingBuffer::Bind`), `ApplyDepthAndStencilTest` не зовут: тест глубины, выключенный
/// буфером кадра без глубины, выключен до следующего `bindFramebuffer` или `enable`.
#[test]
fn delete_framebuffer_keeps_depth_test_off() {
    let b = backend();
    for version in BOTH {
        let mut ctx = context(&b, version, 8, 8, false);
        let depth = |ctx: &mut Context| ctx.gl().unwrap().get(Get::Int(GL_DEPTH_TEST))[0];
        ctx.set_enabled(GL_DEPTH_TEST, true);
        assert_eq!(depth(&mut ctx), 1.0, "{version:?}: у буфера рисования глубина есть");
        let fb = page_framebuffer(&mut ctx, RED);
        ctx.bind_framebuffer(GL_FRAMEBUFFER, Some(fb));
        assert_eq!(depth(&mut ctx), 0.0, "{version:?}: у буфера кадра глубины нет");
        ctx.delete_framebuffer(fb);
        assert_eq!(depth(&mut ctx), 0.0, "{version:?}: удаление");
        ctx.bind_framebuffer(GL_FRAMEBUFFER, None);
        assert_eq!(depth(&mut ctx), 1.0, "{version:?}: привязка");
    }
}

/// Весь буфер читается только ради показанного кадра, который вот-вот очистят; у нового буфера его нет.
#[test]
fn resize_does_not_read_the_buffer_back() {
    let b = backend();
    for version in BOTH {
        let mut ctx = context(&b, version, 4, 4, true);
        fill(&mut ctx, BLUE);
        assert!(ctx.present());
        let reads = || READ_BACKS.get();
        let before = reads();
        ctx.resize(8, 6);
        assert_eq!(reads(), before, "{version:?}: смена размера");
        assert!(ctx.displayed().unwrap().rgba.iter().all(|&x| x == 0), "{version:?}: новый буфер пуст");
        fill(&mut ctx, RED);
        assert!(ctx.present());
        let before = reads();
        assert_eq!(pixel(&mut ctx, 0, 0), [0; 4], "{version:?}: показанный буфер очищен");
        assert_eq!(reads(), before + 1, "{version:?}: показанный кадр сохранён");
        assert_eq!(&ctx.displayed().unwrap().rgba[..4], &RED);
        // Повторная смена: сохранённый кадр уходит, читать нечего.
        let before = reads();
        ctx.resize(4, 4);
        ctx.resize(6, 8);
        assert_eq!(reads(), before, "{version:?}: смена размера подряд");
        let shown = ctx.displayed().unwrap();
        assert_eq!((shown.width, shown.height), (6, 8));
        assert!(shown.rgba.iter().all(|&x| x == 0), "{version:?}: после второй смены пусто");

        // `preserveDrawingBuffer`: показанный буфер не очищается, кадр берётся из него.
        let mut ctx = preserving(&b, version);
        fill(&mut ctx, BLUE);
        assert!(ctx.present());
        let before = reads();
        assert_eq!(pixel(&mut ctx, 0, 0), BLUE, "{version:?}: буфер сохранён");
        for size in [(8, 6), (4, 4)] {
            ctx.resize(size.0, size.1);
            assert_eq!(pixel(&mut ctx, 0, 0), [0; 4], "{version:?}: новый буфер пуст");
        }
        assert_eq!(reads(), before, "{version:?}: preserveDrawingBuffer");
        assert!(ctx.present(), "{version:?}: смена размера — изменение");
    }
}

fn preserving(b: &Backend, version: Version) -> Context {
    let attrs = ContextAttributes { preserve_drawing_buffer: true, antialias: true, stencil: true, ..Default::default() };
    b.create_context(version, attrs, &gpu(), 4, 4).expect("контекст")
}

/// `DrawingBuffer::ResizeWithFormat`: буфер очищен, но `contents_changed_` не ставится — на странице прежний кадр до
/// следующего рисования.
#[test]
fn drawing_buffer_storage_keeps_the_shown_frame() {
    let b = backend();
    for version in BOTH {
        for (preserve, read) in [(false, false), (false, true), (true, false)] {
            let case = format!("{version:?} preserve={preserve} чтение={read}");
            let mut ctx = if preserve { preserving(&b, version) } else { context(&b, version, 4, 4, true) };
            fill(&mut ctx, BLUE);
            assert!(ctx.present());
            if read {
                // Чтение очищает показанный буфер: кадр уже сохранён.
                assert_eq!(pixel(&mut ctx, 0, 0), [0; 4]);
            }
            for size in [(8, 6), (2, 2)] {
                ctx.drawing_buffer_storage(GL_RGBA8, size.0, size.1);
                assert_eq!(ctx.get_error(), c::NO_ERROR);
                let shown = ctx.displayed().unwrap();
                assert_eq!((shown.width, shown.height), (4, 4), "{case}");
                assert!(shown.rgba.chunks(4).all(|p| p == BLUE), "{case}: прежний кадр");
                assert!(!ctx.present(), "{case}: изменений нет");
            }
            let own = ctx.snapshot().unwrap();
            assert_eq!((own.width, own.height), (2, 2));
            assert!(own.rgba.iter().all(|&x| x == 0), "{case}: сам буфер пуст");
            fill(&mut ctx, RED);
            let shown = ctx.displayed().unwrap();
            assert_eq!((shown.width, &shown.rgba[..4]), (2, &RED[..]), "{case}: нарисованное");
            // Нарисованное и не показанное пропало вместе с буфером.
            ctx.drawing_buffer_storage(GL_RGBA8, 4, 4);
            assert!(ctx.displayed().unwrap().rgba.iter().all(|&x| x == 0), "{case}: не показанное стёрто");
            assert!(ctx.present(), "{case}");
        }
    }
}
