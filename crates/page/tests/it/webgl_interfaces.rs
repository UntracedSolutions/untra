//! Глобальные интерфейсы WebGL без контекста (ADR 072): глобалы, константы на конструкторе и
//! прототипе, `Illegal constructor`, `Illegal invocation` на чужом `this`, `getContext('webgl') === null`.
//! Значения констант — `modules/webgl/*.idl` Chromium 157.
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load() -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><canvas id=c></canvas>", opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_millis(0) });
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn globals_and_constants() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "const names = ['WebGLRenderingContext','WebGL2RenderingContext','WebGLObject','WebGLActiveInfo','WebGLBuffer',
               'WebGLContextEvent','WebGLFramebuffer','WebGLProgram','WebGLQuery','WebGLRenderbuffer','WebGLSampler',
               'WebGLShader','WebGLShaderPrecisionFormat','WebGLSync','WebGLTexture','WebGLTransformFeedback',
               'WebGLUniformLocation','WebGLVertexArrayObject'];
             const miss = names.filter(n => typeof globalThis[n] !== 'function' || globalThis[n].name !== n);
             const g1 = WebGLRenderingContext, g2 = WebGL2RenderingContext;
             JSON.stringify([miss, g1.ARRAY_BUFFER, g1.prototype.ARRAY_BUFFER, g1.TRIANGLES, g1.DEPTH_BUFFER_BIT,
               g2.TEXTURE_3D, g2.prototype.UNIFORM_BUFFER, g2.COLOR, g2.prototype.TRANSFORM_FEEDBACK,
               Object.getPrototypeOf(WebGLBuffer) === WebGLObject, Object.getPrototypeOf(WebGLContextEvent) === Event,
               typeof WebGLRenderingContext.prototype.getParameter, WebGLRenderingContext.prototype.getParameter.length,
               WebGLRenderingContext.prototype.bufferData.length, WebGL2RenderingContext.prototype.getParameter.length])"
        ),
        "[[],34962,34962,4,256,32879,35345,6144,36386,true,true,\"function\",1,3,1]"
    );
}

#[test]
fn no_instances() {
    let mut p = load();
    assert_eq!(
        ev(
            &mut p,
            "const out = [];
             const run = f => { try { f(); out.push('нет'); } catch (e) { out.push(e.constructor.name + ': ' + e.message); } };
             run(() => new WebGLBuffer());
             run(() => new WebGLRenderingContext());
             run(() => WebGLRenderingContext.prototype.getError.call({}));
             run(() => Object.getOwnPropertyDescriptor(WebGLShaderPrecisionFormat.prototype, 'precision').get.call({}));
             const c = document.getElementById('c');
             out.push(String(c.getContext('webgl')), String(c.getContext('webgl2')), String(c.getContext('experimental-webgl')));
             out.join('\\n')"
        ),
        "TypeError: Failed to construct 'WebGLBuffer': Illegal constructor\n\
         TypeError: Failed to construct 'WebGLRenderingContext': Illegal constructor\n\
         TypeError: Illegal invocation\n\
         TypeError: Illegal invocation\nnull\nnull\nnull"
    );
}
