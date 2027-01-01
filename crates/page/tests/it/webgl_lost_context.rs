//! Потеря контекста WebGL без участия страницы: предел живых контекстов
//! (`modules/webgl/webgl_rendering_context_base.cc`, `ActivateContext`, `ForciblyLoseOldestContext`) и
//! отказ выделения буфера рисования. Число 16 и действия, продлевающие жизнь контексту, сняты с
//! Chrome 157.0.8103.78 (`max_active_webgl_contexts` задаёт `content/`); остальное — из кода Blink.
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{Page, RunLimits};

use super::webgl_api::{ev, page};

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(1) });
}

const LIB: &str = "
globalThis.log = [];
globalThis.many = (n, api, doc) => Array.from({ length: n }, (_, i) => { const c = (doc || document).createElement('canvas'); c.width = c.height = 4;
  const g = c.getContext(api || (i % 2 ? 'webgl' : 'webgl2')); c.addEventListener('webglcontextlost', e => log.push(i + ':' + e.cancelable)); return g; });
globalThis.lost = a => a.flatMap((g, i) => g.isContextLost() ? [i] : []).join(' ') || '-';
";

/// Двадцать контекстов: четыре старейших потеряны сразу, события — позже задачами, по предупреждению
/// в консоль на каждый; ошибка `CONTEXT_LOST_WEBGL` — один раз.
#[test]
fn oldest_context_is_evicted() {
    let mut p = page();
    ev(&mut p, LIB);
    assert_eq!(ev(&mut p, "globalThis.a = many(20); [lost(a), log.length, a[0].getError(), a[0].getError(), a[19].getError()].join()"), "0 1 2 3,0,37442,0,0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "0:true,1:true,2:true,3:true");
    let warnings: Vec<_> = p.console_log().into_iter().filter(|m| m.source == Some("rendering")).map(|m| (m.level, m.text)).collect();
    assert_eq!(warnings, vec![("warning", "WARNING: Too many active WebGL contexts. Oldest context will be lost.".to_string()); 4]);
    // Потерянные места не занимают.
    assert_eq!(ev(&mut p, "a[5].getExtension('WEBGL_lose_context').loseContext(); many(1); lost(a)"), "0 1 2 3 5");
}

/// `OldestContext` — наименьший номер последнего `Flush`: его двигают `flush`, `finish` и снимок буфера
/// рисования, рисование и чтение — нет. Набор общий у кадров одного сайта.
#[test]
fn oldest_is_by_last_flush() {
    let mut p = page();
    ev(&mut p, LIB);
    for (op, want) in [
        ("0", "0"),
        ("g.clear(g.COLOR_BUFFER_BIT); g.readPixels(0, 0, 1, 1, g.RGBA, g.UNSIGNED_BYTE, new Uint8Array(4)); g.getParameter(g.VIEWPORT)", "0"),
        ("g.flush()", "1"),
        ("g.finish()", "1"),
        ("g.canvas.toDataURL()", "1"),
        ("document.createElement('canvas').getContext('2d').drawImage(g.canvas, 0, 0)", "1"),
    ] {
        // Прежние контексты теряются намеренно: предел считает только живые.
        let src = format!(
            "(() => {{ (globalThis.prev || []).forEach(g => g.isContextLost() || g.getExtension('WEBGL_lose_context').loseContext());
               const a = many(16, 'webgl'), g = a[0]; {op}; const x = many(1, 'webgl'); globalThis.prev = [...a, ...x]; return lost(a); }})()"
        );
        assert_eq!(ev(&mut p, &src), want, "{op}");
    }
    let frame = "(() => { prev.forEach(g => g.isContextLost() || g.getExtension('WEBGL_lose_context').loseContext());
        const f = document.createElement('iframe'); document.body.append(f); const a = many(16, 'webgl'); many(3, 'webgl', f.contentDocument); return lost(a); })()";
    assert_eq!(ev(&mut p, frame), "0 1 2");
}

/// Буфер рисования при смене размера не выделился (`Reshape`): контекст потерян, `isContextLost()` —
/// сразу, `webglcontextlost` — задачей, дальше холст — прозрачная картинка.
#[test]
fn failed_resize_loses_context() {
    let mut p = page();
    ev(&mut p, LIB);
    ev(&mut p, "globalThis.a = many(1, 'webgl')");
    untra_dom::fail_webgl_allocation_for_testing(true);
    let out = ev(&mut p, "const c = a[0].canvas; c.width = 20; [a[0].isContextLost(), log.length, a[0].getError(), a[0].getError(), a[0].drawingBufferWidth, c.width].join()");
    untra_dom::fail_webgl_allocation_for_testing(false);
    assert_eq!(out, "true,0,37442,0,0,20");
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "0:true");
    // Повторная смена размера потерянного — без события.
    ev(&mut p, "c.width = 30");
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join() + c.toDataURL().startsWith('data:image/png')"), "0:truetrue");
}
