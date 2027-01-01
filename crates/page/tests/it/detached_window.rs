//! Окно, чей кадр ушёл. Навигация: прежнее окно в событиях — `null` (Blink `DOMWindow::Wrap`,
//! core/frame/dom_window.cc:248). Удаление `iframe`: прежний `WindowProxy` (обёртка остаётся,
//! `LocalWindowProxy::DisposeContext`). Ожидания сверены с Chrome 157. Падение процесса —
//! `untra-cli`, `detached_window.rs`.
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load(html: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 2000, max_time: Duration::from_secs(5) });
    p
}

/// Страница с `iframe`: `before(w)` — после первого `load` (окно `w`), затем `step`
/// (навигация или удаление), затем `after()`; ответ — `result`.
fn scenario(step: &str, before: &str, after: &str) -> String {
    let next = if step == "remove" { "f.remove(); done()" } else { "f.srcdoc = '<p>2'" };
    let html = format!(
        "<!DOCTYPE html><body><iframe id=f srcdoc='<p>1'></iframe><script>
        var result = 'не дошло', n = 0, keep = {{}};
        function kind(v) {{ return v === null ? 'null' : v === undefined ? 'undefined' : v === keep.w ? 'proxy' : v === window ? 'top' : 'другое'; }}
        function done() {{ try {{ result = (() => {{ {after} }})(); }} catch (e) {{ result = e.name + ': ' + e.message; }} }}
        f.onload = () => {{ n++; if (n == 1) {{ const w = keep.w = f.contentWindow; keep.f = f; keep.doc = f.contentDocument; {before}; {next}; }} else if (n == 2) done(); }};
        </script>"
    );
    load(&html).evaluate("String(result)").expect("result")
}

/// События с окном внутри: `view`, `relatedTarget`, `source`, `target`.
const EVENTS: &str = "keep.view = new UIEvent('x', { view: w });
    keep.mouse = new MouseEvent('x', { view: w, relatedTarget: w });
    keep.focus = new FocusEvent('x', { relatedTarget: w });
    keep.msg = new MessageEvent('x', { source: w });
    keep.sent = new Event('x'); w.dispatchEvent(keep.sent)";
const READ: &str = "return [keep.view.view, keep.mouse.view, keep.mouse.relatedTarget, keep.focus.relatedTarget, keep.msg.source, keep.sent.target, keep.sent.currentTarget].map(kind).join()";

#[test]
fn events_give_null_after_navigation() {
    assert_eq!(scenario("navigate", EVENTS, READ), "null,null,null,null,null,null,null");
}

#[test]
fn events_keep_proxy_after_removal() {
    assert_eq!(scenario("remove", EVENTS, READ), "proxy,proxy,proxy,proxy,proxy,proxy,null");
}

/// Окно с кадром те же события отдают как есть.
#[test]
fn events_give_proxy_while_framed() {
    assert_eq!(scenario("remove", &format!("{EVENTS}; keep.live = (() => {{ {READ} }})()"), "return keep.live"), "proxy,proxy,proxy,proxy,proxy,proxy,null");
}

/// `composedPath` после рассылки пуст, во время неё окно — прокси.
#[test]
fn composed_path() {
    let before = "const e = new Event('x'); w.addEventListener('x', e => keep.path = e.composedPath().map(kind).join()); w.dispatchEvent(e); keep.e = e";
    let after = "return [keep.path, keep.e.composedPath().length].join()";
    assert_eq!(scenario("navigate", before, after), "proxy,0");
    assert_eq!(scenario("remove", before, after), "proxy,0");
}

/// Навигация: прежний документ без окна, прокси кадра — у нового окна.
#[test]
fn window_paths_after_navigation() {
    let after = "const w = keep.w; return [kind(keep.doc.defaultView), kind(f.contentWindow), kind(frames[0]), w.closed, kind(w.window), kind(w.self), kind(w.frames), kind(w.parent), kind(w.top), kind(w.opener), w.document === f.contentDocument].join()";
    assert_eq!(scenario("navigate", "", after), "null,proxy,proxy,false,proxy,proxy,proxy,top,top,null,true");
}

/// Удаление: удержанный прокси жив, `closed`, родителя нет.
#[test]
fn window_paths_after_removal() {
    let after = "const w = keep.w; return [kind(keep.doc.defaultView), kind(keep.f.contentWindow), kind(frames[0]), w.closed, kind(w.window), kind(w.self), kind(w.frames), kind(w.parent), kind(w.top), kind(w.opener)].join()";
    assert_eq!(scenario("remove", "", after), "null,null,undefined,true,proxy,proxy,proxy,null,null,null");
}

/// `MessageEvent.source` настоящего `postMessage`: кадр-отправитель удалён до чтения.
#[test]
fn posted_message_source() {
    let before = "addEventListener('message', e => { keep.msg = e; keep.live = kind(e.source); f.remove(); result = [keep.live, kind(e.source)].join(); });
        const s = keep.doc.createElement('script'); s.textContent = 'parent.postMessage(1, \"*\")'; keep.doc.body.append(s); return";
    assert_eq!(scenario("remove", before, ""), "proxy,proxy");
}

/// `dispatchEvent` на узле документа, чей кадр ушёл: `false` без слушателей (Blink
/// `EventTarget::dispatchEventForBindings` — контекста исполнения нет).
#[test]
fn old_document_does_not_dispatch() {
    let after = "keep.n = 0; keep.w.addEventListener('x', () => keep.n++); keep.doc.addEventListener('x', () => keep.n += 10);
        const ok = keep.doc.body.dispatchEvent(new Event('x', { bubbles: true })); return [ok, keep.n].join()";
    assert_eq!(scenario("navigate", "", after), "false,0");
    assert_eq!(scenario("remove", "", after), "false,0");
}

/// Документы без окна рассылают: контекст исполнения у них — окно создателя.
#[test]
fn windowless_documents_dispatch() {
    let after = "const t = document.createElement('template'); t.innerHTML = '<p>';
        const docs = { html: document.implementation.createHTMLDocument(''), xml: document.implementation.createDocument(null, 'a'), parsed: new DOMParser().parseFromString('<p>', 'text/html'), made: new Document(), clone: document.cloneNode(false), template: t.content.ownerDocument };
        const out = []; for (const k in docs) { let n = 0; const d = docs[k]; d.addEventListener('x', () => n++); const el = d.createElement('i'); el.addEventListener('x', () => n += 10);
            out.push([k, d.dispatchEvent(new Event('x')), el.dispatchEvent(new Event('x')), n].join(':')); }
        let m = 0; const p = t.content.firstChild; p.addEventListener('x', () => m++); out.push(p.dispatchEvent(new Event('x')) + ':' + m); return out.join()";
    assert_eq!(scenario("remove", "", after), "html:true:true:11,xml:true:true:11,parsed:true:true:11,made:true:true:11,clone:true:true:11,template:true:true:11,true:1");
}

/// Документ, созданный документом кадра до его ухода, рассылку начинает (`dispatchEvent` — `true`),
/// но слушателей другого окна не зовёт (Blink `JSBasedEventListener::Invoke`: `ToScriptState`
/// контекста цели — снятого окна — пуст); созданный после ухода контекста исполнения не получает.
#[test]
fn documents_made_by_old_document() {
    let before = "keep.made = keep.doc.implementation.createHTMLDocument('')";
    let after = "const late = keep.doc.implementation.createHTMLDocument(''); return [keep.made, late].map(d => { let n = 0; d.body.addEventListener('x', () => n++); return d.body.dispatchEvent(new Event('x')) + ':' + n; }).join()";
    assert_eq!(scenario("navigate", before, after), "true:0,false:0");
    assert_eq!(scenario("remove", before, after), "true:0,false:0");
}

/// Кадр снят ВО ВРЕМЯ рассылки: слушатели родителя на `body` и документе iframe. Страница
/// сценария; `{kind}` — цель рассылки.
const DURING: &str = r#"<!DOCTYPE html><body><iframe id=f srcdoc='<p>1'></iframe><script>
var result = 'не дошло', calls = [];
f.onload = () => { const w = f.contentWindow, d = f.contentDocument, b = d.body;
  const T = KIND;
  T.addEventListener('x', () => { calls.push('1'); f.remove(); for (const t of [b.parentNode, d, w, b]) t.addEventListener('x', () => calls.push('L')); });
  T.addEventListener('x', () => calls.push('2'));
  b.addEventListener('x', () => calls.push('b'));
  d.addEventListener('x', () => calls.push('d'));
  w.addEventListener('x', () => calls.push('w'));
  const ok = T.dispatchEvent(new Event('x', { bubbles: true }));
  result = [ok, calls.join('')].join(); };
</script>"#;

/// Слушатель снял кадр во время рассылки и поставил новых слушателей родителя на `html`, `body`,
/// документ и окно iframe (прежние снимает `FrameDestroyed`): они не зовутся (Blink `JSBasedEventListener::Invoke` — контекст исполнения цели пуст на
/// каждом слушателе), `dispatchEvent` — `true`. Ответ Chrome 157: `true,1` на всех целях.
#[test]
fn frame_removed_during_dispatch() {
    for kind in ["b", "d", "w", "b.parentNode"] {
        let html = DURING.replace("KIND", kind);
        assert_eq!(load(&html).evaluate("String(result)").expect("result"), "true,1", "цель {kind}");
    }
}
