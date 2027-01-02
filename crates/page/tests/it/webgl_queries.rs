//! Запросы объектов WebGL: параметры буферов, рендербуферов, вложений, текстур, uniform и атрибутов.
//! Ожидаемое — из правил Blink 157 (`modules/webgl/webgl_rendering_context_base.cc`,
//! `webgl2_rendering_context_base.cc`, `webgl_framebuffer.cc`) и начальных значений ES 2.0 и 3.0 (табл. 6.x),
//! не из прогона.
#![forbid(unsafe_code)]

use super::webgl_api::{ev, page};

/// `q(gl, f)` — значение `f()` с типом и ошибки после него.
const Q: &str = "const show = v => v === null ? 'null' : ArrayBuffer.isView(v) || Array.isArray(v) ? v.constructor.name + '[' + Array.from(v).join(' ') + ']' : String(v);
                 const r = [], q = f => r.push(show(f()) + ':' + errs(gl));";

/// `BufferDataImpl`/`BufferSubDataImpl`: цель и привязка, смещение (больше `i32::MAX` — `INVALID_OPERATION`,
/// `ValidateValueFitNonNegInt32`), выход за буфер; WebGL2 — вырезка
/// источника. Записанное рисуется.
#[test]
fn buffer_sub_data_and_parameters() {
    let mut p = page();
    for api in ["webgl", "webgl2"] {
        let out = ev(
            &mut p,
            &format!(
                "(() => {{ const gl = make('{api}'); {Q}
                   const A = gl.ARRAY_BUFFER, sub = (...a) => q(() => (gl.bufferSubData(...a), null));
                   sub(A, 0, new Uint8Array(1)); sub(0x1234, 0, new Uint8Array(1)); q(() => gl.getBufferParameter(0x1234, gl.BUFFER_SIZE));
                   const pr = prog(gl, VS, FS); gl.useProgram(pr); gl.uniform4f(gl.getUniformLocation(pr, 'u'), 0, 1, 0, 1);
                   fullscreen(gl); gl.bufferData(A, 24, gl.DYNAMIC_DRAW);
                   q(() => gl.getBufferParameter(A, gl.BUFFER_SIZE)); q(() => gl.getBufferParameter(A, gl.BUFFER_USAGE)); q(() => gl.getBufferParameter(A, 0x1234));
                   sub(A, -1, new Uint8Array(1)); sub(A, 21, new Uint8Array(4)); sub(A, 2 ** 31, new Uint8Array(1));
                   gl.drawArrays(gl.TRIANGLES, 0, 3); r.push(pixel(gl));
                   sub(A, 0, new Float32Array([-1, -1, 3])); sub(A, 12, new Float32Array([-1, -1, 3]).buffer);
                   gl.drawArrays(gl.TRIANGLES, 0, 3); r.push(pixel(gl), errs(gl));
                   return r.join(); }})()"
            ),
        );
        assert_eq!(
            out,
            "null:1282,null:1280,null:1280,24:0,35048:0,null:1280,null:1281,null:1281,null:1282,0 0 0 0,null:0,null:0,0 255 0 255,0",
            "{api}"
        );
    }
    let out = ev(
        &mut p,
        &format!(
            "(() => {{ const gl = make('webgl2'); {Q}
               const C = gl.COPY_READ_BUFFER, sub = (...a) => q(() => (gl.bufferSubData(...a), null)), v = new Uint16Array(4);
               q(() => gl.getBufferParameter(C, gl.BUFFER_SIZE).constructor.name);
               gl.bindBuffer(C, gl.createBuffer()); gl.bufferData(C, 4, gl.STREAM_READ); q(() => gl.getBufferParameter(C, gl.BUFFER_USAGE));
               sub(C, 0, v, 2); sub(C, 0, v, 0, 2); sub(C, 0, v, 1); sub(C, 0, v, 5); sub(C, 0, v, 3, 2); sub(0x1234, 0, v, 5); sub(C, 4, v, 4);
               return r.join(); }})()"
        ),
    );
    assert_eq!(out, "Number:1282,35041:0,null:0,null:0,null:1281,null:1281,null:1281,null:1281,null:0");
}

/// Порядок ошибок: выход за буфер — своя проверка Blink, она раньше ошибок декодера; формат
/// рендербуфера меняется и при отказе GL (`SetInternalFormat` ошибки не ждёт), размер — нет.
#[test]
fn own_checks_come_before_driver_errors() {
    let mut p = page();
    for api in ["webgl", "webgl2"] {
        let out = ev(
            &mut p,
            &format!(
                "(() => {{ const gl = make('{api}'); {Q}
                   const A = gl.ARRAY_BUFFER, R = gl.RENDERBUFFER, get = n => q(() => gl.getRenderbufferParameter(R, gl['RENDERBUFFER_' + n]));
                   gl.bindBuffer(A, gl.createBuffer()); gl.bufferData(A, 4, gl.STATIC_DRAW);
                   gl.cullFace(0x1234); gl.bufferSubData(A, 1, new Uint8Array(4)); r.push(errs(gl));
                   gl.bindRenderbuffer(R, gl.createRenderbuffer()); gl.renderbufferStorage(R, gl.RGB565, 5, 3);
                   gl.renderbufferStorage(R, gl.RGB5_A1, gl.getParameter(gl.MAX_RENDERBUFFER_SIZE) + 1, 1); r.push(errs(gl));
                   get('INTERNAL_FORMAT'); get('WIDTH'); get('HEIGHT');
                   gl.renderbufferStorage(R, gl.RGBA4, -1, 1); r.push(errs(gl)); get('INTERNAL_FORMAT');
                   return r.join(); }})()"
            ),
        );
        assert_eq!(out, "1281|1280,1281,32855:0,5:0,3:0,1281,32855:0", "{api}");
    }
}

/// Параметры вложения за расширениями WebGL1 (`EXT_sRGB`, `EXT_color_buffer_half_float`): без расширения —
/// `INVALID_ENUM`; тип компонент у `DEPTH_STENCIL_ATTACHMENT` — `INVALID_OPERATION`. В WebGL2 привязки
/// чтения и рисования отвечают каждая за себя.
#[test]
fn attachment_parameters_of_extensions_and_targets() {
    let mut p = page();
    let head = "const R = gl.RENDERBUFFER, C0 = gl.COLOR_ATTACHMENT0, DS = gl.DEPTH_STENCIL_ATTACHMENT, ENC = 0x8210, COMP = 0x8211;
                const get = (t, a, n) => q(() => gl.getFramebufferAttachmentParameter(t, a, n));
                const rb = f => { const o = gl.createRenderbuffer(); gl.bindRenderbuffer(R, o); gl.renderbufferStorage(R, f, 4, 4); return o; };";
    let out = ev(
        &mut p,
        &format!(
            "(() => {{ const gl = make('webgl'); {Q} {head}
               const F = gl.FRAMEBUFFER; gl.bindFramebuffer(F, gl.createFramebuffer());
               gl.framebufferRenderbuffer(F, C0, R, rb(gl.RGBA4)); gl.framebufferRenderbuffer(F, DS, R, rb(gl.DEPTH_STENCIL));
               get(F, C0, ENC); get(F, C0, COMP); get(F, DS, COMP);
               r.push(!!gl.getExtension('EXT_sRGB'), !!gl.getExtension('EXT_color_buffer_half_float'));
               get(F, C0, ENC); get(F, C0, COMP); get(F, DS, COMP); get(F, C0 + 1, 0x8CD0); get(0x8CA8, C0, 0x8CD0);
               return r.join(); }})()"
        ),
    );
    assert_eq!(out, "null:1280,null:1280,null:1280,true,true,9729:0,35863:0,null:1282,null:1280,null:1280");
    let out = ev(
        &mut p,
        &format!(
            "(() => {{ const gl = make('webgl2'); {Q} {head}
               const D = gl.DRAW_FRAMEBUFFER, E = gl.READ_FRAMEBUFFER, F = gl.FRAMEBUFFER;
               gl.bindFramebuffer(D, gl.createFramebuffer()); gl.framebufferRenderbuffer(D, C0, R, rb(gl.RGBA8UI));
               get(D, C0, COMP); get(F, C0, 0x8CD0); get(E, C0, 0x8CD0); get(E, gl.BACK, 0x8CD0);
               gl.bindFramebuffer(E, gl.createFramebuffer()); get(E, C0, 0x8CD0);
               const t = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, t);
               gl.texImage2D(gl.TEXTURE_2D, 0, gl.SRGB8_ALPHA8, 4, 4, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
               gl.framebufferTexture2D(E, gl.COLOR_ATTACHMENT1, gl.TEXTURE_2D, t, 0);
               get(E, gl.COLOR_ATTACHMENT1, ENC); get(E, gl.COLOR_ATTACHMENT1, 0x8CD4); get(D, gl.COLOR_ATTACHMENT1, 0x8CD0);
               gl.deleteTexture(t); get(E, gl.COLOR_ATTACHMENT1, 0x8CD0);
               get(D, C0, 0x8CD2); get(D, C0, 0x9630); get(D, C0 + gl.getParameter(gl.MAX_COLOR_ATTACHMENTS), 0x8CD0);
               return r.join(); }})()"
        ),
    );
    assert_eq!(out, "5125:0,36161:0,null:1280,33304:0,0:0,35904:0,0:0,0:0,0:0,null:1280,null:1280,null:1280");
}

/// `getRenderbufferParameter`: формат — запрошенный страницей, до хранения `RGBA4`; неверный формат
/// ничего не меняет; `SAMPLES` — только WebGL2.
#[test]
fn renderbuffer_parameters() {
    let mut p = page();
    for (api, samples) in [("webgl", "null:1280"), ("webgl2", "0:0")] {
        let out = ev(
            &mut p,
            &format!(
                "(() => {{ const gl = make('{api}'); {Q}
                   const R = gl.RENDERBUFFER, get = n => q(() => gl.getRenderbufferParameter(R, gl['RENDERBUFFER_' + n]));
                   get('WIDTH'); gl.bindRenderbuffer(R, gl.createRenderbuffer()); get('INTERNAL_FORMAT'); get('WIDTH');
                   gl.renderbufferStorage(R, gl.RGB565, 5, 3);
                   for (const n of ['WIDTH', 'HEIGHT', 'INTERNAL_FORMAT', 'RED_SIZE', 'GREEN_SIZE', 'BLUE_SIZE', 'ALPHA_SIZE', 'DEPTH_SIZE', 'STENCIL_SIZE']) get(n);
                   gl.renderbufferStorage(R, gl.DEPTH_STENCIL, 4, 4); get('INTERNAL_FORMAT'); get('DEPTH_SIZE'); get('STENCIL_SIZE');
                   gl.renderbufferStorage(R, gl.RGBA, 2, 2); r.push(errs(gl)); gl.renderbufferStorage(R, 0x881A, 2, 2); r.push(errs(gl));
                   get('INTERNAL_FORMAT'); get('WIDTH');
                   q(() => gl.getRenderbufferParameter(R, 0x8CAB)); q(() => gl.getRenderbufferParameter(R, 0x1234)); q(() => gl.getRenderbufferParameter(0x1234, gl.RENDERBUFFER_WIDTH));
                   return r.join(); }})()"
            ),
        );
        assert_eq!(
            out,
            format!("null:1282,32854:0,0:0,5:0,3:0,36194:0,5:0,6:0,5:0,0:0,0:0,0:0,34041:0,24:0,8:0,1280,1280,34041:0,4:0,{samples},null:1280,null:1280"),
            "{api}"
        );
    }
}

/// `getFramebufferAttachmentParameter`: `DEPTH_STENCIL` WebGL1 держит отдельным вложением, WebGL2
/// раскладывает; буфер рисования описан только в WebGL2; удаление снимает вложение лишь с привязанных
/// буферов кадра.
#[test]
fn framebuffer_attachment_parameters() {
    let mut p = page();
    let src = |api: &str, body: &str| {
        format!(
            "(() => {{ const gl = make('{api}'); {Q}
               const F = gl.FRAMEBUFFER, R = gl.RENDERBUFFER, C0 = gl.COLOR_ATTACHMENT0, D = gl.DEPTH_ATTACHMENT, S = gl.STENCIL_ATTACHMENT, DS = gl.DEPTH_STENCIL_ATTACHMENT;
               const TYPE = 0x8CD0, NAME = 0x8CD1, LEVEL = 0x8CD2, FACE = 0x8CD3, ENC = 0x8210;
               const get = (a, n) => q(() => gl.getFramebufferAttachmentParameter(F, a, n));
               const tex = () => {{ const t = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, t); gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 4, 4, 0, gl.RGBA, gl.UNSIGNED_BYTE, null); return t; }};
               {body} return r.join(); }})()"
        )
    };
    let common = "get(C0, TYPE); const fb = gl.createFramebuffer(), t = tex(); gl.bindFramebuffer(F, fb); get(C0, TYPE); get(C0, NAME);
               gl.framebufferTexture2D(F, C0, gl.TEXTURE_2D, t, 0); get(C0, TYPE); r.push(gl.getFramebufferAttachmentParameter(F, C0, NAME) === t); get(C0, LEVEL); get(C0, FACE); get(C0, ENC); get(0x1234, TYPE);
               const rb = gl.createRenderbuffer(); gl.framebufferRenderbuffer(F, DS, R, rb); r.push(errs(gl)); gl.bindRenderbuffer(R, rb); gl.renderbufferStorage(R, gl.DEPTH_STENCIL, 4, 4);
               gl.framebufferRenderbuffer(F, DS, 0x1234, rb); r.push(errs(gl)); gl.framebufferRenderbuffer(F, DS, R, rb); r.push(errs(gl));
               get(DS, TYPE); r.push(gl.getFramebufferAttachmentParameter(F, DS, NAME) === rb); get(DS, LEVEL); get(D, TYPE); r.push(gl.checkFramebufferStatus(F) === gl.FRAMEBUFFER_COMPLETE);
               gl.deleteTexture(t); get(C0, TYPE); const t2 = tex(); gl.framebufferTexture2D(F, C0, gl.TEXTURE_2D, t2, 0);
               gl.bindFramebuffer(F, null); gl.deleteTexture(t2); gl.bindFramebuffer(F, fb); r.push(gl.getFramebufferAttachmentParameter(F, C0, NAME) === t2); r.push(errs(gl));
               gl.deleteRenderbuffer(rb); get(DS, TYPE);";
    assert_eq!(
        ev(&mut p, &src("webgl", common)),
        "null:1282,0:0,null:1280,5890:0,true,0:0,0:0,null:1280,null:1280,1282,1280,0,36161:0,true,null:1280,0:0,true,0:0,true,0,0:0"
    );
    let body = format!(
        "{common} gl.bindRenderbuffer(R, gl.createRenderbuffer()); gl.renderbufferStorage(R, gl.DEPTH24_STENCIL8, 4, 4);
         gl.framebufferRenderbuffer(F, DS, R, gl.getParameter(gl.RENDERBUFFER_BINDING)); get(DS, 0x8216); get(DS, 0x8217); get(DS, 0x8211); get(S, TYPE);
         gl.framebufferRenderbuffer(F, S, R, null); get(DS, TYPE); get(S, TYPE); get(D, TYPE);
         gl.bindFramebuffer(F, null); get(gl.BACK, TYPE); get(gl.BACK, 0x8212); get(gl.BACK, 0x8215); get(gl.BACK, NAME); get(gl.DEPTH, 0x8216); get(gl.STENCIL, TYPE); get(gl.STENCIL, 0x8217);
         get(gl.BACK, 0x8211); get(gl.BACK, ENC);"
    );
    assert_eq!(
        ev(&mut p, &src("webgl2", &body)),
        "null:1280,0:0,null:0,5890:0,true,0:0,0:0,9729:0,null:1280,1282,1280,0,36161:0,true,null:1280,36161:0,true,0:0,true,0,0:0,\
         24:0,8:0,null:1282,36161:0,null:1282,0:0,36161:0,33304:0,8:0,8:0,null:1280,24:0,0:0,null:1282,35863:0,9729:0"
    );
}

/// `getTexParameter`: цель, привязка, параметры версии и расширения.
#[test]
fn texture_parameters() {
    let mut p = page();
    for (api, es3) in [
        ("webgl", "null:1280,null:1280,null:1280,null:1280,null:1280,null:1280,null:1280,null:1280,null:1280"),
        ("webgl2", "10497:0,-1000:0,1000:0,0:0,1000:0,0:0,515:0,false:0,0:0"),
    ] {
        let out = ev(
            &mut p,
            &format!(
                "(() => {{ const gl = make('{api}'); {Q}
                   const T = gl.TEXTURE_2D, get = n => q(() => gl.getTexParameter(T, n));
                   get(gl.TEXTURE_MIN_FILTER); gl.bindTexture(T, gl.createTexture());
                   get(gl.TEXTURE_MIN_FILTER); get(gl.TEXTURE_MAG_FILTER); get(gl.TEXTURE_WRAP_S); get(gl.TEXTURE_WRAP_T);
                   gl.texParameteri(T, gl.TEXTURE_MIN_FILTER, gl.NEAREST); get(gl.TEXTURE_MIN_FILTER);
                   get(0x1234); q(() => gl.getTexParameter(0x1234, gl.TEXTURE_MIN_FILTER)); q(() => gl.getTexParameter(gl.TEXTURE_CUBE_MAP, gl.TEXTURE_MIN_FILTER));
                   get(0x84FE); gl.getExtension('EXT_texture_filter_anisotropic'); get(0x84FE); gl.texParameterf(T, 0x84FE, 2); get(0x84FE);
                   for (const n of [0x8072, 0x813A, 0x813B, 0x813C, 0x813D, 0x884C, 0x884D, 0x912F, 0x82DF]) get(n);
                   return r.join(); }})()"
            ),
        );
        assert_eq!(
            out,
            format!("null:1282,9986:0,9729:0,10497:0,10497:0,9728:0,null:1280,null:1280,null:1282,null:1280,1:0,2:0,{es3}"),
            "{api}"
        );
    }
}

/// `getShaderSource` — дословно последняя строка; `getAttachedShaders` — вершинный, затем фрагментный;
/// `getUniform` — вид ответа по типу переменной, элементы массивов, чужое и устаревшее место.
#[test]
fn shader_sources_and_uniforms() {
    let mut p = page();
    for api in ["webgl", "webgl2"] {
        let out = ev(
            &mut p,
            &format!(
                "(() => {{ const gl = make('{api}'); {Q}
                   const vs = gl.createShader(gl.VERTEX_SHADER), fs = gl.createShader(gl.FRAGMENT_SHADER), p = gl.createProgram();
                   r.push(gl.getShaderSource(vs) === '');
                   const fsrc = '/* é */ precision highp float; uniform float f; uniform vec2 v2; uniform int i; uniform ivec3 i3; uniform bool b; uniform bvec2 b2; uniform mat3 m; uniform sampler2D s; uniform float a[3]; struct T {{ vec4 c; }}; uniform T t[2];'
                     + 'void main() {{ float x = f + v2.x + float(i + i3.y) + a[0] + a[1] + a[2] + m[1][2] + t[0].c.x + t[1].c.y; if (b || b2.x && b2.y) x += 1.0; gl_FragColor = texture2D(s, vec2(x)); }}';
                   gl.shaderSource(vs, VS); gl.shaderSource(fs, 'x'); gl.shaderSource(fs, fsrc); r.push(gl.getShaderSource(fs) === fsrc, gl.getShaderSource(vs) === VS);
                   gl.compileShader(vs); gl.compileShader(fs); r.push(gl.getAttachedShaders(p).length);
                   gl.attachShader(p, fs); gl.attachShader(p, vs); const at = gl.getAttachedShaders(p); r.push(at.length, at[0] === vs, at[1] === fs);
                   gl.linkProgram(p); r.push(gl.getProgramParameter(p, gl.LINK_STATUS)); gl.useProgram(p);
                   const L = n => gl.getUniformLocation(p, n), get = n => q(() => gl.getUniform(p, L(n)));
                   get('f'); gl.uniform1f(L('f'), 1.5); get('f'); gl.uniform2f(L('v2'), 1, 2); get('v2'); gl.uniform1i(L('i'), -3); get('i'); gl.uniform3i(L('i3'), 1, -2, 3); get('i3');
                   gl.uniform1i(L('b'), 7); get('b'); gl.uniform2i(L('b2'), 1, 0); get('b2'); gl.uniformMatrix3fv(L('m'), false, [1, 2, 3, 4, 5, 6, 7, 8, 9]); get('m');
                   gl.uniform1i(L('s'), 3); get('s'); gl.uniform1fv(L('a'), [4, 5, 6]); get('a'); get('a[0]'); get('a[2]'); gl.uniform4f(L('t[1].c'), 1, 2, 3, 4); get('t[1].c');
                   const other = prog(gl, VS, FS), old = L('f'); q(() => gl.getUniform(other, old)); gl.linkProgram(p); q(() => gl.getUniform(p, old));
                   try {{ gl.getUniform(p, null); }} catch (e) {{ r.push(e.name); }}
                   gl.useProgram(null); gl.deleteProgram(p); q(() => gl.getAttachedShaders(p)); gl.deleteShader(vs); q(() => gl.getShaderSource(vs));
                   return r.join(); }})()"
            ),
        );
        assert_eq!(
            out,
            "true,true,true,0,2,true,true,true,0:0,1.5:0,Float32Array[1 2]:0,-3:0,Int32Array[1 -2 3]:0,true:0,Array[true false]:0,\
             Float32Array[1 2 3 4 5 6 7 8 9]:0,3:0,4:0,4:0,6:0,Float32Array[1 2 3 4]:0,null:1282,null:1282,TypeError,null:1281,null:1281",
            "{api}"
        );
    }
    let out = ev(
        &mut p,
        &format!(
            "(() => {{ const gl = make('webgl2'); {Q}
               const p = prog(gl, '#version 300 es\\nin vec2 p; void main() {{ gl_Position = vec4(p, 0.0, 1.0); }}',
                 '#version 300 es\\nprecision highp float; precision highp sampler3D; uniform uint u; uniform uvec2 u2; uniform mat2x3 m; uniform mat4x2 n; uniform mat2x4 k; uniform mat3x2 l; uniform sampler3D s; out vec4 c;'
                 + 'void main() {{ c = vec4(float(u + u2.x + u2.y) + m[1].z + n[3].y + k[1].w + l[2].y) + texture(s, vec3(0.5)); }}');
               gl.useProgram(p); r.push(gl.getProgramParameter(p, gl.LINK_STATUS));
               for (const n of ['u', 'u2', 'm', 'n', 'k', 'l', 's']) q(() => gl.getUniform(p, gl.getUniformLocation(p, n)));
               return r.join(); }})()"
        ),
    );
    assert_eq!(out, "true,0:0,Uint32Array[0 0]:0,Float32Array[0 0 0 0 0 0]:0,Float32Array[0 0 0 0 0 0 0 0]:0,\
         Float32Array[0 0 0 0 0 0 0 0]:0,Float32Array[0 0 0 0 0 0]:0,0:0");
}

/// `getVertexAttrib`, `getVertexAttribOffset`, `vertexAttrib*`, проверки `vertexAttribPointer`.
#[test]
fn vertex_attributes() {
    let mut p = page();
    for (api, es3) in [("webgl", "null:1280,null:1280"), ("webgl2", "false:0,0:0")] {
        let out = ev(
            &mut p,
            &format!(
                "(() => {{ const gl = make('{api}'); {Q}
                   const V = 'VERTEX_ATTRIB_ARRAY_', get = (i, n) => q(() => gl.getVertexAttrib(i, n)), B = gl[V + 'BUFFER_BINDING'], cur = gl.CURRENT_VERTEX_ATTRIB;
                   const all = () => {{ for (const n of ['ENABLED', 'SIZE', 'STRIDE', 'TYPE', 'NORMALIZED']) get(0, gl[V + n]); q(() => gl.getVertexAttribOffset(0, gl[V + 'POINTER'])); }};
                   all(); get(0, B); get(0, cur); get(0, 0x88FD); get(0, 0x88FE); get(0, 0x1234); get(99, cur);
                   gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 4); r.push(errs(gl));
                   const b = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, b); gl.bufferData(gl.ARRAY_BUFFER, 64, gl.STATIC_DRAW);
                   gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 3, gl.SHORT, true, 16, 8); all(); r.push(gl.getVertexAttrib(0, B) === b);
                   gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, -4); r.push(errs(gl)); gl.vertexAttribPointer(99, 2, gl.FLOAT, false, 0, 0); r.push(errs(gl));
                   gl.vertexAttrib1f(1, 5); get(1, cur); gl.vertexAttrib2f(1, 5, 6); get(1, cur); gl.vertexAttrib3fv(1, [1, 2, 3, 9]); get(1, cur); gl.vertexAttrib4fv(1, new Float32Array([1, 2, 3, 4])); get(1, cur);
                   gl.vertexAttrib3fv(1, [1, 2]); r.push(errs(gl)); gl.vertexAttrib4f(99, 1, 2, 3, 4); r.push(errs(gl)); get(1, cur);
                   gl.deleteBuffer(b); get(0, B);
                   return r.join(); }})()"
            ),
        );
        assert_eq!(
            out,
            format!(
                "false:0,4:0,0:0,5126:0,false:0,0:0,null:0,Float32Array[0 0 0 1]:0,{es3},null:1280,null:1281,1282,\
                 true:0,3:0,16:0,5122:0,true:0,8:0,true,1281,1281,Float32Array[5 0 0 1]:0,Float32Array[5 6 0 1]:0,Float32Array[1 2 3 1]:0,\
                 Float32Array[1 2 3 4]:0,1281,1281,Float32Array[1 2 3 4]:0,null:0"
            ),
            "{api}"
        );
    }
    // Буфер, удалённый при другом массиве вершин, у массива по умолчанию остаётся.
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), A = gl.ARRAY_BUFFER, E = gl.ELEMENT_ARRAY_BUFFER, B = gl.VERTEX_ATTRIB_ARRAY_BUFFER_BINDING;
           const b = gl.createBuffer(), e = gl.createBuffer(), v = gl.createVertexArray(), r = [];
           const set = () => { gl.bindBuffer(A, b); gl.vertexAttribPointer(0, 1, gl.FLOAT, false, 0, 0); gl.bindBuffer(E, e); };
           const see = () => r.push(gl.getVertexAttrib(0, B) === b, gl.getParameter(gl.ELEMENT_ARRAY_BUFFER_BINDING) === e, gl.getParameter(gl.ARRAY_BUFFER_BINDING) === b);
           set(); gl.bindVertexArray(v); see(); set(); see(); gl.deleteBuffer(b); gl.deleteBuffer(e); see(); gl.bindVertexArray(null); see();
           r.push(errs(gl)); return r.join(); })()",
    );
    assert_eq!(out, "false,false,true,true,true,true,false,false,false,true,true,false,0");
}

/// Запись атрибута идёт до проверок GL: ответ — и после отказа; без `ARRAY_BUFFER` GL вызова не видит. Включённый
/// атрибут без буфера — `INVALID_OPERATION` при рисовании.
#[test]
fn attributes_are_recorded_before_validation() {
    let mut p = page();
    for api in ["webgl", "webgl2"] {
        let out = ev(
            &mut p,
            &format!(
                "(() => {{ const gl = make('{api}'); {Q}
                   const V = 'VERTEX_ATTRIB_ARRAY_', get = n => q(() => gl.getVertexAttrib(0, gl[V + n])), at = () => q(() => gl.getVertexAttribOffset(0, gl[V + 'POINTER']));
                   const A = gl.ARRAY_BUFFER, b = gl.createBuffer(); gl.bindBuffer(A, b); gl.bufferData(A, 64, gl.STATIC_DRAW);
                   gl.vertexAttribPointer(0, 5, gl.FLOAT, true, 300, 4); r.push(errs(gl)); get('SIZE'); get('STRIDE'); get('NORMALIZED'); at();
                   gl.bindBuffer(A, null); gl.vertexAttribPointer(0, 2, 0x1234, false, 0, 0); r.push(errs(gl)); get('TYPE'); get('BUFFER_BINDING'); at();
                   q(() => gl.getVertexAttribOffset(0, gl.CURRENT_VERTEX_ATTRIB)); q(() => gl.getVertexAttribOffset(99, gl[V + 'POINTER']));
                   for (const f of [i => gl.enableVertexAttribArray(i), i => gl.disableVertexAttribArray(i), i => gl.vertexAttribPointer(i, 2, gl.FLOAT, false, 0, 0)]) {{ gl.cullFace(0x1234); f(99); r.push(errs(gl)); }}
                   for (const o of [-1, 2 ** 31]) {{ gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, o); r.push(errs(gl)); }}
                   gl.useProgram(prog(gl, VS, FS)); gl.enableVertexAttribArray(0); gl.drawArrays(gl.TRIANGLES, 0, 3); r.push(errs(gl));
                   gl.disableVertexAttribArray(0); gl.drawArrays(gl.TRIANGLES, 0, 3); r.push(errs(gl));
                   return r.join(); }})()"
            ),
        );
        assert_eq!(out, "1281,5:0,300:0,true:0,4:0,0,4660:0,null:0,0:0,0:1280,0:1281,1281|1280,1281|1280,1281|1280,1281,1282,1282,0", "{api}");
    }
}

/// Порядок отказов рисования. Выведено из Blink, в Chrome не снято: `ValidateDrawArrays`, `ValidateDrawElements`,
/// `ValidateRenderingState`, `DrawWrapper`, `WebGLFramebuffer::CheckDepthStencilStatus`; `count < 0` отвергает
/// `GLES2Implementation::DrawElementsImpl`, неполный буфер кадра и нехватку индексов — ANGLE.
#[test]
fn draw_refusal_order() {
    let mut p = page();
    for (api, uint, conflict) in [("webgl", 1280, 1286), ("webgl2", 1282, 1282)] {
        let out = ev(
            &mut p,
            &format!(
                "(() => {{ const gl = make('{api}'), r = [], F = gl.FRAMEBUFFER, R = gl.RENDERBUFFER, US = gl.UNSIGNED_SHORT, UI = gl.UNSIGNED_INT;
                   const arr = () => {{ gl.drawArrays(gl.TRIANGLES, 0, 3); r.push(errs(gl)); }}, el = (n, t, o) => {{ gl.drawElements(gl.TRIANGLES, n, t, o); r.push(errs(gl)); }};
                   const rb = (at, f) => {{ const b = gl.createRenderbuffer(); gl.bindRenderbuffer(R, b); gl.renderbufferStorage(R, f, 8, 8); gl.framebufferRenderbuffer(F, at, R, b); }};
                   const pr = prog(gl, VS, FS);
                   arr(); el(-1, US, 0); el(3, US, -1); el(3, US, 2 ** 31); el(3, UI, -1); r.push('/');
                   gl.useProgram(pr); gl.enableVertexAttribArray(0); arr(); el(3, US, 0); el(-1, US, 0); el(-1, US, -1); el(3, UI, 0); r.push('/');
                   gl.bindFramebuffer(F, gl.createFramebuffer()); arr(); el(3, US, 0); fullscreen(gl); arr(); gl.bindFramebuffer(F, null); r.push('/');
                   el(-1, US, 0); el(3, US, 0); gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, gl.createBuffer());
                   gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, new Uint16Array([0, 1, 2]), gl.STATIC_DRAW); el(3, US, 0); el(-1, US, 0);
                   gl.getExtension('OES_element_index_uint'); el(3, UI, 0); r.push('/');
                   gl.enableVertexAttribArray(1); gl.bindFramebuffer(F, gl.createFramebuffer()); rb(gl.DEPTH_ATTACHMENT, gl.DEPTH_COMPONENT16); arr();
                   rb(gl.STENCIL_ATTACHMENT, gl.STENCIL_INDEX8); arr(); el(3, US, 0);
                   gl.useProgram(null); arr(); gl.useProgram(pr); gl.framebufferRenderbuffer(F, gl.STENCIL_ATTACHMENT, R, null); arr();
                   return r.join(); }})()"
            ),
        );
        let (none, unbound) = (if api == "webgl" { 1280 } else { 1281 }, format!("1282,1282,1282,1281,{uint}"));
        assert_eq!(
            out,
            format!("1282,1282,1281,1282,{none},/,{unbound},/,1282,1282,1286,/,1281,1282,0,1281,1282,/,1282,{conflict},{conflict},1282,1282"),
            "{api}"
        );
    }
}

/// Спор вложений глубины и трафарета WebGL1 у очистки и чтения буфера кадра — раньше прочих отказов GL, но после
/// проверок самого Blink; судит текущий буфер кадра, а не тот, что был при прошлой команде. Выведено из `clear`, `ReadPixelsHelper`, `copyTexImage2D`, `copyTexSubImage2D`, в Chrome не снято.
#[test]
fn attachment_conflict_order_outside_drawing() {
    let mut p = page();
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl'), r = [], F = gl.FRAMEBUFFER, R = gl.RENDERBUFFER, T = gl.TEXTURE_2D, A = gl.RGBA, B = gl.UNSIGNED_BYTE, px = new Uint8Array(4);
           const rb = (at, f) => { const b = gl.createRenderbuffer(); gl.bindRenderbuffer(R, b); gl.renderbufferStorage(R, f, 8, 8); gl.framebufferRenderbuffer(F, at, R, b); };
           const read = (f, t, w, to) => gl.readPixels(0, 0, w, 1, f, t, to), copy = (f, w) => gl.copyTexImage2D(T, 0, f, 0, 0, w, 1, 0);
           const fbo = () => { gl.bindFramebuffer(F, gl.createFramebuffer()); rb(gl.COLOR_ATTACHMENT0, gl.RGBA4); rb(gl.DEPTH_ATTACHMENT, gl.DEPTH_COMPONENT16); return gl.getParameter(gl.FRAMEBUFFER_BINDING); };
           const all = (now, before) => { [() => gl.clear(1), () => gl.clear(0), () => gl.clear(gl.COLOR_BUFFER_BIT),
             () => read(A, B, 1, null), () => read(A, B, 1, px), () => read(0, B, 1, px), () => read(A, 0, 1, px), () => read(A, B, 2, px), () => read(A, B, -1, px),
             () => copy(0, 1), () => copy(A, 1), () => copy(A, -1), () => gl.copyTexSubImage2D(T, 0, 0, 0, 0, 0, 1, 1), () => gl.copyTexSubImage2D(T, 0, -1, 0, 0, 0, 1, 1)
             ].forEach(f => { gl.bindFramebuffer(F, before); gl.clear(0); read(A, B, 1, px); errs(gl); gl.bindFramebuffer(F, now); f(); r.push(errs(gl)); }); r.push('/'); };
           gl.bindTexture(T, gl.createTexture());
           const clash = fbo(); rb(gl.STENCIL_ATTACHMENT, gl.STENCIL_INDEX8); r.push(gl.checkFramebufferStatus(F)); all(clash, null);
           const fixed = fbo(); rb(gl.STENCIL_ATTACHMENT, gl.STENCIL_INDEX8); gl.framebufferRenderbuffer(F, gl.STENCIL_ATTACHMENT, R, null); r.push(gl.checkFramebufferStatus(F)); all(fixed, clash);
           all(null, clash);
           return r.join(); })()",
    );
    let free = "1281,0,0,1281,0,1280,1280,1282,1281,1280,0,1281,0,1281,/";
    assert_eq!(out, format!("36061,1281,1286,1286,1281,1286,1286,1286,1286,1286,1280,1286,1286,1286,1286,/,36053,{free},{free}"));
}

/// Буфер, который держит другой массив вершин, удаляется последним откреплением (`WebGLObject::attachment_count_`):
/// его имя не достаётся новому буферу. Выведено из Blink, в Chrome не снято.
#[test]
fn deleted_buffer_lives_in_other_vertex_array() {
    let mut p = page();
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), A = gl.ARRAY_BUFFER, r = [], pr = prog(gl, VS, FS), B = gl.VERTEX_ATTRIB_ARRAY_BUFFER_BINDING;
           gl.useProgram(pr); gl.uniform4f(gl.getUniformLocation(pr, 'u'), 0, 1, 0, 1);
           const b = fullscreen(gl); gl.bindVertexArray(gl.createVertexArray()); gl.deleteBuffer(b); r.push(gl.isBuffer(b));
           const n = gl.createBuffer(); gl.bindBuffer(A, n); gl.bufferData(A, 24, gl.STATIC_DRAW);
           gl.bindVertexArray(null); gl.deleteBuffer(n); r.push(gl.getVertexAttrib(0, B) === b);
           gl.drawArrays(gl.TRIANGLES, 0, 3); r.push(errs(gl), pixel(gl));
           const m = gl.createBuffer(); gl.bindBuffer(A, m); gl.bufferData(A, 24, gl.STATIC_DRAW); gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
           r.push(gl.getVertexAttrib(0, B) === m); gl.deleteBuffer(m); r.push(gl.getVertexAttrib(0, B));
           gl.drawArrays(gl.TRIANGLES, 0, 3); r.push(errs(gl)); return r.join(); })()",
    );
    assert_eq!(out, "false,true,0,0 255 0 255,true,,1282");
}

/// Буфер удалён, пока его держит другой массив вершин: привязки контекста Blink снимает (`RemoveBoundBuffer`), и формы со
/// смещением отказывают. Привязку GL он не трогает: вызов с массивом проходит проверки Blink (1281 за смещение и уровень), а
/// затем ANGLE отвергает указатель как смещение; `null` — смещение 0, загрузка из прежнего буфера (-1, -1 как RGBA).
/// Выведено из Blink и `GLES2Implementation`, в Chrome не снято.
#[test]
fn deleted_held_buffer_leaves_binding_points() {
    let mut p = page();
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl2'), r = [], T = gl.TEXTURE_2D, A = gl.RGBA, UB = gl.UNSIGNED_BYTE, F = gl.FRAMEBUFFER, vao = gl.createVertexArray();
           const held = t => { gl.bindVertexArray(null); const b = fullscreen(gl); gl.bindVertexArray(vao); gl.bindBuffer(t, b); gl.deleteBuffer(b); };
           const rd = (...a) => { gl.readPixels(0, 0, 1, 1, A, UB, ...a); r.push(errs(gl)); }, im = (l, d) => { gl.texImage2D(T, l, A, 1, 1, 0, A, UB, d); r.push(errs(gl)); };
           const px = new Uint8Array(4).fill(7);
           held(gl.PIXEL_PACK_BUFFER); r.push(gl.getParameter(gl.PIXEL_PACK_BUFFER_BINDING)); rd(0); rd(px, 5); rd(px); r.push(px.join(' '));
           gl.bindBuffer(gl.PIXEL_PACK_BUFFER, null); rd(px); r.push(px.join(' '), '/');
           const t = gl.createTexture(); gl.bindTexture(T, t);
           held(gl.PIXEL_UNPACK_BUFFER); r.push(gl.getParameter(gl.PIXEL_UNPACK_BUFFER_BINDING)); im(0, 0); im(-1, px); im(0, px); im(0, null);
           gl.bindFramebuffer(F, gl.createFramebuffer()); gl.framebufferTexture2D(F, gl.COLOR_ATTACHMENT0, T, t, 0); r.push(pixel(gl), errs(gl), '/');
           for (const [target, binding] of [[0x8F36, 0x8F36], [0x8F37, 0x8F37], [0x8C8E, 0x8C8F], [0x8A11, 0x8A28], [0x8892, 0x8894]]) {
             held(target); r.push(gl.getParameter(binding)); gl.bufferData(target, 4, gl.STATIC_DRAW); r.push(errs(gl)); }
           return r.join(); })()",
    );
    assert_eq!(out, ",1282,1281,1282,7 7 7 7,0,0 0 0 0,/,,1282,1281,1282,0,0 0 128 191,0,/,,1282,,1282,,1282,,1282,,1282");
}

/// Размер `bufferData`: больше `MaxAllocationSize()` (2 ГиБ − 2 МиБ) — `INVALID_VALUE`, больше `i32::MAX` —
/// `INVALID_OPERATION` (`ValidateValueFitNonNegInt32` раньше `ValidateBufferDataBufferSize`). Выведено из Blink, в Chrome не снято.
#[test]
fn buffer_data_size_limits() {
    let mut p = page();
    for api in ["webgl", "webgl2"] {
        let out = ev(
            &mut p,
            &format!(
                "(() => {{ const gl = make('{api}'), A = gl.ARRAY_BUFFER, r = []; gl.bindBuffer(A, gl.createBuffer());
                   for (const n of [-1, 0x7FE00001, 2 ** 31 - 1, 2 ** 31]) {{ gl.bufferData(A, n, gl.STATIC_DRAW); r.push(errs(gl)); }}
                   r.push(gl.getBufferParameter(A, gl.BUFFER_SIZE)); return r.join(); }})()"
            ),
        );
        assert_eq!(out, "1281,1281,1281,1282,0", "{api}");
    }
}

/// Шейдер, программа и место uniform другого контекста — `INVALID_OPERATION` и `null`
/// (`ValidateWebGLProgramOrShader`, `ValidateUniformLocation`). Выведено из Blink, в Chrome не снято.
#[test]
fn queries_refuse_objects_of_other_context() {
    let mut p = page();
    for api in ["webgl", "webgl2"] {
        let out = ev(
            &mut p,
            &format!(
                "(() => {{ const gl = make('{api}'), alien = make('{api}'); {Q}
                   const a = prog(alien, VS, FS), l = alien.getUniformLocation(a, 'u'), own = prog(gl, VS, FS);
                   q(() => gl.getShaderSource(alien.getAttachedShaders(a)[0])); q(() => gl.getAttachedShaders(a));
                   q(() => gl.getUniform(a, l)); q(() => gl.getUniform(own, l)); r.push(errs(alien));
                   return r.join(); }})()"
            ),
        );
        assert_eq!(out, "null:1282,null:1282,null:1282,null:1282,0", "{api}");
    }
}

/// У потерянного контекста запросы дают `null` (смещение — 0) без ошибок, кроме `CONTEXT_LOST_WEBGL`.
#[test]
fn lost_context_answers_null() {
    let mut p = page();
    for api in ["webgl", "webgl2"] {
        let out = ev(
            &mut p,
            &format!(
                "(() => {{ const gl = make('{api}'); {Q}
                   const pr = prog(gl, VS, FS), l = gl.getUniformLocation(pr, 'u'), s = gl.getAttachedShaders(pr)[0]; fullscreen(gl);
                   gl.getExtension('WEBGL_lose_context').loseContext(); r.push(errs(gl));
                   q(() => gl.getBufferParameter(gl.ARRAY_BUFFER, gl.BUFFER_SIZE)); q(() => gl.getRenderbufferParameter(gl.RENDERBUFFER, gl.RENDERBUFFER_WIDTH));
                   q(() => gl.getFramebufferAttachmentParameter(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, 0x8CD0)); q(() => gl.getTexParameter(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER));
                   q(() => gl.getShaderSource(s)); q(() => gl.getAttachedShaders(pr)); q(() => gl.getUniform(pr, l)); q(() => gl.getVertexAttrib(0, gl.CURRENT_VERTEX_ATTRIB));
                   q(() => gl.getVertexAttribOffset(0, gl.VERTEX_ATTRIB_ARRAY_POINTER)); q(() => (gl.vertexAttrib1f(0, 1), gl.vertexAttrib1fv(0, []), gl.bufferSubData(gl.ARRAY_BUFFER, -1, new Uint8Array(1)), null)); q(() => gl.checkFramebufferStatus(0x1234));
                   return r.join(); }})()"
            ),
        );
        assert_eq!(out, "37442,null:0,null:0,null:0,null:0,null:0,null:0,null:0,null:0,0:0,null:0,36061:0", "{api}");
    }
}
