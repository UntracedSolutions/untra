//! Методы базы WebGL 1, которых требуют объявленные расширения: сжатые текстуры, `copyTex*`,
//! `drawingBufferStorage`, цветовые пространства. Ожидаемое — из правил Blink 157
//! (`modules/webgl/webgl_rendering_context_base.cc`, `predefined_color_space.cc`) и формата DXT1.
#![forbid(unsafe_code)]

use super::webgl_api::{ev, page};
use untra_page::Page;

/// `show(gl)` — цвет середины холста, залитого выборкой из привязанной текстуры, и ошибка.
const LIB: &str = "
globalThis.show = gl => { const p = prog(gl, VS, 'precision mediump float; uniform sampler2D s; void main(){ gl_FragColor = texture2D(s, vec2(0.5)); }');
  gl.useProgram(p); fullscreen(gl); const T = gl.TEXTURE_2D;
  for (const f of [gl.TEXTURE_MIN_FILTER, gl.TEXTURE_MAG_FILTER]) gl.texParameteri(T, f, gl.NEAREST);
  gl.drawArrays(gl.TRIANGLES, 0, 3);
  const px = new Uint8Array(4); gl.readPixels(4, 4, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px); return px.join(' ') + '|' + gl.getError(); };
";

/// DXT1: блок с `color0` красным (`0xF800`), индексы 0; часть блока `compressedTexSubImage2D` — зелёная.
#[test]
fn compressed_textures() {
    let mut p = page();
    ev(&mut p, LIB);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl'), T = gl.TEXTURE_2D, r = [], DXT1 = 0x83F0;
           const red = new Uint8Array([0, 0xF8, 0, 0, 0, 0, 0, 0]), green = new Uint8Array([0xE0, 7, 0, 0, 0, 0, 0, 0]);
           gl.compressedTexImage2D(T, 0, DXT1, 4, 4, 0, red); r.push('нет текстуры ' + gl.getError());
           gl.bindTexture(T, gl.createTexture());
           gl.compressedTexImage2D(T, 0, DXT1, 4, 4, 0, red); r.push('нет расширения ' + gl.getError());
           gl.getExtension('WEBGL_compressed_texture_s3tc');
           gl.compressedTexImage2D(T, 0, DXT1, 4, 4, 0, red.subarray(1)); r.push('длина ' + gl.getError());
           gl.compressedTexImage2D(T, 0, DXT1, 4, 4, 0, red); r.push(gl.getError());
           gl.texParameteri(T, gl.TEXTURE_MIN_FILTER, gl.NEAREST); r.push(show(gl));
           gl.compressedTexSubImage2D(T, 0, 0, 0, 4, 4, DXT1, green); r.push(gl.getError(), show(gl));
           return r.join() })()",
    );
    assert_eq!(out, "нет текстуры 1282,нет расширения 1280,длина 1281,0,255 0 0 255|0,0,0 255 0 255|0");
}

/// Общее у обеих версий: сценарий с `'webgl'` и он же с `'webgl2'` отвечают одинаково.
fn each(p: &mut Page, script: &str, want: &str) {
    for version in ["'webgl'", "'webgl2'"] {
        assert_eq!(ev(p, &script.replace("'webgl'", version)), want, "{version}");
    }
}

#[test]
fn copies_from_the_drawing_buffer() {
    let mut p = page();
    ev(&mut p, LIB);
    each(
        &mut p,
        "(() => { const gl = make('webgl'), T = gl.TEXTURE_2D, r = [];
           const fill = (a, b, c) => { gl.clearColor(a, b, c, 1); gl.clear(gl.COLOR_BUFFER_BIT); };
           gl.copyTexImage2D(T, 0, gl.RGBA, 0, 0, 4, 4, 0); r.push('нет текстуры ' + gl.getError());
           gl.bindTexture(T, gl.createTexture()); gl.texParameteri(T, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
           fill(0, 0, 1); gl.copyTexImage2D(T, 0, gl.RGBA, 0, 0, 4, 4, 0); r.push(gl.getError());
           fill(1, 1, 1); r.push(show(gl));
           fill(1, 0, 0); gl.copyTexSubImage2D(T, 0, 1, 1, 0, 0, 3, 3); r.push(gl.getError());
           fill(1, 1, 1); r.push(show(gl));
           gl.copyTexSubImage2D(T, 0, 2, 2, 0, 0, 3, 3); r.push('за краем ' + gl.getError());
           return r.join() })()",
        "нет текстуры 1282,0,0 0 255 255|0,0,255 0 0 255|0,за краем 1281",
    );
}

#[test]
fn drawing_buffer_storage_and_color_spaces() {
    let mut p = page();
    each(
        &mut p,
        "(() => { const gl = make('webgl'), r = [], size = () => [gl.drawingBufferWidth, gl.drawingBufferHeight].join('x');
           r.push(gl.drawingBufferFormat === gl.RGBA8 || gl.drawingBufferFormat === 0x8058);
           gl.drawingBufferStorage(0x881A, 8, 8); r.push('половинная без расширения ' + gl.getError());
           gl.drawingBufferStorage(0x8058, 0, 8); r.push('нулевая ' + gl.getError());
           gl.drawingBufferStorage(0x8058, 5, 6); r.push(gl.getError(), size(), gl.canvas.width);
           const opaque = make('webgl', {alpha: false}); opaque.drawingBufferStorage(0x8058, 8, 8); r.push('без альфы ' + opaque.getError());
           return r.join() })()",
        "true,половинная без расширения 1280,нулевая 1281,0,5x6,8,без альфы 1282",
    );
    each(
        &mut p,
        "(() => { const gl = make('webgl'), r = [];
           for (const k of ['drawingBufferColorSpace', 'unpackColorSpace']) {
             r.push(gl[k]); gl[k] = 'display-p3'; r.push(gl[k]); gl[k] = 'bogus'; r.push(gl[k]);
             try { gl[k] = 'rec2020' } catch (e) { r.push(e.name) } r.push(gl[k]); }
           return r.join() })()",
        &["srgb,display-p3,display-p3,TypeError,display-p3"; 2].join(","),
    );
}
