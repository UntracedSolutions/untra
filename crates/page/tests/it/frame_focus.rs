#![forbid(unsafe_code)]
//! Фокус страницы и кадры: `document.hasFocus()` (Blink `FocusController::IsDocumentFocused`) и снятие
//! кадра обработчиком посреди смены фокуса (`FocusController::SetFocusedElement`). Ожидания сняты в
//! Chrome for Testing 157 (Linux, headless) на этой же странице. Профиль windows-x64, виртуальные часы.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{
    KeyAction, KeyInput, LoadOptions, MOD_SHIFT, MouseAction, MouseButton, MouseInput, Page, Reply, Request, ResourceLoader, Response,
    RunLimits, RunOutcome, Url, WheelInput,
};

/// Кадр другого сайта: на сообщение отвечает своим `hasFocus()`.
const CROSS: &str = "<!DOCTYPE html><style>body { margin: 0 }</style><input id=kx style='position:absolute;left:0;top:0;width:100px;height:40px'>\
    <script>onmessage = e => e.source.postMessage(document.hasFocus() + '/' + (document.activeElement.id || document.activeElement.nodeName), '*')</script>";

/// Чужой документ рассылает `zz` своим целям и сообщает родителю.
const FOREIGN: &str = "<!DOCTYPE html><button id=b>B</button><script>for (const t of [window, document, document.body, b]) \
    t.dispatchEvent(new Event('zz', {bubbles: true})); parent.postMessage('done', '*')</script>";

/// Поле `i`; кадры `f1` (поле `k1`, вложенный кадр `n` с полем `kn`), `f2` (поля `k2`, `k3`) и `x` (другой сайт).
const PAGE: &str = r#"<!DOCTYPE html><style>body { margin: 0 } iframe { border: 0 }</style>
<input id=i style="position:absolute;left:0;top:0;width:100px;height:40px">
<iframe id=f1 style="position:absolute;left:0;top:100px;width:200px;height:150px" srcdoc="<style>body{margin:0}</style>
<input id=k1 style='position:absolute;left:0;top:0;width:100px;height:40px'>
<iframe id=n style='position:absolute;left:0;top:60px;width:150px;height:60px;border:0' srcdoc=&quot;<style>body{margin:0}</style>
<input id=kn style='position:absolute;left:0;top:0;width:100px;height:40px'>&quot;></iframe>"></iframe>
<iframe id=f2 style="position:absolute;left:300px;top:100px;width:200px;height:150px" srcdoc="<style>body{margin:0}</style>
<input id=k2 style='position:absolute;left:0;top:0;width:100px;height:40px'>
<input id=k3 style='position:absolute;left:0;top:50px;width:100px;height:40px'>"></iframe>
<iframe id=x style="position:absolute;left:600px;top:100px;width:200px;height:150px" src="https://b.test/x.html"></iframe>
<script>
var [i, f1, f2, x] = ['i', 'f1', 'f2', 'x'].map(n => document.getElementById(n));
var log = [], xr, k;
onmessage = e => xr = e.data;
const inner = (f, id) => f.contentDocument.getElementById(id);
const act = d => d.activeElement ? d.activeElement.id || d.activeElement.nodeName : 'null';
const one = d => d.hasFocus() + '/' + act(d);
function rep() {
  const o = ['top=' + one(document)];
  if (f1.isConnected) o.push('f1=' + one(f1.contentDocument), 'n=' + one(inner(f1, 'n').contentDocument));
  if (f2.isConnected) o.push('f2=' + one(f2.contentDocument));
  return o.concat('x=' + xr).join(' ');
}
function tap(w, name) {
  for (const t of ['focus', 'blur', 'focusin', 'focusout', 'change'])
    w.addEventListener(t, e => log.push(t + '@' + name + ':' + (e.target.id || e.target.nodeName || 'window')), true);
}
function tapAll() { tap(window, 'top'); tap(f1.contentWindow, 'f1'); tap(f2.contentWindow, 'f2'); }
const outcome = () => log.join(' ') + ' | top=' + one(document) + ' | k=' + one(k.ownerDocument);
</script>"#;

/// Документ без кадров: событие — `тип:цель(activeElement,relatedTarget)`, в конце `hasFocus()/activeElement :focus`.
const PLAIN: &str = r#"<!DOCTYPE html><input id=a><input id=b><input id=c><div id=d tabindex=0>d</div><p id=p>p</p><script>
var log = [];
for (const t of ['change', 'blur', 'focusout', 'focus', 'focusin'])
  window.addEventListener(t, e => log.push(t + ':' + (e.target.id || 'window') + '(' + (document.activeElement.id || document.activeElement.nodeName) + (e.relatedTarget ? ',' + e.relatedTarget.id : '') + ')'), true);
const on = (el, ty, f) => el.addEventListener(ty, f, {once: true});
const take = () => { const s = log.join(' ') + ' | ' + document.hasFocus() + '/' + (document.activeElement.id || document.activeElement.nodeName) + ' ' + [...document.querySelectorAll(':focus')].map(e => e.id).join(); log = []; return s; };
</script>"#;

/// Кадр `f` без фокусируемых между полями `a` и `b`.
const EMPTY: &str = r#"<!DOCTYPE html><input id=a><iframe id=f srcdoc="<p>пусто"></iframe><input id=b><script>
var log = []; var [a, f, b] = ['a', 'f', 'b'].map(n => document.getElementById(n));
const act = d => d.activeElement ? d.activeElement.id || d.activeElement.nodeName : 'null';
function tap(w, n) { for (const t of ['blur', 'focusout', 'focus', 'focusin']) w.addEventListener(t, e => log.push(t + '@' + n + ':' + (e.target.id || 'window')), true); }
function tapAll() { tap(window, 'top'); tap(f.contentWindow, 'f'); }
const take = () => { const s = log.join(' ') + ' | ' + document.hasFocus() + '/' + act(document) + (f.isConnected ? ' f=' + f.contentDocument.hasFocus() + '/' + act(f.contentDocument) : ''); log = []; return s; };
</script>"#;

struct Cross;

impl ResourceLoader for Cross {
    fn start(&self, request: Request, reply: Reply) {
        let body = if request.url.path() == "/foreign.html" { FOREIGN } else { CROSS };
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            status_text: String::new(),
            headers: vec![("content-type".into(), "text/html".into())],
            body: body.as_bytes().to_vec(),
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        }));
    }
}

fn load() -> Page {
    load_html(PAGE)
}

fn load_html(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        loader: Some(Arc::new(Cross)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// `hasFocus()`/`activeElement` всех документов; кадр другого сайта отвечает сообщением.
fn report(p: &mut Page) -> String {
    ev(p, "xr = 'нет ответа'; x.contentWindow.postMessage(0, '*')");
    idle(p);
    ev(p, "rep()")
}

fn click(p: &mut Page, x: f64, y: f64) {
    for (action, button, buttons) in
        [(MouseAction::Move, MouseButton::None, 0), (MouseAction::Down, MouseButton::Left, 1), (MouseAction::Up, MouseButton::Left, 0)]
    {
        let click_count = i32::from(action != MouseAction::Move);
        p.dispatch_mouse(&MouseInput { action, x, y, button, buttons, click_count, modifiers: 0, force: None });
    }
}

fn tab(p: &mut Page, modifiers: u16) {
    p.dispatch_key(&KeyInput {
        action: KeyAction::RawKeyDown,
        key: "Tab".into(),
        code: "Tab".into(),
        key_code: 9,
        text: String::new(),
        location: 0,
        repeat: false,
        modifiers,
        commands: Vec::new(),
    });
}

const NONE: &str = "top=true/BODY f1=false/BODY n=false/BODY f2=false/BODY x=false/BODY";
const I: &str = "top=true/i f1=false/BODY n=false/BODY f2=false/BODY x=false/BODY";
const K1: &str = "top=true/f1 f1=true/k1 n=false/BODY f2=false/BODY x=false/BODY";
const KN: &str = "top=true/f1 f1=true/n n=true/kn f2=false/BODY x=false/BODY";
const K2: &str = "top=true/f2 f1=false/BODY n=false/BODY f2=true/k2 x=false/BODY";

/// В фокусе — документ кадра в фокусе и документы его предков; соседние, вложенные и чужие — нет.
#[test]
fn has_focus_follows_clicks() {
    let mut p = load();
    assert_eq!(report(&mut p), NONE);
    for (x, y, want) in [
        (20.0, 20.0, I),
        (20.0, 120.0, K1),
        (20.0, 180.0, KN),
        (320.0, 120.0, K2),
        (620.0, 120.0, "top=true/x f1=false/BODY n=false/BODY f2=false/BODY x=true/kx"),
        (20.0, 20.0, I),
    ] {
        click(&mut p, x, y);
        assert_eq!(report(&mut p), want, "щелчок в ({x}, {y})");
    }
}

/// Tab через границы кадров и обратно.
#[test]
fn has_focus_follows_tab() {
    let mut p = load();
    click(&mut p, 20.0, 20.0);
    for (n, (modifiers, want)) in
        [(0, K1), (0, KN), (0, K2), (MOD_SHIFT, KN), (MOD_SHIFT, K1), (MOD_SHIFT, I)].into_iter().enumerate()
    {
        tab(&mut p, modifiers);
        assert_eq!(report(&mut p), want, "шаг {n}");
    }
}

/// `focus()` элементов, кадров и окна.
#[test]
fn has_focus_follows_script() {
    let mut p = load();
    for (src, want) in [
        ("inner(f1, 'k1').focus()", K1),
        ("inner(inner(f1, 'n'), 'kn').focus()", KN),
        ("inner(f2, 'k2').focus()", K2),
        ("f1.focus()", "top=true/f1 f1=true/BODY n=false/BODY f2=false/BODY x=false/BODY"),
        ("x.focus()", "top=true/x f1=false/BODY n=false/BODY f2=false/BODY x=true/BODY"),
        ("i.focus()", I),
    ] {
        ev(&mut p, src);
        assert_eq!(report(&mut p), want, "{src}");
    }
}

/// Документ без окна не в фокусе; снятый кадр уносит фокус страницы, пока его не вернёт щелчок.
#[test]
fn has_focus_without_frame() {
    let mut p = load();
    let detached = "[new Document(), new DOMParser().parseFromString('', 'text/html'), document.implementation.createHTMLDocument('')].map(d => d.hasFocus()).join()";
    assert_eq!(ev(&mut p, detached), "false,false,false");
    let removed = "inner(f1, 'k1').focus(); (() => { const d = f1.contentDocument, n = inner(f1, 'n').contentDocument; f1.remove(); \
        return [d, n, document, f2.contentDocument].map(d => d.hasFocus()).join() })()";
    assert_eq!(ev(&mut p, removed), "false,false,false,false");
    assert_eq!(report(&mut p), "top=false/BODY f2=false/BODY x=false/BODY");
    click(&mut p, 20.0, 20.0);
    assert_eq!(report(&mut p), "top=true/i f2=false/BODY x=false/BODY");
}

/// Обработчик прежнего фокуса или окна снял новый кадр: фокус страницы ни у кого, элементу снятого
/// документа `focus`/`focusin` не шлются; владелец кадра, снятый своим `blur`, фокуса не получает.
#[test]
fn frame_removed_while_focus_moves() {
    let drop = |on: &str, ty: &str, f: &str| format!("{on}.addEventListener('{ty}', () => {f}.remove()); ");
    let cases = [
        (
            format!("i.focus(); {}tapAll(); k = inner(f1, 'k1'); k.focus()", drop("i", "blur", "f1")),
            "blur@top:i focusout@top:i blur@top:window | top=false/BODY | k=false/BODY",
        ),
        (
            format!("i.focus(); {}tapAll(); k = inner(f1, 'k1'); f1.focus()", drop("i", "blur", "f1")),
            "blur@top:i focusout@top:i | top=true/BODY | k=false/BODY",
        ),
        (
            format!("i.focus(); tapAll(); {}k = inner(f1, 'k1'); k.focus()", drop("window", "blur", "f1")),
            "blur@top:i focusout@top:i blur@top:window | top=false/BODY | k=false/BODY",
        ),
        (
            format!("i.focus(); tapAll(); {}k = inner(f1, 'k1'); k.focus()", drop("f1.contentWindow", "focus", "f1")),
            "blur@top:i focusout@top:i blur@top:window focus@f1:window | top=false/BODY | k=false/BODY",
        ),
        (
            format!("inner(f1, 'k1').focus(); {}tapAll(); k = inner(f2, 'k2'); k.focus()", drop("inner(f1, 'k1')", "blur", "f2")),
            "blur@f1:k1 focusout@f1:k1 blur@f1:window | top=false/BODY | k=false/BODY",
        ),
        (
            format!("inner(f2, 'k2').focus(); {}tapAll(); k = inner(f2, 'k3'); k.focus()", drop("inner(f2, 'k2')", "blur", "f2")),
            "blur@f2:k2 | top=false/BODY | k=false/BODY",
        ),
    ];
    for (src, want) in cases {
        let mut p = load();
        ev(&mut p, &src);
        assert_eq!(ev(&mut p, "outcome()"), want, "{src}");
    }
}

/// То же щелчком в кадр: кадр снят обработчиком `change` правки или `blur`.
#[test]
fn frame_removed_while_click_moves_focus() {
    for (ty, want) in [
        ("change", "change@top:i blur@top:i focusout@top:i blur@top:window | top=false/BODY | k=false/BODY"),
        ("blur", "blur@top:i focusout@top:i blur@top:window | top=false/BODY | k=false/BODY"),
    ] {
        let mut p = load();
        click(&mut p, 20.0, 20.0);
        if ty == "change" {
            p.insert_text("q");
        }
        ev(&mut p, &format!("i.addEventListener('{ty}', () => f1.remove()); tapAll(); k = inner(f1, 'k1')"));
        click(&mut p, 20.0, 120.0);
        assert_eq!(ev(&mut p, "outcome()"), want, "{ty}");
        click(&mut p, 20.0, 20.0);
        assert_eq!(ev(&mut p, "one(document)"), "true/i", "{ty}: щелчок возвращает фокус");
    }
}

/// Слушатели родителя на окне, документе и `body` кадра не доживают до чужого документа того же кадра: до проверки
/// доступа слушателя к контексту цели (Blink `JSBasedEventListener::Invoke`) этим путём не дойти. Как в Chrome 157.
#[test]
fn parent_listeners_do_not_reach_foreign_document() {
    for srcdoc in [false, true] {
        let mut p = load();
        ev(&mut p, &format!("var f = document.createElement('iframe'); if ({srcdoc}) f.srcdoc = '<p>s'; document.body.append(f)"));
        idle(&mut p);
        ev(
            &mut p,
            "for (const t of [f.contentWindow, f.contentDocument, f.contentDocument.body]) t.addEventListener('zz', () => log.push('zz')); \
             f.contentWindow.dispatchEvent(new Event('zz')); f.removeAttribute('srcdoc'); f.src = 'https://b.test/foreign.html'",
        );
        idle(&mut p);
        let got = ev(&mut p, "(() => { try { return f.contentWindow.document.domain } catch (e) { return e.name } })() + ' ' + xr + ' ' + log.join()");
        assert_eq!(got, "SecurityError done zz", "srcdoc: {srcdoc}");
    }
}

/// Порядок Blink `Document::SetFocusedElement`: в обработчиках `change`, `blur` и `focusout` прежний элемент уже не в
/// фокусе; фокус, поставленный обработчиком, остаётся; нефокусируемая цель его не получает. Столбцы: обработчик,
/// действие, события сразу и после затихания (`disabled` снимает фокус задачей).
#[test]
fn focus_moved_in_handlers() {
    let cases = [
        ("on(a,'blur',()=>c.focus())", "b.focus()", "blur:a(BODY,b) focus:c(c) focusin:c(c) focusout:a(c) | true/c c", " | true/c c"),
        ("on(a,'focusout',()=>c.focus())", "b.focus()", "blur:a(BODY,b) focusout:a(BODY,b) focus:c(c) focusin:c(c) | true/c c", " | true/c c"),
        ("on(b,'focus',()=>c.focus())", "b.focus()", "blur:a(BODY,b) focusout:a(BODY,b) focus:b(b,a) blur:b(BODY,c) focusout:b(BODY,c) focus:c(c,b) focusin:c(c,b) | true/c c", " | true/c c"),
        ("on(b,'focusin',()=>c.focus())", "b.focus()", "blur:a(BODY,b) focusout:a(BODY,b) focus:b(b,a) focusin:b(b,a) blur:b(BODY,c) focusout:b(BODY,c) focus:c(c,b) focusin:c(c,b) | true/c c", " | true/c c"),
        ("a.onblur=()=>b.focus()", "b.focus()", "blur:a(BODY,b) focus:b(b) focusin:b(b) focusout:a(b) | true/b b", " | true/b b"),
        ("a.onblur=()=>a.focus()", "b.focus()", "blur:a(BODY,b) focus:a(a) focusin:a(a) focusout:a(a) | true/a a", " | true/a a"),
        ("on(a,'focusout',()=>a.focus())", "b.focus()", "blur:a(BODY,b) focusout:a(BODY,b) focus:a(a) focusin:a(a) | true/a a", " | true/a a"),
        ("on(a,'blur',()=>c.focus());on(a,'focusout',()=>d.focus())", "b.focus()", "blur:a(BODY,b) focus:c(c) focusin:c(c) focusout:a(c) blur:c(BODY,d) focusout:c(BODY,d) focus:d(d,c) focusin:d(d,c) | true/d d", " | true/d d"),
        ("on(a,'blur',()=>{b.disabled=true})", "b.focus()", "blur:a(BODY,b) focusout:a(BODY,b) | true/BODY", " | true/BODY"),
        ("on(a,'focusout',()=>{b.disabled=true})", "b.focus()", "blur:a(BODY,b) focusout:a(BODY,b) | true/BODY", " | true/BODY"),
        ("on(a,'blur',()=>b.remove())", "b.focus()", "blur:a(BODY,b) focusout:a(BODY,b) | true/BODY", " | true/BODY"),
        ("on(a,'blur',()=>{b.style.display='none'})", "b.focus()", "blur:a(BODY,b) focusout:a(BODY,b) | true/BODY", " | true/BODY"),
        ("on(a,'blur',()=>a.blur())", "b.focus()", "blur:a(BODY,b) focusout:a(BODY,b) focus:b(b,a) focusin:b(b,a) | true/b b", " | true/b b"),
        ("on(b,'focus',()=>b.blur())", "b.focus()", "blur:a(BODY,b) focusout:a(BODY,b) focus:b(b,a) blur:b(BODY) focusout:b(BODY) | true/BODY", " | true/BODY"),
        ("on(b,'focus',()=>b.remove())", "b.focus()", "blur:a(BODY,b) focusout:a(BODY,b) focus:b(b,a) blur:b(BODY) focusout:b(BODY) | true/BODY", " | true/BODY"),
        ("on(a,'blur',()=>c.focus())", "a.blur()", "blur:a(BODY) focus:c(c) focusin:c(c) focusout:a(c) | true/c c", " | true/c c"),
        ("on(a,'focusout',()=>a.focus())", "a.blur()", "blur:a(BODY) focusout:a(BODY) focus:a(a) focusin:a(a) | true/a a", " | true/a a"),
        ("", "a.blur()", "blur:a(BODY) focusout:a(BODY) | true/BODY", " | true/BODY"),
        ("on(a,'blur',()=>c.focus())", "a.remove()", "blur:a(BODY) focus:c(c) focusin:c(c) focusout:a(c) | true/c c", " | true/c c"),
        ("", "a.remove()", "blur:a(BODY) focusout:a(BODY) | true/BODY", " | true/BODY"),
        ("on(a,'blur',()=>c.focus())", "a.disabled=true", " | true/a a", "blur:a(BODY) focus:c(c) focusin:c(c) focusout:a(c) | true/c c"),
        ("", "a.disabled=true", " | true/a a", "blur:a(BODY) focusout:a(BODY) | true/BODY"),
    ];
    for (pre, act, want, later) in cases {
        let mut p = load_html(PLAIN);
        let got = ev(&mut p, &format!("a.focus(); log = []; {pre}; {act}; take()"));
        assert_eq!(got.trim_end(), want, "{pre}; {act}");
        idle(&mut p);
        assert_eq!(ev(&mut p, "take()").trim_end(), later, "{pre}; {act}: потом");
    }
}

/// То же у поля с правкой: `change` раньше `blur`, в том числе при удалении поля.
#[test]
fn focus_moved_in_handlers_after_edit() {
    let cases = [
        ("on(a,'change',()=>c.focus())", "b.focus()", "change:a(BODY) focus:c(c) focusin:c(c) blur:a(c,b) focusout:a(c) | true/c c", " | true/c c"),
        ("on(a,'change',()=>{b.disabled=true})", "b.focus()", "change:a(BODY) blur:a(BODY,b) focusout:a(BODY,b) | true/BODY", " | true/BODY"),
        ("", "b.focus()", "change:a(BODY) blur:a(BODY,b) focusout:a(BODY,b) focus:b(b,a) focusin:b(b,a) | true/b b", " | true/b b"),
        ("", "a.remove()", "change:a(BODY) blur:a(BODY) focusout:a(BODY) | true/BODY", " | true/BODY"),
        ("", "a.disabled=true", " | true/a a", "change:a(BODY) blur:a(BODY) focusout:a(BODY) | true/BODY"),
        ("", "a.blur()", "change:a(BODY) blur:a(BODY) focusout:a(BODY) | true/BODY", " | true/BODY"),
    ];
    for (pre, act, want, later) in cases {
        let mut p = load_html(PLAIN);
        ev(&mut p, "a.focus()");
        p.insert_text("q");
        assert_eq!(ev(&mut p, &format!("log = []; {pre}; {act}; take()")).trim_end(), want, "{pre}; {act}");
        idle(&mut p);
        assert_eq!(ev(&mut p, "take()").trim_end(), later, "{pre}; {act}: потом");
    }
}

/// Tab за край отдаёт фокус браузеру: `blur` окна, `hasFocus()` — `false`, `focus()` элемента событий не даёт, а
/// `window.focus()` фокуса не возвращает — его возвращает ввод. Сняты состояния до `keyUp`: CDP сам ставит фокус виджету
/// перед каждой клавишей (`InputHandler::InjectKeyboardEvent`), а `Shift+Tab` в headless возвращается с другого края.
#[test]
fn tab_past_the_edge_leaves_the_page() {
    // `:focus` у страницы без фокуса не сверяется: у Chrome он пуст, у нас — долг (`user_state.rs`).
    let out = "take().replace(/(\\| false\\/\\w+).*/, '$1')";
    let left = "blur:d(BODY) focusout:d(BODY) blur:window(BODY) | false/BODY";
    for (start, modifiers, want) in [
        ("d.focus()", 0, left),
        ("a.focus()", MOD_SHIFT, "blur:a(BODY) focusout:a(BODY) blur:window(BODY) | false/BODY"),
        ("d.focus(); on(d, 'focusout', () => a.focus())", 0, "blur:d(BODY) focusout:d(BODY) focus:a(a) focusin:a(a) blur:window(a) | false/a"),
    ] {
        let mut p = load_html(PLAIN);
        ev(&mut p, &format!("{start}; log = []"));
        tab(&mut p, modifiers);
        assert_eq!(ev(&mut p, out), want, "{start}");
    }
    let mut p = load_html(PLAIN);
    ev(&mut p, "d.focus(); log = []");
    tab(&mut p, 0);
    for (src, want) in [("0", left), ("window.focus()", "| false/BODY"), ("c.focus()", "| false/c")] {
        assert_eq!(ev(&mut p, &format!("{src}; {out}")).trim(), want, "{src}");
    }
    click(&mut p, 600.0, 400.0);
    let back = "focus:window(c) focus:c(c) focusin:c(c) blur:c(BODY) focusout:c(BODY) | true/BODY";
    assert_eq!(ev(&mut p, "take()").trim(), back, "щелчок по пустому месту");
    drop(p);
    let mut p = load_html(PLAIN);
    ev(&mut p, "d.focus()");
    tab(&mut p, 0);
    ev(&mut p, "log = []");
    tab(&mut p, 0);
    assert_eq!(ev(&mut p, "take()"), "focus:window(BODY) focus:window(BODY) focus:a(a) focusin:a(a) | true/a a", "второй Tab");
}

/// Tab в кадр без фокусируемых: в фокусе сам кадр; обработчик `blur`/`focusout` снял его — никто.
#[test]
fn tab_into_frame_without_focusable() {
    let gone = "blur@top:a focusout@top:a blur@top:window | false/BODY";
    for (pre, want) in [
        ("", "blur@top:a focusout@top:a blur@top:window focus@f:window | true/f f=true/BODY"),
        ("a.addEventListener('blur', () => f.remove())", gone),
        ("a.addEventListener('focusout', () => f.remove())", gone),
        (
            "a.addEventListener('blur', () => b.focus())",
            "blur@top:a focus@top:b focusin@top:b focusout@top:a blur@top:window focus@f:window | true/b f=true/BODY",
        ),
    ] {
        let mut p = load_html(EMPTY);
        ev(&mut p, &format!("tapAll(); a.focus(); log = []; {pre}"));
        tab(&mut p, 0);
        assert_eq!(ev(&mut p, "take()"), want, "{pre}");
    }
}

/// То же из последнего кадра; `window.focus()` окон.
#[test]
fn window_focus_moves_between_frames() {
    let mut p = load();
    ev(&mut p, "x.remove(); tapAll(); const rest = () => { const s = log.join(' ') + ' | top=' + one(document) + ' f2=' + one(f2.contentDocument); log = []; return s; }");
    ev(&mut p, "inner(f2, 'k3').focus(); log = []");
    tab(&mut p, 0);
    let mut step = |src: &str, want: &str| assert_eq!(ev(&mut p, &format!("{src}; rest()")).trim(), want, "{src}");
    step("0", "blur@f2:k3 focusout@f2:k3 blur@f2:window | top=false/BODY f2=false/BODY");
    step("f2.contentWindow.focus()", "| top=false/f2 f2=false/BODY");
    step("window.focus()", "blur@f2:window | top=false/BODY f2=false/BODY");
    click(&mut p, 700.0, 500.0);
    let mut step = |src: &str, want: &str| assert_eq!(ev(&mut p, &format!("{src}; rest()")).trim(), want, "{src}");
    step("1", "focus@top:window | top=true/BODY f2=false/BODY");
    step("i.focus()", "focus@top:i focusin@top:i | top=true/i f2=false/BODY");
    step("f2.contentWindow.focus()", "blur@top:i focusout@top:i blur@top:window focus@f2:window | top=true/f2 f2=true/BODY");
    step("inner(f2, 'k2').focus()", "focus@f2:k2 focusin@f2:k2 | top=true/f2 f2=true/k2");
    step("window.focus()", "blur@f2:k2 focusout@f2:k2 blur@f2:window focus@top:window | top=true/BODY f2=false/BODY");
    step("f2.contentWindow.focus()", "blur@top:window focus@f2:window | top=true/f2 f2=true/BODY");
    step("f1.contentWindow.focus()", "blur@f2:window focus@f1:window | top=true/f1 f2=false/BODY");
    step("f1.remove()", "| top=false/BODY f2=false/BODY");
    step("window.focus()", "focus@top:window | top=true/BODY f2=false/BODY");
}

/// События и `hasFocus()/activeElement` страницы [`PLAIN`] без списка `:focus` (`take()` кончается им).
fn taken(p: &mut Page, src: &str) -> String {
    let s = ev(p, &format!("{src}; take()"));
    s.rsplit_once(' ').expect("список :focus").0.trim_start().to_owned()
}

/// Обработчик `blur` окна, отдавшей фокус страницы, зовёт `focus()`: события есть, фокуса нет; `focus`/`focusin`
/// повторяет только первый `window.focus()`.
#[test]
fn focus_in_window_blur_of_leaving_page() {
    let mut p = load_html(PLAIN);
    ev(&mut p, "d.focus(); on(window, 'blur', e => { if (e.target === window) a.focus(); }); log = []");
    tab(&mut p, 0);
    assert_eq!(taken(&mut p, "0"), "blur:d(BODY) focusout:d(BODY) blur:window(BODY) focus:a(a) focusin:a(a) | false/a");
    assert_eq!(taken(&mut p, "window.focus()"), "focus:a(a) focusin:a(a) | false/a");
    assert_eq!(taken(&mut p, "window.focus()"), "| false/a", "повтор");
}

/// `Emulation.setFocusEmulationEnabled` у страницы в фокусе и у отдавшей его; отключение снимает фокус у отдавшей.
#[test]
fn focus_emulation_switch() {
    let mut p = load_html(PLAIN);
    ev(&mut p, "a.focus(); log = []");
    for on in [true, false] {
        p.set_focus_emulation(on);
        assert_eq!(taken(&mut p, "0"), "| true/a", "{on}");
    }
    ev(&mut p, "d.focus()");
    tab(&mut p, 0);
    ev(&mut p, "c.focus(); log = []");
    p.set_focus_emulation(true);
    assert_eq!(taken(&mut p, "0"), "focus:window(c) focus:c(c) focusin:c(c) | true/c");
    p.set_focus_emulation(false);
    assert_eq!(taken(&mut p, "0"), "blur:c(c) focusout:c(c) blur:window(c) | false/c");
    drop(p);
    let mut p = load_html(PLAIN);
    ev(&mut p, "d.focus()");
    tab(&mut p, 0);
    ev(&mut p, "log = []");
    p.set_focus_emulation(true);
    assert_eq!(taken(&mut p, "0"), "focus:window(BODY) focus:window(BODY) | true/BODY");
}

/// `Tab` за край при эмуляции фокуса: кадра в фокусе нет, как и без неё, но `focus()` элемента и окна и щелчок
/// возвращают его сразу.
#[test]
fn focus_emulation_past_the_edge() {
    for (src, want) in [
        ("c.focus()", "focus:window(BODY) focus:c(c) focusin:c(c) | true/c"),
        ("window.focus()", "focus:window(BODY) | true/BODY"),
        ("click", "focus:window(BODY) | true/BODY"),
        ("tab", "focus:window(BODY) focus:a(a) focusin:a(a) | true/a"),
        ("off", "| false/BODY"),
    ] {
        let mut p = load_html(PLAIN);
        p.set_focus_emulation(true);
        ev(&mut p, "d.focus(); log = []");
        tab(&mut p, 0);
        assert_eq!(taken(&mut p, "0"), "blur:d(BODY) focusout:d(BODY) blur:window(BODY) | false/BODY", "{src}");
        let js = match src {
            "click" => {
                click(&mut p, 600.0, 400.0);
                "0"
            }
            "tab" => {
                tab(&mut p, 0);
                "0"
            }
            "off" => {
                p.set_focus_emulation(false);
                "0"
            }
            js => js,
        };
        assert_eq!(taken(&mut p, js), want, "{src}");
    }
}

/// То же из последнего кадра.
#[test]
fn focus_emulation_in_frames() {
    let mut p = load();
    p.set_focus_emulation(true);
    ev(&mut p, "x.remove(); tapAll(); const rest = () => { const s = log.join(' ') + ' | top=' + one(document) + ' f2=' + one(f2.contentDocument); log = []; return s; }");
    ev(&mut p, "inner(f2, 'k3').focus(); log = []");
    tab(&mut p, 0);
    for (src, want) in [
        ("0", "blur@f2:k3 focusout@f2:k3 blur@f2:window | top=false/BODY f2=false/BODY"),
        ("f2.contentWindow.focus()", "focus@f2:window | top=true/f2 f2=true/BODY"),
        ("window.focus()", "blur@f2:window focus@top:window | top=true/BODY f2=false/BODY"),
        ("inner(f2, 'k2').focus()", "blur@top:window focus@f2:window focus@f2:k2 focusin@f2:k2 | top=true/f2 f2=true/k2"),
        ("i.focus()", "blur@f2:k2 focusout@f2:k2 blur@f2:window focus@top:window focus@top:i focusin@top:i | top=true/i f2=false/BODY"),
    ] {
        assert_eq!(ev(&mut p, &format!("{src}; rest()")).trim(), want, "{src}");
    }
}

/// Ввод по [`PLAIN`]: имя, чей `preventDefault`, действие и события после него — в фокусе `c` и без элемента (Chrome 157).
type Act = (&'static str, &'static str, fn(&mut Page), &'static str, &'static str);

#[rustfmt::skip]
const INPUTS: &[Act] = &[
    ("rawKeyDown", "", |p| key(p, KeyAction::RawKeyDown, ""), "keydown[true] | true/c", "keydown[true] | true/BODY"),
    ("keyDown", "", |p| key(p, KeyAction::KeyDown, "q"), "keydown[true] keypress[true] beforeinput[true] input[true] | true/c", "keydown[true] keypress[true] | true/BODY"),
    ("keyUp", "", |p| key(p, KeyAction::KeyUp, ""), "keyup[true] | true/c", "keyup[true] | true/BODY"),
    ("insertText", "", |p| p.insert_text("q"), "beforeinput[true] input[true] | true/c", "| true/BODY"),
    ("mouseMoved", "", |p| mouse(p, MouseAction::Move), "pointermove[true] mousemove[true] | true/c", "pointermove[true] mousemove[true] | true/BODY"),
    ("mousePressed", "", |p| mouse(p, MouseAction::Down), "pointerdown[true] mousedown[true] blur:c(BODY) focusout:c(BODY) | true/BODY", "pointerdown[true] mousedown[true] | true/BODY"),
    ("mouseReleased", "", |p| mouse(p, MouseAction::Up), "pointerup[true] mouseup[true] | true/c", "pointerup[true] mouseup[true] | true/BODY"),
    ("mousePressed", "mousedown", |p| mouse(p, MouseAction::Down), "pointerdown[true] mousedown[true] | true/c", "pointerdown[true] mousedown[true] | true/BODY"),
    ("mousePressed", "pointerdown", |p| mouse(p, MouseAction::Down), "pointerdown[true] | true/c", "pointerdown[true] | true/BODY"),
    ("mouseWheel", "", wheel, "wheel[true] | true/c", "wheel[true] | true/BODY"),
    ("touchStart", "", |p| touch(p, Some(MouseAction::Down), 600.0), "pointerdown[true] touchstart[true] | true/c", "pointerdown[true] touchstart[true] | true/BODY"),
];

/// `char` — отдельно: после `Tab`, ушедшего за край, его `keypress` подавлен.
const CHAR: Act = ("char", "", |p| key(p, KeyAction::Char, "q"), "keypress[true] beforeinput[true] input[true] | true/c", "keypress[true] | true/BODY");
const CHAR_AFTER_TAB: Act = ("char", "", CHAR.2, "| true/c", "| true/BODY");

fn key(p: &mut Page, action: KeyAction, text: &str) {
    p.dispatch_key(&KeyInput {
        action,
        key: "q".into(),
        code: "KeyQ".into(),
        key_code: 81,
        text: text.into(),
        location: 0,
        repeat: false,
        modifiers: 0,
        commands: Vec::new(),
    });
}

fn mouse(p: &mut Page, action: MouseAction) {
    let button = if action == MouseAction::Move { MouseButton::None } else { MouseButton::Left };
    let buttons = u16::from(action == MouseAction::Down);
    p.dispatch_mouse(&MouseInput { action, x: 600.0, y: 400.0, button, buttons, click_count: 1, modifiers: 0, force: None });
}

fn wheel(p: &mut Page) {
    p.dispatch_wheel(&WheelInput { x: 600.0, y: 400.0, delta_x: 0.0, delta_y: 10.0, ticks_x: 0.0, ticks_y: 0.0, buttons: 0, modifiers: 0 });
}

fn touch(p: &mut Page, action: Option<MouseAction>, x: f32) {
    p.dispatch_touch(action, &[(0, [x, 400.0, 1.0, 1.0, 0.0, 1.0, 0.0], [0; 3])], 0);
}

/// Пишет в журнал события ввода с `hasFocus()`; `prevent` поглощается. Журнал пуст.
fn tap_input(p: &mut Page, prevent: &str) {
    ev(p, &format!("log = []; for (const y of ['keydown', 'keypress', 'keyup', 'beforeinput', 'input', 'pointerdown', 'mousedown', \
        'pointermove', 'mousemove', 'pointerup', 'mouseup', 'wheel', \
        'touchstart', 'touchmove', 'touchend', 'touchcancel', 'pointercancel']) \
        window.addEventListener(y, e => {{ log.push(y + '[' + document.hasFocus() + ']'); if (y === '{prevent}') e.preventDefault(); }}, true)"));
}

/// Любой ввод возвращает фокус странице, отдавшей его, до своих событий — и поглощённый её обработчиком.
#[test]
fn input_returns_focus_to_the_page() {
    for &(name, prevent, act, focused, body) in INPUTS.iter().chain(&[CHAR_AFTER_TAB]) {
        for (src, back, want) in [
            ("c.focus()", "focus:window(c) focus:c(c) focusin:c(c)", focused),
            ("0", "focus:window(BODY) focus:window(BODY)", body),
        ] {
            let mut p = load_html(PLAIN);
            ev(&mut p, "d.focus()");
            tab(&mut p, 0);
            ev(&mut p, src);
            tap_input(&mut p, prevent);
            act(&mut p);
            assert_eq!(taken(&mut p, "0"), format!("{back} {want}"), "{name} [{src}] {prevent}");
        }
    }
}

/// Страница отдала фокус при нажатом касании: его возвращают и движение, и отпускание, и отмена — Chrome фокусирует
/// окно на каждую команду касания (`InputInjector::InjectTouchEvents`).
#[test]
fn touch_in_progress_returns_focus_to_the_page() {
    for (action, x, prevent, want) in [
        // Сдвиги — как в `input_touch_chrome.txt`, «движение a -> b»: в пределах порога `touchmove` нет.
        (Some(MouseAction::Move), 602.0, "", "pointermove[true] | true/c"),
        (Some(MouseAction::Move), 748.0, "", "pointermove[true] touchmove[true] pointercancel[true] | true/c"),
        (Some(MouseAction::Up), 600.0, "touchend", "pointerup[true] touchend[true] | true/c"),
        (None, 600.0, "", "pointercancel[true] touchcancel[true] | true/c"),
    ] {
        let mut p = load_html(PLAIN);
        ev(&mut p, "d.focus()");
        // Слушатели — до нажатия: без них ряд касаний странице не доставляется.
        tap_input(&mut p, prevent);
        touch(&mut p, Some(MouseAction::Down), 600.0);
        tab(&mut p, 0);
        ev(&mut p, "c.focus(); log = []");
        touch(&mut p, action, x);
        assert_eq!(taken(&mut p, "0"), format!("focus:window(c) focus:c(c) focusin:c(c) {want}"), "{action:?} {x}");
    }
}

/// Нажатие на поле `a` у страницы, отдавшей фокус с `c`: сначала фокус возвращается `c`, после `mousedown` переходит к `a`.
#[test]
fn press_on_field_returns_focus_first() {
    let mut p = load_html(PLAIN);
    ev(&mut p, "d.focus()");
    tab(&mut p, 0);
    ev(&mut p, "c.focus()");
    tap_input(&mut p, "");
    let at = ev(&mut p, "(() => { const r = a.getBoundingClientRect(); return (r.x + r.width / 2) + ' ' + (r.y + r.height / 2); })()");
    let (x, y) = at.split_once(' ').unwrap();
    let (x, y) = (x.parse().unwrap(), y.parse().unwrap());
    p.dispatch_mouse(&MouseInput { action: MouseAction::Down, x, y, button: MouseButton::Left, buttons: 1, click_count: 1, modifiers: 0, force: None });
    assert_eq!(
        taken(&mut p, "0"),
        "focus:window(c) focus:c(c) focusin:c(c) pointerdown[true] mousedown[true] \
         blur:c(BODY,a) focusout:c(BODY,a) focus:a(a,c) focusin:a(a,c) | true/a"
    );
}

/// У страницы в фокусе ввод лишних `focus`/`focusin` не даёт, и при эмуляции тоже; второй ввод после возврата — тоже.
#[test]
fn input_on_focused_page_fires_no_focus() {
    for &(name, prevent, act, focused, body) in INPUTS.iter().chain(&[CHAR]) {
        for (src, want) in [("c.focus()", focused), ("0", body)] {
            for emulated in [false, true] {
                let mut p = load_html(PLAIN);
                p.set_focus_emulation(emulated);
                ev(&mut p, src);
                tap_input(&mut p, prevent);
                act(&mut p);
                assert_eq!(taken(&mut p, "0"), want, "{name} [{src}] {prevent} {emulated}");
            }
        }
    }
    let mut p = load_html(PLAIN);
    ev(&mut p, "d.focus()");
    tab(&mut p, 0);
    ev(&mut p, "c.focus()");
    key(&mut p, KeyAction::KeyUp, "");
    tap_input(&mut p, "");
    key(&mut p, KeyAction::KeyUp, "");
    assert_eq!(taken(&mut p, "0"), "keyup[true] | true/c");
}

/// Кадр в фокусе: ввод возвращает фокус его окну и элементу, в фокусе — ничего лишнего.
#[test]
fn input_returns_focus_to_the_frame() {
    let mut p = load();
    ev(&mut p, "x.remove(); tapAll(); inner(f2, 'k3').focus()");
    tab(&mut p, 0);
    ev(&mut p, "inner(f2, 'k2').focus(); log = []");
    for want in ["focus@f2:window focus@f2:k2 focusin@f2:k2", ""] {
        key(&mut p, KeyAction::KeyUp, "");
        assert_eq!(ev(&mut p, "(() => { const s = log.join(' '); log = []; return s; })()"), want);
    }
}

/// При эмуляции ввод событий фокуса не даёт, но страницу в фокус возвращает: отключение эмуляции его не снимает.
#[test]
fn input_under_focus_emulation() {
    let mut p = load_html(PLAIN);
    p.set_focus_emulation(true);
    ev(&mut p, "d.focus()");
    tab(&mut p, 0);
    ev(&mut p, "log = []");
    p.insert_text("q");
    assert_eq!(taken(&mut p, "0"), "| false/BODY");
    ev(&mut p, "c.focus(); log = []");
    p.set_focus_emulation(false);
    assert_eq!(taken(&mut p, "0"), "| true/c");
}
