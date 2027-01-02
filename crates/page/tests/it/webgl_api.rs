//! API WebGL поверх ANGLE (ADR 071, 072; Blink `WebGLRenderingContextBase`): состояние конвейера
//! и `getParameter`, шейдеры, программы и uniform, текстуры, буферы кадра, индексы, массивы
//! вершин, ошибки проверок Blink и ручная потеря контекста.
//!
//! Ожидаемое — без снимков Chrome: значения по умолчанию состояния GL ES (спецификация ES 2.0/3.0,
//! таблицы 6.x), буфер рисования Blink (`DEPTH24_STENCIL8`, RGBA8), заданные страницей значения
//! (круговой обмен), коды ошибок — по спецификации WebGL и коду Blink, цвет пикселя — перевод
//! float → unorm8 по ES 2.0 §2.1.2 (округление).
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};
use untra_profile::Profile;

use super::webgl_triangle::{angle_webgl2, swiftshader_profile};

const LIMITS: RunLimits = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(1) };

pub(crate) fn page() -> Page {
    page_with(swiftshader_profile())
}

pub(crate) fn page_with(profile: Profile) -> Page {
    angle_webgl2();
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body>", opts).expect("загрузка");
    p.run_until_idle(LIMITS);
    p.evaluate(HELPERS).expect("помощники");
    p
}

pub(crate) fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

const HELPERS: &str = "
globalThis.make = (api, attrs) => { const c = document.createElement('canvas'); c.width = 8; c.height = 8; return c.getContext(api, attrs); };
globalThis.prog = (gl, vs, fs) => {
  const sh = (t, src) => { const s = gl.createShader(t); gl.shaderSource(s, src); gl.compileShader(s); return s; };
  const p = gl.createProgram(); gl.attachShader(p, sh(gl.VERTEX_SHADER, vs)); gl.attachShader(p, sh(gl.FRAGMENT_SHADER, fs));
  gl.bindAttribLocation(p, 0, 'p'); gl.linkProgram(p); return p;
};
globalThis.VS = 'attribute vec2 p; void main(){ gl_Position = vec4(p, 0.0, 1.0); }';
globalThis.FS = 'precision mediump float; uniform vec4 u; void main(){ gl_FragColor = u; }';
globalThis.fullscreen = gl => {
  const b = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, b);
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1,-1, 3,-1, -1,3]), gl.STATIC_DRAW);
  gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0); return b;
};
globalThis.pixel = (gl, x, y) => { const px = new Uint8Array(4); gl.readPixels(x || 0, y || 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px); return Array.from(px).join(' '); };
globalThis.errs = gl => { const out = []; for (let e = gl.getError(); e; e = gl.getError()) out.push(e); return out.join('|') || '0'; };
";

/// Состояние по умолчанию из GL (ES 2.0 табл. 6.x) и буфера рисования Blink; затем каждое
/// значение, заданное сеттером, читается обратно; `isEnabled` и `DEPTH_TEST`/`STENCIL_TEST` — как
/// ведёт Blink.
#[test]
fn state_roundtrip() {
    let mut p = page();
    for api in ["webgl", "webgl2"] {
        let defaults = ev(
            &mut p,
            &format!(
                "(() => {{ const gl = make('{api}'); const g = n => {{ const v = gl.getParameter(gl[n]); return ArrayBuffer.isView(v) ? Array.from(v) : v; }};
                   return JSON.stringify([g('BLEND'), g('BLEND_COLOR'), g('BLEND_SRC_RGB'), g('BLEND_DST_ALPHA'), g('BLEND_EQUATION_RGB'),
                     g('DEPTH_FUNC'), g('DEPTH_RANGE'), g('DEPTH_WRITEMASK'), g('DEPTH_CLEAR_VALUE'), g('CULL_FACE'), g('CULL_FACE_MODE'),
                     g('FRONT_FACE'), g('COLOR_WRITEMASK'), g('SCISSOR_TEST'), g('SCISSOR_BOX'), g('VIEWPORT'), g('STENCIL_FUNC'),
                     g('STENCIL_BACK_FAIL'), g('UNPACK_ALIGNMENT'), g('ACTIVE_TEXTURE'),
                     g('LINE_WIDTH'), g('POLYGON_OFFSET_FILL'), g('SAMPLE_COVERAGE_VALUE'), g('GENERATE_MIPMAP_HINT'),
                     g('RED_BITS'), g('ALPHA_BITS'), g('DEPTH_BITS'), g('STENCIL_BITS'), g('DEPTH_TEST'), g('STENCIL_TEST'),
                     g('UNPACK_FLIP_Y_WEBGL'), g('UNPACK_COLORSPACE_CONVERSION_WEBGL'), g('CURRENT_PROGRAM'), g('ARRAY_BUFFER_BINDING'),
                     g('FRAMEBUFFER_BINDING'), g('TEXTURE_BINDING_2D'), g('COMPRESSED_TEXTURE_FORMATS'), errs(gl)]); }})()"
            ),
        );
        assert_eq!(
            defaults,
            "[false,[0,0,0,0],1,0,32774,513,[0,1],true,1,false,1029,2305,[true,true,true,true],false,[0,0,8,8],[0,0,8,8],519,\
             7680,4,33984,1,false,1,4352,8,8,24,0,false,false,false,37444,null,null,null,null,[],\"0\"]",
            "{api}: состояние по умолчанию"
        );
        let set = ev(
            &mut p,
            &format!(
                "(() => {{ const gl = make('{api}'); const g = n => {{ const v = gl.getParameter(gl[n]); return ArrayBuffer.isView(v) ? Array.from(v) : v; }};
                   gl.enable(gl.BLEND); gl.blendColor(0.25, 0.5, 0.75, 1); gl.blendFuncSeparate(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA, gl.ONE, gl.ZERO);
                   gl.blendEquationSeparate(gl.FUNC_SUBTRACT, gl.FUNC_REVERSE_SUBTRACT); gl.depthFunc(gl.GEQUAL); gl.depthRange(0.25, 0.75);
                   gl.depthMask(false); gl.clearDepth(0.5); gl.enable(gl.CULL_FACE); gl.cullFace(gl.FRONT); gl.frontFace(gl.CW);
                   gl.colorMask(true, false, true, false); gl.enable(gl.SCISSOR_TEST); gl.scissor(1, 2, 3, 4); gl.viewport(2, 3, 4, 5);
                   gl.stencilFunc(gl.EQUAL, 3, 0xF0); gl.stencilMask(0x0F); gl.stencilOpSeparate(gl.BACK, gl.INCR, gl.KEEP, gl.KEEP);
                   gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1); gl.activeTexture(gl.TEXTURE3); gl.lineWidth(1); gl.enable(gl.POLYGON_OFFSET_FILL);
                   gl.polygonOffset(2, 3); gl.sampleCoverage(0.5, true); gl.hint(gl.GENERATE_MIPMAP_HINT, gl.NICEST);
                   gl.enable(gl.DEPTH_TEST); gl.enable(gl.STENCIL_TEST); gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, true);
                   gl.pixelStorei(gl.UNPACK_COLORSPACE_CONVERSION_WEBGL, gl.NONE); gl.clearStencil(5);
                   return JSON.stringify([g('BLEND'), g('BLEND_COLOR'), g('BLEND_SRC_RGB'), g('BLEND_DST_RGB'), g('BLEND_SRC_ALPHA'),
                     g('BLEND_DST_ALPHA'), g('BLEND_EQUATION_RGB'), g('BLEND_EQUATION_ALPHA'), g('DEPTH_FUNC'), g('DEPTH_RANGE'),
                     g('DEPTH_WRITEMASK'), g('DEPTH_CLEAR_VALUE'), g('CULL_FACE'), g('CULL_FACE_MODE'), g('FRONT_FACE'), g('COLOR_WRITEMASK'),
                     g('SCISSOR_TEST'), g('SCISSOR_BOX'), g('VIEWPORT'), g('STENCIL_FUNC'), g('STENCIL_REF'), g('STENCIL_VALUE_MASK'),
                     g('STENCIL_WRITEMASK'), g('STENCIL_BACK_FAIL'), g('STENCIL_FAIL'), g('UNPACK_ALIGNMENT'), g('ACTIVE_TEXTURE'),
                     g('POLYGON_OFFSET_FILL'), g('POLYGON_OFFSET_FACTOR'), g('POLYGON_OFFSET_UNITS'), g('SAMPLE_COVERAGE_VALUE'),
                     g('SAMPLE_COVERAGE_INVERT'), g('GENERATE_MIPMAP_HINT'), g('DEPTH_TEST'), gl.isEnabled(gl.DEPTH_TEST),
                     g('STENCIL_TEST'), gl.isEnabled(gl.STENCIL_TEST), gl.isEnabled(gl.BLEND), g('UNPACK_FLIP_Y_WEBGL'),
                     g('UNPACK_COLORSPACE_CONVERSION_WEBGL'), g('STENCIL_CLEAR_VALUE'), errs(gl)]); }})()"
            ),
        );
        assert_eq!(
            set,
            "[true,[0.25,0.5,0.75,1],770,771,1,0,32778,32779,518,[0.25,0.75],false,0.5,true,1028,2304,[true,false,true,false],\
             true,[1,2,3,4],[2,3,4,5],514,3,240,15,7682,7680,1,33987,true,2,3,0.5,true,4354,true,true,true,true,true,true,0,5,\"0\"]",
            "{api}: заданные значения"
        );
    }
}

/// Ошибки проверок Blink до GL: неверное перечисление, отрицательные размеры, чужие и удалённые
/// объекты, место uniform не текущей программы, непрокомпонованная программа, зарезервированный
/// префикс (без ошибки), `depthRange` с `zNear > zFar`, недопустимая пара `blendFunc`.
#[test]
fn blink_validation_errors() {
    let mut p = page();
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl'), other = make('webgl'); const r = [];
           gl.enable(0x1234); r.push(errs(gl));
           gl.viewport(0, 0, -1, 1); r.push(errs(gl));
           gl.scissor(0, 0, 1, -1); r.push(errs(gl));
           gl.depthRange(1, 0); r.push(errs(gl));
           gl.blendFunc(gl.CONSTANT_COLOR, gl.CONSTANT_ALPHA); r.push(errs(gl));
           gl.blendEquation(0x8007); r.push(errs(gl));
           gl.hint(0x1234, gl.NICEST); r.push(errs(gl));
           gl.pixelStorei(gl.UNPACK_ALIGNMENT, 3); r.push(errs(gl));
           gl.bindTexture(gl.TEXTURE_2D, other.createTexture()); r.push(errs(gl));
           gl.bindBuffer(0x1234, null); r.push(errs(gl));
           const unlinked = gl.createProgram(); r.push(String(gl.getUniformLocation(unlinked, 'u')), errs(gl));
           r.push(gl.getAttribLocation(unlinked, 'p'), errs(gl));
           const a = prog(gl, VS, FS), b = prog(gl, VS, FS);
           r.push(String(gl.getUniformLocation(a, 'webgl_u')), errs(gl));
           r.push(String(gl.getUniformLocation(a, 'u$')), errs(gl));
           const la = gl.getUniformLocation(a, 'u'); gl.useProgram(b); gl.uniform4f(la, 1, 1, 1, 1); r.push(errs(gl));
           gl.uniform4f(null, 1, 1, 1, 1); r.push(errs(gl));
           gl.useProgram(a); gl.uniform4fv(la, [1, 2, 3]); r.push(errs(gl));
           gl.uniformMatrix2fv(la, true, [1, 0, 0, 1]); r.push(errs(gl));
           gl.linkProgram(a); gl.useProgram(a); gl.uniform4f(la, 1, 1, 1, 1); r.push(errs(gl));
           const t = gl.createTexture(); gl.deleteTexture(t); gl.bindTexture(gl.TEXTURE_2D, t); r.push(errs(gl));
           const s = gl.createShader(gl.VERTEX_SHADER); gl.deleteShader(s); r.push(String(gl.getShaderParameter(s, gl.SHADER_TYPE)), errs(gl));
           r.push(String(gl.getShaderParameter(gl.createShader(gl.VERTEX_SHADER), 0x1234)), errs(gl));
           gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, gl.createTexture(), 0); r.push(errs(gl));
           gl.renderbufferStorage(gl.RENDERBUFFER, gl.RGBA4, 1, 1); r.push(errs(gl));
           gl.bindRenderbuffer(0x1234, null); r.push(errs(gl));
           const tex = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, tex); gl.bindTexture(gl.TEXTURE_CUBE_MAP, tex); r.push(errs(gl));
           gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 1, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE, new Float32Array(4)); r.push(errs(gl));
           gl.drawElements(gl.TRIANGLES, -1, gl.UNSIGNED_SHORT, 0); r.push(errs(gl));
           gl.clear(0x10); r.push(errs(gl));
           return r.join(','); })()",
    );
    assert_eq!(
        out,
        "1280,1281,1281,1282,1282,1280,1280,1281,1282,1280,null,1282,-1,1282,null,0,null,1281,1282,0,1281,1281,1282,1282,\
         null,1281,null,1280,1282,1282,1280,1282,1282,1281,1281"
    );
}

/// Шейдеры, программа, `getActive*`, места и `uniform4f`: цвет из uniform виден в `readPixels`
/// (0.5 → 128 по ES 2.0 §2.1.2); `drawElements` с индексами; привязка `ELEMENT_ARRAY_BUFFER` —
/// у массива вершин (WebGL2 и `OES_vertex_array_object`).
#[test]
fn shaders_uniforms_elements_vao() {
    let mut p = page();
    for api in ["webgl", "webgl2"] {
        let out = ev(
            &mut p,
            &format!(
                "(() => {{ const gl = make('{api}'); const pr = prog(gl, VS, FS); const r = [];
                   r.push(gl.getProgramParameter(pr, gl.LINK_STATUS), gl.getProgramParameter(pr, gl.ACTIVE_UNIFORMS),
                     gl.getProgramParameter(pr, gl.ACTIVE_ATTRIBUTES), gl.getProgramParameter(pr, gl.ATTACHED_SHADERS));
                   const vs = gl.createShader(gl.VERTEX_SHADER); gl.shaderSource(vs, VS); gl.compileShader(vs);
                   r.push(gl.getShaderParameter(vs, gl.COMPILE_STATUS), gl.getShaderParameter(vs, gl.SHADER_TYPE) === gl.VERTEX_SHADER,
                     gl.getShaderParameter(vs, gl.DELETE_STATUS));
                   const bad = gl.createShader(gl.FRAGMENT_SHADER); gl.shaderSource(bad, 'void main(){{ x; }}'); gl.compileShader(bad);
                   r.push(gl.getShaderParameter(bad, gl.COMPILE_STATUS), gl.getShaderInfoLog(bad).length > 0);
                   const au = gl.getActiveUniform(pr, 0), aa = gl.getActiveAttrib(pr, 0);
                   r.push(Object.prototype.toString.call(au), au.name, au.type === gl.FLOAT_VEC4, au.size, aa.name, aa.type === gl.FLOAT_VEC2);
                   r.push(String(gl.getActiveUniform(pr, 5)), errs(gl));
                   r.push(gl.getAttribLocation(pr, 'p'), gl.getAttribLocation(pr, 'nope'));
                   const loc = gl.getUniformLocation(pr, 'u'); r.push(Object.prototype.toString.call(loc), String(gl.getUniformLocation(pr, 'nope')));
                   gl.useProgram(pr); r.push(gl.getParameter(gl.CURRENT_PROGRAM) === pr);
                   const vb = fullscreen(gl); r.push(gl.getParameter(gl.ARRAY_BUFFER_BINDING) === vb);
                   gl.uniform4f(loc, 1, 0, 0.5, 1); gl.drawArrays(gl.TRIANGLES, 0, 3); r.push(pixel(gl, 4, 4));
                   gl.uniform4fv(loc, new Float32Array([0, 1, 0, 1])); gl.clear(gl.COLOR_BUFFER_BIT);
                   const ib = gl.createBuffer(); gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, ib);
                   gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, new Uint16Array([0, 1, 2]), gl.STATIC_DRAW);
                   gl.drawElements(gl.TRIANGLES, 3, gl.UNSIGNED_SHORT, 0); r.push(pixel(gl, 4, 4));
                   r.push(gl.getParameter(gl.ELEMENT_ARRAY_BUFFER_BINDING) === ib);
                   const ext = '{api}' === 'webgl' ? gl.getExtension('OES_vertex_array_object') : null;
                   const create = () => ext ? ext.createVertexArrayOES() : gl.createVertexArray();
                   const bind = v => ext ? ext.bindVertexArrayOES(v) : gl.bindVertexArray(v);
                   const VAB = ext ? ext.VERTEX_ARRAY_BINDING_OES : gl.VERTEX_ARRAY_BINDING;
                   const vao = create(); bind(vao);
                   r.push(Object.prototype.toString.call(vao), gl.getParameter(VAB) === vao, String(gl.getParameter(gl.ELEMENT_ARRAY_BUFFER_BINDING)));
                   const ib2 = gl.createBuffer(); gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, ib2);
                   bind(null); r.push(gl.getParameter(gl.ELEMENT_ARRAY_BUFFER_BINDING) === ib, String(gl.getParameter(VAB)));
                   bind(vao); r.push(gl.getParameter(gl.ELEMENT_ARRAY_BUFFER_BINDING) === ib2);
                   r.push(gl.canvas instanceof HTMLCanvasElement, gl.canvas.getContext('{api}') === gl, errs(gl));
                   return r.join(); }})()"
            ),
        );
        let vao_iface = if api == "webgl" { "WebGLVertexArrayObjectOES" } else { "WebGLVertexArrayObject" };
        assert_eq!(
            out,
            format!(
                "true,1,1,2,true,true,false,false,true,[object WebGLActiveInfo],u,true,1,p,true,null,1281,0,-1,\
                 [object WebGLUniformLocation],null,true,true,255 0 128 255,0 255 0 255,true,[object {vao_iface}],true,null,true,null,true,\
                 true,true,0"
            ),
            "{api}"
        );
    }
}

/// Текстура из `Uint8Array` (2×2), вложение в буфер кадра страницы, чтение из него;
/// `UNPACK_FLIP_Y_WEBGL` переворачивает строки; удаление привязанного буфера кадра возвращает
/// привязку к буферу рисования; рендербуфер глубины включает тест глубины только при вложении.
#[test]
fn textures_and_framebuffers() {
    let mut p = page();
    let out = ev(
        &mut p,
        "(() => { const gl = make('webgl'); const r = [];
           const data = new Uint8Array([1,2,3,4, 5,6,7,8, 9,10,11,12, 13,14,15,16]);
           const read = () => { const px = new Uint8Array(16); gl.readPixels(0, 0, 2, 2, gl.RGBA, gl.UNSIGNED_BYTE, px); return Array.from(px).join(' '); };
           const t = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, t);
           gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
           gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 2, 2, 0, gl.RGBA, gl.UNSIGNED_BYTE, data);
           r.push(gl.getParameter(gl.TEXTURE_BINDING_2D) === t, errs(gl));
           const fb = gl.createFramebuffer(); gl.bindFramebuffer(gl.FRAMEBUFFER, fb);
           gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, t, 0);
           r.push(gl.checkFramebufferStatus(gl.FRAMEBUFFER) === gl.FRAMEBUFFER_COMPLETE, gl.getParameter(gl.FRAMEBUFFER_BINDING) === fb, read());
           gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, true);
           gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 2, 2, 0, gl.RGBA, gl.UNSIGNED_BYTE, data); r.push(read());
           gl.clearColor(1, 1, 1, 1); gl.clear(gl.COLOR_BUFFER_BIT); r.push(read());
           r.push(gl.getParameter(gl.DEPTH_BITS));
           const rb = gl.createRenderbuffer(); gl.bindRenderbuffer(gl.RENDERBUFFER, rb);
           gl.renderbufferStorage(gl.RENDERBUFFER, gl.DEPTH_COMPONENT16, 2, 2);
           gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.DEPTH_ATTACHMENT, gl.RENDERBUFFER, rb);
           r.push(gl.getParameter(gl.RENDERBUFFER_BINDING) === rb, gl.getParameter(gl.DEPTH_BITS), errs(gl));
           gl.deleteFramebuffer(fb); r.push(String(gl.getParameter(gl.FRAMEBUFFER_BINDING)), gl.checkFramebufferStatus(gl.FRAMEBUFFER) === gl.FRAMEBUFFER_COMPLETE);
           r.push(pixel(gl), errs(gl));
           return r.join(); })()",
    );
    assert_eq!(
        out,
        "true,0,true,true,1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16,9 10 11 12 13 14 15 16 1 2 3 4 5 6 7 8,\
         255 255 255 255 255 255 255 255 255 255 255 255 255 255 255 255,0,true,16,0,null,true,0 0 0 0,0"
    );
}

/// `WEBGL_lose_context.loseContext()`: `isContextLost`, `CONTEXT_LOST_WEBGL` один раз, `null` из
/// `getParameter`, событие `webglcontextlost` задачей (отменяемое, `WebGLContextEvent`).
#[test]
fn lose_context() {
    let mut p = page();
    ev(
        &mut p,
        "globalThis.gl = make('webgl'); globalThis.events = [];
         gl.canvas.addEventListener('webglcontextlost', e => events.push(e.type, e.cancelable, e instanceof WebGLContextEvent, e.statusMessage));
         globalThis.before = [gl.isContextLost()]; gl.getExtension('WEBGL_lose_context').loseContext();
         before.push(gl.isContextLost(), gl.getError(), gl.getError(), String(gl.getParameter(gl.VIEWPORT)), events.length);",
    );
    p.run_until_idle(LIMITS);
    assert_eq!(ev(&mut p, "before.join()"), "false,true,37442,0,null,0");
    assert_eq!(ev(&mut p, "events.join()"), "webglcontextlost,true,true,");
}

/// Контексты уничтожаются детерминированно: сборка мусора объекта контекста (финализатор) и
/// уничтожение документа его холста (Blink `HTMLCanvasElement::ContextDestroyed` → `Stop`:
/// потеря без восстановления, холст вне дерева тоже) — без следующего вызова WebGL.
#[test]
fn contexts_destroyed_deterministically() {
    use untra_dom::webgl_contexts_for_testing as live;
    let mut p = page();
    let base = live();
    ev(&mut p, "for (let i = 0; i < 3; i++) make('webgl'); globalThis.kept = make('webgl2');");
    assert_eq!(live(), base + 4);
    p.collect_garbage_precise();
    assert_eq!(live(), base + 1, "собранные контексты уничтожены, удерживаемый жив");
    ev(
        &mut p,
        "globalThis.f = document.createElement('iframe'); document.body.appendChild(f);
         globalThis.inner = f.contentDocument.createElement('canvas').getContext('webgl');",
    );
    assert_eq!(live(), base + 2);
    assert_eq!(ev(&mut p, "f.remove(); inner.isContextLost()"), "true");
    assert_eq!(live(), base + 1, "документ кадра уничтожен — его контекст тоже");
    assert_eq!(ev(&mut p, "[inner.getError(), inner.getError()].join()"), "37442,0");
}

/// Смена размера холста перевыделяет буфер рисования (Blink `Reshape` → `DrawingBuffer::Resize`):
/// новый размер, содержимое очищено (и с `preserveDrawingBuffer`), состояние страницы (`viewport`,
/// значения очистки, привязки) прежнее; размер ограничен `min(MAX_TEXTURE_SIZE,
/// MAX_RENDERBUFFER_SIZE, MAX_VIEWPORT_DIMS)` и площадью 5760².
#[test]
fn resize_reallocates_drawing_buffer() {
    let mut p = page();
    for api in ["webgl", "webgl2"] {
        for preserve in [false, true] {
            let out = ev(
                &mut p,
                &format!(
                    "(() => {{ const gl = make('{api}', {{ preserveDrawingBuffer: {preserve} }}); const c = gl.canvas; const r = [];
                       gl.clearColor(0, 0, 1, 1); gl.clear(gl.COLOR_BUFFER_BIT); r.push(pixel(gl));
                       c.width = 20; c.height = 4;
                       r.push(gl.drawingBufferWidth, gl.drawingBufferHeight, Array.from(gl.getParameter(gl.VIEWPORT)).join(' '),
                         Array.from(gl.getParameter(gl.COLOR_CLEAR_VALUE)).join(' '), pixel(gl), pixel(gl, 19, 3));
                       gl.clear(gl.COLOR_BUFFER_BIT); r.push(pixel(gl, 19, 3), pixel(gl, 0, 0));
                       const px = new Uint8Array(4); gl.readPixels(20, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px); r.push(Array.from(px).join(' '));
                       const max = Math.min(gl.getParameter(gl.MAX_TEXTURE_SIZE), gl.getParameter(gl.MAX_RENDERBUFFER_SIZE));
                       const vp = gl.getParameter(gl.MAX_VIEWPORT_DIMS);
                       c.width = 100000; c.height = 1;
                       r.push(gl.drawingBufferWidth === Math.min(max, vp[0]), gl.drawingBufferHeight);
                       c.width = 6000; c.height = 6000; const s = Math.sqrt(5760 * 5760 / (6000 * 6000));
                       r.push(gl.drawingBufferWidth === Math.floor(6000 * s) && gl.drawingBufferHeight === Math.floor(6000 * s) || [gl.drawingBufferWidth, max]);
                       r.push(errs(gl)); return r.join(); }})()"
                ),
            );
            assert_eq!(
                out,
                "0 0 255 255,20,4,0 0 8 8,0 0 1 1,0 0 0 0,0 0 0 0,0 0 255 255,0 0 255 255,0 0 0 0,true,1,true,0",
                "{api} preserve={preserve}"
            );
        }
    }
}

/// `readPixels` и `bufferData` — проверки Blink до GL (`ReadPixelsHelper`,
/// `ValidateReadPixelsFormatAndType`, `ValidateReadPixelsFuncParameters`, `BufferDataImpl`).
#[test]
fn read_pixels_and_buffer_data_validation() {
    let mut p = page();
    let gl1 = ev(
        &mut p,
        "(() => { const gl = make('webgl'); const r = [];
           gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, null); r.push(errs(gl));
           gl.readPixels(0, 0, 1, 1, gl.LUMINANCE, gl.UNSIGNED_BYTE, new Uint8Array(4)); r.push(errs(gl));
           gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.FLOAT, new Float32Array(4)); r.push(errs(gl));
           gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, new Uint16Array(4)); r.push(errs(gl));
           gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_SHORT_4_4_4_4, new Uint8Array(4)); r.push(errs(gl));
           gl.readPixels(0, 0, 2, 2, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array(15)); r.push(errs(gl));
           gl.pixelStorei(gl.PACK_ALIGNMENT, 8); gl.clearColor(1, 1, 1, 1); gl.clear(gl.COLOR_BUFFER_BIT);
           const px = new Uint8Array(12).fill(7); gl.readPixels(0, 0, 1, 2, gl.RGBA, gl.UNSIGNED_BYTE, px); r.push(Array.from(px).join(' '), errs(gl));
           gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_SHORT_4_4_4_4, new Uint16Array(4)); r.push(errs(gl));
           gl.bufferData(gl.ARRAY_BUFFER, 4, gl.STATIC_DRAW); r.push(errs(gl));
           gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
           gl.bufferData(gl.ARRAY_BUFFER, null, gl.STATIC_DRAW); r.push(errs(gl));
           gl.bufferData(gl.ARRAY_BUFFER, -1, gl.STATIC_DRAW); r.push(errs(gl));
           gl.bufferData(gl.ARRAY_BUFFER, 4, 0x1234); r.push(errs(gl));
           gl.bufferData(gl.ARRAY_BUFFER, 4, 0x88E5); r.push(errs(gl));
           gl.bufferData(0x88EB, 4, gl.STATIC_DRAW); r.push(errs(gl));
           gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, new Uint8Array(4), gl.STATIC_DRAW); r.push(errs(gl));
           gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(4), gl.DYNAMIC_DRAW); r.push(errs(gl));
           return r.join(); })()",
    );
    assert_eq!(gl1, "1281,1280,1280,1282,1282,1282,255 255 255 255 7 7 7 7 255 255 255 255,0,1282,1282,1281,1281,1280,1280,1280,1282,0");
    let gl2 = ev(
        &mut p,
        "(() => { const gl = make('webgl2'); const r = [];
           gl.readPixels(0, 0, 1, 1, gl.RED, gl.UNSIGNED_BYTE, new Uint8Array(4)); r.push(errs(gl));
           gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.FLOAT, new Uint8Array(4)); r.push(errs(gl));
           gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_SHORT, new Uint16Array(4)); r.push(errs(gl));
           gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array(8), 5); r.push(errs(gl));
           gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array(8), 9); r.push(errs(gl));
           const px = new Uint8Array(8).fill(7); gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px, 4); r.push(Array.from(px).join(' '), errs(gl));
           gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, 0); r.push(errs(gl));
           gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, -1); r.push(errs(gl));
           gl.pixelStorei(gl.PACK_ROW_LENGTH, 4); gl.pixelStorei(gl.PACK_SKIP_ROWS, 1);
           gl.readPixels(0, 0, 2, 2, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array(39)); r.push(errs(gl));
           gl.readPixels(0, 0, 2, 2, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array(40)); r.push(errs(gl));
           gl.bindBuffer(gl.PIXEL_PACK_BUFFER, gl.createBuffer()); gl.bufferData(gl.PIXEL_PACK_BUFFER, 64, gl.STREAM_READ); r.push(errs(gl));
           gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array(4)); r.push(errs(gl));
           gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
           gl.bufferData(gl.ARRAY_BUFFER, new Uint8Array(8), gl.STATIC_DRAW, 9); r.push(errs(gl));
           gl.bufferData(gl.ARRAY_BUFFER, new Uint8Array(8), gl.STATIC_DRAW, 4, 5); r.push(errs(gl));
           gl.bufferData(gl.ARRAY_BUFFER, new Uint8Array(8), gl.STATIC_DRAW, 4, 4); r.push(errs(gl));
           return r.join(); })()",
    );
    // RED/UNSIGNED_BYTE Blink пропускает, ANGLE (ES 3.0 §4.3.2: не RGBA/UNSIGNED_BYTE и не
    // IMPLEMENTATION_COLOR_READ_*) — INVALID_OPERATION. Строка 4 пикселя, пропуск строки:
    // 16 + 8 + 16 = 40 байт.
    assert_eq!(gl2, "1282,1282,1282,1282,1281,7 7 7 7 0 0 0 0,0,1282,1281,1282,0,0,1282,1281,1281,0");
}

/// `texImage2D`/`texSubImage2D` из `TexImageSource` (Blink `TexImageSkImage`): данные строками
/// сверху вниз в строки текстуры снизу вверх (`UNPACK_FLIP_Y_WEBGL` — наоборот), премультипликация
/// `(c·a + 127) / 255`, `RGB` — без альфы (при выборке 1, ES 2.0 §3.7.13); чтение — `readPixels` из
/// буфера кадра с текстурой и рисование выборкой `NEAREST` по центрам текселей.
#[test]
fn texture_from_image_sources() {
    let mut p = page();
    ev(
        &mut p,
        "globalThis.texRead = (gl, t) => { const fb = gl.createFramebuffer(); gl.bindFramebuffer(gl.FRAMEBUFFER, fb);
           gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, t, 0);
           const px = new Uint8Array(16); gl.readPixels(0, 0, 2, 2, gl.RGBA, gl.UNSIGNED_BYTE, px);
           gl.bindFramebuffer(gl.FRAMEBUFFER, null); gl.deleteFramebuffer(fb); return Array.from(px).join(' '); };
         globalThis.newTex = gl => { const t = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, t);
           gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST); gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST); return t; };
         globalThis.img = () => new ImageData(new Uint8ClampedArray([255,0,0,255, 0,255,0,255, 0,0,255,255, 200,100,50,128]), 2, 2);
         globalThis.canvas2d = () => { const c = document.createElement('canvas'); c.width = 2; c.height = 2; const x = c.getContext('2d');
           x.fillStyle = '#ff0000'; x.fillRect(0, 0, 1, 1); x.fillStyle = '#00ff00'; x.fillRect(1, 0, 1, 1);
           x.fillStyle = '#0000ff'; x.fillRect(0, 1, 1, 1); x.fillStyle = '#ffffff'; x.fillRect(1, 1, 1, 1); return c; };",
    );
    for api in ["webgl", "webgl2"] {
        let out = ev(
            &mut p,
            &format!(
                "(() => {{ const gl = make('{api}'); const r = [];
                   const t = newTex(gl);
                   gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, img()); r.push(texRead(gl, t), errs(gl));
                   gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, true);
                   gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, img()); r.push(texRead(gl, t));
                   gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, false); gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, true);
                   gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, img()); r.push(texRead(gl, t));
                   gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, false);
                   gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, canvas2d()); r.push(texRead(gl, t), errs(gl));
                   gl.texSubImage2D(gl.TEXTURE_2D, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, new ImageData(new Uint8ClampedArray([9, 8, 7, 6]), 1, 1));
                   r.push(texRead(gl, t), errs(gl));
                   const src = make('{api}'); src.clearColor(1, 1, 0, 1); src.clear(src.COLOR_BUFFER_BIT);
                   gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, src.canvas); r.push(texRead(gl, t), errs(gl));
                   // RGB: выборка рисованием в холст 2×2, альфа 1.
                   gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGB, gl.RGB, gl.UNSIGNED_BYTE, img());
                   gl.canvas.width = 2; gl.canvas.height = 2; gl.viewport(0, 0, 2, 2);
                   const pr = prog(gl, VS, 'precision mediump float; uniform sampler2D t; void main(){{ gl_FragColor = texture2D(t, gl_FragCoord.xy / 2.0); }}');
                   gl.useProgram(pr); fullscreen(gl); gl.drawArrays(gl.TRIANGLES, 0, 3);
                   const px = new Uint8Array(16); gl.readPixels(0, 0, 2, 2, gl.RGBA, gl.UNSIGNED_BYTE, px); r.push(Array.from(px).join(' '), errs(gl));
                   // Ошибки: нет привязанной текстуры, img без src — INVALID_VALUE («no image»), чужой тип — TypeError.
                   gl.bindTexture(gl.TEXTURE_2D, null); gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, img()); r.push(errs(gl));
                   gl.bindTexture(gl.TEXTURE_2D, t);
                   r.push(String(gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, document.createElement('img'))), errs(gl));
                   try {{ gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, {{}}); r.push('нет исключения'); }} catch (e) {{ r.push(e.name); }}
                   gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, 0x1234, img()); r.push(errs(gl));
                   // OffscreenCanvas (долг SPEC) — перегрузка выбрана, загрузки нет.
                   try {{ r.push(String(gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, new OffscreenCanvas(1, 1))), errs(gl)); }}
                   catch (e) {{ r.push(e.name + ':' + e.message); }}
                   return r.join(); }})()"
            ),
        );
        // img без src — 1281: замер Chrome 157, 29.12.2026; Blink webgl_rendering_context_base.cc:8883
        // (`ValidateHTMLImageElement`, «no image»).
        assert_eq!(
            out,
            "255 0 0 255 0 255 0 255 0 0 255 255 200 100 50 128,0,\
             0 0 255 255 200 100 50 128 255 0 0 255 0 255 0 255,\
             255 0 0 255 0 255 0 255 0 0 255 255 100 50 25 128,\
             255 0 0 255 0 255 0 255 0 0 255 255 255 255 255 255,0,\
             255 0 0 255 0 255 0 255 0 0 255 255 9 8 7 6,0,\
             255 255 0 255 255 255 0 255 255 255 0 255 255 255 0 255,0,\
             255 0 0 255 0 255 0 255 0 0 255 255 200 100 50 255,0,\
             1282,undefined,1281,TypeError,1280,undefined,0",
            "{api}"
        );
    }
    // WebGL2: явные размеры и подпрямоугольник UNPACK_SKIP_* источника; за его пределами —
    // INVALID_OPERATION; PIXEL_UNPACK_BUFFER при источнике — INVALID_OPERATION.
    let gl2 = ev(
        &mut p,
        "(() => { const gl = make('webgl2'); const r = []; const t = newTex(gl);
           gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, 2, 2, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
           gl.pixelStorei(gl.UNPACK_SKIP_PIXELS, 1); gl.pixelStorei(gl.UNPACK_SKIP_ROWS, 1);
           gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, canvas2d()); r.push(texRead(gl, t), errs(gl));
           gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, 2, 2, 0, gl.RGBA, gl.UNSIGNED_BYTE, canvas2d()); r.push(errs(gl));
           gl.pixelStorei(gl.UNPACK_SKIP_PIXELS, 0); gl.pixelStorei(gl.UNPACK_SKIP_ROWS, 0);
           gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, 2, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE, img()); r.push(errs(gl));
           gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, 2, 2, 1, gl.RGBA, gl.UNSIGNED_BYTE, img()); r.push(errs(gl));
           gl.bindBuffer(gl.PIXEL_UNPACK_BUFFER, gl.createBuffer());
           gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, 2, 2, 0, gl.RGBA, gl.UNSIGNED_BYTE, img()); r.push(errs(gl));
           return r.join(); })()",
    );
    // `border` 1 у `ImageData` — 0: замер Chrome 157, 29.12.2026; Blink
    // webgl2_rendering_context_base.cc:1279 (`params.border = 0`, crbug.com/1313604).
    assert_eq!(gl2, "255 255 255 255 0 0 0 0 0 0 0 0 0 0 0 0,0,1282,0,0,1282");
}
