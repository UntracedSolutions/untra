//! Методы объектов расширений WebGL. Ожидаемое — из правил Blink 157 (`modules/webgl/webgl_draw_buffers.cc`,
//! `webgl_multi_draw.cc`, `webgl_multi_draw_common.cc`, `angle_instanced_arrays.cc`) и спецификаций расширений Khronos,
//! не из прогона.
#![forbid(unsafe_code)]

use super::webgl_api::{ev, page};

/// Две точки 4×4 на холсте 8×8: `p` — общая вершина, `o` — смещение (слева внизу, справа вверху). `seen()` — какие из
/// них нарисованы, затем очистка.
const POINTS: &str = "const gl = make('webgl', { antialias: false }), A = gl.ARRAY_BUFFER, r = [];
    const pr = prog(gl, 'attribute vec2 p; attribute vec2 o; void main(){ gl_PointSize = 4.0; gl_Position = vec4(p + o, 0.0, 1.0); }', FS);
    gl.useProgram(pr); gl.uniform4f(gl.getUniformLocation(pr, 'u'), 0, 1, 0, 1); const o = gl.getAttribLocation(pr, 'o');
    const attr = (i, v) => { gl.bindBuffer(A, gl.createBuffer()); gl.bufferData(A, new Float32Array(v), gl.STATIC_DRAW);
      gl.enableVertexAttribArray(i); gl.vertexAttribPointer(i, 2, gl.FLOAT, false, 0, 0); };
    const at = (x, y) => pixel(gl, x, y) === '0 255 0 255' ? 1 : 0;
    const seen = () => { r.push(at(1, 1) + '' + at(6, 6) + ':' + errs(gl)); gl.clear(gl.COLOR_BUFFER_BIT); };
    const index = v => { gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, gl.createBuffer()); gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, new Uint8Array(v), gl.STATIC_DRAW); };";

/// `ANGLE_instanced_arrays`: экземпляры, делитель атрибута, отрицательное смещение индексов; без атрибута с делителем
/// 0 рисовать нельзя.
#[test]
fn instanced_arrays() {
    let mut p = page();
    let out = ev(
        &mut p,
        &format!(
            "(() => {{ {POINTS} const e = gl.getExtension('ANGLE_instanced_arrays');
               attr(0, [0, 0]); attr(o, [-0.5, -0.5, 0.5, 0.5]); e.vertexAttribDivisorANGLE(o, 1); r.push(gl.getVertexAttrib(o, 0x88FE));
               e.drawArraysInstancedANGLE(gl.POINTS, 0, 1, 1); seen(); e.drawArraysInstancedANGLE(gl.POINTS, 0, 1, 2); seen();
               index([0]); e.drawElementsInstancedANGLE(gl.POINTS, 1, gl.UNSIGNED_BYTE, 0, 2); seen();
               e.drawElementsInstancedANGLE(gl.POINTS, 1, gl.UNSIGNED_BYTE, -1, 2); seen();
               e.drawArraysInstancedANGLE(gl.POINTS, 0, 1, -1); seen();
               e.vertexAttribDivisorANGLE(gl.getParameter(gl.MAX_VERTEX_ATTRIBS), 1); seen();
               e.vertexAttribDivisorANGLE(0, 1); e.drawArraysInstancedANGLE(gl.POINTS, 0, 1, 2); seen();
               return r.join(); }})()"
        ),
    );
    assert_eq!(out, "1,10:0,11:0,11:0,00:1281,00:1281,00:1281,00:1282");
}

/// `WEBGL_multi_draw`: списки массивами и последовательностями, смещения в них, число рисований.
#[test]
fn multi_draw() {
    let mut p = page();
    let out = ev(
        &mut p,
        &format!(
            "(() => {{ {POINTS} const e = gl.getExtension('WEBGL_multi_draw'), P = gl.POINTS, B = gl.UNSIGNED_BYTE;
               attr(0, [0, 0, 0, 0]); attr(o, [-0.5, -0.5, 0.5, 0.5]); index([0, 1]);
               e.multiDrawArraysWEBGL(P, [0, 1], 0, [1, 1], 0, 2); seen(); e.multiDrawArraysWEBGL(P, new Int32Array([9, 1]), 1, [1], 0, 1); seen();
               e.multiDrawElementsWEBGL(P, [1, 1], 0, B, [0, 1], 0, 2); seen(); e.multiDrawElementsWEBGL(P, [1], 0, B, [7, 1], 1, 1); seen();
               e.multiDrawArraysInstancedWEBGL(P, [0, 1], 0, [1, 1], 0, [1, 0], 0, 2); seen();
               e.multiDrawElementsInstancedWEBGL(P, [1, 1], 0, B, [0, 1], 0, [0, 1], 0, 2); seen();
               e.multiDrawArraysWEBGL(P, [0], 0, [1], 0, 0); seen(); e.multiDrawArraysWEBGL(P, [0], 0, [1], 0, -1); seen();
               e.multiDrawArraysWEBGL(P, [0], 1, [1], 0, 1); seen(); e.multiDrawArraysWEBGL(P, [0, 1], 0, [1], 0, 2); seen();
               e.multiDrawElementsInstancedWEBGL(P, [1], 0, B, [0], 0, [], 0, 1); seen();
               return r.join(); }})()"
        ),
    );
    assert_eq!(out, "11:0,01:0,11:0,01:0,10:0,01:0,00:0,00:1281,00:1282,00:1282,00:1282");
}

/// `WEBGL_draw_buffers`: у буфера рисования — одно `BACK` или `NONE`, у буфера кадра — `COLOR_ATTACHMENTi` на своём месте.
#[test]
fn draw_buffers() {
    let mut p = page();
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl'), e = gl.getExtension('WEBGL_draw_buffers'), C = gl.COLOR_ATTACHMENT0, r = [];
           const set = (...b) => { e.drawBuffersWEBGL(b); r.push(errs(gl)); };
           gl.clearColor(0, 1, 0, 1); set(gl.NONE); gl.clear(gl.COLOR_BUFFER_BIT); r.push(pixel(gl), gl.getParameter(e.DRAW_BUFFER0_WEBGL));
           set(gl.BACK); gl.clear(gl.COLOR_BUFFER_BIT); r.push(pixel(gl), gl.getParameter(e.DRAW_BUFFER0_WEBGL));
           set(); set(C); set(gl.BACK, gl.NONE);
           const pr = prog(gl, VS, '#extension GL_EXT_draw_buffers : require\\nprecision mediump float; void main(){ gl_FragData[0] = vec4(1.0, 0.0, 0.0, 1.0); gl_FragData[1] = vec4(0.0, 0.0, 1.0, 1.0); }');
           gl.useProgram(pr); fullscreen(gl); gl.bindFramebuffer(gl.FRAMEBUFFER, gl.createFramebuffer());
           const t = [0, 1].map(i => { const t = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, t); gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 8, 8, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
             gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST); gl.framebufferTexture2D(gl.FRAMEBUFFER, C + i, gl.TEXTURE_2D, t, 0); return t; });
           set(C + 1, C); set(...Array(gl.getParameter(e.MAX_DRAW_BUFFERS_WEBGL) + 1).fill(gl.NONE)); set(C, C + 1); gl.drawArrays(gl.TRIANGLES, 0, 3); r.push(pixel(gl));
           gl.framebufferTexture2D(gl.FRAMEBUFFER, C + 1, gl.TEXTURE_2D, null, 0); gl.framebufferTexture2D(gl.FRAMEBUFFER, C, gl.TEXTURE_2D, t[1], 0); r.push(pixel(gl), errs(gl));
           return r.join(); })()",
    );
    assert_eq!(out, "0,0 0 0 0,0,0,0 255 0 255,1029,1282,1282,1282,1282,1281,0,255 0 0 255,0 0 255 255,0");
}

/// `WEBGL_debug_shaders`: до компиляции — пустая строка, чужой шейдер — ошибка и пустая строка, потерянный контекст — `null`.
#[test]
fn translated_shader_source() {
    let mut p = page();
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl'), e = gl.getExtension('WEBGL_debug_shaders'), r = [], s = gl.createShader(gl.FRAGMENT_SHADER);
           const q = s => { const t = e.getTranslatedShaderSource(s); r.push((t === null ? 'null' : t === '' ? 'пусто' : typeof t) + ':' + errs(gl)); };
           gl.shaderSource(s, FS); q(s); gl.compileShader(s); q(s); q(make('webgl').createShader(gl.VERTEX_SHADER));
           gl.deleteShader(s); q(s); gl.getExtension('WEBGL_lose_context').loseContext(); errs(gl); q(s);
           return r.join(); })()",
    );
    assert_eq!(out, "пусто:0,string:0,пусто:1282,пусто:1281,null:0");
}

/// Состояние, которое задают `EXT_clip_control`, `EXT_polygon_offset_clamp` и `WEBGL_polygon_mode`, и профили ASTC.
#[test]
fn state_extensions() {
    let mut p = page();
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl'), r = [], x = n => gl.getExtension(n), get = v => r.push(gl.getParameter(v) + ':' + errs(gl));
           const c = x('EXT_clip_control'); get(0x935C); get(0x935D); c.clipControlEXT(0x8CA2, 0x935F); get(0x935C); get(0x935D); c.clipControlEXT(1, 0x935F); get(0x935C);
           const o = x('EXT_polygon_offset_clamp'); o.polygonOffsetClampEXT(1, 2, 0.5); get(gl.POLYGON_OFFSET_FACTOR); get(gl.POLYGON_OFFSET_UNITS); get(0x8E1B);
           gl.polygonOffset(3, 4); get(0x8E1B);
           const m = x('WEBGL_polygon_mode'); get(0x0B40); m.polygonModeWEBGL(0x0408, 0x1B01); get(0x0B40); m.polygonModeWEBGL(0x0404, 0x1B01); get(0x0B40);
           r.push(x('WEBGL_compressed_texture_astc').getSupportedProfiles().join('+'));
           return r.join(); })()",
    );
    assert_eq!(out, "36001:0,37726:0,36002:0,37727:0,36002:1280,1:0,2:0,0.5:0,0:0,6914:0,6913:0,6913:1280,ldr");
}

/// Включённый атрибут без буфера: `DrawWrapper` проверяет его у каждого рисования, и у методов расширений тоже. В самом
/// GL у атрибута остался бы прежний буфер — точка бы нарисовалась.
#[test]
fn attribute_without_a_buffer_refuses_every_draw() {
    let mut p = page();
    let out = ev(
        &mut p,
        &format!(
            "(() => {{ {POINTS} const i = gl.getExtension('ANGLE_instanced_arrays'), m = gl.getExtension('WEBGL_multi_draw'), P = gl.POINTS, B = gl.UNSIGNED_BYTE;
               attr(0, [0, 0]); attr(o, [-0.5, -0.5]); index([0]);
               const all = () => [() => gl.drawArrays(P, 0, 1), () => gl.drawElements(P, 1, B, 0),
                 () => i.drawArraysInstancedANGLE(P, 0, 1, 1), () => i.drawElementsInstancedANGLE(P, 1, B, 0, 1),
                 () => m.multiDrawArraysWEBGL(P, [0], 0, [1], 0, 1), () => m.multiDrawElementsWEBGL(P, [1], 0, B, [0], 0, 1),
                 () => m.multiDrawArraysInstancedWEBGL(P, [0], 0, [1], 0, [1], 0, 1),
                 () => m.multiDrawElementsInstancedWEBGL(P, [1], 0, B, [0], 0, [1], 0, 1)].forEach(f => {{ f(); seen(); }});
               all(); gl.bindBuffer(A, null); gl.vertexAttribPointer(o, 2, gl.FLOAT, false, 0, 0); r.push('|'); all();
               return r.join(' '); }})()"
        ),
    );
    assert_eq!(out, format!("{}| {}", "10:0 ".repeat(8), ["00:1282"; 8].join(" ")));
}

/// Спор вложений глубины и трафарета WebGL1 у рисования экземпляров: судит текущий буфер кадра, а не тот, что был при
/// последнем `drawArrays`. Спор — раньше отрицательного `count` (`ValidateDrawArrays`, `ValidateDrawElements`).
#[test]
fn instanced_draws_see_the_current_attachments() {
    let mut p = page();
    let out = ev(
        &mut p,
        &format!(
            "(() => {{ {POINTS} const e = gl.getExtension('ANGLE_instanced_arrays'), P = gl.POINTS, F = gl.FRAMEBUFFER, R = gl.RENDERBUFFER, S = gl.STENCIL_ATTACHMENT;
               attr(0, [0, 0]); attr(o, [-0.5, -0.5]); index([0]);
               const rb = (at, f) => {{ const b = gl.createRenderbuffer(); gl.bindRenderbuffer(R, b); gl.renderbufferStorage(R, f, 8, 8); gl.framebufferRenderbuffer(F, at, R, b); }};
               const fbo = () => {{ gl.bindFramebuffer(F, gl.createFramebuffer()); rb(gl.COLOR_ATTACHMENT0, gl.RGBA4); rb(gl.DEPTH_ATTACHMENT, gl.DEPTH_COMPONENT16); }};
               const clash = () => rb(S, gl.STENCIL_INDEX8), err = () => r.push(errs(gl)), draw = () => gl.drawArrays(P, 0, 1);
               for (const f of [n => e.drawArraysInstancedANGLE(P, 0, n, 1), n => e.drawElementsInstancedANGLE(P, n, gl.UNSIGNED_BYTE, 0, 1)]) {{
                 fbo(); clash(); draw(); err(); gl.framebufferRenderbuffer(F, S, R, null); f(1); seen();
                 clash(); draw(); err(); gl.bindFramebuffer(F, null); f(1); seen();
                 fbo(); draw(); seen(); clash(); f(1); err(); f(-1); err(); gl.bindFramebuffer(F, null); r.push('/');
               }}
               return r.join(); }})()"
        ),
    );
    assert_eq!(out, "1286,10:0,1286,10:0,10:0,1286,1286,/,".repeat(2).trim_end_matches(','));
}
