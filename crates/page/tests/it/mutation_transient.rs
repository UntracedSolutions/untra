#![forbid(unsafe_code)]
//! Транзитные регистрации `MutationObserver` (Blink `MutationObserverRegistration`). Ожидания сняты
//! с Chrome 157: в `quiet` и `nested` он расходится со стандартом DOM §4.3.

use untra_page::{LoadOptions, Page, RunLimits, RunOutcome};

/// Сценарии по порядку; строка ответа — `имя: журнал`.
const SCENARIOS: &str = r####"
const el = n => document.createElement(n), tick = async () => { await 0; await 0; await 0; };
const tree = () => { const g = el('div'), a = g.appendChild(el('p')), c = a.appendChild(el('i')); return {g, a, c}; };
const rec = r => r.type[0] + (r.type === 'attributes' ? r.target.nodeName + '=' + r.target.id : r.addedNodes.length + '' + r.removedNodes.length) + (r.oldValue === null ? '' : '<' + r.oldValue);
const all = {attributes: true, subtree: true}, own = {attributes: true};
const S = {
  async quiet(log, mk) {
    const {g, c} = tree(), mo = mk('m'); mo.observe(g, all);
    c.remove(); await tick(); c.id = 'late'; await tick();
  },
  async sync(log, mk) {
    const {g, c} = tree(), mo = mk('m'); mo.observe(g, all);
    c.remove(); c.id = 'x'; await tick(); c.id = 'late'; await tick();
  },
  async order(log, mk) {
    const {g, c} = tree(), mo = mk('m'); mo.observe(g, all);
    c.remove(); Promise.resolve().then(() => log.push('promise')); g.id = 'x'; await tick();
  },
  async nested(log, mk) {
    const {g, a, c} = tree(), mo = mk('m'); mo.observe(g, all);
    a.remove(); c.remove(); mo.observe(g, own); c.id = 'x'; a.id = 'x'; await tick();
  },
  async nested_kept(log, mk) {
    const {g, a, c} = tree(), mo = mk('m'); mo.observe(g, all); mo.observe(a, all);
    a.remove(); c.remove(); c.id = 'x'; mo.observe(a, own); c.id = 'y'; await tick(); c.id = 'late'; await tick();
  },
  async take(log, mk) {
    const {g, c} = tree(), mo = mk('m'); mo.observe(g, all);
    c.remove(); c.id = '1'; log.push('taken ' + mo.takeRecords().map(rec)); c.id = '2'; await tick(); c.id = 'late'; await tick();
  },
  async take_last(log, mk) {
    const {g, c} = tree(), mo = mk('m'); mo.observe(g, all);
    c.remove(); c.id = '1'; log.push('taken ' + mo.takeRecords().map(rec)); await tick(); c.id = 'late'; await tick();
  },
  async disconnect(log, mk) {
    const {g, a, c} = tree(), mo = mk('m'); mo.observe(g, all);
    a.remove(); c.remove(); mo.disconnect(); c.id = 'x'; mo.observe(g, all); c.id = 'y'; a.id = 'y'; g.id = 'g'; await tick();
  },
  async several(log, mk) {
    const {g, a, c} = tree(), m1 = mk('1'), m2 = mk('2'), m3 = mk('3'), m4 = mk('4');
    m4.observe(c, {attributeOldValue: true}); m3.observe(a, all); m2.observe(g, {childList: true, subtree: true}); m1.observe(g, all);
    c.remove(); m3.disconnect(); c.id = 'x'; c.append(el('b')); await tick(); log.push('-'); c.id = 'y'; c.append(el('b')); await tick();
  },
  async shadow(log, mk) {
    const {g, a, c} = tree(), r = a.attachShadow({mode: 'open'}), s = r.appendChild(el('b')), t = s.appendChild(el('u'));
    const m1 = mk('light'), m2 = mk('dark'); m1.observe(g, all); m2.observe(r, all);
    a.remove(); t.remove(); c.id = 'c'; s.id = 's'; t.id = 't'; await tick(); log.push('-'); c.id = 'late'; s.id = 's2'; t.id = 'late'; await tick();
  },
  async adopt(log, mk) {
    const {g, c} = tree(), m1 = mk('up'), m2 = mk('self'); m1.observe(g, all); m2.observe(c, own);
    const d = document.implementation.createHTMLDocument(''); d.body.append(c); c.id = 'x'; await tick(); log.push('-'); c.id = 'y'; await tick();
  },
};
const run = async () => {
  const out = [];
  for (const k in S) {
    const log = [];
    await S[k](log, n => new MutationObserver(r => log.push(n + '[' + r.map(rec) + ']')));
    out.push(k + ': ' + log.join(' '));
  }
  return out.join('\n');
};
"####;

/// Вывод Chrome 157.0.8103.78.
const CHROME: &str = "\
quiet: 
sync: m[aI=x]
order: m[aDIV=x] promise
nested: 
nested_kept: m[aI=y,aI=y]
take: taken aI=1 m[aI=2]
take_last: taken aI=1
disconnect: m[aDIV=g]
several: 1[aI=x] 2[c01,c10] 4[aI=x] - 4[aI=y<x]
shadow: light[aI=c] dark[aB=s,aU=t] - dark[aB=s2]
adopt: up[aI=x] self[aI=x] - self[aI=y]";

#[test]
fn transients_as_in_chrome() {
    let opts = LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    p.evaluate(&format!("{{ {SCENARIOS} globalThis.out = '-'; run().then(s => {{ out = s }}, e => {{ out = String(e) }}); 0 }}"))
        .expect("сценарий");
    assert_eq!(p.run_until_idle(RunLimits::default()), RunOutcome::Idle);
    let out = p.evaluate("out").expect("результат");
    for (got, want) in out.lines().zip(CHROME.lines()) {
        assert_eq!(got, want);
    }
    assert_eq!(out, CHROME);
}
