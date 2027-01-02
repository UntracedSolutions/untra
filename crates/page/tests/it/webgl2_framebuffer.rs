//! Буферы кадра WebGL 2: `blitFramebuffer`, `framebufferTextureLayer`, `readBuffer`, `invalidate*Framebuffer`,
//! `renderbufferStorageMultisample`. Коды ошибок — из правил Blink 157
//! (`modules/webgl/webgl2_rendering_context_base.cc`) и GLES 3.0, пиксели посчитаны из сцены.
#![forbid(unsafe_code)]

use super::webgl_api::{ev, page, page_with};
use super::webgl_triangle::swiftshader_profile;

/// `codes(gl, ...f)` — ошибки каждого вызова, `target(gl, w, h)` — привязанный буфер кадра с текстурой RGBA8,
/// `fill(gl, n, ...rgba)` — очистка его цветового вложения `n`.
const TOOLS: &str = "
globalThis.codes = (gl, ...f) => f.map(f => { f(); return errs(gl); }).join();
globalThis.target = (gl, w, h) => { const t = gl.createTexture(), f = gl.createFramebuffer(); gl.bindTexture(gl.TEXTURE_2D, t);
  gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, w, h, 0, gl.RGBA, gl.UNSIGNED_BYTE, null); gl.bindFramebuffer(gl.FRAMEBUFFER, f);
  gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, t, 0); return f; };
globalThis.fill = (gl, n, ...c) => gl.clearBufferfv(gl.COLOR, n, c);
globalThis.RED = '255 0 0 255'; globalThis.names = s => s.split(RED).join('R').split('0 255 0 255').join('G').split('0 0 0 0').join('-');
";

/// Растяжение, зеркало и ножницы: источник — красный и зелёный пиксели.
#[test]
fn blit_scales_and_mirrors() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2', { antialias: false }), r = [], C = gl.COLOR_BUFFER_BIT, N = gl.NEAREST; target(gl, 2, 1);
           gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, 2, 1, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array([255, 0, 0, 255, 0, 255, 0, 255]));
           gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER, null);
           const look = () => { const f = gl.getParameter(gl.READ_FRAMEBUFFER_BINDING); gl.bindFramebuffer(gl.READ_FRAMEBUFFER, null);
             r.push(names([0, 3, 4, 7].map(x => pixel(gl, x, 5)).join(' '))); gl.bindFramebuffer(gl.READ_FRAMEBUFFER, f); };
           gl.blitFramebuffer(0, 0, 2, 1, 0, 0, 8, 8, C, N); look();
           gl.blitFramebuffer(2, 0, 0, 1, 0, 0, 8, 8, C, N); look();
           gl.clear(C); gl.enable(gl.SCISSOR_TEST); gl.scissor(0, 0, 4, 8); gl.blitFramebuffer(0, 0, 2, 1, 0, 0, 8, 8, C, N); look();
           gl.blitFramebuffer(0, 0, 2, 1, 0, 0, 8, 8, 0, N);
           return r.concat(errs(gl)).join('/'); })()",
    );
    assert_eq!(out, "R R G G/G G R R/R R - -/0");
}

#[test]
fn blit_errors() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2', { antialias: false }), C = gl.COLOR_BUFFER_BIT, D = gl.DEPTH_BUFFER_BIT, N = gl.NEAREST, L = gl.LINEAR;
           target(gl, 2, 2); gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER, null);
           const blit = (m, f) => () => gl.blitFramebuffer(0, 0, 2, 2, 0, 0, 2, 2, m, f);
           const r = [codes(gl, blit(C, N), blit(C, L), blit(1, N), blit(C, 0x1234), blit(D, L))];
           gl.bindFramebuffer(gl.READ_FRAMEBUFFER, gl.createFramebuffer()); r.push(codes(gl, blit(C, N)));
           gl.bindFramebuffer(gl.READ_FRAMEBUFFER, null); gl.readBuffer(gl.NONE); target(gl, 2, 2); gl.bindFramebuffer(gl.READ_FRAMEBUFFER, null);
           r.push(gl.getParameter(gl.READ_BUFFER)); gl.readBuffer(gl.BACK); r.push(codes(gl, blit(C, N)));
           const a = make('webgl2'); target(a, 8, 8); a.bindFramebuffer(a.DRAW_FRAMEBUFFER, null);
           r.push(a.getContextAttributes().antialias, codes(a, () => a.blitFramebuffer(0, 0, 8, 8, 0, 0, 8, 8, C, N)));
           return r.join('/'); })()",
    );
    // Сглаженный буфер рисования приёмником быть не может.
    assert_eq!(out, "0,0,1281,1280,1282/1286/0/0/true/1282");
}

/// Разрешение мультисэмпла: из своего буфера и из сглаженного буфера рисования.
#[test]
fn multisample_resolve() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), C = gl.COLOR_BUFFER_BIT, RB = gl.RENDERBUFFER, r = [], max = gl.getParameter(gl.MAX_SAMPLES);
           const to = target(gl, 8, 8), from = gl.createFramebuffer(), b = gl.createRenderbuffer(); gl.bindRenderbuffer(RB, b);
           gl.renderbufferStorageMultisample(RB, max, gl.RGBA8, 8, 8); gl.bindFramebuffer(gl.FRAMEBUFFER, from);
           gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, RB, b); r.push(gl.checkFramebufferStatus(gl.FRAMEBUFFER) == gl.FRAMEBUFFER_COMPLETE);
           r.push(gl.getRenderbufferParameter(RB, gl.RENDERBUFFER_SAMPLES) == max); fill(gl, 0, 1, 0, 0, 1);
           const px = new Uint8Array(4); r.push(codes(gl, () => gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px)));
           gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER, to);
           r.push(codes(gl, () => gl.blitFramebuffer(0, 0, 8, 8, 0, 0, 4, 4, C, gl.NEAREST), () => gl.blitFramebuffer(0, 0, 8, 8, 0, 0, 8, 8, C, gl.NEAREST)));
           gl.bindFramebuffer(gl.FRAMEBUFFER, to); r.push(names(pixel(gl, 5, 5)));
           gl.bindFramebuffer(gl.FRAMEBUFFER, null); gl.clearColor(0, 1, 0, 1); gl.clear(C);
           gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER, to); gl.blitFramebuffer(0, 0, 8, 8, 0, 0, 8, 8, C, gl.NEAREST);
           gl.bindFramebuffer(gl.FRAMEBUFFER, to); r.push(names(pixel(gl, 5, 5)));
           return r.concat(errs(gl)).join('/'); })()",
    );
    assert_eq!(out, "true/true/1282/1282,0/R/G/0");
}

/// `SAMPLES` и полнота видят объявленное число выборок, сколько бы их ни хранилось.
#[test]
fn declared_samples() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), F = gl.FRAMEBUFFER, RB = gl.RENDERBUFFER, r = [], max = gl.getParameter(gl.MAX_SAMPLES);
           gl.bindFramebuffer(F, gl.createFramebuffer());
           const add = (at, n, f) => { const b = gl.createRenderbuffer(); gl.bindRenderbuffer(RB, b); gl.renderbufferStorageMultisample(RB, n, f, 4, 4); gl.framebufferRenderbuffer(F, at, RB, b); };
           const look = () => r.push([gl.getParameter(gl.SAMPLES) == max, gl.checkFramebufferStatus(F) == gl.FRAMEBUFFER_COMPLETE].join());
           add(gl.COLOR_ATTACHMENT0, max, gl.RGBA8); look(); add(gl.DEPTH_ATTACHMENT, max, gl.DEPTH_COMPONENT16); look();
           add(gl.DEPTH_ATTACHMENT, 0, gl.DEPTH_COMPONENT16); r.push(gl.checkFramebufferStatus(F));
           return r.concat(errs(gl)).join('/'); })()",
    );
    assert_eq!(out, "true,true/true,true/36182/0");
}

#[test]
fn multisample_storage_rules() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), RB = gl.RENDERBUFFER, r = [], max = gl.getParameter(gl.MAX_SAMPLES), get = k => gl.getRenderbufferParameter(RB, gl['RENDERBUFFER_' + k]);
           const go = (...l) => r.push(codes(gl, ...l.map(a => () => gl.renderbufferStorageMultisample(...a))));
           go([RB, 1, gl.RGBA8, 4, 4]); gl.bindRenderbuffer(RB, gl.createRenderbuffer());
           go([gl.TEXTURE_2D, 1, gl.RGBA8, 4, 4], [RB, -1, gl.RGBA8, 4, 4], [RB, 1, gl.RGBA8, -1, 4], [RB, 1, gl.RGBA8, 1 << 20, 4], [RB, 1, gl.RGBA, 4, 4], [RB, 1, gl.RGBA16F, 4, 4]);
           go([RB, max, gl.RGBA8, 4, 2]); r.push([get('SAMPLES') == max, get('INTERNAL_FORMAT') == gl.RGBA8, get('WIDTH'), get('HEIGHT')].join());
           go([RB, 1, gl.RGBA8UI, 4, 4], [RB, 1, gl.DEPTH_STENCIL, 4, 4]); r.push([get('SAMPLES') == max, get('WIDTH')].join());
           go([RB, 0, gl.RGBA8UI, 4, 4], [RB, 0, gl.DEPTH_STENCIL, 3, 4]); r.push([get('SAMPLES'), get('WIDTH')].join());
           go([RB, max + 1, gl.RGBA8, 4, 4]); gl.renderbufferStorage(RB, gl.RGBA8, 5, 5); r.push([get('SAMPLES'), get('WIDTH')].join());
           return r.concat(errs(gl)).join('/'); })()",
    );
    assert_eq!(out, "1282/1280,1281,1281,1281,1280,1280/0/true,true,4,2/1282,1282/true,4/0,0/0,3/1282/0,5/0");
}

#[test]
fn read_buffer() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), r = [], A = gl.COLOR_ATTACHMENT0, at = () => gl.getParameter(gl.READ_BUFFER), px = new Uint8Array(4);
           const rb = m => () => gl.readBuffer(m), read = () => gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px);
           gl.clearColor(1, 0, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT);
           r.push(at() == gl.BACK, codes(gl, rb(A), rb(gl.FRONT || 0x404), rb(gl.NONE)), at());
           const t = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, t); gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, 1, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
           r.push(codes(gl, read, () => gl.copyTexSubImage2D(gl.TEXTURE_2D, 0, 0, 0, 0, 0, 1, 1), () => gl.copyTexImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 0, 0, 1, 1, 0),
             () => gl.copyTexImage2D(gl.TEXTURE_2D, 0, gl.DEPTH_COMPONENT, 0, 0, 1, 1, 0)));
           const c = document.createElement('canvas').getContext('2d'); c.drawImage(gl.canvas, 0, 0); r.push(names(Array.from(c.getImageData(2, 2, 1, 1).data).join(' ')));
           target(gl, 1, 1); const u = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, u);
           gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, 1, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
           gl.framebufferTexture2D(gl.FRAMEBUFFER, A + 1, gl.TEXTURE_2D, u, 0); gl.drawBuffers([A, A + 1]); fill(gl, 0, 1, 0, 0, 1); fill(gl, 1, 0, 1, 0, 1);
           r.push(at() == A, names(pixel(gl))); gl.readBuffer(A + 1); r.push(at() == A + 1, names(pixel(gl)));
           r.push(codes(gl, rb(gl.BACK), rb(A + gl.getParameter(gl.MAX_COLOR_ATTACHMENTS)), rb(gl.NONE), read), at());
           gl.bindFramebuffer(gl.FRAMEBUFFER, null); r.push(at(), codes(gl, rb(gl.BACK)), names(pixel(gl)));
           return r.join('/'); })()",
    );
    assert_eq!(out, "true/1282,1280,0/0/1282,1282,1282,1280/R/true/R/true/G/1282,1282,0,1282/0/0/0/R");
}

/// Вложенный слой: пиксели, сведения о вложении, отвязка и удаление.
#[test]
fn texture_layer_attachment() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), F = gl.FRAMEBUFFER, A = gl.COLOR_ATTACHMENT0, r = [], T = gl.TEXTURE_2D_ARRAY, t = gl.createTexture();
           const get = k => gl.getFramebufferAttachmentParameter(F, A, gl['FRAMEBUFFER_ATTACHMENT_' + k]), put = (x, level, layer) => gl.framebufferTextureLayer(F, A, x, level, layer);
           gl.bindTexture(T, t); gl.texStorage3D(T, 2, gl.RGBA8, 2, 2, 3); gl.bindFramebuffer(F, gl.createFramebuffer());
           put(t, 0, 2); fill(gl, 0, 1, 0, 0, 1); put(t, 1, 1); fill(gl, 0, 0, 1, 0, 1);
           r.push([get('OBJECT_NAME') === t, get('OBJECT_TYPE') == gl.TEXTURE, get('TEXTURE_LEVEL'), get('TEXTURE_LAYER')].join(), names(pixel(gl)));
           put(t, 0, 1); r.push(names(pixel(gl))); put(t, 0, 2); r.push(names(pixel(gl, 1, 1)));
           put(t, 0, 3); r.push(gl.checkFramebufferStatus(F)); put(null, 0, 0); r.push(get('OBJECT_TYPE'), gl.checkFramebufferStatus(F));
           put(t, 0, 0); gl.deleteTexture(t); r.push(get('OBJECT_TYPE'), gl.isTexture(t));
           return r.concat(errs(gl)).join('/'); })()",
    );
    assert_eq!(out, "true,true,1,1/G/-/R/36054/0/36055/0/false/0");
}

#[test]
fn texture_layer_errors() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), F = gl.FRAMEBUFFER, A = gl.COLOR_ATTACHMENT0, r = [], T = gl.TEXTURE_2D_ARRAY, V = gl.TEXTURE_3D;
           const made = (g, target) => { const t = g.createTexture(); g.bindTexture(target, t); return t; }, t = made(gl, T), v = made(gl, V), flat = made(gl, gl.TEXTURE_2D), alien = made(make('webgl2'), T);
           const go = (...l) => r.push(codes(gl, ...l.map(a => () => gl.framebufferTextureLayer(...a)))), max = k => gl.getParameter(gl[k]);
           go([F, A, t, 0, 0]); gl.bindFramebuffer(F, gl.createFramebuffer());
           go([1, A, t, 0, 0], [F, 1, t, 0, 0], [F, A, flat, 0, 0], [F, A, gl.createTexture(), 0, 0], [F, A, alien, 0, 0], [F, A, null, -1, -1]);
           go([F, A, t, 0, max('MAX_ARRAY_TEXTURE_LAYERS')], [F, A, t, 0, -1], [F, A, t, -1, 0], [F, A, t, Math.log2(max('MAX_TEXTURE_SIZE')) + 1, 0]);
           go([F, A, v, 0, max('MAX_3D_TEXTURE_SIZE')], [F, A, v, Math.log2(max('MAX_3D_TEXTURE_SIZE')) + 1, 0]);
           gl.bindTexture(T, null); gl.deleteTexture(t); go([F, A, t, 0, 0]);
           return r.join('/'); })()",
    );
    assert_eq!(out, "1282/1280,1280,1282,1282,1282,0/1281,1281,1281,1281/1281,1281/1282");
}

#[test]
fn invalidate() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), F = gl.FRAMEBUFFER, A = gl.COLOR_ATTACHMENT0, r = [];
           const go = (...l) => r.push(codes(gl, ...l.map(a => () => gl.invalidateFramebuffer(...a)))), sub = (...l) => r.push(codes(gl, ...l.map(a => () => gl.invalidateSubFramebuffer(...a))));
           go([F, [gl.COLOR, gl.DEPTH, gl.STENCIL]], [F, []], [F, [A]], [1, [gl.COLOR]]);
           target(gl, 4, 4); go([F, [A, gl.DEPTH_STENCIL_ATTACHMENT]], [F, [gl.COLOR]], [F, [gl.BACK]], [F, [A + gl.getParameter(gl.MAX_COLOR_ATTACHMENTS)]], [gl.READ_FRAMEBUFFER, [A]]);
           sub([F, [A], 0, 0, 2, 2], [F, [A], 0, 0, -1, 2], [F, [0x1234], 0, 0, 1, 1]);
           fill(gl, 0, 1, 0, 0, 1); sub([F, [A], 0, 0, 2, 4]); r.push(names(pixel(gl, 3, 3)));
           return r.join('/'); })()",
    );
    // Прямоугольник справа от объявленного ненужным сохраняется.
    assert_eq!(out, "0,0,1280,1280/0,1280,1280,1282,0/0,1281,1280/0/R");
}

/// Числа выборок — из профиля, где они сняты; правила форматов и `pname` — как у Chrome 157.
#[test]
fn internal_format_parameter() {
    let mut measured = swiftshader_profile();
    let list = |v: &[u32]| v.to_vec();
    measured.gpu.webgl2.as_mut().unwrap().internalformat_samples =
        Some([("RGBA8".to_string(), list(&[4, 2])), ("R16F".to_string(), list(&[2])), ("R8UI".to_string(), list(&[]))].into());
    let script = "(() => { const gl = make('webgl2'), RB = gl.RENDERBUFFER, r = [], max = gl.getParameter(gl.MAX_SAMPLES);
       const get = (f, p = gl.SAMPLES, t = RB) => { const v = gl.getInternalformatParameter(t, f, p); return (v && v.constructor.name + ' ' + v.join(' ')) + ' ' + errs(gl); };
       r.push(MEASURED ? get(gl.RGBA8) : gl.getInternalformatParameter(RB, gl.RGBA8, gl.SAMPLES)[0] == max, get(gl.R8UI), get(gl.RGBA), get(gl.RGBA, 1), get(gl.R16F));
       r.push(get(gl.RGBA8, gl.RGBA8), get(gl.RGBA8, gl.SAMPLES, gl.TEXTURE_2D), get(gl.DEPTH_STENCIL), get(gl.R32F));
       gl.getExtension('EXT_color_buffer_half_float'); r.push(MEASURED ? get(gl.R16F) : gl.getInternalformatParameter(RB, gl.R16F, gl.SAMPLES)[0] == max, get(gl.R32F));
       gl.getExtension('WEBGL_lose_context').loseContext(); errs(gl); r.push(get(gl.RGBA));
       return r.join('/'); })()";
    for (profile, flag, rgba8, r16f) in [(measured, "true", "Int32Array 4 2 0", "Int32Array 2 0"), (swiftshader_profile(), "false", "true", "true")] {
        let out = ev(&mut page_with(profile), &script.replace("MEASURED", flag));
        let none = "Int32Array  0";
        assert_eq!(out, format!("{rgba8}/{none}/{none}/{none}/null 1280/null 1280/null 1280/null 1280/null 1280/{r16f}/null 1280/null 0"));
    }
}

#[test]
fn lost_context_is_silent() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), t = gl.createTexture(); gl.bindTexture(gl.TEXTURE_3D, t); gl.getExtension('WEBGL_lose_context').loseContext();
           return errs(gl) + '/' + codes(gl, () => gl.blitFramebuffer(0, 0, 1, 1, 0, 0, 1, 1, 1, 1), () => gl.framebufferTextureLayer(1, 1, t, -1, -1), () => gl.invalidateFramebuffer(1, [1]),
             () => gl.invalidateSubFramebuffer(1, [1], 0, 0, -1, 0), () => gl.readBuffer(1), () => gl.renderbufferStorageMultisample(1, -1, 1, 1, 1)); })()",
    );
    assert_eq!(out, "37442/0,0,0,0,0,0");
}
