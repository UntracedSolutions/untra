#![forbid(unsafe_code)]
//! Карта `id` области дерева (`dom/src/id_map.rs`, Blink `TreeOrderedMap`): ответ
//! `getElementById` совпадает с обходом дерева после любых правок, а сам поиск дерево не обходит.

use std::time::Duration;
use untra_dom::id_steps_for_testing as steps;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome};

/// `ref(root, id)` — эталон: первый элемент с `id` обходом `TreeWalker`; `same(root, ids)` —
/// расхождения `getElementById` с ним.
const LIB: &str = "<script>
ref = (root, id) => {
  if (id === '') return null;
  const w = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT);
  while (w.nextNode()) if (w.currentNode.getAttribute('id') === id) return w.currentNode;
  return null;
};
same = (root, ids) => ids.filter(id => root.getElementById(id) !== ref(root, id)).join() || 'ok';
cls = id => document.getElementById(id)?.className ?? null;
</script>";

fn load(html: &str) -> Page {
    let opts = LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p
}

fn page(body: &str) -> Page {
    load(&format!("<!DOCTYPE html>{LIB}<body>{body}</body>"))
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(&format!("{{ {src} }}")).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn lookup_does_not_walk() {
    let mut p = page("<div id=r></div><script>{ let h = ''; for (let i = 0; i < 1000; i++) h += `<p id=i${i}></p>`; r.innerHTML = h }</script>");
    let before = steps()[0];
    assert_eq!(
        ev(
            &mut p,
            "let k = 0; for (let i = 0; i < 1000; i++) \
               if (document.getElementById('i' + i)?.id === 'i' + i && !document.getElementById('z' + i)) k++; k"
        ),
        "1000"
    );
    // Один обход — построение карты.
    let spent = steps()[0] - before;
    assert!(spent < 1_100, "посещено узлов: {spent}");

    // Чередование «вставка — поиск — снятие» тоже без обходов.
    let before = steps();
    assert_eq!(
        ev(
            &mut p,
            "let k = 0; for (let i = 0; i < 500; i++) { \
               const e = document.createElement('i'); e.id = 'n' + i; \
               if (document.getElementById(e.id)) k = NaN; \
               r.append(e); if (document.getElementById(e.id) === e) k++; \
               e.id = 'm' + i; if (document.getElementById('m' + i) === e && !document.getElementById('n' + i)) k++; \
               e.remove(); if (!document.getElementById('m' + i)) k++; } k"
        ),
        "1500"
    );
    let after = steps();
    assert_eq!(after[0] - before[0], 0, "поиск обходил дерево");
    assert_eq!(after[1] - before[1], 1_000, "ведение карты: по узлу на вставку и на снятие");
}

/// Отсоединённое дерево в карту не входит и при сборке ничего не стоит; подключение обходит
/// его один раз. Разбор `innerHTML` (временный документ) карту не строит.
#[test]
fn upkeep_is_linear() {
    let mut p = page("<div id=r></div>");
    assert_eq!(ev(&mut p, "document.getElementById('r') === r"), "true");
    let before = steps();
    assert_eq!(
        ev(
            &mut p,
            "down = document.createElement('div'); let d = down; \
             for (let i = 0; i < 400; i++) { const c = document.createElement('div'); c.id = 'd' + i; d.append(c); d = c } \
             up = document.createElement('div'); \
             for (let i = 0; i < 400; i++) { const c = document.createElement('div'); c.id = 'u' + i; c.append(up); up = c } \
             document.getElementById('d0') ?? document.getElementById('u0')"
        ),
        "null"
    );
    assert_eq!(steps(), before, "отсоединённые деревья обходились");
    assert_eq!(ev(&mut p, "r.append(down, up); [document.getElementById('d399').id, document.getElementById('u0').id].join()"), "d399,u0");
    let after = steps();
    assert_eq!([after[0] - before[0], after[1] - before[1]], [0, 802]);
    assert_eq!(ev(&mut p, "r.replaceChildren(); document.getElementById('d399') ?? document.getElementById('u0')"), "null");

    let before = steps();
    assert_eq!(
        ev(&mut p, "let h = ''; for (let i = 0; i < 1000; i++) h += `<p id=i${i}></p>`; r.innerHTML = h; document.getElementById('i999') === r.lastChild"),
        "true"
    );
    let after = steps();
    assert_eq!([after[0] - before[0], after[1] - before[1]], [0, 1_000]);
}

#[test]
fn first_in_tree_order() {
    let mut p = page("<p id=a class=x></p><p id=a class=y></p>");
    assert_eq!(
        ev(
            &mut p,
            "const o = [cls('a')], [x, y] = document.querySelectorAll('p'); \
             document.body.append(x); o.push(cls('a')); \
             y.remove(); o.push(cls('a')); \
             x.id = 'b'; o.push(cls('a')); \
             y.id = 'a'; o.push(cls('a')); \
             document.body.prepend(y); o.push(cls('a')); \
             x.id = 'a'; o.push(cls('a')); \
             document.body.prepend(x); o.push(cls('a')); \
             x.remove(); o.push(cls('a')); \
             y.remove(); o.push(cls('a')); o.join()"
        ),
        "x,y,x,,,y,y,x,y,"
    );
    // Дубль перед первым — поддеревом, внутри которого он не корень.
    assert_eq!(
        ev(
            &mut p,
            "const o = [], b = document.body; b.innerHTML = '<p id=a class=one></p>'; o.push(cls('a')); \
             const d = document.createElement('div'); d.innerHTML = '<b><i id=a class=two></i></b><i id=a class=three></i>'; \
             b.prepend(d); o.push(cls('a')); d.firstChild.remove(); o.push(cls('a')); d.remove(); o.push(cls('a')); o.join()"
        ),
        "one,two,three,one"
    );
}

/// Все пути записи атрибута `id`.
#[test]
fn id_attribute_writes() {
    let mut p = page("<p class=x></p>");
    assert_eq!(
        ev(
            &mut p,
            "const e = document.querySelector('p'), o = []; \
             const t = (...ids) => o.push(ids.map(i => document.getElementById(i) === e ? 1 : 0).join('')); \
             t('a'); e.id = 'a'; t('a'); \
             e.setAttribute('id', 'b'); t('a', 'b'); \
             e.setAttribute('ID', 'c'); t('b', 'c'); \
             e.setAttributeNS(null, 'id', 'd'); t('c', 'd'); \
             e.setAttributeNS('urn:x', 'x:id', 'e'); t('d', 'e'); \
             e.getAttributeNode('id').value = 'f'; t('d', 'f'); \
             e.attributes.id.nodeValue = 'g'; t('f', 'g'); \
             const a = document.createAttribute('id'); a.value = 'h'; const old = e.setAttributeNode(a); t('g', 'h'); \
             old.value = 'z'; t('z', 'h'); \
             e.removeAttributeNode(a); t('h'); a.value = 'q'; t('q'); \
             e.toggleAttribute('id'); t('', 'h'); \
             e.id = 'i'; e.id = 'i'; t('i'); \
             e.id = ''; t('i', ''); e.id = 'j'; t('j'); \
             e.removeAttribute('id'); t('j'); \
             e.id = 'k'; e.attributes.removeNamedItem('id'); t('k'); \
             e.id = ' l '; t('l', ' l '); e.id = 'M'; t('m', 'M'); \
             e.id = 'null'; t(null); o.join()"
        ),
        "0,1,01,01,01,10,01,01,01,01,0,0,00,1,00,1,0,0,01,01,1"
    );
}

/// Пустой `id` не находится никогда, в том числе у дублей.
#[test]
fn empty_id_is_never_found() {
    let mut p = page("<p id=''></p><p id></p><p id=a></p>");
    assert_eq!(
        ev(
            &mut p,
            "const o = [document.getElementById('')], a = document.getElementById('a'); a.id = ''; \
             o.push(document.getElementById(''), document.getElementById('a')); a.remove(); document.body.append(a); a.id = 'a'; \
             o.push(document.getElementById('') , document.getElementById('a') === a); JSON.stringify(o)"
        ),
        "[null,null,null,null,true]"
    );
}

/// Теневой корень — своя область (и у отсоединённого хозяина); элементы областей не смешиваются.
#[test]
fn shadow_scopes() {
    let mut p = page("<div id=h></div><p id=a class=doc></p>");
    assert_eq!(
        ev(
            &mut p,
            "const h = document.getElementById('h'), o = [cls('a')], r = h.attachShadow({mode: 'open'}); \
             const s = id => r.getElementById(id)?.className ?? null; \
             o.push(s('a')); r.innerHTML = '<b id=a class=sh></b><b id=only class=on></b>'; \
             o.push(s('a'), s('only'), cls('a'), cls('only')); \
             h.remove(); o.push(s('a'), cls('h')); r.append(r.firstChild); r.lastChild.id = 'c'; o.push(s('a'), s('c')); \
             document.body.append(h); o.push(s('c'), cls('c')); \
             document.body.append(r.getElementById('c')); o.push(s('c'), cls('c')); \
             r.append(document.getElementById('a')); o.push(s('a'), cls('a')); \
             const d = document.createElement('div'), q = d.attachShadow({mode: 'closed'}); q.innerHTML = '<i id=z class=z></i>'; \
             o.push(q.getElementById('z').className, r.getElementById('z')); \
             const n = document.createElement('div'); r.append(n); n.attachShadow({mode: 'open'}).innerHTML = '<i id=deep></i>'; \
             o.push(r.getElementById('deep'), document.getElementById('deep'), n.shadowRoot.getElementById('deep').localName); \
             o.map(String).join()"
        ),
        "doc,null,sh,on,doc,null,sh,null,null,sh,sh,null,null,sh,doc,null,z,null,null,null,i"
    );
}

/// У `DocumentFragment` и содержимого `template` карты нет, ответ — обходом; вставка фрагмента
/// переносит его элементы в документ.
#[test]
fn fragments_and_templates() {
    let mut p = page("<template id=t><p id=in></p></template>");
    assert_eq!(
        ev(
            &mut p,
            "const o = [], f = document.createDocumentFragment(), g = (r, i) => r.getElementById(i)?.localName ?? null; \
             o.push(g(document, 'in'), g(t.content, 'in')); \
             f.append(document.createElement('b'), t.content.firstChild.cloneNode(true)); f.firstChild.id = 'x'; \
             o.push(g(f, 'x'), g(f, 'in'), g(f, ''), g(document, 'x')); \
             f.firstChild.id = 'y'; o.push(g(f, 'x'), g(f, 'y')); \
             document.body.append(f); o.push(g(f, 'y'), g(document, 'y'), g(document, 'in')); \
             const r = document.createRange(); r.selectNodeContents(document.body); const c = r.extractContents(); \
             o.push(g(document, 'y'), g(document, 't'), g(c, 'y'), g(c, 't')); o.map(String).join()"
        ),
        "null,p,b,p,null,null,null,b,null,b,p,null,null,b,template"
    );
}

#[test]
fn moves_between_documents() {
    let mut p = page("<div id=a><p id=b></p></div>");
    assert_eq!(
        ev(
            &mut p,
            "const o = [], d2 = document.implementation.createHTMLDocument(''), a = document.getElementById('a'); \
             const t = () => o.push([document, d2].map(d => ['a', 'b'].map(i => d.getElementById(i) ? 1 : 0).join('')).join(':')); \
             t(); d2.adoptNode(a); t(); d2.body.append(a); t(); \
             d2.body.append(document.importNode(a, true)); a.remove(); t(); \
             document.body.append(a); t(); d2.body.replaceChildren(); t(); \
             const d3 = new DOMParser().parseFromString('<i id=a></i><i id=a></i>', 'text/html'); \
             document.body.prepend(d3.body.lastChild); \
             o.push(d3.getElementById('a').localName, document.getElementById('a').localName); \
             const x = new DOMParser().parseFromString('<r id=\"x\"><s id=\"y\"/></r>', 'text/xml'); \
             o.push(x.getElementById('x').localName, x.getElementById('y').localName); \
             x.removeChild(x.documentElement); o.push(x.getElementById('y')); o.map(String).join()"
        ),
        "11:00,00:00,00:11,00:11,11:11,11:00,i,i,r,s,null"
    );
}

/// Поиск во время разбора, правила разборщика (дозапись атрибутов `html` и `body`, перенос
/// из таблицы, «adoption agency») и `document.open`.
#[test]
fn parser_keeps_the_map() {
    let mut p = load(&format!(
        "<!DOCTYPE html>{LIB}<body><p id=a class=one></p><script>o = [cls('a'), cls('b'), cls('late')]</script>\
         <p id=b class=two></p><p id=a class=three></p><script>o.push(cls('b'), cls('a'), cls('late'))</script>\
         <table id=tb><p id=foster class=f></p><tr id=row></tr></table><b id=q><p id=w>x</b>y</p>\
         <script>o.push(cls('foster'), same(document, ['tb', 'row', 'q', 'w', 'foster']))</script>\
         <body id=late class=body><html id=root class=html><body id=other>\
         <script>o.push(cls('late'), cls('root'), document.getElementById('other'), same(document, ['late', 'root', 'q', 'a']))</script>"
    ));
    assert_eq!(ev(&mut p, "o.map(String).join()"), "one,null,null,two,one,null,f,ok,body,html,null,ok");
    assert_eq!(
        ev(
            &mut p,
            "const d = document.implementation.createHTMLDocument(''); d.body.innerHTML = '<p id=a></p>'; \
             const o = [!!d.getElementById('a')]; d.documentElement.remove(); o.push(!!d.getElementById('a')); \
             const f = document.body.appendChild(document.createElement('iframe')).contentDocument; \
             f.write('<p id=a></p>'); o.push(!!f.getElementById('a')); f.close(); \
             f.open(); o.push(!!f.getElementById('a')); f.write('<p id=n></p>'); f.close(); \
             o.push(!!f.getElementById('a'), !!f.getElementById('n')); o.join()"
        ),
        "true,false,true,false,false,true"
    );
}

/// Внутри обработчиков, которые идут посреди правки, карта уже соответствует дереву.
#[test]
fn callbacks_see_the_current_tree() {
    let mut p = page("<div id=r></div>");
    assert_eq!(
        ev(
            &mut p,
            "log = []; document.getElementById('r'); \
             customElements.define('x-e', class extends HTMLElement { \
               static observedAttributes = ['id']; \
               connectedCallback() { log.push('c' + (document.getElementById(this.id) === this), same(document, ['e', 'k', 'g'])) } \
               disconnectedCallback() { log.push('d' + document.getElementById(this.id), same(document, ['e', 'k', 'g'])) } \
               attributeChangedCallback(n, a, b) { log.push('a' + (this.isConnected && document.getElementById(b) === this)) } }); \
             r.innerHTML = '<x-e id=e><p id=k></p></x-e>'; r.firstChild.id = 'g'; r.innerHTML = ''; log.join()"
        ),
        "atrue,ctrue,ok,atrue,dnull,ok"
    );
}

/// Длинная постоянная последовательность правок пяти областей: после каждой — поиск одного `id`,
/// каждые 25 — всех; карта обязана отвечать как обход.
#[test]
fn map_matches_walk_after_many_edits() {
    let mut p = page("");
    for seed in [1, 7, 2025] {
        assert_eq!(ev(&mut p, &FUZZ.replace("SEED", &seed.to_string())), "ok", "зерно {seed}");
    }
}

const FUZZ: &str = "
let s = SEED;
const rnd = n => { s = (Math.imul(s, 1103515245) + 12345) & 0x7fffffff; return (s >>> 8) % n };
document.body.replaceChildren();
const ids = ['a', 'b', 'c', 'd', 'e', 'A', 'i1', ''];
const d2 = document.implementation.createHTMLDocument('');
const host = document.body.appendChild(document.createElement('div'));
const sr = host.attachShadow({mode: 'open'}), lone = document.createElement('div').attachShadow({mode: 'open'});
const frag = document.createDocumentFragment();
const roots = [document, d2, sr, lone, frag];
const tops = [document.body, d2.body, sr, lone, frag, document.createElement('section')];
const pool = Array.from({length: 40}, (_, i) => { const e = document.createElement('p'); if (i % 3) e.id = ids[i % 8]; return e });
const el = () => pool[rnd(40)], id = () => ids[rnd(8)], where = () => rnd(2) ? tops[rnd(6)] : el();
const ops = [
  () => where().append(el()), () => where().append(el()), () => where().append('t', el(), el()),
  () => { const w = where(); w.insertBefore(el(), w.firstChild) },
  () => el().before(el()), () => el().replaceWith(el()),
  () => el().remove(), () => { el().id = id() }, () => { el().id = id() }, () => el().removeAttribute('id'),
  () => { const a = document.createAttribute('id'); a.value = id(); el().setAttributeNode(a) },
  () => { const a = el().getAttributeNode('id'); if (a) a.value = id() },
  () => { el().innerHTML = `<i id='${id()}'><b id='${id()}'></b></i><u id='${id()}'></u>` },
  () => rnd(2) ? d2.adoptNode(el()) : document.adoptNode(el()),
  () => { const f = document.createDocumentFragment(); f.append(el(), el()); where().append(f) },
  () => { const e = el(); if (e.getElementsByTagName('*').length < 20) where().append(e.cloneNode(true)) },
  () => { if (!rnd(4)) tops[rnd(6)].replaceChildren() },
  () => { if (!host.isConnected || rnd(2)) document.body.append(host); else host.remove() },
];
let bad = '', hits = 0;
const check = (r, i, k, n) => {
  const got = roots[r].getElementById(i);
  if (got) hits++;
  if (got !== ref(roots[r], i)) bad ||= `шаг ${k}, правка ${n}, корень ${r}, id ${i}`;
};
for (let k = 0; k < 900 && !bad; k++) {
  const n = rnd(ops.length);
  try { ops[n]() } catch (e) { if (e.name !== 'HierarchyRequestError') bad = String(e) }
  check(rnd(5), id(), k, n);
  if (k % 25 === 0) roots.forEach((_, r) => ids.forEach(i => check(r, i, k, n)));
}
bad || (hits > 300 ? 'ok' : 'мало находок: ' + hits)";
