//! Отражённые элементы (`ariaLabelledByElements`, `ariaActiveDescendantElement`,
//! `popoverTargetElement`, `commandForElement`, `interestForElement`) и `referenceTarget`
//! теневых корней. Правила — Blink 157 (`Element::GetElementAttribute`,
//! `GetAttrAssociatedElements`, `SetElementArrayAttribute`, `ShadowRoot::setReferenceTarget`,
//! `HTMLConstructionSite::InsertHTMLTemplateElement`, `MarkupAccumulator::GetShadowTree`);
//! ожидания — по WPT `html/dom/aria-element-reflection.html` и
//! `shadow-dom/reference-target/tentative/*`.
#![forbid(unsafe_code)]

use untra_page::{LoadOptions, Page};

const HTML: &[u8] = br#"<!DOCTYPE html><html><head></head><body>
<div id=a aria-labelledby="x  y nope" aria-activedescendant=x aria-controls=""></div>
<div id=alt aria-labeledby=y></div>
<span id=x></span><span id=y></span>
<div id=d><template shadowrootmode=open shadowrootreferencetarget=inner shadowrootserializable shadowrootclonable><b id=inner></b></template></div>
<button id=b></button>
<div id=hf><template shadowrootmode=open shadowrootreferencetarget=f><form id=f></form></template></div><input id=fi form=hf>
<div id=hl><template shadowrootmode=open shadowrootreferencetarget=dl><datalist id=dl></datalist></template></div><input id=li list=hl>
<div id=hi><template shadowrootmode=open shadowrootreferencetarget=ci><form id=cf><input id=ci></form></template></div><label id=lb for=hi></label>
<div id=hx><template shadowrootmode=open shadowrootreferencetarget=nope><input id=cx></template></div><label id=lx for=hx></label>
</body></html>"#;

const SCRIPT: &str = r####"(() => { const d = document, out = []; const t = (n, f) => { try { out.push(n + ': ' + f()) } catch (e) { out.push(n + ': !' + e.name + '|' + e.message) } };
const $ = id => d.getElementById(id), ids = l => l === null ? 'null' : '[' + l.map(e => e.id).join() + ']';
const a = $('a'), x = $('x'), y = $('y');
t('content', () => [ids(a.ariaLabelledByElements), a.ariaActiveDescendantElement === x, ids(a.ariaControlsElements), ids(a.ariaDescribedByElements)].join(' '));
t('same', () => [a.ariaLabelledByElements === a.ariaLabelledByElements, Object.isFrozen(a.ariaLabelledByElements)].join());
t('alt', () => ids($('alt').ariaLabelledByElements));
t('explicit', () => { a.ariaLabelledByElements = [y, x, y]; return [ids(a.ariaLabelledByElements), JSON.stringify(a.getAttribute('aria-labelledby'))].join(' ') });
t('attr', () => { a.setAttribute('aria-labelledby', 'x'); return ids(a.ariaLabelledByElements) });
t('null', () => { a.ariaLabelledByElements = null; return [a.ariaLabelledByElements, a.hasAttribute('aria-labelledby')].join() });
const far = d.createElement('i'); far.id = 'far';
t('scope', () => { a.ariaActiveDescendantElement = far; const off = a.ariaActiveDescendantElement; d.body.append(far); return [off, a.ariaActiveDescendantElement === far, a.getAttribute('aria-activedescendant')].join() });
t('removed', () => { far.remove(); return String(a.ariaActiveDescendantElement) });
const frag = d.createElement('div'); frag.innerHTML = '<p aria-details=q></p><q id=q></q>';
t('disconnected', () => frag.firstChild.ariaDetailsElements[0] === frag.lastChild);
const host = $('d'), inner = host.shadowRoot.firstChild;
t('shadow', () => { inner.ariaErrorMessageElements = [x]; a.ariaFlowToElements = [inner]; return [ids(inner.ariaErrorMessageElements), ids(a.ariaFlowToElements)].join(' ') });
t('host', () => { a.ariaFlowToElements = [host]; a.ariaActiveDescendantElement = host; return [ids(a.ariaFlowToElements), a.ariaActiveDescendantElement === host].join() });
const b = $('b');
t('button', () => { b.popoverTargetElement = x; b.commandForElement = y; b.interestForElement = x; return [b.getAttribute('popovertarget'), b.getAttribute('commandfor'), b.getAttribute('interestfor'), b.popoverTargetElement === x, b.commandForElement === y, b.interestForElement === x].join() });
t('button attr', () => { b.setAttribute('popovertarget', 'y'); return b.popoverTargetElement === y });
t('type', () => b.popoverTargetElement = 1);
t('array type', () => a.ariaFlowToElements = [x, 2]);
// `ariaOwnsElements` — за экспериментальным флагом (`AOMAriaRelationshipPropertiesAriaOwns`).
t('aria actions', () => ['ariaActionsElements' in a, 'ariaOwnsElements' in a].join());
t('dsd', () => [host.shadowRoot.referenceTarget, host.getHTML({serializableShadowRoots: true})].join('|'));
t('clone', () => host.cloneNode(true).shadowRoot.referenceTarget);
const h2 = d.createElement('div'), h3 = d.createElement('div'), h4 = d.createElement('div');
t('attach', () => [h2.attachShadow({mode: 'open'}).referenceTarget, h3.attachShadow({mode: 'open', referenceTarget: 't'}).referenceTarget, h4.attachShadow({mode: 'open', referenceTarget: null}).referenceTarget].join());
t('set', () => { const r = h2.shadowRoot, v = []; for (const s of ['q', '', null, 5]) { r.referenceTarget = s; v.push(JSON.stringify(r.referenceTarget)) } return v.join() });
t('template', () => { const tp = d.createElement('template'); const was = tp.shadowRootReferenceTarget; tp.shadowRootReferenceTarget = 'z'; return [was, tp.getAttribute('shadowrootreferencetarget')].join() });
const ci = $('hi').shadowRoot.getElementById('ci');
t('form refs', () => [$('fi').form === $('hf'), $('li').list === $('hl'), ($('li').type = 'hidden', String($('li').list)), $('lb').control === $('hi'), ids([...ci.labels]), $('lb').form?.id, String($('lx').control)].join());
return out.join('\n') })()"####;

#[test]
fn attr_elements_and_reference_target() {
    let mut p = Page::load_with(HTML, LoadOptions::DEFAULT).expect("загрузка");
    let out = p.evaluate(SCRIPT).expect("сценарий");
    assert_eq!(
        out,
        "content: [x,y] true [] null
same: true,true
alt: [y]
explicit: [y,x] \"\"
attr: [x]
null: ,false
scope: ,true,
removed: null
disconnected: true
shadow: [x] []
host: [d],true
button: ,,,true,true,true
button attr: true
type: !TypeError|Failed to set the 'popoverTargetElement' property on 'HTMLButtonElement': Failed to convert value to 'Element'.
array type: !TypeError|Failed to set the 'ariaFlowToElements' property on 'Element': Failed to convert value to 'Element'.
aria actions: true,false
dsd: inner|<template shadowrootmode=\"open\" shadowrootserializable=\"\" shadowrootclonable=\"\" shadowrootreferencetarget=\"inner\"><b id=\"inner\" aria-errormessage=\"\"></b></template>
clone: inner
attach: ,t,
set: \"q\",\"\",null,\"5\"
template: ,z
form refs: true,true,null,true,[lb],cf,null"
    );
}

const HTML2: &[u8] = br#"<!DOCTYPE html><html><head></head><body>
<div id=a></div><span id=x></span><span id=y></span>
<button id=rb type=reset form=fh></button>
<div id=fh><template shadowrootmode=open shadowrootreferencetarget=rf><form id=rf><input id=ri value=d></form><form id=rf2><input id=ri2></form></template></div>
<label id=lab for=lh></label>
<div id=lh><template shadowrootmode=open shadowrootreferencetarget=c1><input id=c1><input id=c2></template></div>
<div id=sh><template shadowrootmode=open><form id=sf></form><input id=si form=sf></template></div>
<output id=o for="x  y"></output>
<fieldset id=fs form=fh><legend id=lg></legend></fieldset>
<object id=ob form=fh></object>
</body></html>"#;

const SCRIPT2: &str = r####"(() => { const d = document, out = []; const t = (n, f) => { try { out.push(n + ': ' + f()) } catch (e) { out.push(n + ': !' + e.name + '|' + e.message) } };
const $ = id => d.getElementById(id), ids = l => l === null ? 'null' : '[' + [...l].map(e => e.id).join() + ']';
const a = $('a');
t('ws', () => { a.setAttribute('aria-labelledby', 'x\u000by\u2003x\u00a0 \u3000y\u0085'); const r = ids(a.ariaLabelledByElements);
  a.setAttribute('aria-labelledby', 'x\u3000x'); return r + ',' + ids(a.ariaLabelledByElements) });
t('frozen', () => { a.setAttribute('aria-labelledby', 'x y'); const f1 = a.ariaLabelledByElements, same = f1 === a.ariaLabelledByElements;
  a.setAttribute('aria-labelledby', ' x\ty '); const f2 = a.ariaLabelledByElements;
  a.setAttribute('aria-labelledby', 'y'); const f3 = a.ariaLabelledByElements;
  return [same, f2 === f1, f3 === f1, ids(f3), f3 === a.ariaLabelledByElements].join() });
const fh = $('fh'), rf = fh.shadowRoot.getElementById('rf'), rf2 = fh.shadowRoot.getElementById('rf2'), ri = fh.shadowRoot.getElementById('ri');
const els = rf.elements;
t('form', () => [ids(els), $('rb').form === fh, $('fs').form === fh, $('lg').form === fh, $('ob').form === fh, String(d.createElement('legend').form)].join());
t('reset', () => { ri.value = 'n'; $('rb').click(); return ri.value });
t('retarget form', () => { fh.shadowRoot.referenceTarget = 'rf2'; return [ids(els), ids(rf2.elements), $('rb').form === fh, $('ob').form === fh].join() });
t('no target', () => { fh.shadowRoot.referenceTarget = null; return [ids(els), ids(rf2.elements), String($('rb').form), String($('lg').form)].join() });
const lh = $('lh'), c1 = lh.shadowRoot.getElementById('c1'), c2 = lh.shadowRoot.getElementById('c2'), l1 = c1.labels;
t('label', () => [$('lab').control === lh, ids(l1), ids(c2.labels)].join());
t('retarget label', () => { lh.shadowRoot.referenceTarget = 'c2'; return [$('lab').control === lh, ids(l1), ids(c2.labels)].join() });
t('shadow form attr', () => { const r = $('sh').shadowRoot; return [r.getElementById('si').form === r.getElementById('sf'), ids(r.getElementById('sf').elements)].join() });
t('detached labels', () => { const root = d.createElement('div'); d.body.append(root); const lb = d.createElement('label'); root.append(lb);
  const outer = d.createElement('x-o'); lb.append(outer); const inp = d.createElement('input'); inp.id = 'in';
  outer.attachShadow({mode: 'open', referenceTarget: 'in'}).append(inp); const before = inp.labels.length; root.remove(); return [before, inp.labels.length].join() });
const o = $('o');
t('htmlFor', () => [o.htmlFor instanceof DOMTokenList, o.htmlFor === o.htmlFor, [...o.htmlFor].join(), (o.htmlFor = 'q', o.getAttribute('for')), o.htmlFor.value].join());
t('htmlFor supports', () => o.htmlFor.supports('x'));
return out.join('\n') })()"####;

/// Блинковское деление списка `id`, тождество `FrozenArray`, `referenceTarget` в формах и
/// метках при смене цели (Blink `ShadowRoot::ReferenceTargetChanged`), `object.form`,
/// `legend.form`, `output.htmlFor`. Повторы `id` не схлопываются (Blink
/// `GetAttrAssociatedElements`), U+0085 (направленность `B`) и U+00A0 (`CS`) — не пробелы; сверено
/// с Chrome 157. `labels` после смены
/// цели — по спецификации; Chrome 157 отдаёт устаревший кэш `LabelsNodeList` (crbug.com/413427414,
/// WPT `label-for.html` у него FAIL). `form.elements`, прочитанные до смены цели, остаются прежними, как
/// у Chrome 157 (съёмка этой страницы после раскладки): кэш `HTMLFormControlsCollection` сбрасывают лишь
/// мутации и атрибуты (`ContainerNode::InvalidateNodeListCachesInAncestors`, container_node.cc:1747).
#[test]
fn reference_target_changes_and_form_links() {
    // Раскладка — только у страницы с профилем.
    let opts = LoadOptions { profile: Some(std::sync::Arc::new(crate::shadow_style::profile())), ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(HTML2, opts).expect("загрузка");
    p.evaluate("document.body.offsetWidth").expect("раскладка");
    let out = p.evaluate(SCRIPT2).expect("сценарий");
    assert_eq!(
        out,
        "ws: [x,y],[x,x]
frozen: true,true,false,[y],true
form: [rb,ri,fs,ob],true,true,true,true,null
reset: d
retarget form: [rb,ri,fs,ob],[rb,ri2,fs,ob],true,true
no target: [rb,ri,fs,ob],[rb,ri2,fs,ob],null,null
label: true,[lab],[]
retarget label: true,[],[lab]
shadow form attr: true,[si]
detached labels: 1,0
htmlFor: true,true,x,y,q,q
htmlFor supports: !TypeError|Failed to execute 'supports' on 'DOMTokenList': DOMTokenList has no supported tokens."
    );
}

/// Та же страница без раскладки до сценария и без `<object>` (чтение его свойства у Chrome само делает
/// раскладку, `HTMLPlugInElement::LayoutEmbeddedContentForJSBindings`): список бывшей цели собирается заново,
/// лишь когда запись `ri.value` или сброс формы создали внутреннюю тень поля. Ожидания — съёмка Chrome
/// 157.0.8103.78 Windows (tmp-d/s2-3012/layout-noobj-{write,reset,none}-win.txt).
#[test]
fn reference_target_changes_before_layout() {
    let html = std::str::from_utf8(HTML2).unwrap().replace("<object id=ob form=fh></object>\n", "");
    let links = |step: &str| {
        let script = SCRIPT2
            .replace(" $('ob').form === fh,", "")
            .replace(", $('ob').form === fh]", "]")
            .replace("ri.value = 'n'; $('rb').click();", step);
        assert!(!html.contains("id=ob") && !script.contains("'ob'") && !script.contains("ri.value = 'n'; $('rb')"));
        let mut p = Page::load_with(html.as_bytes(), LoadOptions::DEFAULT).expect("загрузка");
        let out = p.evaluate(&script).expect("сценарий");
        out.lines().filter(|l| l.starts_with("retarget form: ") || l.starts_with("no target: ")).collect::<Vec<_>>().join("\n")
    };
    let fresh = "retarget form: [ri],[rb,ri2,fs],true\nno target: [ri],[rb,ri2,fs],null,null";
    let stale = "retarget form: [rb,ri,fs],[rb,ri2,fs],true\nno target: [rb,ri,fs],[rb,ri2,fs],null,null";
    assert_eq!(links("ri.value = 'n';"), fresh);
    assert_eq!(links("$('rb').click();"), fresh);
    assert_eq!(links(""), stale);
}

/// Явно заданные элементы держатся слабо (Blink `ExplicitlySetAttrElementsMap` —
/// `WeakMember`): после сборки мусора удалённые элементы не живы, геттер их не отдаёт.
#[test]
fn explicit_attr_elements_are_weak() {
    let mut p = Page::load_with(b"<!DOCTYPE html><div id=a></div><i id=e></i><i id=f></i>", LoadOptions::DEFAULT).unwrap();
    p.evaluate(
        "(() => { const a = document.getElementById('a'), e = document.getElementById('e'), f = document.getElementById('f'); \
         e.own = 1; f.own = 1; a.ariaActiveDescendantElement = e; a.ariaFlowToElements = [f]; \
         globalThis.we = new WeakRef(e); globalThis.wf = new WeakRef(f); e.remove(); f.remove() })()",
    )
    .unwrap();
    p.collect_garbage_precise();
    let a = "document.getElementById('a')";
    let got = p
        .evaluate(&format!(
            "[String(we.deref()), String(wf.deref()), String({a}.ariaActiveDescendantElement), JSON.stringify({a}.ariaFlowToElements), {a}.getAttribute('aria-flowto')].join()"
        ))
        .unwrap();
    assert_eq!(got, "undefined,undefined,null,[],");
}

/// `submit` с отправителем — составное событие, путь режется по отправителю (Blink
/// `HTMLFormElement::PrepareForSubmission`, `SubmitEvent::DispatchEvent` →
/// `EventPath::AdjustForReferenceTarget`); без отправителя — не составное.
#[test]
fn submit_path_follows_submitter() {
    let html: &[u8] = br#"<!DOCTYPE html><body>
<div id=o><template shadowrootmode=open><button id=b form=m>s</button>
<div id=m><template shadowrootmode=open shadowrootreferencetarget=i><div id=i><template shadowrootmode=open shadowrootreferencetarget=f><form id=f></form></template></div></template></div>
<form id=g><button id=gb>t</button></form></template></div>
<form id=p><button id=pb>u</button></form></body>"#;
    let mut p = Page::load_with(html, LoadOptions::DEFAULT).unwrap();
    let out = p
        .evaluate(
            r#"(() => { const out = [], d = document, o = d.getElementById('o'), r = o.shadowRoot, m = r.getElementById('m'),
  i = m.shadowRoot.getElementById('i'), f = i.shadowRoot.getElementById('f'), g = r.getElementById('g'), pf = d.getElementById('p');
const on = (n, x) => x.addEventListener('submit', e => { e.preventDefault(); out.push(n + ':' + e.target.id + ':' + (e.submitter && e.submitter.id) + ':' + e.composed) });
on('f', f); on('i', i); on('m', m); on('o', o); on('g', g); on('d', d);
r.getElementById('b').click(); out.push('|'); r.getElementById('gb').click(); out.push('|'); d.getElementById('pb').click();
out.push('|'); pf.requestSubmit(); return out.join() })()"#,
        )
        .unwrap();
    assert_eq!(
        out,
        "f:f:b:true,i:i:b:true,m:m:b:true,|,g:g:gb:true,|,d:p:pb:true,|,d:p:null:false"
    );
}

/// Созданный скриптом `SubmitEvent` с `submitter` режет путь так же, как отправка формы: Blink
/// `SubmitEvent::DispatchEvent` (submit_event.cc:47-51) зовёт `AdjustForReferenceTarget` с
/// `relatedTarget()` независимо от того, кто создал событие. Ожидание снято с Chrome 157
/// (`chrome --headless=new --dump-dom`, linux).
#[test]
fn script_submit_event_path_follows_submitter() {
    let html: &[u8] = br#"<!DOCTYPE html><body>
<div id=o><template shadowrootmode=open><button id=b></button>
<div id=m><template shadowrootmode=open shadowrootreferencetarget=t><div id=t></div></template></div></template></div></body>"#;
    let mut p = Page::load_with(html, LoadOptions::DEFAULT).unwrap();
    let out = p
        .evaluate(
            r#"(() => { const out = [], d = document, o = d.getElementById('o'), r = o.shadowRoot, m = r.getElementById('m'),
  t = m.shadowRoot.getElementById('t'), b = r.getElementById('b');
const path = e => e.composedPath().map(n => n.id || (n.host ? 'sr:' + n.host.id : n.nodeName || 'W')).join(' ');
for (const [n, x] of [['t', t], ['m', m], ['o', o], ['d', d]])
  x.addEventListener('submit', e => out.push(n + ':' + path(e) + ':' + (e.submitter && e.submitter.id)));
t.dispatchEvent(new SubmitEvent('submit', {submitter: b, composed: true, bubbles: true})); out.push('|');
m.dispatchEvent(new SubmitEvent('submit', {submitter: t, composed: true, bubbles: true})); out.push('|');
t.dispatchEvent(new SubmitEvent('submit', {composed: true, bubbles: true})); out.push('|');
t.dispatchEvent(new SubmitEvent('submit', {submitter: b, bubbles: true}));
return out.join() })()"#,
        )
        .unwrap();
    assert_eq!(
        out,
        "t:t sr:m m sr:o:b,m:t sr:m m sr:o:b,|,m:m sr:o:t,|,\
         t:t sr:m m sr:o o BODY HTML #document W:null,m:t sr:m m sr:o o BODY HTML #document W:null,\
         o:t sr:m m sr:o o BODY HTML #document W:null,d:t sr:m m sr:o o BODY HTML #document W:null,|,t:t sr:m:b"
    );
}

/// `ToggleEvent` с источником (и созданный скриптом) режет путь по источнику (Blink
/// `ToggleEvent::DispatchEvent` → `EventPath::AdjustForReferenceTarget`): источник,
/// перенацеленный в дерево цели и равный ей, заменяется целью — путь не пуст. Не всплывает:
/// срабатывает у цели и у хозяев (фаза цели).
#[test]
fn toggle_path_follows_source() {
    let html: &[u8] = br#"<!DOCTYPE html><body>
<div id=o><template shadowrootmode=open><button id=b></button>
<div id=m><template shadowrootmode=open shadowrootreferencetarget=t><div id=t></div></template></div></template></div></body>"#;
    let mut p = Page::load_with(html, LoadOptions::DEFAULT).unwrap();
    let out = p
        .evaluate(
            r#"(() => { const out = [], d = document, o = d.getElementById('o'), r = o.shadowRoot, m = r.getElementById('m'),
  t = m.shadowRoot.getElementById('t'), b = r.getElementById('b');
const path = e => e.composedPath().map(n => n.id || (n.host ? 'sr:' + n.host.id : n.nodeName || 'W')).join(' ');
for (const [n, x] of [['t', t], ['m', m], ['o', o], ['d', d]]) for (const ty of ['beforetoggle', 'toggle'])
  x.addEventListener(ty, e => out.push(ty + '@' + n + ':' + path(e)));
t.dispatchEvent(new ToggleEvent('beforetoggle', {source: b, composed: true})); out.push('|');
m.dispatchEvent(new ToggleEvent('toggle', {source: t, composed: true})); out.push('|');
t.dispatchEvent(new ToggleEvent('toggle', {composed: true}));
return out.join() })()"#,
        )
        .unwrap();
    assert_eq!(
        out,
        "beforetoggle@t:t sr:m m sr:o,beforetoggle@m:t sr:m m sr:o,|,toggle@m:m sr:o,|,\
         toggle@t:t sr:m m sr:o o BODY HTML #document W,toggle@m:t sr:m m sr:o o BODY HTML #document W,\
         toggle@o:t sr:m m sr:o o BODY HTML #document W"
    );
}
