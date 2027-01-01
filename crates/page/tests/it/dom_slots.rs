//! Слоты: назначение по имени и ручное, `flatten`, `assignedSlot`, `slotchange` после `assign()`
//! (до промиса, поставленного после него: доставка — в микрозадаче наблюдателей), `slotchange` от
//! вставки, удаления, переименования слота и смены атрибута `slot`.
//! Ожидание — вывод того же сценария в Chrome 157.0.8103.78 linux (`--headless --dump-dom`, страница
//! с этим скриптом печатает результат в тело).
#![forbid(unsafe_code)]

use untra_page::{LoadOptions, Page};

const SCRIPT: &str = r####"(() => { const d = document, out = globalThis.out = []; const t = (n, f) => { try { out.push(n + ': ' + f()) } catch (e) { out.push(n + ': !' + e.name + '|' + e.message) } };
const I = l => l.map(n => n === null ? 'null' : n.id || n.data || n.nodeName).join();
const mk = (html, shadow, init) => { const h = d.createElement('div'); h.innerHTML = html; d.body.append(h); const r = h.attachShadow({mode: 'open', ...init}); r.innerHTML = shadow; return [h, r, i => r.getElementById(i)] };
const [h, r, g] = mk('T<b id=b1 slot=x></b><!--c--><b id=b2></b><b id=b3 slot=no></b>', '<slot id=s0><i id=f0></i></slot><slot id=s1 name=x></slot><slot id=s2 name=x><i id=f2></i>F</slot><slot id=s3 name=q><slot id=s4 name=w><i id=f4></i></slot></slot>');
const all = h.childNodes;
t('nodes', () => ['s0', 's1', 's2', 's3'].map(i => I(g(i).assignedNodes())).join('|'));
t('flat', () => ['s0', 's1', 's2', 's3'].map(i => I(g(i).assignedNodes({flatten: true}))).join('|'));
t('elements', () => ['s0', 's2'].map(i => I(g(i).assignedElements({flatten: true})) + '/' + I(g(i).assignedElements())).join('|'));
t('slot', () => I([...all].filter(n => n.nodeType != 8).map(n => n.assignedSlot)));
t('inner', () => I([g('f0').assignedSlot, g('s4').assignedSlot]));
all[1].slot = ''; t('moved', () => I(g('s0').assignedNodes()) + '|' + I(g('s1').assignedNodes()));
g('s0').name = 'no'; t('renamed', () => I(g('s0').assignedNodes()));
g('s1').remove(); all[1].slot = 'x'; t('second', () => I(g('s2').assignedNodes()));
t('no shadow', () => { const s = d.createElement('slot'); s.innerHTML = '<i></i>'; return s.assignedNodes().length + '' + s.assignedNodes({flatten: true}).length });
t('closed', () => { const c = d.createElement('div'); c.innerHTML = '<b></b>'; const q = c.attachShadow({mode: 'closed'}); q.innerHTML = '<slot id=k></slot>'; return c.firstChild.assignedSlot + '' + q.firstChild.assignedNodes().length });
const [m, mr, mg] = mk('<b id=m1></b><b id=m2></b>T', '<slot id=p1></slot><div><slot id=p2><i id=mf></i></slot></div>', {slotAssignment: 'manual'});
const [m1, m2, mt] = m.childNodes, p1 = mg('p1'), p2 = mg('p2');
const L = n => n.addEventListener('slotchange', e => out.push(`event ${n.id || n.nodeName} ${e.target.id} ${e.bubbles}${e.composed}${e.isTrusted} ${I(e.target.assignedNodes())}`));
[p1, p2, mr].forEach(L);
t('manual 0', () => I(p1.assignedNodes()) + '|' + I(p2.assignedNodes({flatten: true})));
t('assign', () => { p2.assign(mt, m1, m1); p1.assign(m2, m1); return I(p1.assignedNodes()) + '|' + I(p2.assignedNodes()) + '|' + I([m1.assignedSlot, m2.assignedSlot, mt.assignedSlot]) });
Promise.resolve().then(() => out.push('promise'));
t('bad', () => p1.assign(d.createComment('')));
t('foreign', () => { const o = d.createElement('b'); o.id = 'o'; p1.assign(m2, m1, o); const s = I(p1.assignedNodes()) + o.assignedSlot; m.append(o); return s + I(p1.assignedNodes()) + I([o.assignedSlot]) });
new MutationObserver(() => out.push('mo')).observe(m, {attributes: true}); m.id = 'm';
setTimeout(() => { p1.assign(m2, m1, d.getElementById('o')); p2.assign(); Promise.resolve().then(() => out.push('promise 2')); p2.assign(); m.id = 'n'; setTimeout(() => out.push('end'), 0) }, 0);
return '' })()"####;

const CHROME: &str = r####"nodes: T,b2|b1||
flat: T,b2|b1|f2,F|f4
elements: b2/b2|f2/
slot: s0,s1,s0,null
inner: null,null
moved: T,b1,b2|
renamed: b3
second: b1
no shadow: 00
closed: null1
manual 0: |mf
assign: m2,m1|T|p1,p1,p2
bad: !TypeError|Failed to execute 'assign' on 'HTMLSlotElement': The provided value is not of type '(Element or Text)'.
foreign: m2,m1nullm2,m1,op1
mo
event p2 p2 truefalsetrue T
event #document-fragment p2 truefalsetrue T
event p1 p1 truefalsetrue m2,m1,o
event #document-fragment p1 truefalsetrue m2,m1,o
promise
mo
event p2 p2 truefalsetrue 
event #document-fragment p2 truefalsetrue 
promise 2
end"####;

#[test]
fn slots() {
    let mut p = Page::load_with(b"<!DOCTYPE html><html><head></head><body></body></html>", LoadOptions::DEFAULT).expect("загрузка");
    let out = p.evaluate(SCRIPT).expect("сценарий");
    assert_eq!(out, "");
    p.run_until_idle(Default::default());
    let out = p.evaluate(r#"globalThis.out.join("\n")"#).expect("результат");
    assert_eq!(out, CHROME);
}

/// Шаги разделены таймером; слушатель — на каждом слоте (снятый слот получает событие вне корня).
const STEPS: &str = r####"(() => { (async () => { const d = document, out = globalThis.out = [];
const seen = new WeakSet(), roots = [];
const reg = () => roots.forEach(r => r.querySelectorAll('slot').forEach(s => { if (seen.has(s)) return; seen.add(s); s.addEventListener('slotchange', e => { if (e.target === s) out.push('  ' + s.id + (s.isConnected ? '' : '(off)') + ':' + s.assignedNodes().map(n => n.id || n.data || n.nodeName).join()) }) }));
const tick = () => new Promise(r => setTimeout(r, 0));
const mk = (html, shadow, init) => { const h = d.createElement('div'); h.innerHTML = html; d.body.append(h); const r = h.attachShadow({mode: 'open', ...init}); r.innerHTML = shadow; roots.push(r); reg(); return [h, r, i => r.getElementById(i)] };
const [h, r, g] = mk('<b id=a1 slot=a></b>', '<slot id=s0></slot><slot id=sa name=a></slot><slot id=sq name=q><slot id=sw name=w><i id=fw></i></slot></slot><slot id=se name=e></slot>');
const el = (id, slot) => { const b = d.createElement('b'); b.id = id; if (slot != null) b.setAttribute('slot', slot); return b };
const steps = [
 ['append a2', () => h.append(el('a2', 'a'))],
 ['append text', () => h.append('T')],
 ['append comment', () => h.append(d.createComment('c'))],
 ['remove a2', () => d.getElementById('a2').remove()],
 ['slot a before', () => { const s = d.createElement('slot'); s.id = 'sa0'; s.name = 'a'; r.prepend(s) }],
 ['slot a after', () => { const s = d.createElement('slot'); s.id = 'sa2'; s.name = 'a'; r.append(s) }],
 ['slot b no child', () => { const s = d.createElement('slot'); s.id = 'sb'; s.name = 'b'; r.append(s) }],
 ['remove sa0', () => g('sa0').remove()],
 ['remove sa2 (inactive)', () => g('sa2').remove()],
 ['rename sa->b', () => { h.append(el('b1', 'b')); g('sa').name = 'b' }],
 ['rename back', () => { g('sa').name = 'a' }],
 ['child slot a->z', () => d.getElementById('a1').slot = 'z'],
 ['child slot z->b', () => d.getElementById('a1').slot = 'b'],
 ['setAttribute slot empty', () => { const b = el('n1'); h.append(b); return tick().then(() => { out.push(' (set)'); b.setAttribute('slot', '') }) }],
 ['removeAttribute slot', () => d.getElementById('n1').removeAttribute('slot')],
 ['fallback to empty slot', () => g('se').append('F')],
 ['fallback to busy slot', () => g('sa').append('G')],
 ['remove fallback', () => g('se').firstChild.remove()],
 ['nested w', () => h.append(el('w1', 'w'))],
 ['fragment', () => { const f = d.createDocumentFragment(); f.append(el('f1', 'a'), el('f2', 'q'), 'U'); h.append(f) }],
 ['host innerHTML', () => { h.innerHTML = '<i id=x1 slot=a></i>X' }],
 ['host textContent', () => { h.textContent = 'Y' }],
 ['move slot', () => r.append(g('sa'))],
 ['move slot q before sa', () => r.insertBefore(g('sq'), g('s0'))],
 ['remove slot with child', () => { h.append(el('e1', 'e')); return tick().then(() => { out.push(' (rm)'); g('se').remove() }) }],
 ['shadow innerHTML', () => { r.innerHTML = '<slot id=t0></slot><slot id=ta name=a></slot>' }],
 ['slot name empty attr', () => g('t0').setAttribute('name', '')],
 ['clone', () => { const [c] = mk('<b id=c1></b>', '<slot id=c0></slot>', {clonable: true}); const k = c.cloneNode(true); roots.push(k.shadowRoot); k.shadowRoot.firstChild.id = 'k0'; d.body.append(k) }],
 ['remove host', () => h.remove()],
 ['readd host', () => d.body.append(h)],
 ['data change', () => { h.firstChild.data = 'Z' }],
 ['promise order', () => { h.append('P'); Promise.resolve().then(() => out.push('  promise')) }],
 ['non-host slot attr', () => { const x = d.createElement('div'); x.append(el('nh', 'a')); x.firstChild.slot = 'q' }],
];
for (const [n, f] of steps) { out.push(n); try { const p = f(); reg(); await p } catch (e) { out.push('  !' + e) } await tick() }
const [m, mr, mg] = mk('<b id=m1></b><b id=m2 slot=x></b>', '<slot id=p1></slot><slot id=px name=x></slot>', {slotAssignment: 'manual'});
const m1 = d.getElementById('m1');
const p1 = mg('p1');
const steps2 = [
 ['m assign', () => mg('p1').assign(m1)],
 ['m remove assigned', () => m1.remove()],
 ['m readd assigned', () => m.append(m1)],
 ['m append unassigned', () => m.append(el('m3', 'x'))],
 ['m slot attr', () => d.getElementById('m2').slot = 'y'],
 ['m rename', () => mg('px').name = 'y'],
 ['m new slot x', () => { const s = d.createElement('slot'); s.id = 'pn'; s.name = 'y'; mr.prepend(s) }],
 ['m fallback', () => mg('px').append('F')],
 ['m remove slot with manual', () => mg('p1').remove()],
 ['m readd slot', () => mr.append(p1)],
];
for (const [n, f] of steps2) { out.push(n); try { const p = f(); reg(); await p } catch (e) { out.push('  !' + e) } await tick() }
out.push('end') })(); return '' })()"####;

const STEPS_CHROME: &str = r####"append a2
  sa:a1,a2
append text
  s0:T
append comment
remove a2
  sa:a1
slot a before
  sa0:a1
  sa:
slot a after
slot b no child
remove sa0
  sa0(off):
  sa:a1
remove sa2 (inactive)
rename sa->b
  sb:
  sa:b1
rename back
  sa:a1
  sb:b1
child slot a->z
  sa:
child slot z->b
  sb:a1,b1
setAttribute slot empty
  s0:T,n1
 (set)
  s0:T,n1
removeAttribute slot
  s0:T,n1
fallback to empty slot
  se:
fallback to busy slot
  sa:
remove fallback
  se:
nested w
  sw:w1
fragment
  sa:f1
  sq:f2
  s0:T,n1,U
host innerHTML
  sb:
  s0:X
  sw:
  sa:x1
  sq:
host textContent
  sa:
  s0:Y
move slot
move slot q before sa
remove slot with child
  se:e1
 (rm)
  se(off):
shadow innerHTML
  s0(off):
  t0:Y
slot name empty attr
  t0:Y
clone
  c0:c1
  k0:c1
remove host
readd host
data change
promise order
  t0:Z,P
  promise
non-host slot attr
m assign
  p1:m1
m remove assigned
  p1:
m readd assigned
  p1:m1
m append unassigned
m slot attr
m rename
  px:
m new slot x
m fallback
m remove slot with manual
  p1(off):
m readd slot
end"####;

#[test]
fn slotchange_from_tree_changes() {
    let mut p = Page::load_with(b"<!DOCTYPE html><html><head></head><body></body></html>", LoadOptions::DEFAULT).expect("загрузка");
    assert_eq!(p.evaluate(STEPS).expect("сценарий"), "");
    p.run_until_idle(Default::default());
    let out = p.evaluate(r#"globalThis.out.join("\n")"#).expect("результат");
    assert_eq!(out, STEPS_CHROME);
}
