//! Путь событий через теневые корни: фазы, цель и `relatedTarget` по областям, `composedPath()`.
//! Ожидание — вывод того же сценария в Chrome 157.0.8103.78 linux (`--headless --dump-dom`, страница
//! с этим скриптом печатает результат в тело).
#![forbid(unsafe_code)]

use untra_page::{LoadOptions, Page};

const SCRIPT: &str = r####"(() => { const d = document, out = []; const t = (n, f) => { try { out.push(n + ': ' + f()) } catch (e) { out.push(n + ': !' + e.name + '|' + e.message) } };
const names = new Map([[d, 'doc'], [window, 'win'], [d.documentElement, 'html'], [d.body, 'body']]);
const N = x => x === null ? 'null' : x === undefined ? 'undef' : names.get(x) || x.nodeName;
const mk = (n, p, tag) => { const e = d.createElement(tag || 'div'); names.set(e, n); p.appendChild(e); return e };
const sh = (n, h, mode, more) => { const r = h.attachShadow({mode, ...more}); names.set(r, n); return r };
const h1 = mk('h1', d.body), r1 = sh('r1', h1, 'open'), a = mk('a', r1), h2 = mk('h2', a), r2 = sh('r2', h2, 'closed'), b = mk('b', r2), light = mk('light', h2), s2 = mk('s2', b, 'slot'), x = mk('x', d.body);
const log = []; let last = null;
for (const n of [window, d, d.body, h1, r1, a, h2, r2, b, s2, light, x]) for (const c of [true, false]) n.addEventListener('q', e => log.push(`${N(n)}${c ? 'c' : 'b'}${e.eventPhase}>${N(e.target)}${'relatedTarget' in e ? '/' + N(e.relatedTarget) : ''}${window.event === e ? '' : '!'}`), c);
const go = (n, e) => { log.length = 0; const r = n.dispatchEvent(e); return log.join(' ') + ` => ${r} ${N(e.target)} ${N(e.relatedTarget)} ${e.composedPath().length}` };
t('composed', () => go(b, new Event('q', {bubbles: true, composed: true})));
t('nobubble', () => go(b, new Event('q', {composed: true})));
t('scoped', () => go(b, new Event('q', {bubbles: true})));
t('slotted', () => go(light, new Event('q', {bubbles: true})));
t('rel out', () => go(b, new MouseEvent('q', {bubbles: true, composed: true, relatedTarget: x})));
t('rel same', () => go(b, new MouseEvent('q', {bubbles: true, composed: true, relatedTarget: a})));
t('rel host', () => go(h1, new MouseEvent('q', {bubbles: true, composed: true, relatedTarget: b})));
t('rel doc', () => go(x, new FocusEvent('q', {bubbles: true, composed: true, relatedTarget: b})));
t('rel self', () => go(b, new FocusEvent('q', {bubbles: true, composed: true, relatedTarget: b})));
t('rel wheel', () => go(x, new WheelEvent('q', {bubbles: true, relatedTarget: b})));
const paths = []; const P = n => n.addEventListener('p', e => paths.push(N(n) + '=' + e.composedPath().map(N).join()));
[b, light, r2, h2, a, r1, h1, window].forEach(P);
t('path b', () => { paths.length = 0; b.dispatchEvent(new Event('p', {bubbles: true, composed: true})); return paths.join(' ') });
t('path light', () => { paths.length = 0; light.dispatchEvent(new Event('p', {bubbles: true, composed: true})); return paths.join(' ') });
t('stop', () => { r2.addEventListener('z', e => e.stopPropagation()); const e = new MouseEvent('z', {bubbles: true, composed: true, relatedTarget: x}); b.dispatchEvent(e); return N(e.target) + N(e.relatedTarget) });
t('load', () => { const e = new Event('load'); x.dispatchEvent(e); return N(e.target) });
t('detached', () => { const o = d.createElement('div'), r = o.attachShadow({mode: 'open'}); r.innerHTML = '<i></i>'; let p; o.addEventListener('p', e => p = e.composedPath().length + N(e.target)); r.firstChild.dispatchEvent(new Event('p', {bubbles: true, composed: true})); return p });
t('click', () => { let p; h1.onclick = e => p = N(e.target) + e.composed + e.composedPath().length; a.click(); return p });
t('handler', () => { let p = r1.onslotchange; r1.onslotchange = () => p += 'called'; r1.dispatchEvent(new Event('slotchange')); return p });
t('active', () => { const i = mk('i', r2, 'input'); i.focus(); return [N(d.activeElement), N(r1.activeElement), N(r2.activeElement)].join() });
return out.join('\n') })()"####;

const CHROME: &str = r####"composed: winc1>h1 docc1>h1 bodyc1>h1 h1c2>h1 r1c1>h2! ac1>h2! h2c2>h2! r2c1>b! bc2>b! bb2>b! r2b3>b! h2b2>h2! ab3>h2! r1b3>h2! h1b2>h1 bodyb3>h1 docb3>h1 winb3>h1 => true h1 undef 0
nobubble: winc1>h1 docc1>h1 bodyc1>h1 h1c2>h1 r1c1>h2! ac1>h2! h2c2>h2! r2c1>b! bc2>b! bb2>b! h2b2>h2! h1b2>h1 => true h1 undef 0
scoped: r2c1>b! bc2>b! bb2>b! r2b3>b! => true null undef 0
slotted: r1c1>light! ac1>light! h2c1>light! r2c1>light! bc1>light! s2c1>light! lightc2>light! lightb2>light! s2b3>light! bb3>light! r2b3>light! h2b3>light! ab3>light! r1b3>light! => true null undef 0
rel out: winc1>h1/x docc1>h1/x bodyc1>h1/x h1c2>h1/x r1c1>h2/x! ac1>h2/x! h2c2>h2/x! r2c1>b/x! bc2>b/x! bb2>b/x! r2b3>b/x! h2b2>h2/x! ab3>h2/x! r1b3>h2/x! h1b2>h1/x bodyb3>h1/x docb3>h1/x winb3>h1/x => true h1 x 0
rel same: r1c1>h2/a! ac1>h2/a! h2c2>h2/a! r2c1>b/a! bc2>b/a! bb2>b/a! r2b3>b/a! h2b2>h2/a! ab3>h2/a! r1b3>h2/a! => true null null 0
rel host:  => true null b 0
rel doc: winc1>x/h1 docc1>x/h1 bodyc1>x/h1 xc2>x/h1 xb2>x/h1 bodyb3>x/h1 docb3>x/h1 winb3>x/h1 => true x h1 0
rel self: r2c1>b/b! bc2>b/b! bb2>b/b! r2b3>b/b! => true null null 0
rel wheel: winc1>x/b docc1>x/b bodyc1>x/b xc2>x/b xb2>x/b bodyb3>x/b docb3>x/b winb3>x/b => true x b 0
path b: b=b,r2,h2,a,r1,h1,body,html,doc,win r2=b,r2,h2,a,r1,h1,body,html,doc,win h2=h2,a,r1,h1,body,html,doc,win a=h2,a,r1,h1,body,html,doc,win r1=h2,a,r1,h1,body,html,doc,win h1=h2,a,r1,h1,body,html,doc,win win=h2,a,r1,h1,body,html,doc,win
path light: light=light,h2,a,r1,h1,body,html,doc,win b=light,s2,b,r2,h2,a,r1,h1,body,html,doc,win r2=light,s2,b,r2,h2,a,r1,h1,body,html,doc,win h2=light,h2,a,r1,h1,body,html,doc,win a=light,h2,a,r1,h1,body,html,doc,win r1=light,h2,a,r1,h1,body,html,doc,win h1=light,h2,a,r1,h1,body,html,doc,win win=light,h2,a,r1,h1,body,html,doc,win
stop: h1x
load: null
detached: 3DIV
click: h1true7
handler: nullcalled
active: h1,h2,i"####;

#[test]
fn shadow_event_path() {
    let mut p = Page::load_with(b"<!DOCTYPE html><html><head></head><body></body></html>", LoadOptions::DEFAULT).expect("загрузка");
    let out = p.evaluate(SCRIPT).expect("сценарий");
    assert_eq!(out, CHROME);
}
