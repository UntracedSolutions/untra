//! Рисование WebGL 2: целые uniform и атрибуты, экземпляры, `drawBuffers`, `clearBuffer*`. Ожидаемое — из правил
//! Blink 157 (`modules/webgl/webgl2_rendering_context_base.cc`), клиента буфера команд
//! (`gles2_implementation.cc`) и GLES 3.0; пиксели посчитаны из сцены.
#![forbid(unsafe_code)]

use super::webgl_api::{ev, page};

/// `quad(gl)` — квадрат `[0, 1]²` двумя треугольниками в атрибуте 0, `run(gl, f)` — ошибки вызова `f`.
const TOOLS: &str = "
globalThis.V3 = `#version 300 es
  in vec2 p; void main(){ gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0); }`;
globalThis.quad = gl => { const b = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, b);
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([0,0, 1,0, 0,1, 0,1, 1,0, 1,1]), gl.STATIC_DRAW);
  gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0); return b; };
globalThis.run = (gl, f) => { f(); return errs(gl); };
";

/// Каждый экземпляр — полоса в две колонки; цвет — целый атрибут с делителем.
#[test]
fn instances_and_integer_pointer() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), r = [];
           const P = prog(gl, `#version 300 es
             in vec2 p; layout(location=1) in uvec4 c; flat out uvec4 k;
             void main(){ k = c; gl_Position = vec4((p.x + float(gl_InstanceID)) * 0.5 - 1.0, p.y * 2.0 - 1.0, 0.0, 1.0); }`,
             `#version 300 es
             precision highp float; flat in uvec4 k; out vec4 o; void main(){ o = vec4(k) / 255.0; }`);
           quad(gl); gl.useProgram(P);
           gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
           gl.bufferData(gl.ARRAY_BUFFER, new Uint8Array([10,20,30,255, 40,50,60,255, 70,80,90,255, 100,110,120,255]), gl.STATIC_DRAW);
           gl.enableVertexAttribArray(1); gl.vertexAttribIPointer(1, 4, gl.UNSIGNED_BYTE, 0, 0); gl.vertexAttribDivisor(1, 1);
           const row = () => [0, 2, 4, 6].map(x => pixel(gl, x, 3)).join();
           gl.drawArraysInstanced(gl.TRIANGLES, 0, 6, 4); r.push(row());
           gl.clear(gl.COLOR_BUFFER_BIT); gl.drawArraysInstanced(gl.TRIANGLES, 0, 6, 0); r.push(row());
           gl.vertexAttribDivisor(1, 2); gl.drawArraysInstanced(gl.TRIANGLES, 0, 6, 3); r.push(row());
           gl.clear(gl.COLOR_BUFFER_BIT); gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, gl.createBuffer());
           gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, new Uint16Array([9, 0, 1, 2, 3, 4, 5]), gl.STATIC_DRAW); gl.vertexAttribDivisor(1, 1);
           gl.drawElementsInstanced(gl.TRIANGLES, 6, gl.UNSIGNED_SHORT, 2, 2); r.push(row());
           r.push([gl.getVertexAttrib(1, gl.VERTEX_ATTRIB_ARRAY_INTEGER), gl.getVertexAttrib(1, gl.VERTEX_ATTRIB_ARRAY_DIVISOR), gl.getVertexAttrib(1, gl.VERTEX_ATTRIB_ARRAY_SIZE)].join());
           return r.concat(errs(gl)).join('/'); })()",
    );
    let (a, b, c, d, none) = ("10 20 30 255", "40 50 60 255", "70 80 90 255", "100 110 120 255", "0 0 0 0");
    assert_eq!(
        out,
        format!("{a},{b},{c},{d}/{none},{none},{none},{none}/{a},{a},{b},{none}/{a},{b},{none},{none}/true,1,4/0")
    );
}

/// Отказы до GL и от клиента буфера команд; рисунок при этом не меняется.
#[test]
fn draw_errors() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), T = gl.TRIANGLES, U = gl.UNSIGNED_SHORT, r = [], go = f => r.push(run(gl, f));
           const P = prog(gl, V3, `#version 300 es
             precision highp float; out vec4 o; void main(){ o = vec4(0, 1, 0, 1); }`);
           quad(gl); gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, gl.createBuffer());
           gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, new Uint16Array([0, 1, 2, 3, 4, 5]), gl.STATIC_DRAW);
           go(() => gl.drawArraysInstanced(T, 0, 6, 1)); go(() => gl.drawElementsInstanced(T, 6, U, 0, 1)); go(() => gl.drawRangeElements(T, 0, 5, 6, U, 0));
           gl.useProgram(P);
           go(() => gl.drawArraysInstanced(T, 0, -1, 1)); go(() => gl.drawArraysInstanced(T, 0, 6, -1)); go(() => gl.drawArraysInstanced(T, -1, 6, 1));
           go(() => gl.drawArraysInstanced(0x1234, 0, 6, 1)); go(() => gl.drawArraysInstanced(0x1234, 0, 6, 0));
           go(() => gl.drawElementsInstanced(T, -1, U, 0, 1)); go(() => gl.drawElementsInstanced(T, 6, U, -2, 1)); go(() => gl.drawElementsInstanced(T, 6, U, 2 ** 31, 1));
           go(() => gl.drawElementsInstanced(T, 6, gl.FLOAT, 0, 1)); go(() => gl.drawElementsInstanced(T, 6, U, 1, 1)); go(() => gl.drawElementsInstanced(T, 6, U, 2, 1));
           go(() => gl.drawRangeElements(T, 5, 0, 6, U, 0)); go(() => gl.drawRangeElements(T, 0, 5, -1, U, 0)); go(() => gl.drawRangeElements(T, 0, 5, 6, U, -2));
           r.push(pixel(gl)); go(() => gl.drawRangeElements(T, 0, 5, 6, U, 0)); r.push(pixel(gl, 7, 7));
           return r.join(); })()",
    );
    assert_eq!(
        out,
        "1282,1282,1282,1281,1281,1281,1280,0,1281,1281,1282,1280,1282,1282,1281,1281,1281,0 0 0 0,0,0 255 0 255"
    );
}

/// Целые uniform и прямоугольные матрицы: `mat2x3` — два столбца по три числа, `transpose` читает строками.
#[test]
fn integer_uniforms_and_rect_matrices() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), r = [];
           const P = prog(gl, V3, `#version 300 es
             precision highp float; precision highp int; out vec4 o;
             uniform uint a; uniform uvec2 b; uniform uvec3 c; uniform uvec4 d; uniform uint e[3];
             uniform mat2x3 m23; uniform mat3x2 m32; uniform mat2x4 m24; uniform mat4x2 m42; uniform mat3x4 m34; uniform mat4x3 m43;
             void main(){ uint s = a + b.x + b.y + c.x + c.y + c.z + d.x + d.y + d.z + d.w + e[0] + e[1] + e[2];
               float z = m23[1].z + m32[2].y + m24[1].w + m42[3].y + m34[2].w + m43[3].z;
               o = vec4(float(s), z, float(a), 255.0) / 255.0; }`);
           quad(gl); gl.useProgram(P);
           const at = n => gl.getUniformLocation(P, n), show = n => { const v = gl.getUniform(P, at(n)); r.push(v.constructor.name + ':' + (v.length ? Array.from(v).join(' ') : v)); };
           gl.uniform1ui(at('a'), 7); gl.uniform2ui(at('b'), 1, 2); gl.uniform3ui(at('c'), 3, 4, 5); gl.uniform4ui(at('d'), 6, 7, 8, 9);
           gl.uniform1uiv(at('e'), [99, 1, 2, 3], 1); ['a', 'b', 'c', 'd'].forEach(show); r.push([0, 1, 2].map(i => gl.getUniform(P, at(`e[${i}]`))).join(' '));
           const n = k => Array.from({ length: k }, (_, i) => i + 1);
           gl.uniformMatrix2x3fv(at('m23'), false, n(6)); gl.uniformMatrix3x2fv(at('m32'), true, new Float32Array(n(6)));
           gl.uniformMatrix2x4fv(at('m24'), false, [0].concat(n(8)), 1); gl.uniformMatrix4x2fv(at('m42'), false, n(16), 8, 8);
           gl.uniformMatrix3x4fv(at('m34'), true, n(12)); gl.uniformMatrix4x3fv(at('m43'), false, n(12));
           ['m23', 'm32', 'm24', 'm42', 'm34', 'm43'].forEach(show);
           gl.drawArrays(gl.TRIANGLES, 0, 6); r.push(pixel(gl, 4, 4));
           gl.uniform2uiv(at('b'), new Uint32Array([4294967295, 5])); gl.uniform3uiv(at('c'), [1, 1, 1]); gl.uniform4uiv(at('d'), [0, 1, 2, 3, 4, 5], 2, 4); ['b', 'c', 'd'].forEach(show);
           return r.concat(errs(gl)).join(); })()",
    );
    // Сумма целых: 7+3+12+30+6 = 58. Последние числа матриц: 6 + 6 + 8 + 16 + 12 + 12 = 60.
    assert_eq!(
        out,
        "Number:7,Uint32Array:1 2,Uint32Array:3 4 5,Uint32Array:6 7 8 9,1 2 3,\
         Float32Array:1 2 3 4 5 6,Float32Array:1 4 2 5 3 6,Float32Array:1 2 3 4 5 6 7 8,Float32Array:9 10 11 12 13 14 15 16,\
         Float32Array:1 4 7 10 2 5 8 11 3 6 9 12,Float32Array:1 2 3 4 5 6 7 8 9 10 11 12,58 60 7 255,\
         Uint32Array:4294967295 5,Uint32Array:1 1 1,Uint32Array:2 3 4 5,0"
    );
}

/// `ValidateUniformMatrixParameters`: пустой массив — раньше места, `null` — молча, чужое место — раньше вырезки.
#[test]
fn uniform_validation() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), r = [], go = f => r.push(run(gl, f));
           const fs = `#version 300 es
             precision highp float; uniform uvec2 b; uniform mat2x3 m; uniform float f; out vec4 o; void main(){ o = vec4(b, m[1].z, f); }`;
           const P = prog(gl, V3, fs), Q = prog(gl, V3, fs), b = gl.getUniformLocation(P, 'b'), m = gl.getUniformLocation(P, 'm'), f = gl.getUniformLocation(P, 'f'); gl.useProgram(P);
           go(() => gl.uniform2uiv(null, [])); go(() => gl.uniform2uiv(null, [1], 9)); go(() => gl.uniform2uiv(b, [1])); go(() => gl.uniform2uiv(b, [1, 2, 3]));
           go(() => gl.uniform2uiv(b, [1, 2], 2)); go(() => gl.uniform2uiv(b, [1, 2, 3], 1, 3)); go(() => gl.uniform2uiv(b, [1, 2, 3, 4])); go(() => gl.uniform1ui(b, 1));
           go(() => gl.uniformMatrix2x3fv(m, false, new Float32Array(5))); go(() => gl.uniformMatrix3x2fv(m, false, new Float32Array(6))); go(() => gl.uniformMatrix2x3fv(m, false, new Float32Array(6)));
           go(() => gl.uniform1ui(f, 1)); gl.useProgram(Q); go(() => gl.uniform2uiv(b, [1], 9)); go(() => gl.uniform2ui(b, 1, 1)); go(() => gl.uniform2ui(null, 1, 1));
           return r.join(); })()",
    );
    // `[1, 2, 3, 4]` в не массив — `count > 1`: `INVALID_OPERATION` GL.
    assert_eq!(out, "1281,0,1281,1281,1281,1281,1282,1282,1281,1282,0,1282,1282,1282,0");
}

/// `CURRENT_VERTEX_ATTRIB`: вид массива — по последней записи; значение доходит до шейдера.
#[test]
fn integer_attribs() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), r = [], go = f => r.push(run(gl, f)), C = gl.CURRENT_VERTEX_ATTRIB;
           const show = i => { const v = gl.getVertexAttrib(i, C); r.push(v.constructor.name + ':' + Array.from(v).join(' ')); };
           show(1); gl.vertexAttribI4i(1, -1, 2, 3, 4); show(1); gl.vertexAttribI4uiv(1, [5, 6, 7, 4294967295, 9]); show(1);
           gl.vertexAttribI4iv(2, new Int32Array([20, -40, 60, 255])); show(2); gl.vertexAttribI4ui(1, 1, 1, 1, 1); gl.vertexAttrib1f(1, 0.5); show(1);
           go(() => gl.vertexAttribI4iv(1, [1, 2, 3])); go(() => gl.vertexAttribI4uiv(1, [])); show(1);
           const P = prog(gl, `#version 300 es
             in vec2 p; layout(location=2) in ivec4 c; flat out ivec4 k; void main(){ k = c; gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0); }`, `#version 300 es
             precision highp float; flat in ivec4 k; out vec4 o; void main(){ o = vec4(abs(k)) / 255.0; }`);
           quad(gl); gl.useProgram(P); gl.drawArrays(gl.TRIANGLES, 0, 6); r.push(pixel(gl));
           const n = gl.getParameter(gl.MAX_VERTEX_ATTRIBS);
           go(() => gl.vertexAttribI4i(n, 1, 1, 1, 1)); go(() => gl.vertexAttribDivisor(n, 1)); go(() => gl.vertexAttribIPointer(n, 1, gl.INT, 0, -1));
           go(() => gl.vertexAttribIPointer(3, 1, gl.INT, 0, -1)); go(() => gl.vertexAttribIPointer(3, 1, gl.INT, 0, 2 ** 31)); go(() => gl.vertexAttribIPointer(3, 1, gl.FLOAT, 0, 0));
           go(() => gl.vertexAttribIPointer(3, 5, gl.INT, 0, 0)); go(() => gl.vertexAttribIPointer(3, 1, gl.INT, 0, 2)); go(() => gl.vertexAttribIPointer(3, 1, gl.INT, 256, 0));
           gl.bindBuffer(gl.ARRAY_BUFFER, null); go(() => gl.vertexAttribIPointer(3, 1, gl.INT, 0, 4)); go(() => gl.vertexAttribIPointer(3, 2, gl.INT, 0, 0));
           r.push(gl.getVertexAttrib(3, gl.VERTEX_ATTRIB_ARRAY_BUFFER_BINDING), gl.getVertexAttrib(3, gl.VERTEX_ATTRIB_ARRAY_SIZE));
           return r.join(); })()",
    );
    assert_eq!(
        out,
        "Float32Array:0 0 0 1,Int32Array:-1 2 3 4,Uint32Array:5 6 7 4294967295,Int32Array:20 -40 60 255,Float32Array:0.5 0 0 1,\
         1281,1281,Float32Array:0.5 0 0 1,20 40 60 255,1281,1281,1281,1281,1282,1280,1281,1282,1281,1282,0,,2"
    );
}

/// Два цвета в две текстуры; `NONE` выключает вложение; места и перечисления — в порядке Blink.
#[test]
fn draw_buffers() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), r = [], go = b => r.push(run(gl, () => gl.drawBuffers(b))), A = gl.COLOR_ATTACHMENT0, N = gl.NONE;
           const max = gl.getParameter(gl.MAX_COLOR_ATTACHMENTS);
           gl.clearColor(1, 0, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT); go([N]); r.push(gl.getParameter(gl.DRAW_BUFFER0)); gl.clearColor(0, 1, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT);
           r.push(pixel(gl)); go([gl.BACK]); r.push(gl.getParameter(gl.DRAW_BUFFER0) == gl.BACK);
           go([]); go([A]); go([gl.BACK, N]); go([0x1234]); go([A + max]); go([A, 0x1234]);
           const P = prog(gl, V3, `#version 300 es
             precision highp float; layout(location=0) out vec4 a; layout(location=1) out vec4 b; void main(){ a = vec4(1, 0, 0, 1); b = vec4(0, 0, 1, 1); }`);
           r.push(gl.getFragDataLocation(P, 'a'), gl.getFragDataLocation(P, 'b'), gl.getFragDataLocation(P, 'c'));
           quad(gl); gl.useProgram(P); const fb = gl.createFramebuffer(); gl.bindFramebuffer(gl.FRAMEBUFFER, fb);
           const tex = i => { const t = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, t); gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 4, 4, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
             gl.framebufferTexture2D(gl.FRAMEBUFFER, A + i, gl.TEXTURE_2D, t, 0); return t; };
           const t = [tex(0), tex(1)], look = () => { const f = gl.createFramebuffer(); gl.bindFramebuffer(gl.FRAMEBUFFER, f);
             const px = t.map(x => { gl.framebufferTexture2D(gl.FRAMEBUFFER, A, gl.TEXTURE_2D, x, 0); return pixel(gl); }); gl.bindFramebuffer(gl.FRAMEBUFFER, fb); r.push(...px); };
           go([A, A + 1]); gl.viewport(0, 0, 4, 4); gl.drawArrays(gl.TRIANGLES, 0, 6); look();
           go([N, A + 1]); gl.clearColor(0, 1, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT); look();
           go([A + 1]); go([gl.BACK]); go([A + 1, N]); go(Array(max + 1).fill(N));
           return r.join(); })()",
    );
    assert_eq!(
        out,
        "0,0,255 0 0 255,0,true,1282,1282,1282,1280,1280,1280,0,1,-1,0,255 0 0 255,0 0 255 255,0,255 0 0 255,0 255 0 255,1282,1282,1282,1281"
    );
}

/// `clearBuffer*`: целые и обычные цвета, глубина и трафарет, длины с `srcOffset`.
#[test]
fn clear_buffer() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2', { depth: true, stencil: true }), r = [], go = f => r.push(run(gl, f)), C = gl.COLOR, D = gl.DEPTH, S = gl.STENCIL;
           go(() => gl.clearBufferfv(C, 0, [9, 1, 0, 0, 1], 1)); r.push(pixel(gl));
           // Глубина квадрата — 0.5: за 0.25 не виден, перед 0.75 виден.
           const P = prog(gl, V3, `#version 300 es
             precision highp float; out vec4 o; void main(){ o = vec4(0, 1, 0, 1); }`);
           quad(gl); gl.useProgram(P); gl.enable(gl.DEPTH_TEST);
           go(() => gl.clearBufferfv(D, 0, new Float32Array([0.25]))); gl.drawArrays(gl.TRIANGLES, 0, 6); r.push(pixel(gl));
           go(() => gl.clearBufferfi(gl.DEPTH_STENCIL, 0, 0.75, 3)); gl.enable(gl.STENCIL_TEST); gl.stencilFunc(gl.EQUAL, 2, 255); gl.drawArrays(gl.TRIANGLES, 0, 6); r.push(pixel(gl));
           go(() => gl.clearBufferiv(S, 0, [2])); gl.drawArrays(gl.TRIANGLES, 0, 6); r.push(pixel(gl));
           go(() => gl.clearBufferfv(C, 0, [1, 1, 1])); go(() => gl.clearBufferfv(C, 0, [1, 1, 1, 1], 1)); go(() => gl.clearBufferfv(D, 0, [])); go(() => gl.clearBufferfv(C, 0, [1, 1, 1, 1], 9));
           go(() => gl.clearBufferfv(0x1234, 0, [1])); go(() => gl.clearBufferfv(S, 0, [1])); go(() => gl.clearBufferiv(D, 0, [1])); go(() => gl.clearBufferuiv(S, 0, [1]));
           go(() => gl.clearBufferfv(C, -1, [1, 1, 1, 1])); go(() => gl.clearBufferfv(D, 1, [1])); go(() => gl.clearBufferfi(D, 0, 1, 1)); go(() => gl.clearBufferfi(gl.DEPTH_STENCIL, 1, 1, 1));
           gl.bindFramebuffer(gl.FRAMEBUFFER, gl.createFramebuffer());
           const int = (f, g, t, A, set) => { const x = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, x); gl.texImage2D(gl.TEXTURE_2D, 0, f, 2, 2, 0, g, t, null);
             gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, x, 0); set(); const px = new A(4); gl.readPixels(1, 1, 1, 1, g, t, px); r.push(Array.from(px).join(' ')); };
           int(gl.RGBA32I, gl.RGBA_INTEGER, gl.INT, Int32Array, () => gl.clearBufferiv(C, 0, [-5, 6, 2147483647, 8]));
           int(gl.RGBA32UI, gl.RGBA_INTEGER, gl.UNSIGNED_INT, Uint32Array, () => gl.clearBufferuiv(C, 0, [0, 4294967295, 7, 8, 9], 1));
           go(() => gl.clearBufferfv(C, 0, [1, 1, 1, 1]));
           return r.join(); })()",
    );
    // Целое вложение и `clearBufferfv` — `INVALID_OPERATION` (WebGL 2.0, 3.7.11).
    assert_eq!(
        out,
        "0,255 0 0 255,0,255 0 0 255,0,255 0 0 255,0,0 255 0 255,1281,1281,1281,1281,1280,1280,1280,1280,1281,1281,1280,1281,\
         -5 6 2147483647 8,4294967295 7 8 9,1282"
    );
}

/// Чужая и удалённая программа, потерянный контекст.
#[test]
fn foreign_deleted_and_lost() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), other = make('webgl2'), r = [];
           const fs = `#version 300 es
             precision highp float; uniform uint u; out vec4 o; void main(){ o = vec4(u); }`;
           const A = prog(gl, V3, fs), B = prog(other, V3, fs), u = other.getUniformLocation(B, 'u');
           r.push(gl.getFragDataLocation(B, 'o'), errs(gl)); gl.useProgram(A); gl.uniform1ui(u, 1); r.push(errs(gl));
           const d = prog(gl, V3, fs); gl.deleteProgram(d); r.push(gl.getFragDataLocation(d, 'o'), errs(gl), gl.getFragDataLocation(A, 'o'));
           gl.getExtension('WEBGL_lose_context').loseContext(); r.push(errs(gl), gl.getFragDataLocation(A, 'o'));
           gl.uniform1uiv(null, []); gl.vertexAttribI4iv(0, []); gl.vertexAttribDivisor(99, 1); gl.vertexAttribIPointer(0, 1, gl.INT, 0, -1); gl.drawArraysInstanced(4, 0, -1, 1);
           gl.drawElementsInstanced(4, 1, 0, -1, 1); gl.drawRangeElements(4, 1, 0, 1, 0, 0); gl.drawBuffers([]); gl.clearBufferfv(0, 0, []); gl.clearBufferfi(0, 0, 0, 0);
           return r.concat(errs(gl)).join(); })()",
    );
    assert_eq!(out, "-1,1282,1282,-1,1281,0,37442,-1,0");
}
