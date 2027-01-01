//! Холст WebGL как картинка (ADR 071, 072; Blink `HTMLCanvasElement::Snapshot`,
//! `WebGLRenderingContextBase::PaintRenderingResultsToSnapshot`, `ClearIfComposited`): `toDataURL`,
//! `toBlob` и источник `drawImage` — буфер рисования ANGLE со строками сверху вниз; после
//! композиции кадра без `preserveDrawingBuffer` буфер очищается перед следующим чтением.
//!
//! Ожидаемое выводится без новых снимков Chrome: пиксели сцены треугольника — те, sha256 которых
//! записан Chrome 157 (`triangle.json`), PNG — кодер `gfx` (как у Chrome, ADR 069) над этими
//! пикселями, перевёрнутыми по вертикали (сцена непрозрачна: снятие премультипликации их не меняет).
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

use super::webgl_triangle::{CHROME, angle_webgl2, string_of, swiftshader_profile, value_of};

const LIMITS: RunLimits = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(1) };

fn page() -> Page {
    angle_webgl2();
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        profile: Some(Arc::new(swiftshader_profile())),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body>", opts).expect("загрузка");
    p.run_until_idle(LIMITS);
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Сцена `triangle.html` в функции `draw(gl)` и `pixels(gl)` (`readPixels` всего холста 64×64).
const DRAW: &str = "
globalThis.draw = gl => {
  const vs = gl.createShader(gl.VERTEX_SHADER);
  gl.shaderSource(vs, 'attribute vec2 p; attribute vec3 c; varying vec3 v; void main(){ v = c; gl_Position = vec4(p, 0.0, 1.0); }');
  gl.compileShader(vs);
  const fs = gl.createShader(gl.FRAGMENT_SHADER);
  gl.shaderSource(fs, 'precision mediump float; varying vec3 v; void main(){ gl_FragColor = vec4(v, 1.0); }');
  gl.compileShader(fs);
  const pr = gl.createProgram(); gl.attachShader(pr, vs); gl.attachShader(pr, fs);
  gl.bindAttribLocation(pr, 0, 'p'); gl.bindAttribLocation(pr, 1, 'c');
  gl.linkProgram(pr); gl.useProgram(pr);
  const b = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, b);
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-0.8,-0.7, 1,0,0,  0.9,-0.3, 0,1,0,  -0.1,0.85, 0,0,1]), gl.STATIC_DRAW);
  gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 20, 0);
  gl.enableVertexAttribArray(1); gl.vertexAttribPointer(1, 3, gl.FLOAT, false, 20, 8);
  gl.viewport(0, 0, 64, 64);
  gl.clearColor(0.2, 0.3, 0.4, 1.0); gl.clear(gl.COLOR_BUFFER_BIT);
  gl.drawArrays(gl.TRIANGLES, 0, 3);
};
globalThis.pixels = gl => { const px = new Uint8Array(64 * 64 * 4); gl.readPixels(0, 0, 64, 64, gl.RGBA, gl.UNSIGNED_BYTE, px); return px; };
globalThis.make = (api, attrs) => { const c = document.createElement('canvas'); c.width = 64; c.height = 64; return [c, c.getContext(api, attrs)]; };
";

fn base64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in b.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            s.push(if i <= c.len() { T[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    s
}

/// `data:` PNG пикселей `px` (строки снизу вверх, как `readPixels`) 64×64.
fn png_url_of_gl_rows(px: &[u8]) -> String {
    let pixels = untra_gfx::Pixels::new(64, 64, flip(px)).expect("пиксели");
    format!("data:image/png;base64,{}", base64(&untra_gfx::encode_canvas_png(&pixels).expect("PNG")))
}

/// Строки 64×64 RGBA в обратном порядке.
fn flip(px: &[u8]) -> Vec<u8> {
    px.as_chunks::<{ 64 * 4 }>().0.iter().rev().flatten().copied().collect()
}

fn bytes(s: &str) -> Vec<u8> {
    s.split(',').map(|x| x.parse().unwrap_or_else(|_| panic!("байт: {x}"))).collect()
}

/// `toDataURL` сцены треугольника (WebGL1/2 × antialias) — PNG пикселей, sha256 которых снял
/// Chrome; `toBlob` — те же байты; `drawImage` холста WebGL в 2D даёт те же пиксели сверху вниз.
#[test]
fn snapshot_is_drawing_buffer() {
    let mut p = page();
    ev(&mut p, DRAW);
    for (api, aa, key) in [("webgl", false, "webgl"), ("webgl", true, "webgl_aa"), ("webgl2", false, "webgl2"), ("webgl2", true, "webgl2_aa")] {
        let want_hash = string_of(value_of(CHROME, key), "hash").trim_matches('"').to_string();
        ev(
            &mut p,
            &format!(
                "(async () => {{
                   const [c, gl] = make('{api}', {{antialias: {aa}}}); draw(gl);
                   const url = c.toDataURL(); const px = pixels(gl);
                   const blob = await new Promise(r => c.toBlob(r));
                   const fromBlob = new Uint8Array(await blob.arrayBuffer());
                   const fromUrl = Uint8Array.from(atob(url.slice(22)), ch => ch.charCodeAt(0));
                   const c2 = document.createElement('canvas'); c2.width = 64; c2.height = 64;
                   const g = c2.getContext('2d'); g.drawImage(c, 0, 0);
                   const img = g.getImageData(0, 0, 64, 64).data;
                   const h = new Uint8Array(await crypto.subtle.digest('SHA-256', px));
                   globalThis.out = [Array.from(h, x => x.toString(16).padStart(2, '0')).join(''), url, Array.from(px).join(),
                     blob.type, fromBlob.length === fromUrl.length && fromBlob.every((b, i) => b === fromUrl[i]),
                     Array.from(img).join(), gl.getError()];
                 }})()"
            ),
        );
        p.run_until_idle(LIMITS);
        let hash = ev(&mut p, "out[0]");
        assert_eq!(hash, want_hash, "{key}: пиксели сцены не те, что у Chrome");
        let px = bytes(&ev(&mut p, "out[2]"));
        assert_eq!(ev(&mut p, "out[1]"), png_url_of_gl_rows(&px), "{key}: toDataURL");
        assert_eq!(ev(&mut p, "[out[3], out[4], out[6]].join()"), "image/png,true,0", "{key}: toBlob");
        assert_eq!(bytes(&ev(&mut p, "out[5]")), flip(&px), "{key}: drawImage");
    }
}

/// Композиция кадра (холст в документе, есть бокс): без `preserveDrawingBuffer` буфер после
/// показа очищается перед чтением — `toDataURL` равен пустому холсту того же размера, `readPixels`
/// — нули; с `preserveDrawingBuffer` — сцена. Холст вне документа и `display: none` не
/// композируются — сцена остаётся.
#[test]
fn composite_clears_unless_preserved() {
    let mut p = page();
    ev(&mut p, DRAW);
    ev(
        &mut p,
        "globalThis.cases = {};
         for (const [name, attrs, attach] of [['discard', {}, 'body'], ['preserve', {preserveDrawingBuffer: true}, 'body'],
                                            ['detached', {}, null], ['hidden', {}, 'hidden']]) {
           const [c, gl] = make('webgl', attrs); draw(gl);
           if (attach === 'body') document.body.append(c);
           if (attach === 'hidden') { c.style.display = 'none'; document.body.append(c); }
           cases[name] = [c, gl, c.toDataURL()];
         }
         const blank = document.createElement('canvas'); blank.width = 64; blank.height = 64;
         globalThis.blankUrl = blank.toDataURL();
         globalThis.frames = 0; requestAnimationFrame(() => requestAnimationFrame(() => frames = 2));",
    );
    p.run_until_idle(LIMITS);
    assert_eq!(ev(&mut p, "frames"), "2");
    let state = |p: &mut Page, name: &str| {
        ev(
            p,
            &format!(
                "(() => {{ const [c, gl, before] = cases['{name}']; const url = c.toDataURL(); const px = pixels(gl);
                   return [url === before, url === blankUrl, px.every(v => v === 0), gl.getError()].join(); }})()"
            ),
        )
    };
    assert_eq!(state(&mut p, "discard"), "false,true,true,0");
    assert_eq!(state(&mut p, "preserve"), "true,false,false,0");
    assert_eq!(state(&mut p, "detached"), "true,false,false,0");
    assert_eq!(state(&mut p, "hidden"), "true,false,false,0");
}

/// Атрибуты контекста (Blink `DrawingBuffer`, `getContextAttributes`): `alpha: false` — буфер RGB
/// (`ALPHA_BITS` 0, чтение и снимок дают альфу 255); `depth`/`stencil` — буфер есть только у
/// запрошенного (без него тест проходит всегда, ES 2.0 §4.1.5–6); `premultipliedAlpha: false` —
/// снимок без снятия премультипликации; `getContextAttributes` — запрошенное с поправкой Blink.
#[test]
fn context_attributes() {
    let mut p = page();
    ev(&mut p, DRAW);
    for api in ["webgl", "webgl2"] {
        for aa in [false, true] {
            let px = ev(
                &mut p,
                &format!(
                    "(() => {{ const [c, gl] = make('{api}', {{ alpha: false, antialias: {aa} }}); gl.clearColor(1, 0, 0, 0.5);
                       gl.clear(gl.COLOR_BUFFER_BIT); globalThis.opaque = c;
                       return [Array.from(pixels(gl)).join(), gl.getParameter(gl.ALPHA_BITS), gl.getContextAttributes().alpha,
                         gl.getContextAttributes().antialias, gl.getError()].join(';'); }})()"
                ),
            );
            let red: Vec<u8> = [255, 0, 0, 255].repeat(64 * 64);
            let want = red.iter().map(u8::to_string).collect::<Vec<_>>().join(",");
            assert_eq!(px, format!("{want};0;false;{aa};0"), "{api} aa={aa}: alpha:false");
            assert_eq!(ev(&mut p, "opaque.toDataURL()"), png_url_of_gl_rows(&red), "{api} aa={aa}: снимок alpha:false");
        }
        let defaults = ev(&mut p, &format!("JSON.stringify(make('{api}')[1].getContextAttributes())"));
        assert_eq!(
            defaults,
            "{\"alpha\":true,\"antialias\":true,\"depth\":true,\"desynchronized\":false,\"failIfMajorPerformanceCaveat\":false,\
             \"powerPreference\":\"default\",\"premultipliedAlpha\":true,\"preserveDrawingBuffer\":false,\"stencil\":false,\
             \"xrCompatible\":false}",
            "{api}: атрибуты по умолчанию"
        );
        let custom = ev(
            &mut p,
            &format!(
                "JSON.stringify(make('{api}', {{ alpha: false, depth: false, stencil: true, antialias: false, premultipliedAlpha: false,
                   preserveDrawingBuffer: true, powerPreference: 'low-power' }})[1].getContextAttributes())"
            ),
        );
        assert_eq!(
            custom,
            "{\"alpha\":false,\"antialias\":false,\"depth\":false,\"desynchronized\":false,\"failIfMajorPerformanceCaveat\":false,\
             \"powerPreference\":\"low-power\",\"premultipliedAlpha\":false,\"preserveDrawingBuffer\":true,\"stencil\":true,\
             \"xrCompatible\":false}",
            "{api}: заданные атрибуты"
        );
        // Тесты глубины и трафарета: «никогда» отбрасывает фрагмент, только если буфер есть.
        let tests = ev(
            &mut p,
            &format!(
                "(() => {{ const out = [];
                   for (const attrs of [{{}}, {{ depth: false }}, {{ stencil: true }}, {{ depth: false, stencil: false }}]) {{
                     const [c, gl] = make('{api}', attrs); const bits = [gl.getParameter(gl.DEPTH_BITS), gl.getParameter(gl.STENCIL_BITS)];
                     const vs = gl.createShader(gl.VERTEX_SHADER); gl.shaderSource(vs, 'attribute vec2 p; void main(){{ gl_Position = vec4(p, 0.5, 1.0); }}'); gl.compileShader(vs);
                     const fs = gl.createShader(gl.FRAGMENT_SHADER); gl.shaderSource(fs, 'precision mediump float; void main(){{ gl_FragColor = vec4(0.0, 1.0, 0.0, 1.0); }}'); gl.compileShader(fs);
                     const pr = gl.createProgram(); gl.attachShader(pr, vs); gl.attachShader(pr, fs); gl.bindAttribLocation(pr, 0, 'p'); gl.linkProgram(pr); gl.useProgram(pr);
                     gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer()); gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1,-1, 3,-1, -1,3]), gl.STATIC_DRAW);
                     gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
                     const draw = () => {{ gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT | gl.STENCIL_BUFFER_BIT); gl.drawArrays(gl.TRIANGLES, 0, 3); return pixels(gl)[1]; }};
                     gl.enable(gl.DEPTH_TEST); gl.depthFunc(gl.NEVER); const d = draw(); gl.disable(gl.DEPTH_TEST);
                     gl.enable(gl.STENCIL_TEST); gl.stencilFunc(gl.NEVER, 0, 0xFF); const s = draw();
                     out.push([...bits, d, s, gl.getError()].join(' '));
                   }}
                   return out.join(); }})()"
            ),
        );
        assert_eq!(tests, "24 0 0 255 0,0 0 255 255 0,24 8 0 0 0,0 0 255 255 0", "{api}: глубина и трафарет");
    }
    // premultipliedAlpha: false — байты буфера в PNG как есть; true — снятие премультипликации.
    let px = |premul: bool| {
        let rgba: Vec<u8> = if premul { [255, 0, 0, 128] } else { [128, 0, 0, 128] }.repeat(64 * 64);
        png_url_of_gl_rows(&rgba)
    };
    for premul in [false, true] {
        let url = ev(
            &mut p,
            &format!(
                "(() => {{ const [c, gl] = make('webgl', {{ premultipliedAlpha: {premul} }}); gl.clearColor(0.5, 0, 0, 0.5);
                   gl.clear(gl.COLOR_BUFFER_BIT); return c.toDataURL(); }})()"
            ),
        );
        assert_eq!(url, px(premul), "premultipliedAlpha: {premul}");
    }
}

/// Разрешение мультисэмпла не обрезается ножницами страницы (Blink выключает `SCISSOR_TEST` на
/// время blit): при включённых ножницах `readPixels` и `toDataURL` дают весь кадр — зелёный, кроме
/// пикселя (0, 0), очищенного красным под ножницами; ножницы страницы остаются включёнными.
#[test]
fn resolve_ignores_page_scissor() {
    let mut p = page();
    ev(&mut p, DRAW);
    let mut want: Vec<u8> = [0, 255, 0, 255].repeat(64 * 64);
    want[..4].copy_from_slice(&[255, 0, 0, 255]);
    for api in ["webgl", "webgl2"] {
        let out = ev(
            &mut p,
            &format!(
                "(() => {{ const [c, gl] = make('{api}', {{ antialias: true, preserveDrawingBuffer: true }}); globalThis.sc = c;
                   gl.clearColor(0, 1, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT);
                   gl.enable(gl.SCISSOR_TEST); gl.scissor(0, 0, 1, 1); gl.clearColor(1, 0, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT);
                   return [Array.from(pixels(gl)).join(), gl.isEnabled(gl.SCISSOR_TEST), Array.from(gl.getParameter(gl.SCISSOR_BOX)).join(' '),
                     gl.getContextAttributes().antialias, gl.getError()].join(';'); }})()"
            ),
        );
        let px = want.iter().map(u8::to_string).collect::<Vec<_>>().join(",");
        assert_eq!(out, format!("{px};true;0 0 1 1;true;0"), "{api}: readPixels");
        assert_eq!(ev(&mut p, "sc.toDataURL()"), png_url_of_gl_rows(&want), "{api}: toDataURL");
    }
}

/// Буфер рисования меньше холста (сторона ограничена `MAX_TEXTURE_SIZE`): `drawImage` берёт размер
/// источника у холста (`HTMLCanvasElement::ElementSize`), исходный прямоугольник обрезает по картинке, не
/// меняя приёмник (`StaticBitmapImage::DrawHelper`); `toDataURL` — размер буфера.
/// Итог сверен с Chrome 157.0.8103.78.
#[test]
fn reduced_drawing_buffer_as_source() {
    use super::webgl_api::{ev, page};
    let mut p = page();
    let out = ev(
        &mut p,
        "(() => { const c = document.createElement('canvas'); c.width = 10000; c.height = 1; const g = c.getContext('webgl', { preserveDrawingBuffer: true });
           const half = g.drawingBufferWidth / 2; const r = [half];
           g.enable(g.SCISSOR_TEST); g.clearColor(1, 0, 0, 1); g.scissor(0, 0, half, 1); g.clear(g.COLOR_BUFFER_BIT);
           g.clearColor(0, 0, 1, 1); g.scissor(half, 0, half, 1); g.clear(g.COLOR_BUFFER_BIT);
           const runs = (...a) => { const d = document.createElement('canvas'); d.width = 11000; d.height = 1; const x = d.getContext('2d'); x.imageSmoothingEnabled = false;
             x.drawImage(c, ...a); const p = x.getImageData(0, 0, 11000, 1).data, o = []; let last = '';
             for (let i = 0; i < 11000; i++) { const k = p.slice(i * 4, i * 4 + 4).join('/'); if (k !== last) o.push(i + '=' + (last = k)); } return o.join(' '); };
           r.push(runs(0, 0), runs(0, 0, 100, 1), runs(5000, 0, 5000, 1, 0, 0, 100, 1), runs(9000, 0, 1000, 1, 0, 0, 100, 1), runs(0, 0, half, 1, 0, 0, 100, 1));
           const png = atob(c.toDataURL().split(',')[1]), u32 = at => [0, 1, 2, 3].reduce((n, i) => n * 256 + png.charCodeAt(at + i), 0);
           r.push(u32(16) + 'x' + u32(20)); return r.join(); })()",
    );
    let (red, blue, none) = ("255/0/0/255", "0/0/255/255", "0/0/0/0");
    assert_eq!(
        out,
        format!("4096,0={red} 5000={blue} 10000={none},0={red} 50={blue} 100={none},0={blue} 100={none},0={none},0={red} 100={none},8192x1")
    );
}
