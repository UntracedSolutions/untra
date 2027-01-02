//! Буферы WebGL 2: копирование и чтение, индексные привязки, блоки uniform. Ожидаемое — из правил Blink 157
//! (`modules/webgl/webgl2_rendering_context_base.cc`), раскладки `std140` и GLES 3.0.
#![forbid(unsafe_code)]

use super::webgl_api::{ev, page};

/// `run(gl, f)` — ошибки вызова `f`, `filled(gl, target, data)` — новый буфер цели с данными.
const TOOLS: &str = "
globalThis.run = (gl, f) => { f(); return errs(gl); };
globalThis.filled = (gl, target, data) => { const b = gl.createBuffer(); gl.bindBuffer(target, b); gl.bufferData(target, data, gl.STATIC_DRAW); return b; };
";

#[test]
fn copy_and_read_back() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), R = gl.COPY_READ_BUFFER, W = gl.COPY_WRITE_BUFFER, r = [], all = v => Array.from(v).join(' ');
           filled(gl, R, new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8])); filled(gl, W, 8);
           gl.copyBufferSubData(R, W, 2, 1, 3);
           const a = new Uint8Array(8); gl.getBufferSubData(W, 0, a); r.push(all(a));
           const b = new Uint16Array(4).fill(65535); gl.getBufferSubData(W, 1, b, 1, 2); r.push(all(b));
           const c = new Uint8Array(new ArrayBuffer(6), 2, 3); gl.getBufferSubData(R, 5, c); r.push(all(new Uint8Array(c.buffer)));
           const d = new DataView(new ArrayBuffer(4)); gl.getBufferSubData(R, 0, d, 3); r.push(d.getUint32(0));
           return r.concat(errs(gl)).join(); })()",
    );
    // Байты 3, 4, 5, 0 с места 1: 0x0403 и 0x0005.
    assert_eq!(out, "0 3 4 5 0 0 0 0,65535 1027 5 65535,0 0 6 7 8 0,1,0");
}

#[test]
fn copy_and_read_errors() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), R = gl.COPY_READ_BUFFER, W = gl.COPY_WRITE_BUFFER, A = gl.ARRAY_BUFFER, r = [], go = f => r.push(run(gl, f));
           const copy = (...a) => go(() => gl.copyBufferSubData(...a)), read = (...a) => go(() => gl.getBufferSubData(...a));
           const b = filled(gl, R, new Uint8Array([1, 2, 3, 4])); filled(gl, W, 4);
           copy(R, W, -1, 0, 1); copy(R, W, 0, 2 ** 31, 1); copy(R, W, 0, 0, -1); copy(0x1234, W, 0, 0, 1); copy(R, A, 0, 0, 1);
           copy(R, W, 2, 0, 3); copy(R, W, 0, 2, 3); copy(R, W, 4, 4, 0);
           gl.bindBuffer(W, b); copy(R, W, 0, 1, 2); copy(R, W, 0, 2, 2);
           const e = filled(gl, gl.ELEMENT_ARRAY_BUFFER, 4); copy(R, gl.ELEMENT_ARRAY_BUFFER, 0, 0, 1);
           r.push('|');
           const d = new Uint8Array(4).fill(9);
           read(0x1234, 0, d); read(A, 0, d); read(R, -1, d); read(R, 2 ** 31, d); read(R, 0, d, 5); read(R, 0, d, -1); read(R, 0, d, 2, 3); read(R, 9, d, 4);
           r.push(d.join(' ')); read(R, 2, d, 1); r.push(d.join(' '));
           return r.join(); })()",
    );
    // Последнее чтение уходит за буфер: клиент буфера команд возвращает в приёмник нули.
    assert_eq!(out, "1281,1282,1281,1280,1282,1281,1281,0,1281,0,1282,|,1280,1282,1281,1282,1281,1281,1281,0,9 9 9 9,1281,9 0 0 0");
}

/// Приёмник без первой цели берёт её у источника: буфер индексов потом нельзя привязать как данные.
#[test]
fn copy_passes_initial_target() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), R = gl.COPY_READ_BUFFER, W = gl.COPY_WRITE_BUFFER, E = gl.ELEMENT_ARRAY_BUFFER;
           const e = filled(gl, E, new Uint16Array([0, 1, 2])); gl.bindBuffer(R, e);
           const plain = filled(gl, W, 6);
           return [run(gl, () => gl.copyBufferSubData(E, W, 0, 0, 6)), run(gl, () => gl.bindBuffer(E, plain)),
                   run(gl, () => gl.copyBufferSubData(R, R, 0, 2, 2))].join(); })()",
    );
    // Первая привязка к `COPY_WRITE_BUFFER` уже делает буфер данными.
    assert_eq!(out, "1282,1282,0");
}

/// Два блока `std140` из разных точек привязки; раскладка: `x` 0, `y` 16, `a` 32, `m` 64, `r` 96, всего 128.
const BLOCKS: &str = "
globalThis.blocks = gl => prog(gl, `#version 300 es
  in vec2 p; void main(){ gl_Position = vec4(p, 0.0, 1.0); }`, `#version 300 es
  precision highp float; out vec4 o; uniform float u;
  layout(std140) uniform A { vec4 x; float y; float a[2]; mat2 m; layout(row_major) mat2 r; };
  layout(std140) uniform B { vec4 z; } b;
  void main(){ o = vec4(y + a[1] + u, m[1].x, r[1].x + b.z.x + x.x, 255.0) / 255.0; }`);
";

#[test]
fn uniform_blocks_draw() {
    let mut p = page();
    ev(&mut p, TOOLS);
    ev(&mut p, BLOCKS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), U = gl.UNIFORM_BUFFER, P = blocks(gl), r = [];
           fullscreen(gl); gl.useProgram(P);
           const a = new Float32Array(32); a[4] = 10; a[12] = 20; a[20] = 40; a[25] = 50;
           const z = new Float32Array(68); z[64] = 5;
           const ba = filled(gl, U, a), bz = filled(gl, U, z);
           gl.uniformBlockBinding(P, gl.getUniformBlockIndex(P, 'A'), 3); gl.uniformBlockBinding(P, gl.getUniformBlockIndex(P, 'B'), 1);
           gl.bindBufferBase(U, 3, ba); gl.bindBufferRange(U, 1, bz, 256, 16);
           gl.drawArrays(gl.TRIANGLES, 0, 3); r.push(pixel(gl, 4, 4));
           gl.bindBufferBase(U, 1, bz); gl.drawArrays(gl.TRIANGLES, 0, 3); r.push(pixel(gl, 4, 4));
           return r.concat(errs(gl)).join(); })()",
    );
    assert_eq!(out, "30 40 55 255,30 40 50 255,0");
}

/// Блок-массив зовут только `Q[n]` — как список `getActiveUniformBlockName`.
#[test]
fn uniform_block_names_match_exactly() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), P = prog(gl, `#version 300 es
             uniform A { vec4 a; }; uniform Q { vec4 q; } qq[2]; void main(){ gl_Position = a + qq[0].q + qq[1].q; }`,
             `#version 300 es
             precision highp float; out vec4 o; void main(){ o = vec4(1); }`);
           const at = n => gl.getUniformBlockIndex(P, n), name = i => gl.getActiveUniformBlockName(P, i);
           return [name(at('A')), name(at('Q[0]')), name(at('Q[1]')), at('Q') === gl.INVALID_INDEX, at('q') === gl.INVALID_INDEX, at('Q[2]') === gl.INVALID_INDEX, errs(gl)].join(); })()",
    );
    assert_eq!(out, "A,Q[0],Q[1],true,true,true,0");
}

/// Буфер в индексной привязке transform feedback и в другой точке: отказ даёт сам Blink. Его ошибка стоит в очереди
/// отдельно от такой же ошибки GL (`texStorage2D` без текстуры), две ошибки GL слились бы в одну. Атрибуты считаются
/// только у привязанного массива вершин.
#[test]
fn feedback_buffer_bound_elsewhere() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), T = gl.TRANSFORM_FEEDBACK_BUFFER, A = gl.ARRAY_BUFFER, W = gl.COPY_WRITE_BUFFER, r = [], d = new Uint8Array(4);
           const b = filled(gl, A, 16); gl.bindBuffer(A, null); filled(gl, gl.COPY_READ_BUFFER, 16);
           const calls = [() => gl.bufferData(T, 16, gl.STATIC_DRAW), () => gl.bufferSubData(T, 0, d), () => gl.getBufferSubData(T, 0, d), () => gl.copyBufferSubData(gl.COPY_READ_BUFFER, T, 0, 0, 4)];
           const go = () => r.push(calls.map(f => run(gl, () => { f(); gl.texStorage2D(gl.TEXTURE_2D, 1, gl.RGBA8, 1, 1); })).join(' '));
           gl.bindBufferBase(T, 1, b); go();
           gl.bindBuffer(W, b); go(); gl.bindBuffer(W, null); go();
           gl.bindBufferBase(gl.UNIFORM_BUFFER, 2, b); gl.bindBuffer(gl.UNIFORM_BUFFER, null); go(); gl.bindBufferBase(gl.UNIFORM_BUFFER, 2, null); go();
           gl.bindBuffer(A, b); gl.vertexAttribPointer(1, 4, gl.FLOAT, false, 0, 0); gl.bindBuffer(A, null); go();
           gl.bindVertexArray(gl.createVertexArray()); go(); gl.bindVertexArray(null);
           gl.bindBufferBase(T, 1, null); gl.bindBuffer(T, b); go();
           return r.join(); })()",
    );
    let (free, both) = (["1282"; 4].join(" "), ["1282|1282"; 4].join(" "));
    assert_eq!(out, [&free, &both, &free, &both, &free, &both, &free, &free].map(String::as_str).join(","));
}

/// `readPixels` в `PIXEL_PACK_BUFFER`: из буфера рисования (с разрешением мультисэмпла и без) и из буфера кадра.
#[test]
fn read_pixels_into_the_pack_buffer() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const r = [];
           for (const antialias of [true, false]) {
             const gl = document.createElement('canvas').getContext('webgl2', {antialias}), P = gl.PIXEL_PACK_BUFFER, R = gl.RGBA, B = gl.UNSIGNED_BYTE;
             const b = filled(gl, P, new Uint8Array(16).fill(9)), show = () => { const d = new Uint8Array(16); gl.getBufferSubData(P, 0, d); r.push(d.join(' ')); };
             gl.clearColor(1, 0, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT); gl.readPixels(0, 0, 2, 1, R, B, 4); show();
             const t = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, t); gl.texStorage2D(gl.TEXTURE_2D, 1, gl.RGBA8, 2, 2);
             gl.bindFramebuffer(gl.FRAMEBUFFER, gl.createFramebuffer()); gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, t, 0);
             gl.clearColor(0, 1, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT); gl.readPixels(0, 0, 1, 1, R, B, 12); show(); r.push(errs(gl));
           }
           return r.join(); })()",
    );
    let each = "9 9 9 9 255 0 0 255 255 0 0 255 9 9 9 9,9 9 9 9 255 0 0 255 255 0 0 255 0 255 0 255,0";
    assert_eq!(out, format!("{each},{each}"));
}

#[test]
fn read_pixels_into_the_pack_buffer_errors() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), P = gl.PIXEL_PACK_BUFFER, R = gl.RGBA, B = gl.UNSIGNED_BYTE, r = [];
           const read = (w, h, to, format = R, type = B) => r.push(run(gl, () => gl.readPixels(0, 0, w, h, format, type, to)));
           read(1, 1, 0); read(1, 1, null); read(1, 1, -4);
           const b = filled(gl, P, 64);
           read(4, 4, 0); read(4, 4, 4); read(2, 2, 68); read(2, 2, -4); read(2, 2, 2 ** 31); read(-1, 2, 0); read(2, 2, 0, 1); read(2, 2, 0, R, 1);
           read(2, 2, new Uint8Array(16)); read(2, 2, null);
           gl.pixelStorei(gl.PACK_ROW_LENGTH, 8); read(4, 2, 16); read(4, 2, 20);
           gl.deleteBuffer(b); read(1, 1, 0);
           return r.join(); })()",
    );
    assert_eq!(out, "1282,1281,1281,0,1282,1282,1281,1282,1281,1280,1280,1282,1282,0,1282,1282");
}

#[test]
fn uniform_block_queries() {
    let mut p = page();
    ev(&mut p, TOOLS);
    ev(&mut p, BLOCKS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), P = blocks(gl), r = [], A = gl.getUniformBlockIndex(P, 'A'), B = gl.getUniformBlockIndex(P, 'B');
           const at = gl.getUniformIndices(P, ['x', 'y', 'a', 'm', 'r', 'B.z', 'u', 'none']), known = at.slice(0, 7), sorted = v => Array.from(v).sort((a, b) => a - b).join(' ');
           r.push([A, B].sort().join(' '), at[7], new Set(known).size);
           for (const n of ['TYPE', 'SIZE', 'OFFSET', 'ARRAY_STRIDE', 'MATRIX_STRIDE', 'IS_ROW_MAJOR']) { const v = gl.getActiveUniforms(P, known, gl['UNIFORM_' + n]); r.push(Array.isArray(v) + ' ' + v.join(' ')); }
           r.push(gl.getActiveUniforms(P, known, gl.UNIFORM_BLOCK_INDEX).map(i => i === A ? 'A' : i === B ? 'B' : i).join(' '));
           gl.uniformBlockBinding(P, A, 2);
           for (const i of [A, B]) { const g = n => gl.getActiveUniformBlockParameter(P, i, gl['UNIFORM_BLOCK_' + n]), l = g('ACTIVE_UNIFORM_INDICES');
             r.push([gl.getActiveUniformBlockName(P, i), g('BINDING'), g('DATA_SIZE'), g('ACTIVE_UNIFORMS'), l.constructor.name,
               sorted(l) === sorted(i === A ? known.slice(0, 5) : [at[5]]), g('REFERENCED_BY_VERTEX_SHADER'), g('REFERENCED_BY_FRAGMENT_SHADER')].join(' ')); }
           return r.concat(errs(gl)).join(); })()",
    );
    assert_eq!(
        out,
        "0 1,4294967295,7,true 35666 5126 5126 35674 35674 35666 5126,true 1 1 2 1 1 1 1,true 0 16 32 64 96 0 -1,\
         true 0 0 16 0 0 0 -1,true 0 0 0 16 16 0 -1,true false false false false true false false,A A A A A B -1,\
         A 2 128 5 Uint32Array true false true,B 0 16 1 Uint32Array true false true,0"
    );
}

#[test]
fn uniform_block_errors() {
    let mut p = page();
    ev(&mut p, TOOLS);
    ev(&mut p, BLOCKS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), other = make('webgl2'), P = blocks(gl), raw = gl.createProgram(), dead = gl.createProgram(), r = [];
           gl.deleteProgram(dead); const go = f => { const v = f(); r.push(v + ' ' + errs(gl)); };
           go(() => gl.getUniformBlockIndex(P, 'C')); go(() => gl.getUniformBlockIndex(P, 'A$')); go(() => gl.getUniformBlockIndex(dead, 'A')); go(() => gl.getUniformBlockIndex(blocks(other), 'A'));
           go(() => gl.getUniformIndices(P, []).length); go(() => gl.getUniformIndices(dead, ['x']));
           go(() => gl.getActiveUniforms(P, [99], 0x8A39)); go(() => gl.getActiveUniforms(P, [0, 99], gl.UNIFORM_TYPE)); go(() => gl.getActiveUniforms(P, [], gl.UNIFORM_TYPE).length);
           go(() => gl.getActiveUniformBlockParameter(raw, 0, gl.UNIFORM_BLOCK_BINDING)); go(() => gl.getActiveUniformBlockParameter(P, 2, 0x1234)); go(() => gl.getActiveUniformBlockParameter(P, 0, gl.UNIFORM_TYPE));
           go(() => gl.getActiveUniformBlockName(raw, 0)); go(() => gl.getActiveUniformBlockName(P, 2));
           go(() => gl.uniformBlockBinding(raw, 0, 0)); go(() => gl.uniformBlockBinding(P, 2, 0)); go(() => gl.uniformBlockBinding(P, 0, gl.getParameter(gl.MAX_UNIFORM_BUFFER_BINDINGS)));
           return r.join(); })()",
    );
    assert_eq!(
        out,
        "4294967295 0,0 1281,0 1281,0 1282,0 0,null 1281,null 1280,null 1281,0 0,null 1282,null 1281,null 1280,\
         null 1282,null 1281,undefined 1282,undefined 1281,undefined 1281"
    );
}

#[test]
fn indexed_bindings() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), U = gl.UNIFORM_BUFFER, T = gl.TRANSFORM_FEEDBACK_BUFFER, r = [], go = f => r.push(run(gl, f));
           const at = (n, i) => gl.getIndexedParameter(gl[n], i), name = b => b === null ? 'null' : b === a ? 'a' : b === b2 ? 'b' : b === t ? 't' : '?';
           const a = filled(gl, U, 512), b2 = gl.createBuffer(), t = filled(gl, T, 64);
           r.push(gl.isBuffer(b2)); gl.bindBufferBase(U, 1, b2); gl.bufferData(U, 1024, gl.STATIC_DRAW); r.push(gl.isBuffer(b2));
           gl.bindBufferRange(U, 2, a, 256, 128); gl.bindBufferBase(T, 1, t);
           const show = () => r.push([0, 1, 2].map(i => name(at('UNIFORM_BUFFER_BINDING', i)) + at('UNIFORM_BUFFER_START', i) + ':' + at('UNIFORM_BUFFER_SIZE', i)).join(' '),
             name(gl.getParameter(gl.UNIFORM_BUFFER_BINDING)), name(at('TRANSFORM_FEEDBACK_BUFFER_BINDING', 1)), name(gl.getParameter(gl.TRANSFORM_FEEDBACK_BUFFER_BINDING)));
           show(); gl.deleteBuffer(a); gl.deleteBuffer(t); show(); gl.bindBufferBase(U, 1, null); show();
           return r.concat(errs(gl)).join(); })()",
    );
    assert_eq!(
        out,
        "false,true,null0:0 b0:0 a256:128,a,t,t,null0:0 b0:0 null0:0,null,null,null,null0:0 null0:0 null0:0,null,null,null,0"
    );
}

#[test]
fn indexed_binding_errors() {
    let mut p = page();
    ev(&mut p, TOOLS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), other = make('webgl2'), U = gl.UNIFORM_BUFFER, r = [], go = f => r.push(run(gl, f));
           const b = filled(gl, U, 512), e = filled(gl, gl.ELEMENT_ARRAY_BUFFER, 4), dead = gl.createBuffer(), max = gl.getParameter(gl.MAX_UNIFORM_BUFFER_BINDINGS);
           gl.deleteBuffer(dead); gl.bindBuffer(U, null);
           go(() => gl.bindBufferBase(gl.ARRAY_BUFFER, 0, b)); go(() => gl.bindBufferBase(U, 0, e)); go(() => gl.bindBufferBase(U, max, b)); go(() => gl.bindBufferBase(U, 0, dead));
           go(() => gl.bindBufferBase(U, 0, other.createBuffer())); go(() => gl.bindBufferBase(gl.TRANSFORM_FEEDBACK_BUFFER, 4, b)); go(() => gl.bindBufferBase(U, max - 1, null));
           go(() => gl.bindBufferRange(0x1234, 0, b, -1, 4)); go(() => gl.bindBufferRange(0x1234, 0, b, 0, 4)); go(() => gl.bindBufferRange(U, 0, b, 0, 2 ** 31));
           r.push(gl.getParameter(gl.UNIFORM_BUFFER_BINDING));
           go(() => gl.bindBufferRange(U, 0, b, 1, 4)); go(() => gl.bindBufferRange(U, 0, b, 0, 0));
           r.push(gl.getParameter(gl.UNIFORM_BUFFER_BINDING) === b, gl.getIndexedParameter(gl.UNIFORM_BUFFER_BINDING, 0) === b);
           for (const [n, i] of [[gl.UNIFORM_BUFFER_BINDING, max], [gl.TRANSFORM_FEEDBACK_BUFFER_BINDING, 4], [gl.BLEND_SRC_RGB, 0], [gl.COLOR_WRITEMASK, 99], [gl.BLEND, 0]])
             go(() => r.push(gl.getIndexedParameter(n, i)));
           return r.join(); })()",
    );
    assert_eq!(out, "1280,1282,1281,1282,1282,1281,0,1281,1280,1282,,1281,1281,true,true,,1281,,1281,,1280,,1280,,1280");
}

#[test]
fn lost_context_is_silent() {
    let mut p = page();
    ev(&mut p, TOOLS);
    ev(&mut p, BLOCKS);
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), U = gl.UNIFORM_BUFFER, P = blocks(gl), b = filled(gl, U, 16), d = new Uint8Array([7, 7]);
           gl.getExtension('WEBGL_lose_context').loseContext(); gl.getError();
           gl.copyBufferSubData(U, U, -1, 0, 1); gl.getBufferSubData(U, -1, d); gl.bindBufferBase(0, 0, b); gl.bindBufferRange(0, 0, b, -1, 0); gl.uniformBlockBinding(P, 99, 0);
           return [d.join(' '), gl.getIndexedParameter(0, 0), gl.getUniformIndices(P, ['x']), gl.getActiveUniforms(P, [0], 0), gl.getUniformBlockIndex(P, '$'),
             gl.getActiveUniformBlockParameter(P, 0, 0), gl.getActiveUniformBlockName(P, 0), errs(gl)].map(String).join(); })()",
    );
    assert_eq!(out, "7 7,null,null,null,0,null,null,0");
}
