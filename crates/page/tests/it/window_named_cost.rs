//! Именованный геттер окна не обходит документ ради отсутствующего имени: `named_access.rs`
//! спрашивает счёт имён карты документа (`dom/src/id_map.rs`). Ответ после любых правок — как у
//! обхода дерева. Ожидания `E_*` сняты в Chrome 157.0.8103.78 (Linux, headless). Какие элементы — `window_name_collection.cc`
//! `WindowNameCollection::ElementMatches`; один или коллекция, доступ, снятое окно —
//! `window_properties.cc` `WindowProperties::AnonymousNamedGetter`; кадры — `frame_tree.cc`
//! `FrameTree::ScopedChild`, `html_frame_element_base.cc` `ParseAttribute`. Перекрытие свойствами
//! окна и прототипов — Web IDL, named property visibility algorithm. Счётчики узлов — свойство нашей
//! реализации.
//!
//! `S_FUZZ` сверяет карту с обходом дерева и в Chrome не проходит: `Element::UpdateNamedItemRegistration`
//! сбивает счёт у `img`, получившего `name` после вставки с `id` (`form name=x`, `img id=x`,
//! `img.name = 'y'`, `img.remove()` — `window.x` в Chrome `undefined`, у нас форма). Долг — SPEC dom.
//!
//! Не покрыто: `<frame name>` вне `frameset`. По Blink (`HTMLFrameElementBase::
//! DidNotifySubtreeInsertionsToDocument`) имя даёт окно кадра, прежняя сборка Untra отдаёт элемент.
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_dom::{id_steps_for_testing as id_steps, named_walk_count_for_testing as walked};
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome};

/// `d(n, w)` — что даёт `w[n]`: `-` — нет, `win` — окно кадра, `[…]` — `HTMLCollection`, иначе
/// класс элемента; `mk(tag, attrs)` — элемент с классом, равным тегу.
const PRE: &str = r#"
d = (n, w = window) => {
  const v = w[n];
  if (v === undefined) return n in w ? 'undefined' : '-';
  if (v === null || typeof v !== 'object') return typeof v;
  if (v.window === v) return 'win';
  const c = e => e.getAttribute('class') ?? e.localName;
  if (Object.prototype.toString.call(v) === '[object HTMLCollection]') return '[' + [...v].map(c) + ']';
  return typeof v.getAttribute === 'function' ? c(v) : Object.prototype.toString.call(v);
};
mk = (tag, attrs = {}) => {
  const e = document.createElement(tag);
  e.setAttribute('class', tag);
  for (const k in attrs) e.setAttribute(k, attrs[k]);
  return e;
};
"#;

/// Какие элементы дают имя атрибутом `name`, какие — `id`; пространство имён и регистр.
const H_TAGS: &str = "";
const S_TAGS: &str = r#"
const o = [];
for (const t of ['img', 'form', 'embed', 'object', 'iframe', 'applet', 'a', 'div', 'input', 'map', 'meta', 'param', 'button', 'fieldset', 'output', 'slot', 'image']) {
  const e = document.body.appendChild(mk(t, {name: 'zq'})), r = [d('zq')];
  e.id = 'zi'; r.push(d('zi')); e.id = 'zq'; r.push(d('zq')); e.remove(); r.push(d('zq'), d('zi'));
  o.push(t + ':' + r);
}
for (const ns of ['http://www.w3.org/2000/svg', null]) for (const t of ['img', 'form']) {
  const e = document.createElementNS(ns, t); e.setAttribute('class', 'x'); e.setAttribute('name', 'zq'); e.setAttribute('id', 'zi');
  document.body.append(e); o.push(t + ':' + [d('zq'), d('zi')]); e.remove();
}
const i = document.body.appendChild(mk('img', {name: 'zCase', id: ''})); o.push(d('zcase'), d('zCase'), d(''));
i.name = ''; o.push(d('zCase'), d('')); o.join('|')
"#;

/// Несколько совпадений: порядок дерева, а не добавления; элемент с одинаковыми `id` и `name` —
/// одно совпадение.
const H_ORDER: &str = r#"<p id=za class=p1></p><img name=za class=i1><div id=zr><form name=za class=f1></form></div><img id=zb name=zb class=both>"#;
const S_ORDER: &str = r#"
const o = [d('za'), d('zb')], live = window.za, q = s => document.querySelector(s);
const i1 = q('.i1'), p1 = q('.p1'), f1 = q('.f1');
document.body.append(p1); o.push(d('za'));
document.body.prepend(f1); o.push(d('za'));
i1.id = 'za'; o.push(d('za')); i1.name = 'zc'; o.push(d('za'), d('zc')); i1.removeAttribute('id'); o.push(d('za'), d('zc'));
f1.remove(); o.push(d('za')); p1.remove(); o.push(d('za'), live.length);
document.body.prepend(p1); o.push(d('za'), live.length); q('#zr').append(f1); o.push(d('za'), window.za === live);
q('.both').name = 'zd'; o.push(d('zb'), d('zd')); q('.both').id = 'zd'; o.push(d('zb'), d('zd')); q('.both').name = ''; o.push(d('zd'));
o.join('|')
"#;

/// Все пути записи `name`; у прочих элементов `name` не учитывается.
const H_ATTRS: &str = "<img class=x><div class=y></div>";
const S_ATTRS: &str = r#"
const e = document.querySelector('img'), y = document.querySelector('div'), o = [];
const t = (...n) => o.push(n.map(n => d(n) === 'x' ? 1 : 0).join(''));
t('za'); e.name = 'za'; t('za'); e.setAttribute('name', 'zb'); t('za', 'zb'); e.setAttribute('NAME', 'zc'); t('zb', 'zc');
e.setAttributeNS(null, 'name', 'zd'); t('zc', 'zd'); e.setAttributeNS('urn:x', 'x:name', 'ze'); t('zd', 'ze');
e.getAttributeNode('name').value = 'zf'; t('zd', 'zf'); e.attributes.name.nodeValue = 'zg'; t('zf', 'zg');
const a = document.createAttribute('name'); a.value = 'zh'; const old = e.setAttributeNode(a); t('zg', 'zh'); old.value = 'zz'; t('zz', 'zh');
e.removeAttributeNode(a); t('zh'); a.value = 'zi'; t('zi'); e.toggleAttribute('name'); t('zh', 'zi');
e.name = 'zj'; e.name = 'zj'; t('zj'); e.name = ''; t('zj'); e.name = 'zk'; t('zk'); e.removeAttribute('name'); t('zk');
e.name = 'zl'; e.attributes.removeNamedItem('name'); t('zl'); e.name = ' zm '; t('zm', ' zm ');
y.setAttribute('name', 'zy'); o.push(d('zy')); y.setAttribute('name', 'zl'); y.removeAttribute('name'); o.push(d('zy'), d('zl')); o.join()
"#;

/// Вставка и снятие поддеревьев, фрагмент, `template`, `cloneNode`, `replaceChildren`.
const H_TREES: &str = "<div id=zr></div><template id=zt><img name=zin class=in></template>";
const S_TREES: &str = r#"
const o = [], r = document.getElementById('zr'), t = () => o.push(['za', 'zb', 'zc', 'zin'].map(n => d(n)).join());
const s = mk('section'); s.innerHTML = '<div><img name=za class=a><p id=zb class=b><form name=zc class=c1></form></p></div><embed name=zc class=c2>'; t();
r.append(s); t(); s.firstChild.remove(); t(); r.innerHTML = ''; t(); r.append(s, s.cloneNode(true)); t();
r.replaceChildren(document.querySelector('template').content.cloneNode(true)); t();
const f = document.createDocumentFragment(); f.append(mk('img', {name: 'za'}), mk('i', {id: 'za'})); t(); r.append(f); t();
const g = document.createRange(); g.selectNodeContents(r); const x = g.extractContents(); t(); r.append(x); t();
r.outerHTML = '<object id=zb name=za class=ob></object>'; t(); document.body.textContent = ''; t(); o.join('|')
"#;

/// Теневое дерево имён окну не даёт; переход элемента между деревьями.
const H_SHADOW: &str = "<div id=zh class=host><img name=zs class=slotted></div>";
const S_SHADOW: &str = r#"
const o = [], h = window.zh, t = () => o.push(['zh', 'za', 'zb', 'zs', 'zf'].map(n => d(n)).join());
const r = h.attachShadow({mode: 'open'}); r.innerHTML = '<img name=za class=a><p id=zb class=b></p><slot></slot><iframe name=zf></iframe>'; t();
const a = r.querySelector('img'), b = r.querySelector('p'); a.name = 'zb'; t(); a.name = 'za'; r.getElementById('zb'); t();
document.body.append(a, b); t(); r.append(a); t(); a.name = 'zs'; b.id = 'za'; t(); h.remove(); t(); document.body.append(h); t();
r.append(b); h.id = ''; t(); o.join('|')
"#;

/// Переход между документами; окно снятого кадра имён не даёт; `document.open`.
const H_DOCS: &str = "<img name=za class=a><div id=zb class=b><form name=zc class=c></form></div>";
const S_DOCS: &str = r#"
const o = [], f = document.body.appendChild(mk('iframe')), w = f.contentWindow, i = w.document, q = s => document.querySelector(s);
const t = () => o.push([window, w].map(w => ['za', 'zb', 'zc'].map(n => d(n, w)).join()).join(';'));
const a = q('.a'), b = q('.b'); t(); i.adoptNode(b); t(); i.body.append(b); t(); i.body.append(a); t();
b.firstChild.name = 'za'; t(); document.body.append(b); t(); b.firstChild.name = 'zc'; i.body.append(i.importNode(b, true)); t();
const x = document.implementation.createHTMLDocument(''); x.body.append(b); t(); document.body.append(x.body.firstChild); t();
i.open(); t(); i.write('<img name=za class=w1><p id=zc class=w2>'); t(); i.close(); t();
i.documentElement.remove(); t(); i.append(document.createElement('html')); i.documentElement.append(mk('img', {name: 'zb'})); t();
i.documentElement.append(a); f.remove(); t(); o.join('|')
"#;

/// Кадр по имени важнее элементов; имя навигируемого меняется отдельно от атрибута.
const H_FRAMES: &str = "<p id=za class=p></p><img name=zb class=i>";
const S_FRAMES: &str = r#"
const o = [], t = () => o.push(['za', 'zb', 'zc', 'zd'].map(n => d(n)).join());
const f = document.body.appendChild(mk('iframe', {name: 'za'})); t(); f.name = 'zb'; t(); f.contentWindow.name = 'zc'; t();
f.id = 'zd'; t(); f.setAttribute('name', 'zd'); t(); f.contentWindow.name = ''; t(); f.remove(); t(); document.body.append(f); t();
const g = document.body.appendChild(mk('iframe', {name: 'zd', sandbox: ''})); t(); f.remove(); t(); g.removeAttribute('name'); t(); g.remove(); t();
o.join('|')
"#;

/// Свойства окна и прототипов именем элемента не перекрываются; своё свойство окна перекрывает имя.
const H_OVER: &str = "<p id=close class=p></p><img name=status class=i><p id=toString class=p></p><p id=addEventListener class=p></p>\
<p id=constructor class=p></p><p id=Array class=p></p><p id=length class=p></p><p id=zv class=p></p><p id=zw class=p></p><p id=zx class=p></p>\
<script>var zv; function zx() {}</script>";
const S_OVER: &str = r#"
const o = ['close', 'status', 'toString', 'addEventListener', 'constructor', 'Array', 'length', 'zv', 'zw', 'zx'].map(n => d(n));
window.zw = 5; o.push(d('zw'), Object.keys(window).includes('zw')); delete window.zw; o.push(d('zw'), Object.hasOwn(window, 'zw'), 'zw' in window);
document.querySelector('#zw').remove(); o.push(d('zw'), 'zw' in window, typeof zNone);
let e; try { zNone } catch (x) { e = x.name } o.push(e); o.join('|')
"#;

/// Имена во время разбора: видны элементы до сценария.
const H_PARSE: &str = "<script>{ zo = [d('za'), d('zb')] }</script><img name=za class=a><script>zo.push(d('za'), d('zb'))</script>\
<table><form name=zb class=f></form><tr id=zc class=tr></tr></table><script>zo.push(d('zb'), d('zc'))</script>\
<div id=za class=a2></div><script>zo.push(d('za')); document.write('<object name=zd class=o></object>'); zo.push(d('zd'))</script>\
<body id=zlate class=body><script>zo.push(d('zlate'))</script>";
const S_PARSE: &str = "zo.join('|')";

// BEGIN EXPECT
const E_TAGS: &str = "img:img,img,img,-,-|form:form,form,form,-,-|embed:embed,embed,embed,-,-|object:object,object,object,-,-|iframe:win,iframe,win,-,-|applet:-,applet,applet,-,-|a:-,a,a,-,-|div:-,div,div,-,-|input:-,input,input,-,-|map:-,map,map,-,-|meta:-,meta,meta,-,-|param:-,param,param,-,-|button:-,button,button,-,-|fieldset:-,fieldset,fieldset,-,-|output:-,output,output,-,-|slot:-,slot,slot,-,-|image:-,image,image,-,-|img:-,x|form:-,x|img:-,x|form:-,x|-|img|-|-|-";
const E_ORDER: &str = "[p1,i1,f1]|both|[i1,f1,p1]|[f1,i1,p1]|[f1,i1,p1]|[f1,i1,p1]|i1|[f1,p1]|i1|p1|-|0|p1|1|[p1,f1]|true|both|both|-|both|both";
const E_ATTRS: &str = "0,1,01,01,01,10,01,01,01,01,0,0,00,1,0,1,0,0,01,-,-,-";
const E_TREES: &str = "-,-,-,-|a,b,[c1,c2],-|-,-,c2,-|-,-,-,-|-,-,[c2,c2],-|-,-,-,in|-,-,-,in|[img,i],-,-,in|-,-,-,-|[img,i],-,-,in|ob,ob,-,-|-,-,-,-";
const E_SHADOW: &str = "host,-,-,slotted,-|host,-,-,slotted,-|host,-,-,slotted,-|host,a,b,slotted,-|host,-,b,slotted,-|host,b,-,slotted,-|-,b,-,-,-|host,b,-,slotted,-|-,-,-,slotted,-";
const E_DOCS: &str = "a,b,c;-,-,-|a,-,-;-,-,-|a,-,-;-,b,c|-,-,-;a,b,c|-,-,-;[c,a],b,-|c,b,-;a,-,-|-,b,c;a,b,c|-,-,-;a,b,c|-,b,c;a,b,c|-,b,c;-,-,-|-,b,c;w1,-,w2|-,b,c;w1,-,w2|-,b,c;-,-,-|-,b,c;-,img,-|-,b,c;-,-,-";
const E_FRAMES: &str = "win,i,-,-|win,i,-,-|p,i,win,-|p,i,win,iframe|p,i,win,iframe|p,i,-,iframe|p,i,-,-|p,i,-,win|p,i,-,win|p,i,-,win|p,i,-,-|p,i,-,-";
const E_OVER: &str = "function|string|function|function|function|function|number|undefined|p|function|number|true|p|false|true|-|false|undefined|ReferenceError";
const E_PARSE: &str = "-|-|a|-|f|tr|[a,a2]|o|body";
// END EXPECT

fn load(html: &str) -> Page {
    let opts = LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p
}

fn page(body: &str) -> Page {
    load(&format!("<!DOCTYPE html><script>{PRE}</script><body>{body}</body>"))
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(&format!("{{ {src} }}")).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn check(html: &str, script: &str, want: &str) {
    let mut p = page(html);
    let got = ev(&mut p, script);
    for (i, (g, w)) in got.split('|').zip(want.split('|')).enumerate() {
        assert_eq!(g, w, "шаг {i}: {got}");
    }
    assert_eq!(got, want);
}

#[test]
fn elements_that_give_names() {
    check(H_TAGS, S_TAGS, E_TAGS);
}

#[test]
fn several_matches_are_in_tree_order() {
    check(H_ORDER, S_ORDER, E_ORDER);
}

#[test]
fn name_attribute_writes() {
    check(H_ATTRS, S_ATTRS, E_ATTRS);
}

#[test]
fn subtrees_come_and_go() {
    check(H_TREES, S_TREES, E_TREES);
}

#[test]
fn shadow_trees_give_no_names() {
    check(H_SHADOW, S_SHADOW, E_SHADOW);
}

#[test]
fn moves_between_documents() {
    check(H_DOCS, S_DOCS, E_DOCS);
}

#[test]
fn frames_win_over_elements() {
    check(H_FRAMES, S_FRAMES, E_FRAMES);
}

#[test]
fn window_properties_win_over_elements() {
    check(H_OVER, S_OVER, E_OVER);
}

#[test]
fn names_while_parsing() {
    check(H_PARSE, S_PARSE, E_PARSE);
}

/// Промах, единственный `id` и правки между обращениями документ не обходят.
#[test]
fn missing_global_does_not_walk_the_document() {
    let mut p = page("<div id=host></div><img name=pic>");
    ev(&mut p, "host.innerHTML = '<p id=a><b>x</b>'.repeat(1000); 0");
    let (base, ids) = (walked(), id_steps()[0]);
    let miss = "let k = 0; for (let i = 0; i < 100; i++) k += typeof window['no' + i] == 'undefined' && !('no' + i in window); k";
    assert_eq!(ev(&mut p, miss), "100");
    assert_eq!(walked(), base);
    // Карта документа построена раньше — обращением к `host`.
    assert_eq!(id_steps()[0], ids);
    assert_eq!(ev(&mut p, "let k = 0; for (let i = 0; i < 100; i++) k += window.host.id == 'host'; k"), "100");
    assert_eq!(walked(), base);

    let upkeep = id_steps()[1];
    assert_eq!(
        ev(
            &mut p,
            "let k = 0; for (let i = 0; i < 100; i++) { const e = document.createElement('form'); e.name = 'f' + i; \
               host.append(e); e.name = 'g' + i; k += typeof window['f' + i] == 'undefined'; e.remove(); k += typeof window['g' + i] == 'undefined' } k"
        ),
        "200"
    );
    assert_eq!((walked(), id_steps()[0]), (base, ids));
    assert_eq!(id_steps()[1] - upkeep, 200, "ведение карты: по узлу на вставку и на снятие");

    assert_eq!(ev(&mut p, "[pic.tagName, a.length, (pic.remove(), typeof window.pic)].join()"), "IMG,1000,undefined");
}

/// Страница без поиска по `id` и промахов имён окна счёт не ведёт.
#[test]
fn unused_map_is_free() {
    // Без `PRE`: запись необъявленной глобальной переменной сама спрашивает имя у окна.
    let mut p = load("<!DOCTYPE html><body><div class=r></div>");
    let before = id_steps();
    ev(&mut p, "document.querySelector('.r').innerHTML = '<img name=x><p id=y></p>'.repeat(500); document.querySelector('.r').textContent = ''; 0");
    assert_eq!(id_steps(), before);
}

/// Постоянная последовательность правок двух документов и теневого дерева: после каждой ответ
/// обоих окон совпадает с обходом `TreeWalker`.
#[test]
fn names_match_the_walk_after_many_edits() {
    let mut p = page("");
    for seed in [1, 7, 2025] {
        assert_eq!(ev(&mut p, &S_FUZZ.replace("SEED", &seed.to_string())), "ok", "зерно {seed}");
    }
}

const S_FUZZ: &str = r#"
let s = SEED;
const rnd = n => { s = (Math.imul(s, 1103515245) + 12345) & 0x7fffffff; return (s >>> 8) % n };
document.body.replaceChildren();
const names = ['zfa', 'zfb', 'zfc', 'zfd', 'zfe', ''], tags = ['img', 'form', 'embed', 'object', 'p', 'div'];
const frame = document.body.appendChild(document.createElement('iframe')), w2 = frame.contentWindow, d2 = w2.document;
const host = document.body.appendChild(document.createElement('div')), sr = host.attachShadow({mode: 'open'});
const tops = [document.body.appendChild(document.createElement('div')), d2.body, sr, document.createElement('section')];
const pool = Array.from({length: 36}, (_, i) => document.createElement(tags[i % 6]));
const el = () => pool[rnd(36)], name = () => names[rnd(6)], where = () => rnd(3) ? tops[rnd(4)] : el();
const ops = [
  () => where().append(el()), () => where().append(el(), el()), () => where().prepend(el()), () => el().before(el()), () => el().remove(),
  () => el().setAttribute('name', name()), () => el().setAttribute('name', name()), () => el().setAttribute('id', name()),
  () => el().removeAttribute('name'), () => el().removeAttribute('id'), () => (rnd(2) ? d2 : document).adoptNode(el()),
  () => { el().innerHTML = `<img name='${name()}'><b id='${name()}'><embed id='${name()}' name='${name()}'></b>` },
  () => { const e = el(); if (e.getElementsByTagName('*').length < 20) where().append(e.cloneNode(true)) },
  () => { if (!rnd(4)) tops[rnd(4)].replaceChildren() }, () => { if (rnd(2)) document.body.append(host); else host.remove() },
];
const ref = (doc, n) => {
  const w = doc.createTreeWalker(doc, NodeFilter.SHOW_ELEMENT), out = [];
  while (w.nextNode()) { const e = w.currentNode; if (e.getAttribute('id') === n || (tags.indexOf(e.localName) < 4 && tags.includes(e.localName) && e.getAttribute('name') === n)) out.push(e) }
  return out;
};
let bad = '', seen = [0, 0, 0];
for (let k = 0; k < 900 && !bad; k++) {
  const op = rnd(ops.length);
  try { ops[op]() } catch (e) { if (e.name !== 'HierarchyRequestError') bad = String(e) }
  for (const [w, doc] of [[window, document], [w2, d2]]) {
    const n = names[rnd(5)], want = ref(doc, n), v = w[n];
    const got = v === undefined ? [] : Object.prototype.toString.call(v) === '[object HTMLCollection]' ? [...v] : [v];
    seen[Math.min(want.length, 2)]++;
    if (got.length !== want.length || got.some((e, i) => e !== want[i])) bad ||= `шаг ${k}, правка ${op}, имя ${n}: ${got.length} вместо ${want.length}`;
  }
}
bad || (seen.every(n => n > 50) ? 'ok' : 'мало случаев: ' + seen)
"#;
