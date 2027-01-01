//! Загрузка текстур WebGL: данные `ArrayBufferView`, источники `TexImageSource`, порядок проверок.
//! Ожидаемое — из правил Blink 157 (`modules/webgl/webgl_rendering_context_base.cc`,
//! `TexImageHelper*`, `ValidateTexFunc*`; `webgl2_rendering_context_base.cc`;
//! `platform/graphics/gpu/webgl_image_conversion.cc`), не из прогона.
#![forbid(unsafe_code)]

use super::canvas_origin_clean::check_with;
use super::webgl_api::{ev, page};
use super::webgl_triangle::{angle_webgl2, swiftshader_profile};

/// `tex(gl)` — новая привязанная текстура, `rd(gl, t, w, h)` — её пиксели через буфер кадра,
/// `errs(gl)` — накопленные ошибки, `up(gl, src, sub)` — загрузка `RGBA`/`UNSIGNED_BYTE`.
const TEX: &str = "
globalThis.tex = gl => { const t = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, t); return t; };
globalThis.errs = gl => { const out = []; for (let e = gl.getError(); e; e = gl.getError()) out.push(e); return out.join('+') || '0'; };
globalThis.rd = (gl, t, w, h) => { const fb = gl.createFramebuffer(); gl.bindFramebuffer(gl.FRAMEBUFFER, fb);
  gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, t, 0);
  const px = new Uint8Array(w * h * 4); gl.readPixels(0, 0, w, h, gl.RGBA, gl.UNSIGNED_BYTE, px); gl.deleteFramebuffer(fb);
  return Array.from(px).join(' '); };
globalThis.up = (gl, src, sub) => sub ? gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, gl.RGBA, gl.UNSIGNED_BYTE, src)
  : gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, src);
";

/// `ExtractTextureData`: переворот и премультипликация данных представления, последняя строка без
/// выравнивания (`ComputeImageSizeInBytes`: «Last row is not affected»), параметры `UNPACK_*` WebGL2.
#[test]
fn array_buffer_view_flags() {
    let mut p = page();
    ev(&mut p, TEX);
    for api in ["webgl", "webgl2"] {
        let out = ev(
            &mut p,
            &format!(
                "(() => {{ const gl = make('{api}'); const r = []; const t = tex(gl), T = gl.TEXTURE_2D, UB = gl.UNSIGNED_BYTE;
                   const rgb = new Uint8Array([255, 0, 0, 9, 0, 255, 0]);
                   gl.texImage2D(T, 0, gl.RGB, 1, 2, 0, gl.RGB, UB, rgb); r.push(rd(gl, t, 1, 2), errs(gl));
                   gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, true);
                   gl.texImage2D(T, 0, gl.RGB, 1, 2, 0, gl.RGB, UB, rgb); r.push(rd(gl, t, 1, 2), errs(gl));
                   gl.texSubImage2D(T, 0, 0, 0, 1, 2, gl.RGB, UB, new Uint8Array([1, 2, 3, 0, 4, 5, 6])); r.push(rd(gl, t, 1, 2));
                   gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, true);
                   gl.texImage2D(T, 0, gl.RGBA, 1, 2, 0, gl.RGBA, UB, new Uint8Array([200, 255, 3, 128, 9, 8, 7, 255])); r.push(rd(gl, t, 1, 2), errs(gl));
                   gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, false);
                   gl.texSubImage2D(T, 0, 0, 1, 1, 1, gl.RGBA, UB, new Uint8Array([200, 255, 3, 128])); r.push(rd(gl, t, 1, 2), errs(gl));
                   // Выравнивание страницы не изменено, коротких данных не хватает.
                   r.push(gl.getParameter(gl.UNPACK_ALIGNMENT));
                   gl.texImage2D(T, 0, gl.RGB, 1, 2, 0, gl.RGB, UB, new Uint8Array(6)); r.push(errs(gl));
                   return r.join(); }})()"
            ),
        );
        // 200·128/255 = 100.4, 255·128/255 = 128, 3·128/255 = 1.5 — усечение.
        assert_eq!(
            out,
            "255 0 0 255 0 255 0 255,0,0 255 0 255 255 0 0 255,0,4 5 6 255 1 2 3 255,9 8 7 255 100 128 1 128,0,9 8 7 255 100 128 1 128,0,4,1282",
            "{api}"
        );
    }
    let gl2 = ev(
        &mut p,
        "(() => { const gl = make('webgl2'); const r = []; const t = tex(gl), T = gl.TEXTURE_2D, UB = gl.UNSIGNED_BYTE;
           const px = new Uint8Array(24); for (let i = 0; i < 6; i++) px.set([i, i, i, 255], i * 4);
           gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, true); gl.pixelStorei(gl.UNPACK_ROW_LENGTH, 2); gl.pixelStorei(gl.UNPACK_SKIP_PIXELS, 1);
           gl.texImage2D(T, 0, gl.RGBA8, 1, 2, 0, gl.RGBA, UB, px); r.push(rd(gl, t, 1, 2), errs(gl));
           gl.pixelStorei(gl.UNPACK_SKIP_ROWS, 1);
           gl.texImage2D(T, 0, gl.RGBA8, 1, 2, 0, gl.RGBA, UB, px); r.push(rd(gl, t, 1, 2), errs(gl));
           // Смещение в элементах: ещё строка, конец данных — ровно; дальше и отрицательное — отказ.
           gl.pixelStorei(gl.UNPACK_SKIP_ROWS, 0);
           gl.texImage2D(T, 0, gl.RGBA8, 1, 2, 0, gl.RGBA, UB, px, 8); r.push(rd(gl, t, 1, 2), errs(gl));
           gl.texImage2D(T, 0, gl.RGBA8, 1, 2, 0, gl.RGBA, UB, px, 9); r.push(errs(gl));
           gl.texImage2D(T, 0, gl.RGBA8, 1, 2, 0, gl.RGBA, UB, px, 99); r.push(errs(gl));
           // `skip_pixels + width > row_length` — «Invalid unpack params combination».
           gl.pixelStorei(gl.UNPACK_SKIP_PIXELS, 2);
           gl.texImage2D(T, 0, gl.RGBA8, 1, 2, 0, gl.RGBA, UB, px); r.push(errs(gl));
           return r.join(); })()",
    );
    assert_eq!(gl2, "3 3 3 255 1 1 1 255,0,5 5 5 255 3 3 3 255,0,5 5 5 255 3 3 3 255,0,1282,1282,1282");
}

/// `ValidateTexFunc` и `ValidateTexFuncData`: коды и порядок — привязка, уровень, формат, размеры,
/// `border`, данные. `PIXEL_UNPACK_BUFFER` со смещением — отдельный порядок WebGL2.
#[test]
fn array_buffer_view_validation() {
    let mut p = page();
    ev(&mut p, TEX);
    for api in ["webgl", "webgl2"] {
        let out = ev(
            &mut p,
            &format!(
                "(() => {{ const gl = make('{api}'); const r = []; const T = gl.TEXTURE_2D, A = gl.RGBA, UB = gl.UNSIGNED_BYTE, d = new Uint8Array(16);
                   const X = gl.TEXTURE_CUBE_MAP_POSITIVE_X, max = gl.getParameter(gl.MAX_TEXTURE_SIZE);
                   const im = (...a) => {{ gl.texImage2D(...a); r.push(errs(gl)); }};
                   im(T, 0, A, 1, 1, 0, 0x1234, UB, d); im(0x1234, 0, A, 1, 1, 0, A, UB, d);
                   tex(gl);
                   im(T, -1, A, 1, 1, 0, 0x1234, UB, d); im(T, Math.log2(max) + 1, A, 1, 1, 0, A, UB, null);
                   im(T, 0, 0x1234, 1, 1, 0, A, UB, d); im(T, 0, A, 1, 1, 0, 0x1234, UB, d); im(T, 0, A, -1, 1, 0, A, 0x1234, d);
                   im(T, 0, A, -1, 1, 0, A, UB, d); im(T, 0, A, max + 1, 1, 0, A, UB, null); im(T, 1, A, max, 1, 0, A, UB, null);
                   im(T, 0, A, 1, 1, 1, A, UB, d); im(T, 0, A, 1, 1, 0, A, UB, new Float32Array(4)); im(T, 0, A, 1, 1, 0, A, UB, null);
                   gl.texSubImage2D(T, 0, 0, 0, 1, 1, A, UB, null); r.push(errs(gl));
                   gl.texSubImage2D(T, 0, -1, 0, 1, 1, A, UB, d); r.push(errs(gl));
                   gl.bindTexture(gl.TEXTURE_CUBE_MAP, gl.createTexture()); im(X, 0, A, 1, 2, 0, A, UB, null); im(X, 0, A, 1, 1, 0, A, UB, d);
                   return r.join(); }})()"
            ),
        );
        assert_eq!(out, "1282,1280,1281,1281,1281,1280,1280,1281,1281,1281,1281,1282,0,1281,1281,1281,0", "{api}");
    }
    // WebGL1: глубина — только без данных (`ValidateSettableTexFormat`), уровень 0; без расширения формата нет.
    let gl1 = ev(
        &mut p,
        "(() => { const gl = make('webgl'); const r = []; const T = gl.TEXTURE_2D, D = gl.DEPTH_COMPONENT, US = gl.UNSIGNED_SHORT; tex(gl);
           const im = (...a) => { gl.texImage2D(...a); r.push(errs(gl)); };
           im(T, 0, D, 1, 1, 0, D, US, null); im(T, 0, gl.RGBA, 1, 1, 0, gl.RGBA, gl.FLOAT, null);
           gl.getExtension('WEBGL_depth_texture'); gl.getExtension('OES_texture_float');
           im(T, 0, D, 1, 1, 0, D, US, null); im(T, 0, D, 1, 1, 0, D, US, new Uint16Array(1)); im(T, 1, D, 1, 1, 0, D, US, null);
           im(T, 0, gl.RGBA, 1, 1, 0, gl.RGBA, gl.FLOAT, new Float32Array(4));
           im(T, 0, D, D, US, new ImageData(1, 1));
           return r.join(); })()",
    );
    assert_eq!(gl1, "1281,1280,0,1282,1282,0,1282");
    let gl2 = ev(
        &mut p,
        "(() => { const gl = make('webgl2'); const r = []; const T = gl.TEXTURE_2D, A = gl.RGBA, UB = gl.UNSIGNED_BYTE;
           const im = (w, o, ty) => { gl.texImage2D(T, 0, A, w, 1, 0, A, ty || UB, o); r.push(errs(gl)); };
           const b = gl.createBuffer(); gl.bindBuffer(gl.PIXEL_UNPACK_BUFFER, b); gl.bufferData(gl.PIXEL_UNPACK_BUFFER, new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8]), gl.STATIC_DRAW);
           im(1, 0); const t = tex(gl); im(1, 4); r.push(rd(gl, t, 1, 1)); im(1, -1); im(1, 2 ** 31); im(-1, -1); im(1, -1, 0x1234);
           gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, true); im(-1, 0); gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, false);
           gl.bindBuffer(gl.PIXEL_UNPACK_BUFFER, null); im(-1, 0);
           return r.join(); })()",
    );
    assert_eq!(gl2, "1282,0,5 6 7 8,1281,1282,1281,1280,1282,1282");
}

/// `TexImageHelperHTMLImageElement`: растр в собственном размере, флаги распаковки, SVG — в растре
/// `width`×`height` элемента, пустой SVG и неготовая картинка — `INVALID_VALUE`, чужая — `SecurityError`.
#[test]
fn image_elements() {
    angle_webgl2();
    let body = format!(
        "{TEX}
         const c = cnv(2, 2); c.putImageData(new ImageData(new Uint8ClampedArray([255,0,0,255, 0,255,0,255, 0,0,255,255, 255,255,255,128]), 2, 2), 0, 0);
         const png = await img(c.canvas.toDataURL());
         for (const api of ['webgl', 'webgl2']) {{
           const gl = document.createElement('canvas').getContext(api), t = tex(gl), s = [];
           up(gl, png); s.push(rd(gl, t, 2, 2), errs(gl));
           gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, true); gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, true);
           up(gl, png, true); s.push(rd(gl, t, 2, 2), errs(gl));
           gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, false); gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, false);
           // Размер уровня — по границе `texSubImage2D`.
           const has = (w, h) => {{ const one = new Uint8Array(4), S = (x, y) => gl.texSubImage2D(gl.TEXTURE_2D, 0, x, y, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, one);
             S(w - 1, h - 1); const inside = errs(gl); S(w, 0); const right = errs(gl); S(0, h); return [w + 'x' + h, inside, right, errs(gl)].join(' '); }};
           up(gl, await img('/i.png')); s.push(rd(gl, t, 1, 1), has(4, 2));
           up(gl, await img('/i.svg')); s.push(rd(gl, t, 1, 1), has(8, 6));
           const small = await img('/i.svg'); small.width = 4; up(gl, small); s.push(rd(gl, t, 1, 1), has(4, 6));
           up(gl, await img('/bare.svg')); s.push(errs(gl)); gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array(4)); s.push(errs(gl));
           const bare = await img('/bare.svg'); bare.width = 3; bare.height = 2; up(gl, bare); s.push(rd(gl, t, 1, 1), has(3, 2));
           const wait = new Image(); wait.src = '/i.png'; up(gl, wait); s.push(errs(gl));
           const bad = new Image(); bad.src = '/nope'; await new Promise(f => {{ bad.onerror = f; }}); up(gl, bad); s.push(errs(gl));
           up(gl, await img('https://b.test/i.png', 1)); s.push(errs(gl));
           r.push(s.join());
           // Источник проверяется до привязки, привязка — до формата.
           gl.bindTexture(gl.TEXTURE_2D, null);
           r.push(await err(async () => up(gl, await img('https://b.test/i.png'))), await err(async () => up(gl, await img('https://b.test/i.png'), true)));
           gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, 0x1234, png); r.push(errs(gl));
         }}"
    );
    let px = "255 0 0 255 0 255 0 255 0 0 255 255 255 255 255 128,0,0 0 255 255 128 128 128 128 255 0 0 255 0 255 0 255,0,\
              0 128 255 255,4x2 0 1281 1281,255 0 0 255,8x6 0 1281 1281,255 0 0 255,4x6 0 1281 1281,1281,1281,255 0 0 255,3x2 0 1281 1281,\
              1281,1281,0";
    let sec = |f: &str, c: &str| format!("SecurityError: Failed to execute '{f}' on '{c}': The image element contains cross-origin data, and may not be loaded.");
    let mut want = Vec::new();
    for c in ["WebGLRenderingContext", "WebGL2RenderingContext"] {
        want.extend([px.to_string(), sec("texImage2D", c), sec("texSubImage2D", c), "1282".into()]);
    }
    check_with(swiftshader_profile(), &body, &want.iter().map(String::as_str).collect::<Vec<_>>());
}

/// `OffscreenCanvas` — как холст: пиксели контекста, без контекста — без загрузки и ошибки
/// (`kInvalidSourceImageStatus`), пустой — `INVALID_VALUE`, с чужими пикселями — `SecurityError`.
/// `ImageBitmap` — премультипликация по типу альфы; `video` без кадров — «no video».
#[test]
fn offscreen_bitmap_and_video() {
    angle_webgl2();
    let body = format!(
        "{TEX}
         const gl = document.createElement('canvas').getContext('webgl2'), t = tex(gl);
         const o = off(2, 1); o.fillStyle = '#ff0000'; o.fillRect(0, 0, 1, 1); o.fillStyle = '#0000ff'; o.fillRect(1, 0, 1, 1);
         up(gl, o.canvas); r.push(rd(gl, t, 2, 1), errs(gl));
         up(gl, new OffscreenCanvas(3, 3)); r.push(rd(gl, t, 2, 1), errs(gl));
         up(gl, new OffscreenCanvas(0, 3)); r.push(errs(gl));
         gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, 1, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE, o.canvas); r.push(rd(gl, t, 1, 1), errs(gl));
         gl.pixelStorei(gl.UNPACK_SKIP_PIXELS, 1);
         gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, o.canvas); r.push(rd(gl, t, 1, 1), errs(gl));
         gl.pixelStorei(gl.UNPACK_SKIP_PIXELS, 0);
         const od = off(); od.drawImage(await img('https://b.test/i.png'), 0, 0); r.push(await err(() => up(gl, od.canvas)));
         const half = new ImageData(new Uint8ClampedArray([255, 200, 0, 128]), 1, 1);
         for (const premultiplyAlpha of ['default', 'premultiply', 'none']) {{
           const b = await createImageBitmap(half, {{ premultiplyAlpha }});
           up(gl, b); r.push(rd(gl, t, 1, 1)); up(gl, structuredClone(b)); r.push(rd(gl, t, 1, 1)); }}
         gl.bindTexture(gl.TEXTURE_2D, null);
         up(gl, document.createElement('video')); r.push(errs(gl));"
    );
    check_with(
        swiftshader_profile(),
        &body,
        &[
            "255 0 0 255 0 0 255 255", "0",
            "255 0 0 255 0 0 255 255", "0",
            "1281",
            "255 0 0 255", "0",
            "0 0 255 255", "0",
            "SecurityError: Failed to execute 'texImage2D' on 'WebGL2RenderingContext': Tainted canvases may not be loaded.",
            // 200·128/255 = 100.4 (`(c·a + 127) / 255`).
            "128 100 0 128", "128 100 0 128", "128 100 0 128", "128 100 0 128", "255 200 0 128", "255 200 0 128",
            "1281",
        ],
    );
}

/// Порядок проверок `TexImageHelper*`: источник до привязки, у `ImageBitmap` подпрямоугольник до
/// формата; WebGL2 проверяет `PIXEL_UNPACK_BUFFER` в точке входа — до источника, исключения нет.
#[test]
fn source_checks_order() {
    angle_webgl2();
    let body = format!(
        "{TEX}
         const gl = document.createElement('canvas').getContext('webgl2'), bad = (await dirty()).canvas;
         const data = new ImageData(2, 2), bmp = await createImageBitmap(data), closed = await createImageBitmap(data); closed.close();
         const im = (src, w, ty) => gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, w, 1, 0, gl.RGBA, ty || gl.UNSIGNED_BYTE, src);
         // Без привязанной текстуры.
         r.push(await err(() => up(gl, bad)), errs(gl)); up(gl, closed); r.push(errs(gl)); up(gl, bmp); r.push(errs(gl));
         const empty = document.createElement('canvas'); empty.width = 0; up(gl, empty); r.push(errs(gl));
         im(cnv(2, 2).canvas, 3, 0x1234); r.push(errs(gl));
         tex(gl);
         im(bmp, 3, 0x1234); r.push(errs(gl)); im(bmp, 2, 0x1234); r.push(errs(gl));
         im(data, 3, 0x1234); r.push(errs(gl)); im(data, 3); r.push(errs(gl)); im(cnv(2, 2).canvas, 3, 0x1234); r.push(errs(gl));
         gl.bindBuffer(gl.PIXEL_UNPACK_BUFFER, gl.createBuffer());
         r.push(await err(() => up(gl, bad)), errs(gl)); up(gl, closed); r.push(errs(gl)); up(gl, document.createElement('video')); r.push(errs(gl));
         gl.bindBuffer(gl.PIXEL_UNPACK_BUFFER, null);
         // Потерянный источник WebGL — `TexImageViaGPU`.
         const src = document.createElement('canvas').getContext('webgl'); src.getExtension('WEBGL_lose_context').loseContext();
         up(gl, src.canvas); r.push(errs(gl));"
    );
    let tainted = "SecurityError: Failed to execute 'texImage2D' on 'WebGL2RenderingContext': Tainted canvases may not be loaded.";
    check_with(
        swiftshader_profile(),
        &body,
        &[
            tainted, "0", "1281", "1282", "1281", "1282", // без привязки
            "1282", "1280", // ImageBitmap: подпрямоугольник, затем тип
            "1280", "1282", "1280", // ImageData и холст: тип, затем подпрямоугольник
            "нет", "1282", "1282", "1282", // PIXEL_UNPACK_BUFFER
            "1282",
        ],
    );
}

/// `TexImageSkImage`: форматы и типы источников WebGL2 — с плавающей точкой, упакованные, целочисленные;
/// нет такого сочетания — `INVALID_VALUE` («packImage error»).
#[test]
fn source_formats() {
    let mut p = page();
    ev(&mut p, TEX);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'); const r = []; gl.canvas.width = 1; gl.canvas.height = 1; gl.viewport(0, 0, 1, 1);
           const pr = prog(gl, VS, 'precision highp float; uniform sampler2D t; void main(){ gl_FragColor = texture2D(t, vec2(0.5)); }');
           gl.useProgram(pr); fullscreen(gl);
           const src = new ImageData(new Uint8ClampedArray([255, 51, 0, 255]), 1, 1);
           const draw = (internal, format, type) => { const t = tex(gl); for (const p of [gl.TEXTURE_MIN_FILTER, gl.TEXTURE_MAG_FILTER]) gl.texParameteri(gl.TEXTURE_2D, p, gl.NEAREST);
             gl.texImage2D(gl.TEXTURE_2D, 0, internal, format, type, src); const e = errs(gl); gl.drawArrays(gl.TRIANGLES, 0, 3); r.push(e === '0' ? pixel(gl) : e); };
           draw(gl.RGBA32F, gl.RGBA, gl.FLOAT); draw(gl.RGB32F, gl.RGB, gl.FLOAT); draw(gl.RGBA16F, gl.RGBA, gl.HALF_FLOAT); draw(gl.RG16F, gl.RG, gl.HALF_FLOAT);
           draw(gl.R11F_G11F_B10F, gl.RGB, gl.UNSIGNED_INT_10F_11F_11F_REV); draw(gl.RGB10_A2, gl.RGBA, gl.UNSIGNED_INT_2_10_10_10_REV);
           draw(gl.RGB565, gl.RGB, gl.UNSIGNED_SHORT_5_6_5); draw(gl.RGBA, gl.LUMINANCE, gl.FLOAT); draw(gl.RGBA32F, gl.RGBA_INTEGER, gl.FLOAT);
           draw(gl.RGBA8, gl.RGBA, gl.UNSIGNED_SHORT);
           gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8UI, gl.RGBA_INTEGER, gl.UNSIGNED_BYTE, src); r.push(errs(gl));
           return r.join(); })()",
    );
    // 51/255 = 0.2: R11F_G11F_B10F (6 бит мантиссы) — 0.19922 → 51; 0.2·1023 = 204.6 → 204/1023 → 51;
    // 51 >> 2 = 12, 12/63·255 = 48.6 → 49. LUMINANCE с RGBA — INVALID_OPERATION GL.
    assert_eq!(out, "255 51 0 255,255 51 0 255,255 51 0 255,255 51 0 255,255 51 0 255,255 51 0 255,255 49 0 255,1282,1281,1280,0");
}

/// `border` ≠ 0 — `INVALID_VALUE` у данных представления (`null`, `srcOffset`) и `PIXEL_UNPACK_BUFFER`
/// (`webgl_rendering_context_base.cc:8495`, `ValidateTexFuncParameters`); у `TexImageSource` WebGL2 не
/// смотрится (`webgl2_rendering_context_base.cc:1279`, 1303, 1329, 1355, 1381, 1407). Коды сверены с
/// замером Chrome 157, 29.12.2026.
#[test]
fn border() {
    angle_webgl2();
    let body = format!(
        "{TEX}
         const im = (gl, ...a) => {{ gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 1, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, ...a); return errs(gl); }};
         for (const api of ['webgl', 'webgl2']) {{
           const gl = document.createElement('canvas').getContext(api); tex(gl);
           r.push([im(gl, null), im(gl, new Uint8Array(4))].join()); }}
         const gl = document.createElement('canvas').getContext('webgl2'); tex(gl);
         const data = new ImageData(1, 1);
         r.push([im(gl, data), im(gl, await img('/i.png')), im(gl, cnv(1, 1).canvas), im(gl, off(1, 1).canvas), im(gl, await createImageBitmap(data))].join());
         r.push(im(gl, document.createElement('video')));
         r.push(im(gl, new Uint8Array(8), 4));
         gl.bindBuffer(gl.PIXEL_UNPACK_BUFFER, gl.createBuffer()); gl.bufferData(gl.PIXEL_UNPACK_BUFFER, 16, gl.STATIC_DRAW); r.push(im(gl, 0));"
    );
    check_with(swiftshader_profile(), &body, &["1281,1281", "1281,1281", "0,0,0,0,0", "1281", "1281", "1281"]);
}

/// Источник без кадра. `video` — `INVALID_VALUE` («no video», `webgl_rendering_context_base.cc:8923`,
/// `ValidateHTMLVideoElement`) и без привязанной текстуры. Коды сверены с замером Chrome 157, 29.12.2026.
#[test]
fn video_without_frame() {
    let mut p = page();
    ev(&mut p, TEX);
    for api in ["webgl", "webgl2"] {
        let out = ev(
            &mut p,
            &format!(
                "(() => {{ const gl = make('{api}'), v = document.createElement('video'), r = [];
                   up(gl, v); r.push(errs(gl)); tex(gl); up(gl, v); r.push(errs(gl)); up(gl, v, true); r.push(errs(gl));
                   gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, 0x1234, v); r.push(errs(gl)); return r.join(); }})()"
            ),
        );
        assert_eq!(out, "1281,1281,1281,1281", "{api}");
    }
}

/// `VideoFrame` без кадра (закрытый) — `INVALID_OPERATION` (`webgl_rendering_context_base.cc:6524`,
/// `TexImageHelperVideoFrame`), в том числе раньше неверного типа; сверено с замером Chrome 157, 29.12.2026.
/// Кадра нет и у открытого объекта-заглушки — долг SPEC, здесь не закрепляется.
#[test]
fn closed_video_frame() {
    let mut p = page();
    ev(&mut p, TEX);
    for api in ["webgl", "webgl2"] {
        let out = ev(
            &mut p,
            &format!(
                "(() => {{ const gl = make('{api}'), r = [], c = document.createElement('canvas'); c.getContext('2d');
                   const v = new VideoFrame(c, {{ timestamp: 0 }}); v.close();
                   up(gl, v); r.push(errs(gl)); tex(gl); up(gl, v); r.push(errs(gl)); up(gl, v, true); r.push(errs(gl));
                   gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, 0x1234, v); r.push(errs(gl));
                   if ('{api}' === 'webgl2') {{ gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 1, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, v); r.push(errs(gl)); }}
                   return r.join(); }})()"
            ),
        );
        assert_eq!(out, if api == "webgl" { "1282,1282,1282,1282" } else { "1282,1282,1282,1282,1282" }, "{api}");
    }
}
