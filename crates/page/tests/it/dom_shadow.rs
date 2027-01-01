//! Теневые корни: `attachShadow`, `ShadowRoot`, связь с документом, клонирование и перенос.
//! Правила — Blink 157 (`Element::attachShadow`, `Document::adoptNode`); весь вывод сверен с Chrome 157 linux.
#![forbid(unsafe_code)]

use untra_page::{LoadOptions, Page};

const SCRIPT: &str = r####"(() => { const d = document, out = []; const t = (n, f) => { try { out.push(n + ': ' + f()) } catch (e) { out.push(n + ': !' + e.name + '|' + e.message) } };
const h = d.createElement('div'); d.body.appendChild(h);
const r = h.attachShadow({mode: 'open', delegatesFocus: true});
t('iface', () => [Object.prototype.toString.call(r), r instanceof DocumentFragment, r.nodeType, r.nodeName, r.parentNode].join());
t('props', () => [r.mode, r.host === h, r.delegatesFocus, r.slotAssignment, r.clonable, r.serializable, h.shadowRoot === r].join());
t('twice', () => h.attachShadow({mode: 'open'}));
t('img', () => d.createElement('img').attachShadow({mode: 'open'}));
t('custom', () => d.createElement('x-a').attachShadow({mode: 'closed', slotAssignment: 'manual'}).slotAssignment);
const c = d.createElement('p'); c.attachShadow({mode: 'closed'});
t('closed', () => c.shadowRoot);
r.innerHTML = '<b id=q>in</b>';
const b = r.firstChild;
t('html', () => r.innerHTML + '|' + h.innerHTML + '|' + h.textContent);
t('scope', () => [d.getElementById('q'), d.querySelector('b'), r.getElementById('q') === b, d.body.contains(b)].join());
t('root', () => [b.getRootNode() === r, b.getRootNode({composed: true}) === d, b.isConnected, r.isConnected].join());
h.remove();
t('off', () => [b.isConnected, b.getRootNode({composed: true}) === h].join());
t('cycle', () => b.appendChild(h));
t('clone', () => r.cloneNode());
t('import', () => d.importNode(r));
t('adopt', () => d.adoptNode(r));
const other = d.implementation.createHTMLDocument('');
other.adoptNode(h);
t('adopted', () => [r.ownerDocument === other, b.ownerDocument === other].join());
t('copy', () => h.cloneNode(true).shadowRoot);
const k = d.createElement('div'); k.attachShadow({mode: 'open', clonable: true}).innerHTML = '<i>1</i>';
t('clonable', () => { const x = k.cloneNode(); return [x.shadowRoot !== k.shadowRoot, x.shadowRoot.innerHTML, x.shadowRoot.host === x].join() });
return out.join('\n') })()"####;

#[test]
fn shadow_roots() {
    let mut p = Page::load_with(b"<!DOCTYPE html><html><head></head><body></body></html>", LoadOptions::DEFAULT).expect("загрузка");
    let out = p.evaluate(SCRIPT).expect("сценарий");
    assert_eq!(
        out,
        "iface: [object ShadowRoot],true,11,#document-fragment,
props: open,true,true,named,false,false,true
twice: !NotSupportedError|Failed to execute 'attachShadow' on 'Element': Shadow root cannot be created on a host which already hosts a shadow tree.
img: !NotSupportedError|Failed to execute 'attachShadow' on 'Element': This element does not support attachShadow
custom: manual
closed: null
html: <b id=\"q\">in</b>||
scope: ,,true,false
root: true,true,true,true
off: false,true
cycle: !HierarchyRequestError|Failed to execute 'appendChild' on 'Node': The new child element contains the parent.
clone: !NotSupportedError|Failed to execute 'cloneNode' on 'Node': ShadowRoot nodes are not clonable.
import: !NotSupportedError|Failed to execute 'importNode' on 'Document': The node provided is a shadow root, which may not be imported.
adopt: !HierarchyRequestError|Failed to execute 'adoptNode' on 'Document': The node provided is a shadow root, which may not be adopted.
adopted: true,true
copy: null
clonable: true,<i>1</i>,true"
    );
}
