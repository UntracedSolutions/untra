//! Объекты WebGL: удаление, привязки и `is*`. Ожидаемое — из правил Blink 157
//! (`modules/webgl/webgl_object.cc`, `webgl_program.cc`, `webgl_rendering_context_base.cc`,
//! `webgl2_rendering_context_base.cc`), не из прогона.
#![forbid(unsafe_code)]

use super::webgl_api::{ev, page};

/// `WebGLObject::DeleteObject`/`OnDetached`: прикреплённый шейдер и текущая программа после
/// `delete*` живут и годны (`DELETE_STATUS` — `true`), пока их держат; потом — `INVALID_VALUE`.
/// `AttachShader`/`DetachShader`: занятое и чужое место — `INVALID_OPERATION`. `useProgram`
/// отмеченной и не скомпонованной — `INVALID_OPERATION`, текущая не меняется.
#[test]
fn shader_and_program_deletion_is_deferred() {
    let mut p = page();
    for api in ["webgl", "webgl2"] {
        let out = ev(
            &mut p,
            &format!(
                "(() => {{ const gl = make('{api}'); const r = [];
                   const sh = (t, src) => {{ const s = gl.createShader(t); gl.shaderSource(s, src); gl.compileShader(s); return s; }};
                   const vs = sh(gl.VERTEX_SHADER, VS), fs = sh(gl.FRAGMENT_SHADER, FS), fs2 = sh(gl.FRAGMENT_SHADER, FS);
                   const p = gl.createProgram(); gl.attachShader(p, vs); gl.attachShader(p, fs); gl.bindAttribLocation(p, 0, 'p');
                   gl.attachShader(p, fs); r.push(errs(gl)); gl.attachShader(p, fs2); r.push(errs(gl));
                   gl.detachShader(p, fs2); r.push(errs(gl), gl.getProgramParameter(p, gl.ATTACHED_SHADERS));
                   gl.deleteShader(vs); r.push(gl.isShader(vs), gl.getShaderParameter(vs, gl.DELETE_STATUS));
                   gl.linkProgram(p); r.push(gl.getProgramParameter(p, gl.LINK_STATUS), gl.getShaderParameter(vs, gl.COMPILE_STATUS), errs(gl));
                   gl.detachShader(p, vs); r.push(errs(gl), gl.isShader(vs), gl.getShaderParameter(vs, gl.DELETE_STATUS), errs(gl));
                   gl.attachShader(p, vs); r.push(errs(gl));
                   gl.useProgram(p); gl.deleteProgram(p);
                   r.push(gl.isProgram(p), gl.getProgramParameter(p, gl.DELETE_STATUS), gl.getParameter(gl.CURRENT_PROGRAM) === p);
                   fullscreen(gl); gl.uniform4f(gl.getUniformLocation(p, 'u'), 0, 1, 0, 1); gl.drawArrays(gl.TRIANGLES, 0, 3); r.push(pixel(gl), errs(gl));
                   gl.useProgram(p); r.push(errs(gl));
                   gl.useProgram(gl.createProgram()); r.push(errs(gl), gl.getParameter(gl.CURRENT_PROGRAM) === p);
                   gl.deleteShader(fs); r.push(gl.isShader(fs)); gl.deleteProgram(p); gl.deleteShader(fs); r.push(errs(gl));
                   gl.useProgram(null); r.push(errs(gl), gl.isProgram(p), gl.isShader(fs), gl.getParameter(gl.CURRENT_PROGRAM));
                   r.push(gl.getProgramParameter(p, gl.DELETE_STATUS), errs(gl));
                   r.push(gl.isShader(fs2), gl.isShader(null), make('{api}').isShader(fs2));
                   return r.map(String).join(); }})()"
            ),
        );
        assert_eq!(
            out,
            "1282,1282,1282,2,true,true,true,true,0,0,false,null,1281,1281,true,true,true,0 255 0 255,0,1282,1282,true,\
             true,0,0,false,false,null,null,1281,true,false,false",
            "{api}"
        );
    }
}

/// `is*`: `HasEverBeenBound` и не `MarkedForDeletion`; удаление снимает привязки контекста, повторное —
/// без действия; привязка и вложение удалённого — `INVALID_OPERATION` (`ValidateWebGLObject`), чужое
/// удаление — тоже; у потерянного контекста — `false`.
#[test]
fn other_objects_after_delete() {
    let mut p = page();
    for api in ["webgl", "webgl2"] {
        let out = ev(
            &mut p,
            &format!(
                "(() => {{ const gl = make('{api}'), other = make('{api}'); const r = [];
                   const ext = '{api}' === 'webgl' ? gl.getExtension('OES_vertex_array_object') : null;
                   const kinds = [
                     ['Buffer', o => gl.bindBuffer(gl.ARRAY_BUFFER, o), gl.ARRAY_BUFFER_BINDING],
                     ['Texture', o => gl.bindTexture(gl.TEXTURE_2D, o), gl.TEXTURE_BINDING_2D],
                     ['Framebuffer', o => gl.bindFramebuffer(gl.FRAMEBUFFER, o), gl.FRAMEBUFFER_BINDING],
                     ['Renderbuffer', o => gl.bindRenderbuffer(gl.RENDERBUFFER, o), gl.RENDERBUFFER_BINDING],
                     ['VertexArray', o => ext ? ext.bindVertexArrayOES(o) : gl.bindVertexArray(o), 0x85B5]];
                   const call = (verb, name, ...a) => name === 'VertexArray' && ext ? ext[verb + 'VertexArrayOES'](...a) : gl[verb + name](...a);
                   for (const [name, bind, binding] of kinds) {{
                     const o = call('create', name); const s = [call('is', name, o)];
                     bind(o); s.push(call('is', name, o), gl.getParameter(binding) === o);
                     call('delete', name, o); s.push(call('is', name, o), gl.getParameter(binding), errs(gl));
                     bind(o); s.push(errs(gl), gl.getParameter(binding)); call('delete', name, o); s.push(errs(gl), call('is', name, null));
                     r.push(s.map(String).join());
                   }}
                   const alien = other.createTexture(); gl.deleteTexture(alien); r.push(errs(gl), gl.isTexture(alien));
                   const fb = gl.createFramebuffer(), t = gl.createTexture(), rb = gl.createRenderbuffer();
                   gl.bindFramebuffer(gl.FRAMEBUFFER, fb); gl.deleteTexture(t); gl.deleteRenderbuffer(rb);
                   gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, t, 0); r.push(errs(gl));
                   gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.DEPTH_ATTACHMENT, gl.RENDERBUFFER, rb); r.push(errs(gl));
                   // Буфер индексов непривязанного массива вершин остаётся его привязкой.
                   const vao = call('create', 'VertexArray'), ib = gl.createBuffer(); kinds[4][1](vao); gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, ib);
                   kinds[4][1](null); gl.deleteBuffer(ib); r.push(gl.isBuffer(ib)); kinds[4][1](vao);
                   r.push(gl.getParameter(gl.ELEMENT_ARRAY_BUFFER_BINDING) === ib, errs(gl));
                   gl.getExtension('WEBGL_lose_context').loseContext(); r.push(gl.isFramebuffer(fb), gl.isProgram(null));
                   return r.map(String).join(';'); }})()"
            ),
        );
        let one = "false,true,true,false,null,0,1282,null,0,false";
        assert_eq!(out, format!("{one};{one};{one};{one};{one};1282;false;1282;1282;false;true;0;false;false"), "{api}");
    }
}

/// Буфер — одна цель в WebGL1 (`ValidateAndUpdateBufferBindTarget`), индексы отдельно от прочих целей в
/// WebGL2 (`ValidateBufferTargetCompatibility`): отказ — `INVALID_OPERATION`, привязка прежняя.
/// `bindTexture`: чужая цель текстуры (`INVALID_OPERATION`) раньше неверной (`INVALID_ENUM`).
#[test]
fn refused_binding_is_not_recorded() {
    let mut p = page();
    let gl1 = ev(
        &mut p,
        "(() => { const gl = make('webgl'); const r = []; const b = gl.createBuffer(), i = gl.createBuffer();
           gl.bindBuffer(gl.ARRAY_BUFFER, b); gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, b); r.push(errs(gl), gl.getParameter(gl.ELEMENT_ARRAY_BUFFER_BINDING));
           gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, i); gl.bindBuffer(gl.ARRAY_BUFFER, i); r.push(errs(gl), gl.getParameter(gl.ARRAY_BUFFER_BINDING) === b);
           const t = gl.createTexture(); gl.bindTexture(0x1234, t); r.push(errs(gl), gl.isTexture(t));
           gl.bindTexture(gl.TEXTURE_2D, t); gl.bindTexture(0x1234, t); r.push(errs(gl));
           gl.bindTexture(gl.TEXTURE_CUBE_MAP, t); r.push(errs(gl), gl.getParameter(gl.TEXTURE_BINDING_CUBE_MAP), gl.getParameter(gl.TEXTURE_BINDING_2D) === t);
           return r.map(String).join(); })()",
    );
    assert_eq!(gl1, "1282,null,1282,true,1280,false,1282,1282,null,true");
    let gl2 = ev(
        &mut p,
        "(() => { const gl = make('webgl2'); const r = []; const b = gl.createBuffer(), i = gl.createBuffer(), c = gl.createBuffer();
           gl.bindBuffer(gl.ARRAY_BUFFER, b); gl.bindBuffer(gl.UNIFORM_BUFFER, b); r.push(errs(gl), gl.getParameter(gl.UNIFORM_BUFFER_BINDING) === b);
           gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, b); r.push(errs(gl), gl.getParameter(gl.ELEMENT_ARRAY_BUFFER_BINDING));
           gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, i); gl.bindBuffer(gl.COPY_READ_BUFFER, i); r.push(errs(gl), gl.getParameter(gl.COPY_READ_BUFFER_BINDING) === i);
           gl.bindBuffer(gl.PIXEL_PACK_BUFFER, i); r.push(errs(gl), gl.getParameter(gl.PIXEL_PACK_BUFFER_BINDING));
           gl.bindBuffer(gl.COPY_WRITE_BUFFER, c); gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, c); r.push(errs(gl), gl.getParameter(gl.ELEMENT_ARRAY_BUFFER_BINDING) === i);
           return r.map(String).join(); })()",
    );
    assert_eq!(gl2, "0,true,1282,null,0,true,1282,null,1282,true");
}
