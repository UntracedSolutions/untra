//! Текстуры WebGL 2: `texStorage*`, `texImage3D`, `texSubImage3D`, `copyTexSubImage3D`. Коды ошибок — из правил Blink
//! 157 (`modules/webgl/webgl2_rendering_context_base.cc`, `webgl_rendering_context_base.cc`) и GLES 3.0, пиксели
//! посчитаны из загруженных данных.
#![forbid(unsafe_code)]

use super::webgl_api::{ev, page};
use std::time::Duration;
use untra_page::RunLimits;

/// `codes(gl, ...f)` — ошибки каждого вызова, `tex(gl, target)` — новая привязанная текстура с выборкой `NEAREST`,
/// `row(gl, t, z, n, y)` — `n` пикселей строки `y` слоя `z`, `seq(n)` — байты `1..=n`.
const TOOLS: &str = "
globalThis.codes = (gl, ...f) => f.map(f => { f(); return errs(gl); }).join();
globalThis.tex = (gl, target) => { const t = gl.createTexture(); gl.bindTexture(target, t);
  gl.texParameteri(target, gl.TEXTURE_MIN_FILTER, gl.NEAREST); gl.texParameteri(target, gl.TEXTURE_MAG_FILTER, gl.NEAREST); return t; };
globalThis.row = (gl, t, z, n, y) => { const f = gl.createFramebuffer(); gl.bindFramebuffer(gl.FRAMEBUFFER, f);
  gl.framebufferTextureLayer(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, t, 0, z);
  const px = new Uint8Array(n * 4); gl.readPixels(0, y || 0, n, 1, gl.RGBA, gl.UNSIGNED_BYTE, px);
  gl.bindFramebuffer(gl.FRAMEBUFFER, null); gl.deleteFramebuffer(f); return Array.from(px).join(' '); };
globalThis.seq = n => Uint8Array.from({ length: n }, (_, i) => i + 1);
";

#[test]
fn layers_are_written_and_copied() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), A = gl.TEXTURE_2D_ARRAY, C = [gl.RGBA, gl.UNSIGNED_BYTE], r = [];
           const t = tex(gl, A); gl.texImage3D(A, 0, gl.RGBA8, 2, 1, 3, 0, ...C, seq(24));
           gl.texSubImage3D(A, 0, 1, 0, 1, 1, 1, 2, ...C, new Uint8Array([99, 99, 99, 99, 31, 32, 33, 34, 41, 42, 43, 44]), 4);
           gl.clearColor(1, 0, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT); gl.copyTexSubImage3D(A, 0, 0, 0, 0, 3, 3, 1, 1);
           for (const z of [0, 1, 2]) r.push(row(gl, t, z, 2));
           gl.texImage3D(A, 0, gl.RGBA8, 1, 1, 1, 0, ...C, null); r.push(row(gl, t, 0, 1));
           gl.texImage3D(A, 0, gl.RGBA8, 1, 1, 1, 0, ...C, seq(8), 3); r.push(row(gl, t, 0, 1));
           return r.concat(errs(gl)).join('/'); })()",
    );
    assert_eq!(out, "255 0 0 255 5 6 7 8/9 10 11 12 31 32 33 34/17 18 19 20 41 42 43 44/0 0 0 0/4 5 6 7/0");
}

/// Шейдер видит слои объёмной текстуры и массива.
#[test]
fn storage_is_sampled() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), r = []; fullscreen(gl);
           for (const [target, type] of [[gl.TEXTURE_3D, 'sampler3D'], [gl.TEXTURE_2D_ARRAY, 'sampler2DArray']]) {
             const P = prog(gl, `#version 300 es
               in vec2 p; void main(){ gl_Position = vec4(p, 0.0, 1.0); }`, `#version 300 es
               precision highp float; uniform highp ${type} s; out vec4 o;
               void main(){ o = texelFetch(s, ivec3(0, 0, int(gl_FragCoord.x) / 4), 0); }`);
             gl.useProgram(P); tex(gl, target); gl.texStorage3D(target, 1, gl.RGBA8, 1, 1, 2);
             gl.texSubImage3D(target, 0, 0, 0, 0, 1, 1, 2, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array([10, 20, 30, 255, 40, 50, 60, 255]));
             gl.drawArrays(gl.TRIANGLES, 0, 3); r.push(pixel(gl, 1, 1), pixel(gl, 6, 6));
           }
           return r.concat(errs(gl)).join('/'); })()",
    );
    assert_eq!(out, "10 20 30 255/40 50 60 255/10 20 30 255/40 50 60 255/0");
}

/// Пропуски `UNPACK_*` считаются одинаково для массива и для буфера распаковки.
#[test]
fn unpack_parameters_and_buffer() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), V = gl.TEXTURE_3D, U = gl.PIXEL_UNPACK_BUFFER, C = [gl.RED, gl.UNSIGNED_BYTE], r = [];
           const t = tex(gl, V), bytes = Uint8Array.from({ length: 12 }, (_, i) => i);
           for (const [k, v] of [['ALIGNMENT', 1], ['ROW_LENGTH', 2], ['IMAGE_HEIGHT', 2], ['SKIP_IMAGES', 1], ['SKIP_ROWS', 1], ['SKIP_PIXELS', 1]])
             gl.pixelStorei(gl['UNPACK_' + k], v);
           gl.texImage3D(V, 0, gl.R8, 1, 1, 2, 0, ...C, bytes); r.push(errs(gl), row(gl, t, 0, 1), row(gl, t, 1, 1));
           r.push(codes(gl, () => gl.texImage3D(V, 0, gl.R8, 1, 1, 2, 0, ...C, bytes.subarray(1))));
           const b = gl.createBuffer(); gl.bindBuffer(U, b); gl.bufferData(U, new Uint8Array([77, ...bytes.map(x => x + 100)]), gl.STATIC_DRAW);
           r.push(codes(gl, () => gl.texSubImage3D(V, 0, 0, 0, 0, 1, 1, 2, ...C, 1), () => gl.texSubImage3D(V, 0, 0, 0, 0, 1, 1, 2, ...C, 2),
             () => gl.texSubImage3D(V, 0, 0, 0, 0, 1, 1, 2, ...C, -1), () => gl.texSubImage3D(V, 0, 0, 0, 0, 1, 1, 2, ...C, bytes),
             () => gl.texImage3D(V, 0, gl.R8, 1, 1, 2, 0, ...C, bytes, 0)));
           r.push(row(gl, t, 0, 1), row(gl, t, 1, 1));
           gl.bindBuffer(U, null); r.push(codes(gl, () => gl.texImage3D(V, 0, gl.R8, 1, 1, 2, 0, ...C, 0), () => gl.texSubImage3D(V, 0, 0, 0, 0, 1, 1, 2, ...C, 0)));
           gl.pixelStorei(gl.UNPACK_ROW_LENGTH, 1); r.push(codes(gl, () => gl.texImage3D(V, 0, gl.R8, 1, 1, 1, 0, ...C, bytes)));
           return r.join('/'); })()",
    );
    // Первый байт — (1 слой × 2 строки + 1 строка) × 2 + 1 = 7, следующий слой — через 4 байта.
    assert_eq!(out, "0/7 0 0 255/11 0 0 255/1282/0,1282,1281,1282,1282/107 0 0 255/111 0 0 255/1282,1282/1282");
}

/// Картинка режется на слои сверху вниз; пропуски выбирают в ней прямоугольник.
#[test]
fn image_sources() {
    let mut p = page();
    ev(&mut p, TOOLS);
    ev(
        &mut p,
        "globalThis.px = new ImageData(2, 4); for (let i = 0; i < 8; i++) { px.data[i * 4] = (i + 1) * 10; px.data[i * 4 + 3] = 255; }
         globalThis.cv = document.createElement('canvas'); cv.width = 2; cv.height = 4; cv.getContext('2d').putImageData(px, 0, 0);
         globalThis.off = new OffscreenCanvas(2, 4); off.getContext('2d').putImageData(px, 0, 0);
         createImageBitmap(px).then(b => { globalThis.bmp = b; }, e => { globalThis.bmp = e; });",
    );
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
    assert_eq!(ev(&mut p, "String(globalThis.bmp)"), "[object ImageBitmap]", "createImageBitmap не готов");
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), A = gl.TEXTURE_2D_ARRAY, C = [gl.RGBA, gl.UNSIGNED_BYTE], r = [], t = tex(gl, A);
           const red = z => row(gl, t, z, 2).split(' ').filter((_, i) => i % 4 == 0).join(' ');
           for (const s of [px, cv, off, bmp]) {
             gl.texImage3D(A, 0, gl.RGBA8, 2, 2, 2, 0, ...C, s); r.push(red(0), red(1));
             gl.pixelStorei(gl.UNPACK_SKIP_PIXELS, 1); gl.pixelStorei(gl.UNPACK_SKIP_ROWS, 1);
             gl.texSubImage3D(A, 0, 0, 0, 1, 1, 1, 1, ...C, s); r.push(red(1));
             gl.pixelStorei(gl.UNPACK_SKIP_PIXELS, 0); gl.pixelStorei(gl.UNPACK_SKIP_ROWS, 0);
             r.push(codes(gl, () => gl.texImage3D(A, 0, gl.RGBA8, 2, 2, 3, 0, ...C, s), () => gl.texImage3D(A, 0, gl.RGBA8, 3, 2, 1, 0, ...C, s)));
           }
           gl.bindBuffer(gl.PIXEL_UNPACK_BUFFER, gl.createBuffer());
           r.push(codes(gl, ...[px, cv, off, bmp].map(s => () => gl.texImage3D(A, 0, gl.RGBA8, 2, 2, 2, 0, ...C, s))));
           return r.join('/'); })()",
    );
    let one = "10 20/50 60/40 60/1282,1282";
    assert_eq!(out, format!("{one}/{one}/{one}/{one}/1282,1282,1282,1282"));
}

/// Слои источника идут через `UNPACK_IMAGE_HEIGHT` строк; с `UNPACK_FLIP_Y_WEBGL` и пропуск, и слои, и строки
/// отсчитываются снизу (`TexImageSkImage`, `PackPixels`).
#[test]
fn image_height_and_flip() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), A = gl.TEXTURE_2D_ARRAY, t = tex(gl, A), r = [], px = new ImageData(1, 7);
           for (let i = 0; i < 7; i++) { px.data[i * 4] = (i + 1) * 10; px.data[i * 4 + 3] = 255; }
           const cv = document.createElement('canvas'), off = new OffscreenCanvas(1, 7); cv.width = 1; cv.height = 7;
           for (const c of [cv, off]) c.getContext('2d').putImageData(px, 0, 0);
           gl.pixelStorei(gl.UNPACK_IMAGE_HEIGHT, 3); gl.pixelStorei(gl.UNPACK_SKIP_ROWS, 1);
           for (const s of [px, cv, off]) for (const flip of [false, true]) {
             gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, flip); gl.texImage3D(A, 0, gl.RGBA8, 1, 2, 2, 0, gl.RGBA, gl.UNSIGNED_BYTE, s);
             r.push([0, 1].flatMap(z => [0, 1].map(y => row(gl, t, z, 1, y).split(' ')[0])).join(' '));
           }
           return r.concat(errs(gl)).join('/'); })()",
    );
    let both = "20 30 50 60/60 50 30 20";
    assert_eq!(out, format!("{both}/{both}/{both}/0"));
}

/// Источник в 767 строк с шагом слоёв в одну строку даёт объём 2048×512×256 по 16 байт — 2³², больше `uint32`
/// (`PackSkPixmap`): отказ до упаковки, текстура прежняя.
#[test]
fn packed_volume_over_uint32() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), V = gl.TEXTURE_3D, t = tex(gl, V), c = new OffscreenCanvas(2048, 767), x = c.getContext('2d');
           x.fillStyle = 'rgb(255, 0, 0)'; x.fillRect(0, 0, 2048, 767); gl.pixelStorei(gl.UNPACK_IMAGE_HEIGHT, 1);
           const img = (w, h, d) => () => gl.texImage3D(V, 0, gl.RGBA32F, w, h, d, 0, gl.RGBA, gl.FLOAT, c);
           gl.texImage3D(V, 0, gl.RGBA8, 1, 1, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE, seq(4));
           return codes(gl, img(2048, 512, 256), img(2048, 512, 257)) + '/' + row(gl, t, 0, 1) + '/' + codes(gl, img(2048, 2, 2)); })()",
    );
    assert_eq!(out, "1281,1282/1 2 3 4/0");
}

/// Строки объёма считаются в `uint32`: больше `i32::MAX` — ещё нехватка данных, больше `uint32` — негодный размер.
#[test]
fn volume_rows_are_uint32() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), A = gl.TEXTURE_2D_ARRAY; tex(gl, A);
           gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1); gl.pixelStorei(gl.UNPACK_IMAGE_HEIGHT, 2 ** 30);
           const img = d => () => gl.texImage3D(A, 0, gl.R8, 1, 1, d, 0, gl.RED, gl.UNSIGNED_BYTE, seq(4));
           const r = codes(gl, img(3), img(5)); gl.pixelStorei(gl.UNPACK_SKIP_IMAGES, 2); return r + '/' + codes(gl, img(1)); })()",
    );
    assert_eq!(out, "1282,1281/1282");
}

/// У видео без готового кадра нет размера: отказ раньше проверки привязки, но после проверки буфера распаковки.
#[test]
fn video_without_frame() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), A = gl.TEXTURE_2D_ARRAY, C = [gl.RGBA, gl.UNSIGNED_BYTE], v = document.createElement('video');
           const all = () => codes(gl, () => gl.texImage3D(A, 0, gl.RGBA8, 1, 1, 1, 0, ...C, v), () => gl.texSubImage3D(A, 0, 0, 0, 0, 1, 1, 1, ...C, v),
             () => gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, 1, 1, 0, ...C, v), () => gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, 1, 1, ...C, v));
           const r = [all()]; tex(gl, A); tex(gl, gl.TEXTURE_2D); r.push(all());
           gl.bindBuffer(gl.PIXEL_UNPACK_BUFFER, gl.createBuffer()); r.push(all()); return r.join('/'); })()",
    );
    assert_eq!(out, "1281,1281,1281,1281/1281,1281,1281,1281/1282,1282,1282,1282");
}

#[test]
fn volume_errors() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), A = gl.TEXTURE_2D_ARRAY, V = gl.TEXTURE_3D, B = gl.UNSIGNED_BYTE, R = gl.RGBA, r = [], d = seq(64);
           const img = (...l) => r.push(codes(gl, ...l.map(a => () => gl.texImage3D(...a)))), sub = (...l) => r.push(codes(gl, ...l.map(a => () => gl.texSubImage3D(...a))));
           img([A, 0, gl.RGBA8, 1, 1, 1, 0, R, B, d]); sub([A, 0, 0, 0, 0, 1, 1, 1, R, B, d]);
           tex(gl, A); tex(gl, V); tex(gl, gl.TEXTURE_2D);
           img([gl.TEXTURE_2D, 0, gl.RGBA8, 1, 1, 1, 0, R, B, d], [A, 0, gl.RGBA8, 1, 1, 1, 1, R, B, d], [A, -1, gl.RGBA8, 1, 1, 1, 0, R, B, d],
             [A, 0, gl.RGBA8, -1, 1, 1, 0, R, B, d], [A, 0, gl.RGBA8, 1, 1, 1 << 20, 0, R, B, null], [A, 0, gl.RGBA8, 0, 0, 0, 0, R, B, null]);
           img([A, 0, gl.RGBA8, 1, 1, 1, 0, gl.RGB, B, d], [A, 0, 0x1234, 1, 1, 1, 0, R, B, d], [A, 0, gl.RGBA8, 1, 1, 1, 0, 0x1234, B, d],
             [A, 0, gl.RGBA8, 1, 1, 1, 0, R, 0x1234, d], [A, 0, gl.RGBA16F, 1, 1, 1, 0, R, 0x8D61, null]);
           const ds = [0, gl.DEPTH24_STENCIL8, 1, 1, 1, 0, gl.DEPTH_STENCIL, gl.UNSIGNED_INT_24_8, null]; img([V, ...ds], [A, ...ds]);
           img([A, 0, gl.RGBA8, 4, 4, 2, 0, R, B, d], [A, 0, gl.RGBA8, 1, 1, 1, 0, R, B, new Uint16Array(8)], [A, 0, gl.RGBA8, 1, 1, 1, 0, R, B, new DataView(new ArrayBuffer(8))],
             [A, 0, gl.RGBA8, 2, 2, 2, 0, R, B, new Uint8ClampedArray(32)], [A, 0, gl.RGBA8, 2, 2, 2, 0, R, B, d, 40]);
           sub([A, 0, 1, 0, 0, 2, 1, 1, R, B, d], [A, 0, 0, 0, 1, 1, 1, 2, R, B, d], [A, 0, 0, 0, -1, 1, 1, 1, R, B, d], [A, 0, 0, 0, 0, -1, 1, 1, R, B, d],
             [A, 1, 0, 0, 0, 1, 1, 1, R, B, d], [A, 0, 0, 0, 0, 1, 1, 1, R, B, null], [A, 0, 0, 0, 0, 1, 1, 1, R, gl.UNSIGNED_SHORT_4_4_4_4, new Uint16Array(1)], [A, 0, 0, 0, 1, 1, 1, 1, R, B, d]);
           r.push(codes(gl, () => gl.copyTexSubImage3D(A, 0, 0, 0, 2, 0, 0, 1, 1), () => gl.copyTexSubImage3D(A, 0, 0, 0, -1, 0, 0, 1, 1),
             () => gl.copyTexSubImage3D(gl.TEXTURE_2D, 0, 0, 0, 0, 0, 0, 1, 1), () => gl.copyTexSubImage3D(A, 0, 0, 0, 1, 0, 0, 2, 2)));
           return r.join('/'); })()",
    );
    assert_eq!(
        out,
        "1282/1282/1280,1281,1281,1281,1281,0/1282,1281,1280,1280,1280/1282,0/1282,1282,1282,0,1282/\
         1281,1281,1281,1281,1282,1282,1282,0/1281,1281,1280,0"
    );
}

#[test]
fn storage_rules() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), D = gl.TEXTURE_2D, A = gl.TEXTURE_2D_ARRAY, V = gl.TEXTURE_3D, r = [];
           const two = (...l) => r.push(codes(gl, ...l.map(a => () => gl.texStorage2D(...a)))), three = (...l) => r.push(codes(gl, ...l.map(a => () => gl.texStorage3D(...a))));
           two([D, 1, gl.RGBA8, 1, 1]); tex(gl, D); tex(gl, A); tex(gl, V);
           two([D, 0, gl.RGBA8, 4, 4], [D, 1, gl.RGBA8, 0, 4], [D, 4, gl.RGBA8, 4, 4], [D, 1, gl.RGBA, 4, 4], [A, 1, gl.RGBA8, 4, 4], [D, 1, 0x83F0, 4, 4]);
           three([D, 1, gl.RGBA8, 4, 4, 1], [V, 1, gl.DEPTH_COMPONENT16, 4, 4, 1], [V, 1, gl.RGBA8, 4, 4, 0]);
           const at = k => gl.getTexParameter(D, gl[k]); r.push([at('TEXTURE_IMMUTABLE_FORMAT'), at('TEXTURE_IMMUTABLE_LEVELS')].join());
           two([D, 3, gl.RGBA8, 4, 4], [D, 3, gl.RGBA8, 4, 4]); r.push([at('TEXTURE_IMMUTABLE_FORMAT'), at('TEXTURE_IMMUTABLE_LEVELS')].join());
           r.push(codes(gl, () => gl.texImage2D(D, 0, gl.RGBA8, 4, 4, 0, gl.RGBA, gl.UNSIGNED_BYTE, null),
             () => gl.texSubImage2D(D, 2, 0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, seq(4)), () => gl.texSubImage2D(D, 3, 0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, seq(4)),
             () => gl.copyTexImage2D(D, 0, gl.RGBA, 0, 0, 4, 4, 0)));
           three([A, 1, gl.RGBA8, 4, 4, 2], [V, 3, gl.RGBA8, 1, 1, 4]); r.push(codes(gl, () => gl.texImage3D(A, 0, gl.RGBA8, 1, 1, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE, null)));
           return r.join('/'); })()",
    );
    assert_eq!(out, "1282/1281,1281,1282,1280,1280,1280/1280,1282,1281/false,0/0,1282/true,3/1282,0,1282,1282/0,0/1282");
}

/// После потери контекста вызовы молчат, в том числе с негодными аргументами.
#[test]
fn lost_context_is_silent() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), A = gl.TEXTURE_2D_ARRAY; tex(gl, A); gl.getExtension('WEBGL_lose_context').loseContext();
           return errs(gl) + '/' + codes(gl, () => gl.texStorage2D(1, 0, 0, 0, 0), () => gl.texStorage3D(1, 0, 0, 0, 0, 0), () => gl.copyTexSubImage3D(1, 0, 0, 0, 0, 0, 0, 1, 1),
             () => gl.texImage3D(1, 0, 0, 1, 1, 1, 0, 0, 0, null), () => gl.texSubImage3D(1, 0, 0, 0, 0, 1, 1, 1, 0, 0, seq(4)), () => gl.texImage3D(1, 0, 0, 1, 1, 1, 0, 0, 0, 0)); })()",
    );
    assert_eq!(out, "37442/0,0,0,0,0,0");
}
