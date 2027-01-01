#![forbid(unsafe_code)]
//! Плоское дерево (`untra_dom::flat_tree`): хозяева, слоты по имени и ручные, запасное содержимое,
//! вложенные слоты. Ожидание снято в Chrome 157.0.8103.78 linux: порядок и вложенность боксов того
//! же дерева в раскладке (все элементы — блоки с отступом: порядок по `top`, родитель — наименьший
//! охватывающий бокс), узлы без бокса — вне дерева.
//! Снятие фокуса при удалении хозяина или содержимого тени — вывод того же сценария в Chrome
//! (`--headless --dump-dom`).

use untra_bindings::{ContextInfo, ElementMethods, Platform};
use untra_dom::{Dom, Node, flat_tree};
use untra_js::{Gc, Runtime, Scope};
use untra_js_core::glue;
use untra_js_core::v8;
use untra_page::{LoadOptions, Page};
use url::Url;

const SCRIPT: &str = r#"
const d = document;
const body = d.appendChild(d.createElement('html')).appendChild(d.createElement('body'));
body.id = 'body';
body.innerHTML = '<p id=h><b id=x slot=x></b>T<b id=lost slot=no></b><b id=y></b></p><p id=m><b id=m1></b><b id=m2></b></p><slot id=plain><i id=in></i></slot>';
const $ = id => d.getElementById(id);
$('h').attachShadow({mode: 'closed'}).innerHTML =
    '<div id=in1><slot id=sx name=x><i id=f1></i></slot></div><section id=in2><slot id=sd></slot></section><slot id=sf name=f><i id=f2></i>F</slot>';
const r = $('m').attachShadow({mode: 'open', slotAssignment: 'manual'});
r.innerHTML = '<div id=h2><slot id=s1 slot=q></slot><u id=u></u></div><slot id=s2></slot>';
r.getElementById('h2').attachShadow({mode: 'open'}).innerHTML = '<slot id=deep name=q></slot>';
r.getElementById('s1').assign($('m2'), $('m1'));
"#;

fn name<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> String {
    if n.is_element() {
        <Node as ElementMethods<Dom>>::get_attribute(n, cx, "id".into()).unwrap_or_default()
    } else {
        n.data(cx)
    }
}

/// Узел вне дерева тоже проверяется: обход идёт сверху, `parent` каждого узла — тот, откуда пришли.
fn dump<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, out: &mut String) {
    out.push_str(&name(cx, n));
    let mut c = flat_tree::first_child(cx, n);
    if c.is_none() {
        return;
    }
    out.push('(');
    while let Some(x) = c {
        assert!(flat_tree::parent(cx, x).is_some_and(|p| Gc::ptr_eq(p, n)));
        dump(cx, x, out);
        c = flat_tree::next_sibling(cx, x);
        if c.is_some() {
            out.push(' ');
        }
    }
    out.push(')');
}

#[test]
fn flat_tree_traversal() {
    untra_page::init(untra_page::InitOptions::default());
    let mut rt = Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let template = untra_glue::install(hs, Platform::host(), untra_bindings::GlobalKind::Window)
            .expect("новый изолят");
        let context = glue::new_context(hs, Some(template));
        let scope = &mut v8::ContextScope::new(hs, context);
        // Свойства глобального объекта (группы членов окна — тоже, ADR 118) ставит `expose`.
        let global = context.global(scope);
        untra_bindings::glue::expose(scope, global, ContextInfo { secure: true });
        let document = untra_dom::new_document(glue::cx(scope));
        let window = untra_dom::new_window(glue::cx(scope), document, Url::parse("https://a.test/").expect("URL"), None);
        glue::bind_global(scope, context, window);
        untra_page::cache_document(scope, context, window);
        let code = v8::String::new(scope, SCRIPT).expect("строка");
        let script = v8::Script::compile(scope, code, None).expect("разбор");
        script.run(scope).expect("сценарий");

        let cx = glue::cx(scope);
        let html = document.first_child(cx).expect("html");
        let body = html.first_child(cx).expect("body");
        let mut out = String::new();
        dump(cx, body, &mut out);
        assert_eq!(
            out,
            "body(h(in1(sx(x)) in2(sd(T y)) sf(f2 F)) m(h2(deep(s1(m2 m1))) s2) plain(in))"
        );

        let mut order = vec![name(cx, body)];
        let mut cur = body;
        while let Some(n) = flat_tree::next(cx, cur, body) {
            order.push(name(cx, n));
            cur = n;
        }
        assert_eq!(order.join(" "), out.replace(['(', ')'], " ").split_whitespace().collect::<Vec<_>>().join(" "));

        // Неназначенный ребёнок хозяина — вне дерева.
        let host = body.first_child(cx).expect("хозяин");
        let mut lost = host.first_child(cx);
        while let Some(n) = lost {
            if name(cx, n) == "lost" {
                break;
            }
            lost = n.next_sibling(cx);
        }
        let lost = lost.expect("lost");
        assert!(flat_tree::parent(cx, lost).is_none());
        assert!(flat_tree::next_sibling(cx, lost).is_none());
    });
}

const FOCUS: &str = r####"(() => { (async () => { const d = document, out = globalThis.out = [];
const tick = () => new Promise(r => setTimeout(r, 0));
for (let i = 0; i < 50 && !d.hasFocus(); i++) await tick();
const N = n => n === null ? 'null' : n === undefined ? 'undef' : n === window ? 'window' : n.nodeType === 9 ? 'doc' : n.nodeType === 11 ? 'root' : (n.id || n.nodeName);
for (const t of [window, d]) for (const e of ['focus', 'blur', 'focusin', 'focusout', 'focusreset']) t.addEventListener(e, ev => out.push(`  ${e}@${N(t)} target=${N(ev.target)} related=${N(ev.relatedTarget)} composed=${ev.composed}`), true);
const h = d.createElement('div'); h.id = 'host'; d.body.append(h);
const r = h.attachShadow({mode: 'open'}); r.innerHTML = '<div id=wrap><input id=in></div>';
for (const e of ['blur', 'focusout']) r.addEventListener(e, ev => out.push(`  ${e}@root target=${N(ev.target)}`), true);
const st = s => out.push(s + ': active=' + N(d.activeElement) + ' root=' + N(r.activeElement));
out.push('focus'); r.getElementById('in').focus(); st('after focus');
out.push('remove host'); h.remove(); st('sync'); await tick(); st('later');
out.push('readd'); d.body.append(h); st('readd');
out.push('focus 2'); r.getElementById('in').focus(); st('after focus 2');
out.push('remove inner wrap'); r.getElementById('wrap').remove(); st('sync'); await tick(); st('later');
out.push('focus 3'); r.innerHTML = '<input id=in2>'; r.getElementById('in2').focus(); st('after focus 3');
out.push('shadow innerHTML'); r.innerHTML = ''; st('sync'); await tick(); st('later');
out.push('end') })(); return '' })()"####;

const FOCUS_CHROME: &str = r####"focus
  focus@window target=host related=null composed=true
  focus@doc target=host related=null composed=true
  focusin@window target=host related=null composed=true
  focusin@doc target=host related=null composed=true
after focus: active=host root=in
remove host
  blur@window target=host related=null composed=true
  blur@doc target=host related=null composed=true
  blur@root target=in
  focusout@window target=host related=null composed=true
  focusout@doc target=host related=null composed=true
  focusout@root target=in
sync: active=BODY root=null
later: active=BODY root=null
readd
readd: active=BODY root=null
focus 2
  focus@window target=host related=null composed=true
  focus@doc target=host related=null composed=true
  focusin@window target=host related=null composed=true
  focusin@doc target=host related=null composed=true
after focus 2: active=host root=in
remove inner wrap
  blur@window target=host related=null composed=true
  blur@doc target=host related=null composed=true
  blur@root target=in
  focusout@window target=host related=null composed=true
  focusout@doc target=host related=null composed=true
  focusout@root target=in
sync: active=BODY root=null
later: active=BODY root=null
focus 3
  focus@window target=host related=null composed=true
  focus@doc target=host related=null composed=true
  focusin@window target=host related=null composed=true
  focusin@doc target=host related=null composed=true
after focus 3: active=host root=in2
shadow innerHTML
  blur@window target=host related=null composed=true
  blur@doc target=host related=null composed=true
  blur@root target=in2
  focusout@window target=host related=null composed=true
  focusout@doc target=host related=null composed=true
  focusout@root target=in2
sync: active=BODY root=null
later: active=BODY root=null
end"####;

/// Фокус в тени снимается синхронно при удалении хозяина, предка фокуса в тени и при замене
/// содержимого корня: `blur`/`focusout` с целью-хозяином снаружи и элементом внутри.
#[test]
fn focus_removed_with_host() {
    let mut p = Page::load_with(b"<!DOCTYPE html><html><head></head><body></body></html>", LoadOptions::DEFAULT).expect("загрузка");
    assert_eq!(p.evaluate(FOCUS).expect("сценарий"), "");
    p.run_until_idle(Default::default());
    let out = p.evaluate(r#"globalThis.out.join("\n")"#).expect("результат");
    assert_eq!(out, FOCUS_CHROME);
}

const POINT: &str = r####"(() => { const d = document, out = globalThis.out = [];
d.body.style.margin = '0';
d.body.innerHTML = '<div id=host style="height:20px"></div><div id=sib style="height:20px"></div>';
const I = l => l === null ? 'null' : Array.isArray(l) ? l.map(e => e.id || e.nodeName).join() : (l.id || l.nodeName);
const r = d.getElementById('host').attachShadow({mode: 'open'}); r.innerHTML = '<div id=in style="height:10px"></div>';
const r2 = d.createElement('div').attachShadow({mode: 'closed'});
for (const [n, s] of [['doc', d], ['root', r], ['detached', r2]]) {
  out.push(`${n}: ${I(s.elementFromPoint(5, 25))} ${I(s.elementsFromPoint(5, 25))} | ${I(s.elementFromPoint(5, 60))} ${I(s.elementsFromPoint(5, 60))} | ${I(s.elementFromPoint(-1, 5))} ${I(s.elementsFromPoint(-1, 5))}`);
}
return out.join('\n') })()"####;

const POINT_CHROME: &str = r####"doc: sib sib,BODY,HTML | HTML HTML | null 
root: sib sib,BODY,HTML | HTML HTML | null 
detached: sib sib,BODY,HTML | HTML HTML | null "####;

/// `elementFromPoint`/`elementsFromPoint` теневого корня (подключённого и без документа) — проверка
/// попадания документа, перенацеленная на корень; точки вне содержимого тени.
#[test]
fn shadow_root_element_from_point() {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let opts = LoadOptions {
        profile: Some(std::sync::Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><html><head></head><body></body></html>", opts).expect("загрузка");
    assert_eq!(p.evaluate(POINT).expect("сценарий"), POINT_CHROME);
}
