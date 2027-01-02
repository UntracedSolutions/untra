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

/// `restoreContext()` (`ForceRestoreContext`, `MaybeRestoreContext`): без `preventDefault` и у живого контекста —
/// `INVALID_OPERATION`; с ним — отдельной задачей новый контекст с начальным состоянием и `webglcontextrestored`.
/// Объекты до потери восстановленному контексту чужие, расширения — новые.
#[test]
fn page_restores_the_context() {
    let mut p = page();
    ev(&mut p, LIB);
    ev(
        &mut p,
        "const c = document.createElement('canvas'); c.width = c.height = 4; const g = c.getContext('webgl', {alpha: false});
         const lose = g.getExtension('WEBGL_lose_context'), vao = g.getExtension('OES_vertex_array_object'); let keep = false;
         c.addEventListener('webglcontextlost', e => { log.push('lost'); if (keep) e.preventDefault() });
         c.addEventListener('webglcontextrestored', e => log.push('restored:' + e.cancelable + g.isContextLost()));
         const tex = g.createTexture(); g.bindTexture(g.TEXTURE_2D, tex); g.enable(g.BLEND)",
    );
    assert_eq!(ev(&mut p, "lose.restoreContext(); [g.getError(), g.getError()].join()"), "1282,0", "живой контекст");
    ev(&mut p, "lose.loseContext()");
    idle(&mut p);
    assert_eq!(ev(&mut p, "g.getError(); lose.restoreContext(); [g.getError(), g.isContextLost(), log].join()"), "1282,true,lost", "без preventDefault");
    drop(p);

    let mut p = page();
    ev(&mut p, LIB);
    ev(
        &mut p,
        "const c = document.createElement('canvas'); c.width = c.height = 4; const g = c.getContext('webgl', {alpha: false});
         const lose = g.getExtension('WEBGL_lose_context'), vao = g.getExtension('OES_vertex_array_object');
         c.addEventListener('webglcontextlost', e => { log.push('lost'); e.preventDefault() });
         c.addEventListener('webglcontextrestored', e => log.push('restored:' + e.cancelable + g.isContextLost()));
         const tex = g.createTexture(); g.bindTexture(g.TEXTURE_2D, tex); g.enable(g.BLEND); lose.loseContext()",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "g.getError(); c.width = 6; lose.restoreContext(); [g.isContextLost(), log].join()"), "true,lost", "восстановление — задачей");
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "lost,restored:truefalse");
    let state = "[g.getParameter(g.TEXTURE_BINDING_2D), g.isEnabled(g.BLEND), g.drawingBufferWidth, g.getContextAttributes().alpha, g.isTexture(tex), g.getError()].join()";
    assert_eq!(ev(&mut p, state), ",false,6,false,false,0");
    assert_eq!(ev(&mut p, "g.bindTexture(g.TEXTURE_2D, tex); g.getError()"), "1282", "объект до потери");
    assert_eq!(
        ev(&mut p, "[g.getExtension('WEBGL_lose_context') === lose, g.getExtension('OES_vertex_array_object') === vao].join()"),
        "true,false"
    );
    let drawn = "(() => { const t = g.createTexture(); g.bindTexture(g.TEXTURE_2D, t); g.clearColor(1, 0, 0, 1); g.clear(g.COLOR_BUFFER_BIT);
        const px = new Uint8Array(4); g.readPixels(1, 1, 1, 1, g.RGBA, g.UNSIGNED_BYTE, px); return [px, g.isTexture(t), g.getError()].join() })()";
    assert_eq!(ev(&mut p, drawn), "255,0,0,255,true,0");
}

/// `RestoreEvictedContext`: собран один из живых — возвращается вытесненный раньше всех, если его `webglcontextlost`
/// отменено; не отменено — из списка он выбывает, и очередь следующего.
#[test]
fn evicted_context_returns_when_another_is_collected() {
    let mut p = page();
    ev(&mut p, LIB);
    ev(
        &mut p,
        "globalThis.a = many(18, 'webgl'); [0, 1, 2].forEach(i => { const c = a[i].canvas;
           if (i) c.addEventListener('webglcontextlost', e => e.preventDefault()); c.addEventListener('webglcontextrestored', () => log.push('back' + i)); }); 0",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "[lost(a), log].join()"), "0 1,0:true,1:true");
    p.collect_garbage_precise();
    idle(&mut p);
    assert_eq!(ev(&mut p, "lost(a)"), "0 1", "места нет");
    ev(&mut p, "a.pop(); 0");
    p.collect_garbage_precise();
    idle(&mut p);
    assert_eq!(ev(&mut p, "[lost(a), log].join()"), "0,0:true,1:true,back1");
    ev(&mut p, "a.pop(); 0");
    p.collect_garbage_precise();
    idle(&mut p);
    assert_eq!(ev(&mut p, "[lost(a), log].join()"), "0,0:true,1:true,back1", "без preventDefault не возвращается");
}

/// Восстановленный страницей контекст занимает место (`InitializeNewContext` → `ActivateContext`): живых снова не больше
/// предела.
#[test]
fn restored_context_counts_towards_the_limit() {
    let mut p = page();
    ev(&mut p, LIB);
    ev(
        &mut p,
        "globalThis.a = many(1, 'webgl'); a[0].canvas.addEventListener('webglcontextlost', e => e.preventDefault());
         globalThis.x = a[0].getExtension('WEBGL_lose_context'); x.loseContext(); a.push(...many(16, 'webgl')); 0",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "x.restoreContext(); lost(a)"), "0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "lost(a)"), "1");
}
