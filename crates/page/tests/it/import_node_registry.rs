//! `document.importNode` и реестр пользовательских элементов: копия создаётся сразу в целевом
//! документе (Blink 157 `Document::importNode`, `Element::Clone`). Ожидания сняты с Chrome for
//! Testing 157.0.8103.78 (Linux) теми же сценариями.
#![forbid(unsafe_code)]

use untra_page::{LoadOptions, Page};

/// Журнал вызовов: `имя.колбэк(…)`; `=метка` — точка сценария. `is`: `C` — класс определения, `D` —
/// `:defined`, `U` — не обновлён.
const PRELUDE: &str = r##"(() => {
  let L = [];
  const name = d => d === document ? 'main' : d === null ? 'null' : 'other';
  const body = document.body || document.documentElement;
  const make = (n, Base = HTMLElement, hook) => class extends Base {
    static get observedAttributes() { return ['a']; }
    constructor() { super(); L.push(n + '.ctor(' + name(this.ownerDocument) + ',' + this.childNodes.length + ',' + this.getAttribute('a') + ',' + !!this.parentNode + ')'); if (hook) hook(this); }
    attributeChangedCallback(k, o, v) { L.push(n + '.attr(' + k + ',' + o + ',' + v + ')'); }
    adoptedCallback(o, d) { L.push(n + '.adopted(' + name(o) + '>' + name(d) + ')'); }
    connectedCallback() { L.push(n + '.conn'); }
    disconnectedCallback() { L.push(n + '.disc'); }
  };
  const A = make('a'), B = make('b'), P = make('p', HTMLParagraphElement);
  customElements.define('x-a', A);
  customElements.define('x-b', B);
  customElements.define('x-p', P, { extends: 'p' });
  customElements.define('x-t', make('t', HTMLElement, () => { throw new Error('boom'); }));
  const tpl = h => { const t = document.createElement('template'); t.innerHTML = h; return t; };
  const is = (e, C) => e instanceof C ? 'C' : e.matches(':defined') ? 'D' : 'U';
  const step = f => { try { f(); } catch (e) { L.push('!' + e.name + ': ' + e.message); } return L.join(' '); };
  const onerr = e => { L.push('onerror(' + e.message + ')'); e.preventDefault(); };
  addEventListener('error', onerr);

  const shadow = c => { const d = document.createElement('template'); d.setHTMLUnsafe('<div><template shadowrootmode="open"' + (c ? ' shadowrootclonable' : '') + '><x-a a="1"></x-a></template><x-b></x-b></div>'); return d; };
  const one = () => tpl('<x-a a="1"><x-b></x-b></x-a>').content.firstChild;
  const fr = document.createElement('iframe'); body.appendChild(fr); const W = fr.contentWindow, D = fr.contentDocument;
  const mk = h => { const e = document.createElement('div'); e.setHTMLUnsafe(h); return e.firstChild; };
  const H = make('h'); customElements.define('x-h', H);
  const nul = () => { const f = document.importNode(shadow(true).content, true).firstChild; L = []; return f; };
  L = [];
  return step("##;

/// Каждый сценарий — в своей странице: реестр чистый.
fn check(cases: &[(&str, &str, &str)]) {
    let mut bad = Vec::new();
    for (name, js, want) in cases {
        let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", LoadOptions::DEFAULT)
            .expect("загрузка");
        let got = p
            .evaluate(&format!("{PRELUDE}{js}); }})()"))
            .unwrap_or_else(|e| format!("ошибка: {e}"));
        if got.trim_end() != *want {
            bad.push(format!("{name}\n  Chrome: {want}\n  Untra:  {got}"));
        }
    }
    assert!(bad.is_empty(), "расхождения:\n{}", bad.join("\n"));
}

/// Копия создаётся сразу в документе: `adoptedCallback` нет, обновление — до возврата из
/// `importNode`, `connectedCallback` — при вставке; `cloneNode` содержимого шаблона не обновляет.
#[test]
fn order_and_callbacks() {
    check(&[
        (
            "order",
            r##"() => { const f = document.importNode(tpl('<div><x-a a="1" b="2"><x-b a="3"></x-b></x-a><x-b a="4"></x-b></div>').content, true); L.push('=ret', is(f.querySelector('x-a'), A)); body.appendChild(f); }"##,
            r##"a.ctor(main,1,1,true) a.attr(a,null,1) b.ctor(main,0,3,true) b.attr(a,null,3) b.ctor(main,0,4,true) b.attr(a,null,4) =ret C a.conn b.conn b.conn"##,
        ),
        (
            "clone",
            r##"() => { const f = tpl('<x-a a="1"></x-a>').content.cloneNode(true); L.push('=ret', is(f.firstChild, A)); document.adoptNode(f); L.push('=adopt', is(f.firstChild, A)); const g = f.cloneNode(true); L.push('=again', is(g.firstChild, A)); body.appendChild(f); }"##,
            r##"=ret U =adopt U a.ctor(main,0,1,true) a.attr(a,null,1) =again C a.ctor(main,0,1,true) a.attr(a,null,1) a.conn"##,
        ),
        (
            "is",
            r##"() => { const f = document.importNode(tpl('<p is="x-p" a="1"></p>').content, true); L.push('=ret', is(f.firstChild, P)); body.appendChild(f); }"##,
            r##"p.ctor(main,0,1,true) p.attr(a,null,1) =ret C p.conn"##,
        ),
        (
            "is-unknown",
            r##"() => { const f = document.importNode(tpl('<p is="x-zz" a="1"></p>').content, true); L.push('=ret', is(f.firstChild, P)); }"##,
            r##"=ret U"##,
        ),
        (
            "late define",
            r##"() => { const f = document.importNode(tpl('<x-late a="1"></x-late>').content, true); L.push('=ret', is(f.firstChild, A)); const C = make('late'); customElements.define('x-late', C); L.push('=def', is(f.firstChild, C)); body.appendChild(f); L.push('=ins', is(f.firstChild || body.lastChild, C)); }"##,
            r##"=ret U =def U late.ctor(main,0,1,true) late.attr(a,null,1) late.conn =ins C"##,
        ),
        (
            "throw",
            r##"() => { const f = document.importNode(tpl('<x-a></x-a><x-t a="1"><x-b></x-b></x-t><x-b></x-b>').content, true); const t = f.childNodes[1]; L.push('=ret', is(t, A), Object.prototype.toString.call(t), t.childNodes.length); body.appendChild(f); L.push('=ins', is(t, A)); }"##,
            r##"a.ctor(main,0,null,true) t.ctor(main,1,1,true) onerror(Uncaught Error: boom) b.ctor(main,0,null,true) b.ctor(main,0,null,true) =ret U [object HTMLElement] 1 a.conn b.conn b.conn =ins U"##,
        ),
        (
            "observer",
            r##"() => { const m = new MutationObserver(() => {}); const t = tpl('<x-a a="1"></x-a>'); m.observe(t.content, { childList: true, attributes: true, subtree: true }); document.importNode(t.content, true); L.push('rec=' + m.takeRecords().length); }"##,
            r##"a.ctor(main,0,1,true) a.attr(a,null,1) rec=0"##,
        ),
    ]);
}

/// Копируемый теневой корень (после детей хозяина) и вложенный `template`: запасной реестр к ним не
/// переходит (Blink `Element::Clone`, `HTMLTemplateElement::CloneNonAttributePropertiesFrom`).
#[test]
fn shadow_and_nested_template() {
    check(&[
        (
            "shadow-clonable",
            r##"() => { const f = document.importNode(shadow(true).content, true); const r = f.firstChild.shadowRoot; L.push('=ret', is(r.firstChild, A), name(r.ownerDocument), name(r.firstChild.ownerDocument), is(f.firstChild.firstChild, B)); body.appendChild(f); L.push('=ins', is(r.firstChild, A)); }"##,
            r##"b.ctor(main,0,null,true) =ret U main main C b.conn =ins U"##,
        ),
        (
            "shadow-plain",
            r##"() => { const f = document.importNode(shadow(false).content, true); L.push('=ret', !!f.firstChild.shadowRoot); }"##,
            r##"b.ctor(main,0,null,true) =ret false"##,
        ),
        (
            "shadow-shallow",
            r##"() => { const f = document.importNode(shadow(true).content.firstChild, false); const r = f.shadowRoot; L.push('=ret', !!r, r && r.childNodes.length, r && is(r.firstChild, A), f.childNodes.length); }"##,
            r##"=ret true 1 U 0"##,
        ),
        (
            "shadow-live",
            r##"() => { const h = document.createElement('div'); h.attachShadow({ mode: 'open', clonable: true }).innerHTML = '<x-a a="1"></x-a>'; L = []; const f = document.importNode(h, true); L.push('=ret', is(f.shadowRoot.firstChild, A)); const g = h.cloneNode(true); L.push('=clone', is(g.shadowRoot.firstChild, A)); }"##,
            r##"a.ctor(main,0,1,true) a.attr(a,null,1) =ret C a.ctor(main,0,1,true) a.attr(a,null,1) =clone C"##,
        ),
        (
            "shadow-closed",
            r##"() => { const h = document.createElement('div'); h.attachShadow({ mode: 'closed', clonable: true }).innerHTML = '<x-a></x-a>'; L = []; const f = document.importNode(h, true); L.push('=ret', f.shadowRoot); }"##,
            r##"a.ctor(main,0,null,true) =ret"##,
        ),
        (
            "shadow-order",
            r##"() => { const h = mk('<x-h a="1"><template shadowrootmode="open" shadowrootclonable><x-a a="1"></x-a></template><x-b></x-b></x-h>'); L = []; const f = document.importNode(h, true); L.push('=ret'); body.appendChild(f); L.push('=ins'); f.remove(); L.push('=clone'); h.cloneNode(true); }"##,
            r##"h.ctor(main,1,1,false) h.attr(a,null,1) b.ctor(main,0,null,true) a.ctor(main,0,1,true) a.attr(a,null,1) =ret h.conn a.conn b.conn =ins h.disc a.disc b.disc =clone h.ctor(main,1,1,false) h.attr(a,null,1) b.ctor(main,0,null,true) a.ctor(main,0,1,true) a.attr(a,null,1)"##,
        ),
        (
            "shadow-from-frame",
            r##"() => { const h = D.createElement('div'); h.attachShadow({ mode: 'open', clonable: true }).innerHTML = '<x-a a="7"></x-a>'; L = []; const f = document.importNode(h, true); L.push('=ret', is(f.shadowRoot.firstChild, A)); body.appendChild(f); }"##,
            r##"a.ctor(main,0,7,true) a.attr(a,null,7) =ret C a.conn"##,
        ),
        (
            "shadow-to-inert",
            r##"() => { const I = document.implementation.createHTMLDocument(''); const h = document.createElement('div'); h.attachShadow({ mode: 'open', clonable: true }).innerHTML = '<x-a a="8"></x-a>'; L = []; const f = I.importNode(h, true); L.push('=ret', is(f.shadowRoot.firstChild, A)); body.appendChild(f); L.push('=main', is(f.shadowRoot.firstChild, A)); }"##,
            r##"=ret U a.ctor(main,0,8,true) a.attr(a,null,8) a.conn =main C"##,
        ),
        (
            "nested-template",
            r##"() => { const f = document.importNode(tpl('<template><x-a a="1"></x-a></template><x-b></x-b>').content, true); const i = f.firstChild.content; L.push('=ret', is(i.firstChild, A), name(i.ownerDocument), i.ownerDocument === tpl('').content.ownerDocument, i.ownerDocument === i.firstChild.ownerDocument); const g = document.importNode(i, true); L.push('=inner', is(g.firstChild, A)); }"##,
            r##"b.ctor(main,0,null,true) =ret U other true true a.ctor(main,0,1,true) a.attr(a,null,1) =inner C"##,
        ),
        (
            "template-shallow",
            r##"() => { const t = tpl('<x-a></x-a>'); const f = document.importNode(t, false); L.push('=ret', f.content.childNodes.length); }"##,
            r##"=ret 0"##,
        ),
    ]);
}

/// Копия без реестра в документе с реестром не обновляется ни вставкой, ни `upgrade`, ни `define` —
/// до переноса в другой документ (Blink `CustomElementRegistryAssignment::Wait`).
#[test]
fn null_registry() {
    check(&[
        (
            "null clone",
            r##"() => { const f = nul(); const g = f.cloneNode(true); L.push('=ret', is(g.shadowRoot.firstChild, A)); const k = f.shadowRoot.firstChild.cloneNode(true); L.push(is(k, A)); body.appendChild(k); L.push('=ins', is(k, A)); }"##,
            r##"b.ctor(main,0,null,true) =ret U U =ins U"##,
        ),
        (
            "null import",
            r##"() => { const f = nul(); const k = document.importNode(f.shadowRoot.firstChild, true); L.push('=ret', is(k, A)); }"##,
            r##"a.ctor(main,0,1,false) a.attr(a,null,1) =ret C"##,
        ),
        (
            "null upgrade",
            r##"() => { const f = nul(); customElements.upgrade(f); const x = f.shadowRoot.firstChild; L.push('=host', is(x, A)); customElements.upgrade(x); L.push('=self', is(x, A)); body.appendChild(x); L.push('=moved', is(x, A)); }"##,
            r##"=host U =self U =moved U"##,
        ),
        (
            "null adopt",
            r##"() => { const f = nul(); const x = f.shadowRoot.firstChild; const I = document.implementation.createHTMLDocument(''); I.adoptNode(x); document.adoptNode(x); L.push('=ret', is(x, A)); body.appendChild(x); L.push('=ins', is(x, A)); }"##,
            r##"=ret U a.ctor(main,0,1,true) a.attr(a,null,1) a.conn =ins C"##,
        ),
        (
            "null late define",
            r##"() => { const t = document.createElement('template'); t.setHTMLUnsafe('<div><template shadowrootmode="open" shadowrootclonable><x-l2></x-l2></template></div>'); const f = document.importNode(t.content, true).firstChild; body.appendChild(f); const C = make('l2'); customElements.define('x-l2', C); L.push('=def', is(f.shadowRoot.firstChild, C)); }"##,
            r##"=def U"##,
        ),
        (
            "null template shadow in clone",
            r##"() => { const f = shadow(true).content.cloneNode(true); const x = f.firstChild.shadowRoot.firstChild; L.push('=ret', is(x, A)); body.appendChild(f); L.push('=ins', is(x, A)); }"##,
            r##"=ret U a.ctor(main,0,1,true) a.attr(a,null,1) a.conn b.ctor(main,0,null,true) b.conn =ins C"##,
        ),
        (
            "is null",
            r##"() => { const t = document.createElement('template'); t.setHTMLUnsafe('<div><template shadowrootmode="open" shadowrootclonable><p is="x-p"></p></template></div>'); const f = document.importNode(t.content, true).firstChild; body.appendChild(f); L.push('=ins', is(f.shadowRoot.firstChild, P)); }"##,
            r##"=ins U"##,
        ),
    ]);
}

/// `ImportNodeOptions.customElementRegistry`: глобальный реестр — только свой.
#[test]
fn registry_option() {
    check(&[
        (
            "reg global",
            r##"() => { const e = document.importNode(one(), { customElementRegistry: customElements }); L.push('=ret', is(e, A)); }"##,
            r##"a.ctor(main,1,1,false) a.attr(a,null,1) b.ctor(main,0,null,true) =ret C"##,
        ),
        (
            "reg undefined",
            r##"() => { const e = document.importNode(one(), { customElementRegistry: undefined }); L.push('=ret', is(e, A)); }"##,
            r##"a.ctor(main,1,1,false) a.attr(a,null,1) b.ctor(main,0,null,true) =ret C"##,
        ),
        (
            "reg null",
            r##"() => { document.importNode(one(), { customElementRegistry: null }); }"##,
            r##"!TypeError: Failed to execute 'importNode' on 'Document': Failed to read the 'customElementRegistry' property from 'ImportNodeOptions': Failed to convert value to 'CustomElementRegistry'."##,
        ),
        (
            "reg object",
            r##"() => { document.importNode(one(), { customElementRegistry: {} }); }"##,
            r##"!TypeError: Failed to execute 'importNode' on 'Document': Failed to read the 'customElementRegistry' property from 'ImportNodeOptions': Failed to convert value to 'CustomElementRegistry'."##,
        ),
        (
            "reg foreign",
            r##"() => { document.importNode(one(), { customElementRegistry: W.customElements }); }"##,
            r##"!NotSupportedError: Failed to execute 'importNode' on 'Document': The registry provided is a global registry from another document."##,
        ),
    ]);
}

/// Второй аргумент: без него и `false` — без детей; словарь — с детьми, пока нет `selfOnly`.
#[test]
fn options_depth() {
    check(&[
        (
            "opt none",
            r##"() => { const e = document.importNode(one()); L.push('=ret', is(e, A), e.childNodes.length); }"##,
            r##"a.ctor(main,0,1,false) a.attr(a,null,1) =ret C 0"##,
        ),
        (
            "opt false",
            r##"() => { const e = document.importNode(one(), false); L.push('=ret', is(e, A), e.childNodes.length); }"##,
            r##"a.ctor(main,0,1,false) a.attr(a,null,1) =ret C 0"##,
        ),
        (
            "opt true",
            r##"() => { const e = document.importNode(one(), true); L.push('=ret', is(e, A), e.childNodes.length); }"##,
            r##"a.ctor(main,1,1,false) a.attr(a,null,1) b.ctor(main,0,null,true) =ret C 1"##,
        ),
        (
            "opt {}",
            r##"() => { const e = document.importNode(one(), {}); L.push('=ret', is(e, A), e.childNodes.length); }"##,
            r##"a.ctor(main,1,1,false) a.attr(a,null,1) b.ctor(main,0,null,true) =ret C 1"##,
        ),
        (
            "opt selfOnly",
            r##"() => { const e = document.importNode(one(), { selfOnly: true }); L.push('=ret', is(e, A), e.childNodes.length); }"##,
            r##"a.ctor(main,0,1,false) a.attr(a,null,1) =ret C 0"##,
        ),
        (
            "opt selfOnly=false",
            r##"() => { const e = document.importNode(one(), { selfOnly: false }); L.push('=ret', is(e, A), e.childNodes.length); }"##,
            r##"a.ctor(main,1,1,false) a.attr(a,null,1) b.ctor(main,0,null,true) =ret C 1"##,
        ),
        (
            "opt null",
            r##"() => { const e = document.importNode(one(), null); L.push('=ret', is(e, A), e.childNodes.length); }"##,
            r##"a.ctor(main,1,1,false) a.attr(a,null,1) b.ctor(main,0,null,true) =ret C 1"##,
        ),
    ]);
}

/// Документы окна, кадра и без окна: реестр — целевого документа.
#[test]
fn between_documents() {
    check(&[
        (
            "to frame",
            r##"() => { const C = class extends W.HTMLElement { constructor() { super(); L.push('f.ctor(' + (this.ownerDocument === D) + ')'); } adoptedCallback() { L.push('f.adopted'); } connectedCallback() { L.push('f.conn'); } }; W.customElements.define('x-a', C); const s = document.createElement('x-a'); L.push('=src'); const e = D.importNode(s, true); L.push('=ret', is(e, C), is(e, A)); D.body.appendChild(e); }"##,
            r##"a.ctor(main,0,null,false) =src f.ctor(true) =ret C D f.conn"##,
        ),
        (
            "from frame",
            r##"() => { const s = D.createElement('x-a'); s.setAttribute('a', '5'); L.push('=src'); const e = document.importNode(s, true); L.push('=ret', is(e, A)); body.appendChild(e); }"##,
            r##"=src a.ctor(main,0,5,false) a.attr(a,null,5) =ret C a.conn"##,
        ),
        (
            "to inert",
            r##"() => { const I = document.implementation.createHTMLDocument(''); const s = document.createElement('x-a'); L.push('=src'); const e = I.importNode(s, true); L.push('=ret', is(e, A), e.matches(':defined'), e.ownerDocument === I); I.body.appendChild(e); L.push('=ins'); body.appendChild(e); L.push('=main', is(e, A)); }"##,
            r##"a.ctor(main,0,null,false) =src =ret U false true =ins a.ctor(main,0,null,true) a.conn =main C"##,
        ),
        (
            "from inert",
            r##"() => { const I = document.implementation.createHTMLDocument(''); I.body.innerHTML = '<x-a a="6"></x-a>'; const e = document.importNode(I.body.firstChild, true); L.push('=ret', is(e, A)); }"##,
            r##"a.ctor(main,0,6,false) a.attr(a,null,6) =ret C"##,
        ),
        (
            "attr node",
            r##"() => { const s = D.createElement('i'); s.setAttribute('k', 'v'); const n = document.importNode(s.getAttributeNode('k'), true); L.push(n.ownerDocument === document, n.value, n.ownerElement); }"##,
            r##"true v"##,
        ),
    ]);
}

/// Ошибки и содержимое, не связанное с реестром.
#[test]
fn errors_and_contents() {
    check(&[
        (
            "errors",
            r##"() => { document.importNode(document, true); }"##,
            r##"!NotSupportedError: Failed to execute 'importNode' on 'Document': The node provided is a document, which may not be imported."##,
        ),
        (
            "errors root",
            r##"() => { const h = document.createElement('div'); document.importNode(h.attachShadow({ mode: 'open' }), true); }"##,
            r##"!NotSupportedError: Failed to execute 'importNode' on 'Document': The node provided is a shadow root, which may not be imported."##,
        ),
        (
            "custom handlers",
            r##"() => { const t = tpl('<b onclick="return 1"></b>'); const f = document.importNode(t.content, true); L.push(typeof f.firstChild.onclick); }"##,
            r##"function"##,
        ),
        (
            "script",
            r##"() => { window.ran = 0; const f = document.importNode(tpl('<script>window.ran++<\/script>').content, true); body.appendChild(f); L.push(window.ran); }"##,
            r##"0"##,
        ),
    ]);
}
