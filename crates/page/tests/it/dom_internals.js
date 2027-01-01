(() => {
const out = [];
const t = (n, f) => { try { out.push(n + ': ' + f()); } catch (e) { out.push(n + ': ' + e.name + ': ' + e.message); } };
const b = document.body;
let log = [];
class F extends HTMLElement {
  static formAssociated = true;
  constructor() { super(); this.i = this.attachInternals(); }
  formAssociatedCallback(f) { log.push(this.id + ' assoc ' + (f && f.id)); }
  formDisabledCallback(d) { log.push(this.id + ' disabled ' + d); }
  formResetCallback() { log.push(this.id + ' reset'); }
}
customElements.define('x-f', F);
class P extends HTMLElement {}
customElements.define('x-p', P);
class N extends HTMLElement { static disabledFeatures = ['internals']; }
customElements.define('x-n', N);
class B extends HTMLDivElement {}
customElements.define('x-b', B, { extends: 'div' });
const flush = () => { const s = log.join(';'); log = []; return s; };

t('type', () => Object.prototype.toString.call(document.createElement('x-f').i) + Object.prototype.toString.call(document.createElement('x-f').i.states));
t('plain', () => document.createElement('div').attachInternals());
t('dashUndefined', () => document.createElement('x-zzz').attachInternals());
t('builtin', () => document.createElement('div', { is: 'x-b' }).attachInternals());
t('disabled', () => document.createElement('x-n').attachInternals());
t('twice', () => { const p = document.createElement('x-p'); p.attachInternals(); p.attachInternals(); });
t('before', () => { const u = document.createElementNS('http://www.w3.org/1999/xhtml', 'x-later'); customElements.define('x-later', class extends HTMLElement {}); u.attachInternals(); });
const p = document.createElement('x-p');
const pi = p.attachInternals();
for (const k of ['form', 'willValidate', 'validity', 'validationMessage', 'labels']) t('nf-' + k, () => pi[k]);
t('nf-set', () => pi.setFormValue('a'));
t('nf-valid', () => pi.setValidity({}));
t('nf-check', () => pi.checkValidity());
t('nf-report', () => pi.reportValidity());
t('shadow', () => { const e = document.createElement('x-p'); const i = e.attachInternals(); const a = i.shadowRoot; const r = e.attachShadow({ mode: 'closed' }); return [a, i.shadowRoot === r].join(); });
t('shadowEarly', () => { const e = document.createElement('x-early'); e.attachShadow({ mode: 'open' }); let r; customElements.define('x-early', class extends HTMLElement { constructor() { super(); r = this.attachInternals().shadowRoot; } }); customElements.upgrade(e); return r; });

b.innerHTML = '<form id=fm><label for=a>la</label><x-f id=a name=n></x-f><fieldset id=fs><x-f id=b name=m></x-f></fieldset></form>';
const fm = document.getElementById('fm'), a = document.getElementById('a'), x = document.getElementById('b'), fs = document.getElementById('fs');
t('parsed', flush);
t('form', () => a.i.form === fm);
t('elements', () => Array.from(fm.elements, e => e.id || e.localName).join() + ' ' + fm.length);
t('labels', () => [a.i.labels.length, a.i.labels[0].textContent, a.i.labels === a.i.labels].join());
t('will', () => [a.i.willValidate, a.i.validity.valid, JSON.stringify(a.i.validationMessage), a.i.checkValidity()].join());
t('emptyMsg', () => a.i.setValidity({ valueMissing: true }));
t('badAnchor', () => a.i.setValidity({ valueMissing: true }, 'm', fm));
t('set', () => { a.i.setValidity({ patternMismatch: true, tooLong: true }, 'bad!'); const v = a.i.validity; return [v.valid, v.patternMismatch, v.tooLong, v.valueMissing, a.i.validationMessage, fm.checkValidity()].join(); });
t('invalidEvent', () => { let n = 0; a.oninvalid = () => n++; const r = [a.i.checkValidity(), a.i.reportValidity(), n]; a.oninvalid = null; return r.join(); });
t('readonly', () => { a.setAttribute('readonly', ''); const r = [a.i.willValidate, a.i.validationMessage, a.i.checkValidity(), a.i.validity.valid]; a.removeAttribute('readonly'); return r.join(); });
t('crlf', () => { a.i.setValidity({ customError: true }, 'a\r\nb\rc'); return JSON.stringify(a.i.validationMessage); });
t('custom', () => { a.i.setValidity({ customError: false }, 'ignored'); return [a.i.validity.valid, JSON.stringify(a.i.validationMessage)].join(); });
t('entries', () => { a.i.setFormValue('va'); x.i.setFormValue('vb'); return JSON.stringify([...new FormData(fm)]); });
t('file', () => { a.i.setFormValue(new File(['12'], 'f.txt')); const e = [...new FormData(fm)][0]; return [e[0], e[1].name, e[1].size].join(); });
t('data', () => { const d = new FormData(); d.append('k1', 'v1'); d.append('k2', 'v2'); a.i.setFormValue(d); d.append('k3', 'v3'); return JSON.stringify([...new FormData(fm)]); });
t('null', () => { a.i.setFormValue(null); return JSON.stringify([...new FormData(fm)]); });
t('usv', () => { a.i.setFormValue(12); return JSON.stringify([...new FormData(fm)]); });
t('noname', () => { a.removeAttribute('name'); const r = JSON.stringify([...new FormData(fm)]); a.setAttribute('name', 'n'); return r; });
flush();
t('fsDisable', () => { fs.disabled = true; return [flush(), x.matches(':disabled'), a.matches(':disabled'), a.matches(':enabled'), x.i.willValidate, JSON.stringify([...new FormData(fm)])].join('|'); });
t('fsEnable', () => { fs.disabled = false; return [flush(), x.matches(':enabled')].join('|'); });
t('ownDisable', () => { a.setAttribute('disabled', ''); const r = [flush(), a.matches(':disabled'), a.i.willValidate]; a.removeAttribute('disabled'); r.push(flush()); return r.join('|'); });
t('reset', () => { fm.reset(); return flush(); });
t('move', () => { b.appendChild(a); const r = [flush(), a.i.form]; a.setAttribute('form', 'fm'); r.push(flush()); fm.id = 'zz'; r.push(flush()); fm.id = 'fm'; r.push(flush()); a.removeAttribute('form'); r.push(flush()); return r.join('|'); });
t('remove', () => { fs.remove(); return flush(); });
t('insertDisabled', () => { const s = document.createElement('fieldset'); s.disabled = true; fm.appendChild(s); const e = document.createElement('x-f'); e.id = 'c'; s.appendChild(e); return flush(); });
t('upgradeLate', () => { const d = document.createElement('div'); d.innerHTML = '<form id=lf><x-up id=u></x-up></form>'; b.appendChild(d); customElements.define('x-up', class extends F {}); return flush(); });
t('states', () => { const s = a.i.states; s.add('on'); s.add('on'); const r = [s.size, s.has('on'), a.matches(':state(on)'), a.matches(':state(off)')]; s.add('two'); r.push([...s].join('/'), s.delete('on'), s.delete('on'), a.matches(':state(on)'), a.matches('x-f:state(two)')); s.clear(); r.push(s.size, a.matches(':state(two)')); return r.join(); });
t('aria', () => { const i = a.i; const r = [i.role, i.ariaLabel]; i.role = 'button'; i.ariaLabel = 'L'; i.ariaValueNow = 5; r.push(i.role, i.ariaLabel, JSON.stringify(i.ariaValueNow), a.getAttribute('role'), a.getAttribute('aria-label')); i.role = null; r.push(i.role); return r.join(); });
const g = document.createElement('div');
g.innerHTML = '<form id=sf><x-f id=s tabindex=0 name=s></x-f><button id=sb></button></form>';
b.appendChild(g);
const sf = document.getElementById('sf'), se = document.getElementById('s');
t('submit', () => { let n = 0, sub = 0; sf.onsubmit = e => { sub++; e.preventDefault(); }; se.oninvalid = () => n++; se.i.setValidity({ valueMissing: true }, 'm'); sf.requestSubmit(); const r = [n, sub, document.activeElement === se]; se.i.setValidity({}); sf.requestSubmit(); r.push(n, sub); return r.join(); });
t('anchor', () => { const k = document.createElement('input'); se.appendChild(k); se.i.setValidity({ customError: true }, 'm', k); se.blur(); const r = [se.i.reportValidity(), document.activeElement === k]; return r.join(); });
t('handlerScope', () => { se.setAttribute('onclick', 'window.__s = typeof sb + (sb && sb.id)'); se.click(); return window.__s; });
t('order', () => {
  let l = [];
  customElements.define('x-o', class extends HTMLElement {
    static formAssociated = true;
    static observedAttributes = ['form', 'disabled'];
    connectedCallback() { l.push('conn'); }
    disconnectedCallback() { l.push('disc'); }
    attributeChangedCallback(n, o, v) { l.push('attr ' + n + '=' + v); }
    formAssociatedCallback(f) { l.push('assoc ' + (f && f.id)); }
    formDisabledCallback(d) { l.push('dis ' + d); }
  });
  const r = [], step = (n, f) => { l = []; f(); r.push(n + '[' + l.join(' ') + ']'); };
  const f = document.createElement('form'); f.id = 'of'; b.appendChild(f);
  const s = document.createElement('fieldset'); s.disabled = true; f.appendChild(s);
  const e = document.createElement('x-o');
  step('insert', () => f.appendChild(e));
  step('remove', () => e.remove());
  step('insertDisabled', () => s.appendChild(e));
  step('removeDisabled', () => e.remove());
  b.appendChild(e);
  step('formAttr', () => e.setAttribute('form', 'of'));
  step('formAttrOff', () => e.removeAttribute('form'));
  step('disabled', () => e.setAttribute('disabled', ''));
  step('enabled', () => e.removeAttribute('disabled'));
  step('parsed', () => { const d = document.createElement('div'); b.appendChild(d); d.innerHTML = '<form id=pf><fieldset disabled><x-o></x-o></fieldset></form>'; });
  step('upgrade', () => { const d = document.createElement('div'); d.innerHTML = '<form id=uf><fieldset disabled><x-q disabled form=zz></x-q></fieldset></form>'; b.appendChild(d); customElements.define('x-q', class extends customElements.get('x-o') {}); });
  return r.join(' ');
});
t('subtree', () => {
  let l = [];
  customElements.define('x-s1', class extends HTMLElement {
    static formAssociated = true;
    formAssociatedCallback(f) { l.push('s1 assoc ' + (f && f.id)); }
    formDisabledCallback(d) { l.push('s1 dis ' + d); }
  });
  customElements.define('x-s2', class extends HTMLElement {
    static formAssociated = true;
    connectedCallback() { l.push('s2 conn'); }
    disconnectedCallback() { l.push('s2 disc'); }
    formAssociatedCallback(f) { l.push('s2 assoc ' + (f && f.id)); }
    formDisabledCallback(d) { l.push('s2 dis ' + d); }
  });
  const r = [], step = (n, f) => { l = []; f(); r.push(n + '[' + l.join(' / ') + ']'); };
  const f = document.createElement('form'); f.id = 'sf2'; b.appendChild(f);
  const fs = document.createElement('fieldset'); fs.disabled = true; f.appendChild(fs);
  const w = document.createElement('div'); w.append(document.createElement('x-s1'), document.createElement('x-s2'));
  customElements.upgrade(w);
  step('insert', () => fs.appendChild(w));
  step('remove', () => w.remove());
  return r.join(' ');
});
t('delegates', () => {
  customElements.define('x-d', class extends HTMLElement {
    static formAssociated = true;
    constructor() { super(); this.i = this.attachInternals(); this.r = this.attachShadow({ mode: 'open', delegatesFocus: true }); this.r.innerHTML = '<input>'; }
  });
  const g = document.createElement('div'); g.innerHTML = '<form id=df><x-d></x-d></form>'; b.appendChild(g);
  const f = g.firstChild, e = f.firstChild, r = [];
  f.onsubmit = ev => ev.preventDefault();
  const st = () => [document.activeElement === e, e.r.activeElement && e.r.activeElement.localName].join('/');
  const run = (n, fn) => { const v = fn(); r.push(n + ' ' + v + ' ' + st()); document.activeElement.blur(); };
  e.i.setValidity({ valueMissing: true }, 'm');
  run('internals', () => e.i.reportValidity());
  run('form', () => f.reportValidity());
  run('submit', () => f.requestSubmit());
  e.r.innerHTML = '<span></span>';
  run('noTarget', () => f.reportValidity());
  return r.join(', ');
});
return out.join('\n');
})()
