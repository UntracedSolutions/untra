//! Декларативные теневые корни (`<template shadowrootmode>`), `attachShadow` поверх них, `getHTML`,
//! `setHTMLUnsafe`, `Document.parseHTMLUnsafe`. Правила — Blink 157 (`HTMLConstructionSite::
//! InsertHTMLTemplateElement`, `Element::attachShadow`, `MarkupAccumulator::GetShadowTree`); ожидания —
//! из WPT `shadow-dom/declarative/*` (все подтесты проходят в Chrome 157).
#![forbid(unsafe_code)]

use untra_page::{LoadOptions, Page};

const HTML: &[u8] = br#"<!DOCTYPE html><html><head></head><body>
<div id=h><template shadowrootmode=open shadowrootserializable><b>in</b></template><i>light</i></div>
<div id=c><template shadowrootmode=closed>x</template></div>
<div id=r><template shadowrootmode=open>1</template><template shadowrootmode=open>2</template></div>
<a id=a><template shadowrootmode=open>z</template></a>
<div id=v><template shadowrootmode=invalid>w</template></div>
<div id=n><template shadowrootmode=open shadowrootserializable><p><template shadowrootmode=closed shadowrootserializable shadowrootclonable>deep</template>mid</p></template>top</div>
<div id=s><template shadowrootmode=open><script>window.seen = [document.getElementById('s').shadowRoot !== null, String(document.currentScript)].join()</script></template></div>
<script>customElements.define('x-off', class extends HTMLElement { static get disabledFeatures() { return ['shadow'] } })</script>
<x-off id=off><template shadowrootmode=open>o</template></x-off>
<template id=t><div><template shadowrootmode=open>inert</template></div></template>
</body></html>"#;

const SCRIPT: &str = r####"(() => { const d = document, out = []; const t = (n, f) => { try { out.push(n + ': ' + f()) } catch (e) { out.push(n + ': !' + e.name + '|' + e.message) } };
const $ = id => d.getElementById(id);
const h = $('h');
t('parsed', () => [h.shadowRoot.innerHTML, h.innerHTML, h.shadowRoot.serializable, d.querySelectorAll('template').length].join('|'));
t('gethtml', () => [h.getHTML(), h.getHTML({serializableShadowRoots: true})].join('|'));
t('outer', () => $('h').outerHTML);
t('descendant', () => d.body.getHTML({serializableShadowRoots: true}).includes('<div id="h"><template shadowrootmode="open" shadowrootserializable=""><b>in</b></template><i>light</i></div>'));
const c = $('c');
t('closed', () => c.shadowRoot);
t('mismatch', () => c.attachShadow({mode: 'open'}));
const cr = c.attachShadow({mode: 'closed', delegatesFocus: true, serializable: true});
t('taken', () => [cr.childNodes.length, cr.mode, cr.delegatesFocus, cr.serializable].join());
t('again', () => c.attachShadow({mode: 'closed'}));
t('provided', () => { cr.innerHTML = '<s>k</s>'; return [c.getHTML({serializableShadowRoots: true}), c.getHTML({shadowRoots: [cr]})].join('|') });
t('repeats', () => [$('r').shadowRoot.innerHTML, $('r').innerHTML].join('|'));
t('badhost', () => [$('a').shadowRoot, $('a').innerHTML].join('|'));
t('badmode', () => [$('v').shadowRoot, $('v').innerHTML].join('|'));
t('nested', () => $('n').getHTML({serializableShadowRoots: true}));
t('nested-root', () => $('n').shadowRoot.getHTML({serializableShadowRoots: true}));
t('script', () => window.seen);
t('disabled', () => [$('off').shadowRoot, $('off').innerHTML].join('|'));
t('disabled-attach', () => $('off').attachShadow({mode: 'open'}));
t('inert', () => { const x = $('t').content.firstChild; return [x.shadowRoot && x.shadowRoot.innerHTML, $('t').innerHTML].join('|') });
const src = '<div><template shadowrootmode=open shadowrootclonable shadowrootdelegatesfocus shadowrootslotassignment=MANUAL>q</template></div>';
t('innerHTML', () => { const e = d.createElement('div'); e.innerHTML = src; return [e.firstChild.shadowRoot, e.innerHTML].join('|') });
t('unsafe', () => { const e = d.createElement('div'); e.setHTMLUnsafe(src); const r = e.firstChild.shadowRoot; return [r.innerHTML, r.clonable, r.delegatesFocus, r.slotAssignment, r.serializable, e.innerHTML].join('|') });
t('unsafe-top', () => { const e = d.createElement('div'); e.setHTMLUnsafe('<template shadowrootmode=open>x</template>'); return [e.shadowRoot, e.innerHTML].join('|') });
t('unsafe-root', () => { const e = d.createElement('div'); const r = e.attachShadow({mode: 'open'}); r.setHTMLUnsafe(src); return [r.firstChild.shadowRoot.innerHTML, r.getHTML({shadowRoots: [r.firstChild.shadowRoot]})].join('|') });
t('clone', () => { const e = d.createElement('div'); e.setHTMLUnsafe(src); const k = e.firstChild.cloneNode(true); const r = k.shadowRoot; r.append('!'); return [r.innerHTML, k.attachShadow({mode: 'open'}).childNodes.length].join() });
t('parse', () => { const doc = Document.parseHTMLUnsafe(src); const r = doc.body.firstChild.shadowRoot; return [doc.contentType, doc.URL, doc.readyState, r.innerHTML, doc.body.innerHTML].join('|') });
t('domparser', () => { const doc = new DOMParser().parseFromString(src, 'text/html'); return [doc.body.firstChild.shadowRoot, doc.body.innerHTML].join('|') });
t('contextual', () => { const f = d.createRange().createContextualFragment(src); return f.firstChild.shadowRoot });
t('adjacent', () => { const e = d.createElement('div'); e.insertAdjacentHTML('afterbegin', src); return e.firstChild.shadowRoot });
return out.join('\n') })()"####;

#[test]
fn declarative_shadow_roots() {
    let mut p = Page::load_with(HTML, LoadOptions::DEFAULT).expect("загрузка");
    let out = p.evaluate(SCRIPT).expect("сценарий");
    assert_eq!(
        out,
        "parsed: <b>in</b>|<i>light</i>|true|5
gethtml: <i>light</i>|<template shadowrootmode=\"open\" shadowrootserializable=\"\"><b>in</b></template><i>light</i>
outer: <div id=\"h\"><i>light</i></div>
descendant: true
closed: null
mismatch: !NotSupportedError|Failed to execute 'attachShadow' on 'Element': The requested mode does not match the existing declarative shadow root's mode
taken: 0,closed,false,false
again: !NotSupportedError|Failed to execute 'attachShadow' on 'Element': Shadow root cannot be created on a host which already hosts a shadow tree.
provided: |<template shadowrootmode=\"closed\"><s>k</s></template>
repeats: 1|<template shadowrootmode=\"open\">2</template>
badhost: |<template shadowrootmode=\"open\">z</template>
badmode: |<template shadowrootmode=\"invalid\">w</template>
nested: <template shadowrootmode=\"open\" shadowrootserializable=\"\"><p><template shadowrootmode=\"closed\" shadowrootserializable=\"\" shadowrootclonable=\"\">deep</template>mid</p></template>top
nested-root: <p><template shadowrootmode=\"closed\" shadowrootserializable=\"\" shadowrootclonable=\"\">deep</template>mid</p>
script: true,null
disabled: |<template shadowrootmode=\"open\">o</template>
disabled-attach: !NotSupportedError|Failed to execute 'attachShadow' on 'Element': attachShadow() is disabled by disabledFeatures static field.
inert: inert|<div></div>
innerHTML: |<div><template shadowrootmode=\"open\" shadowrootclonable=\"\" shadowrootdelegatesfocus=\"\" shadowrootslotassignment=\"MANUAL\">q</template></div>
unsafe: q|true|true|manual|false|<div></div>
unsafe-top: |<template shadowrootmode=\"open\">x</template>
unsafe-root: q|<div><template shadowrootmode=\"open\" shadowrootdelegatesfocus=\"\" shadowrootslotassignment=\"manual\" shadowrootclonable=\"\">q</template></div>
clone: q!,0
parse: text/html|about:blank|complete|q|<div></div>
domparser: |<div><template shadowrootmode=\"open\" shadowrootclonable=\"\" shadowrootdelegatesfocus=\"\" shadowrootslotassignment=\"MANUAL\">q</template></div>
contextual: null
adjacent: null"
    );
}
