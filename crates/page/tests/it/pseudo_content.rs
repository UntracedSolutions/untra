#![forbid(unsafe_code)]
//! `::before`/`::after` и `content` в подошедших правилах (Blink `HasPseudoElementStyle`,
//! `ElementRuleCollector::DidMatchRule`): без объявленного `content` псевдоэлемента нет — его фон не
//! грузится, анимации и переходы не начинаются, а `getComputedStyle` стиль отдаёт. Ответы [`CHROME`]
//! сняты с той же страницы [`PAGE`] в Chrome for Testing 157.0.8103.78 (linux-x64, headless).

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Tainting, Url};

/// Строки ответа — в `R`; отметки `/mark/N` делят запросы фонов `/bg/<случай>`.
const PAGE: &str = r##"<!DOCTYPE html><html><head><meta charset=utf-8></head><body><script>
const KF = '@keyframes kf{to{outline-offset:5px}}@keyframes kc{from,to{content:"x"}}';
const BASE = n => `background-image:url(/bg/${n});display:block;width:10px;height:10px;animation:kf 100s;transition:opacity 100s;opacity:.9`;
// Случай: правила до основного (`S` — селектор псевдоэлемента), добавка к основному, правила после.
const CASES = {
  absent: ['', '', ''],
  none: ['', 'content:none', ''],
  normal: ['', 'content:normal', ''],
  empty: ['', 'content:""', ''],
  text: ['', 'content:"x"', ''],
  initial: ['', 'content:initial', ''],
  inherit: ['', 'content:inherit', ''],
  revert: ['', 'content:revert', ''],
  keyframes: ['', 'animation:kc 100s', ''],
  badvar: ['', 'content:var(--unset)', ''],
  goodvar: ['', 'content:var(--set)', ''],
  invalid: ['', 'content:5px', ''],
  all: ['S{all:unset}', '', ''],
  allinitial: ['S{all:initial}', '', ''],
  alltext: ['S{all:unset;content:"x"}', '', ''],
  first: ['S{content:"x"}', '', ''],
  last: ['', '', 'S{content:"x"}'],
  reset: ['S{content:"x"}', '', 'S{content:none}'],
  other: ['.other-no::before{content:"x"}', '', ''],
  container: ['@container (min-width:9999px){S{content:"x"}}', '', ''],
  container2: ['@container (min-width:1px){S{content:"x"}}', '', ''],
  onlycontainer: ['@container (min-width:9999px){S{content:"x";background-image:url(/bg/onlycontainer-in)}}', '', ''],
  media: ['@media (min-width:9999px){S{content:"x"}}', '', ''],
  hidden: ['', 'content:"x"', 'S{display:none}'],
};
const R = [], log = [], $ = i => document.getElementById(i);
const listen = d => { for (const t of ['animationstart', 'animationcancel', 'transitionrun', 'transitioncancel'])
  d.addEventListener(t, e => log.push([e.target.id, e.pseudoElement, t.replace('animation', 'a-').replace('transition', 't-') + ' ' + (e.animationName || e.propertyName)])); };
listen(document);
const frame = () => new Promise(requestAnimationFrame);
const settle = async () => { await frame(); await frame(); await new Promise(r => setTimeout(r, 200)); await frame(); };
const events = (id, ps) => { const r = []; for (let i = 0; i < log.length;) log[i][0] === id && log[i][1] === ps ? r.push(log.splice(i, 1)[0][2]) : i++; return r.sort().join() || '-'; };
const anims = (d, id, ps) => d.getAnimations({subtree: true}).filter(a => a.effect.target.id === id && a.effect.pseudoElement === ps)
  .map(a => a.animationName || a.transitionProperty).sort().join() || '-';
const style = css => { const s = document.createElement('style'); s.textContent = css; document.head.append(s); return s; };
const PS = {b: '::before', a: '::after'};
let css = KF + 'body{container-type:inline-size;--set:"x"}';
for (const k in PS) for (const n in CASES) {
  const [pre, add, post] = CASES[n], id = n + '-' + k, S = '.' + id + PS[k];
  css += pre.replaceAll('S{', S + '{') + `${S}{${BASE(id)};${add}}` + post.replaceAll('S{', S + '{') + `.${id}.go${PS[k]}{opacity:.5}`;
}
// Прочие виды: `content` им не нужен.
const OTHER = {
  marker: ['<li id=I class=I>x</li>', '::marker', 'color:red;animation:kf 100s'],
  line: ['<p id=I class=I>x</p>', '::first-line', 'background-image:url(/bg/I)'],
  letter: ['<p id=I class=I>x</p>', '::first-letter', 'background-image:url(/bg/I)'],
  placeholder: ['<input id=I class=I placeholder=x>', '::placeholder', 'background-image:url(/bg/I)'],
  selection: ['<p id=I class=I>x</p>', '::selection', 'color:red'],
  file: ['<input type=file id=I class=I>', '::file-selector-button', 'background-image:url(/bg/I)'],
  details: ['<details open id=I class=I>x</details>', '::details-content', 'background-image:url(/bg/I)'],
  backdrop: ['<dialog id=I class=I>x</dialog>', '::backdrop', 'background-image:url(/bg/I);animation:kf 100s'],
};
for (const n in OTHER) css += `.${n}${OTHER[n][1]}{${OTHER[n][2].replaceAll('I', n)}}`;
// Смены: класс, таблица, `@media` в окне.
css += `.cls::before{${BASE('cls')}}.cls.on::before{content:""}.cls.go::before{opacity:.5}.sheet::before{${BASE('sheet')}}`;
style(css);
for (const k in PS) for (const n in CASES) document.body.insertAdjacentHTML('beforeend', `<div id=${n}-${k} class=${n}-${k}></div>`);
for (const n in OTHER) document.body.insertAdjacentHTML('beforeend', OTHER[n][0].replaceAll('I', n));
$('backdrop').showModal();
document.body.insertAdjacentHTML('beforeend', '<div id=cls class=cls></div><div id=sheet class=sheet></div>');
const f = document.createElement('iframe');
f.style.cssText = 'width:100px;height:50px';
f.srcdoc = `<!DOCTYPE html><style>${KF}.media::before{${BASE('media')}}@media (min-width:200px){.media::before{content:""}}</style><div id=media class=media></div>`;
document.body.append(f);
(async () => {
  await new Promise(r => f.onload = r);
  listen(f.contentDocument);
  await settle();
  const rows = {};
  for (const k in PS) for (const n in CASES) { const id = n + '-' + k; rows[id] = [$(id).offsetHeight, events(id, PS[k]), anims(document, id, PS[k])]; }
  for (const n in OTHER) { const p = OTHER[n][1]; rows[n] = [events(n, p), anims(document, n, p)]; }
  await fetch('/mark/1');
  for (const k in PS) for (const n in CASES) $(n + '-' + k).classList.add('go');
  await settle();
  for (const k in PS) for (const n in CASES) { const id = n + '-' + k; rows[id].push(events(id, PS[k]), anims(document, id, PS[k])); }
  for (const k in PS) for (const n in CASES) { const id = n + '-' + k, g = getComputedStyle($(id), PS[k]);
    rows[id].push([g.content, g.width, g.animationName, g.backgroundImage === 'none' ? 'no' : 'bg'].join(' ')); }
  await settle();
  await fetch('/mark/2');
  for (const id in rows) R.push(id + ': ' + rows[id].join(' | '));
  const dyn = async (step, id, d, change) => { change(); await settle();
    R.push(`${id} ${step}: ` + [d.getElementById(id).offsetHeight, events(id, '::before'), anims(d, id, '::before')].join(' | ')); };
  const cls = c => () => $('cls').className = 'cls ' + c;
  for (const c of ['', 'on', 'on go', 'go', 'on go', '']) await dyn(`[${c}]`, 'cls', document, cls(c));
  await fetch('/mark/3');
  let s;
  await dyn('start', 'sheet', document, () => {});
  await dyn('insert', 'sheet', document, () => s = style('.sheet::before{content:""}'));
  await dyn('remove', 'sheet', document, () => s.remove());
  await fetch('/mark/4');
  const width = w => () => f.style.width = w + 'px';
  for (const w of [100, 300, 100, 300]) await dyn(w, 'media', f.contentDocument, width(w));
  await fetch('/mark/5');
  await fetch('/done', {method: 'POST', body: R.join('\n')});
  globalThis.DONE = 1;
})();
</script></body></html>"##;

/// PNG 1×1.
const DOT: &[u8] = b"\x89PNG\x0d\x0a\x1a\x0a\x00\x00\x00\x0dIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00\x1f\x15\xc4\x89\x00\x00\x00\x0dIDATx\xdacd`\xf8_\x0f\x00\x02\x87\x01\x80\xebG\xba\x92\x00\x00\x00\x00IEND\xaeB`\x82";

const CHROME: &str = r##"absent-b: 0 | - | - | - | - | none 10px kf bg
none-b: 0 | - | - | - | - | none 10px kf bg
normal-b: 0 | - | - | - | - | none 10px kf bg
empty-b: 10 | a-start kf | kf | t-run opacity | kf,opacity | "" 10px kf bg
text-b: 10 | a-start kf | kf | t-run opacity | kf,opacity | "x" 10px kf bg
initial-b: 0 | - | - | - | - | none 10px kf bg
inherit-b: 0 | - | - | - | - | none 10px kf bg
revert-b: 0 | - | - | - | - | none 10px kf bg
keyframes-b: 0 | - | - | - | - | none 10px kc bg
badvar-b: 0 | - | - | - | - | none 10px kf bg
goodvar-b: 10 | a-start kf | kf | t-run opacity | kf,opacity | "x" 10px kf bg
invalid-b: 0 | - | - | - | - | none 10px kf bg
all-b: 0 | - | - | - | - | none 10px kf bg
allinitial-b: 0 | - | - | - | - | none 10px kf bg
alltext-b: 10 | a-start kf | kf | t-run opacity | kf,opacity | "x" 10px kf bg
first-b: 10 | a-start kf | kf | t-run opacity | kf,opacity | "x" 10px kf bg
last-b: 10 | a-start kf | kf | t-run opacity | kf,opacity | "x" 10px kf bg
reset-b: 0 | - | - | - | - | none 10px kf bg
other-b: 0 | - | - | - | - | none 10px kf bg
container-b: 0 | - | - | - | - | none 10px kf bg
container2-b: 10 | a-start kf | kf | t-run opacity | kf,opacity | "x" 10px kf bg
onlycontainer-b: 0 | - | - | - | - | none 10px kf bg
media-b: 0 | - | - | - | - | none 10px kf bg
hidden-b: 0 | - | - | - | - | "x" 10px kf bg
absent-a: 0 | - | - | - | - | none 10px kf bg
none-a: 0 | - | - | - | - | none 10px kf bg
normal-a: 0 | - | - | - | - | none 10px kf bg
empty-a: 10 | a-start kf | kf | t-run opacity | kf,opacity | "" 10px kf bg
text-a: 10 | a-start kf | kf | t-run opacity | kf,opacity | "x" 10px kf bg
initial-a: 0 | - | - | - | - | none 10px kf bg
inherit-a: 0 | - | - | - | - | none 10px kf bg
revert-a: 0 | - | - | - | - | none 10px kf bg
keyframes-a: 0 | - | - | - | - | none 10px kc bg
badvar-a: 0 | - | - | - | - | none 10px kf bg
goodvar-a: 10 | a-start kf | kf | t-run opacity | kf,opacity | "x" 10px kf bg
invalid-a: 0 | - | - | - | - | none 10px kf bg
all-a: 0 | - | - | - | - | none 10px kf bg
allinitial-a: 0 | - | - | - | - | none 10px kf bg
alltext-a: 10 | a-start kf | kf | t-run opacity | kf,opacity | "x" 10px kf bg
first-a: 10 | a-start kf | kf | t-run opacity | kf,opacity | "x" 10px kf bg
last-a: 10 | a-start kf | kf | t-run opacity | kf,opacity | "x" 10px kf bg
reset-a: 0 | - | - | - | - | none 10px kf bg
other-a: 0 | - | - | - | - | none 10px kf bg
container-a: 0 | - | - | - | - | none 10px kf bg
container2-a: 10 | a-start kf | kf | t-run opacity | kf,opacity | "x" 10px kf bg
onlycontainer-a: 0 | - | - | - | - | none 10px kf bg
media-a: 0 | - | - | - | - | none 10px kf bg
hidden-a: 0 | - | - | - | - | "x" 10px kf bg
marker: a-start kf | kf
line: - | -
letter: - | -
placeholder: - | -
selection: - | -
file: - | -
details: - | -
backdrop: a-start kf | kf
cls []: 0 | - | -
cls [on]: 10 | a-start kf | kf
cls [on go]: 10 | t-run opacity | kf,opacity
cls [go]: 0 | a-cancel kf,t-cancel opacity | -
cls [on go]: 10 | a-start kf | kf
cls []: 0 | a-cancel kf | -
sheet start: 0 | - | -
sheet insert: 10 | a-start kf | kf
sheet remove: 0 | a-cancel kf | -
media 100: 0 | - | -
media 300: 10 | a-start kf | kf
media 100: 0 | a-cancel kf | -
media 300: 10 | a-start kf | kf
фон 0: alltext-a alltext-b backdrop badvar-a badvar-b container-a container-b container2-a container2-b details empty-a empty-b file first-a first-b goodvar-a goodvar-b inherit-a inherit-b initial-a initial-b last-a last-b letter line none-a none-b normal-a normal-b onlycontainer-a onlycontainer-b placeholder reset-a reset-b revert-a revert-b text-a text-b
фон 1: -
фон 2: cls
фон 3: sheet
фон 4: media"##;

/// Чего у нас ещё нет, к правилу о `content` не относится: ответ Chrome → наш. Долг закрыт — строка
/// уходит: с ней тест падает.
const DEBTS: &[(&str, &str)] = &[
    // CSS Transitions (dom/SPEC.md).
    (" | t-run opacity | kf,opacity", " | - | kf"),
    ("a-cancel kf,t-cancel opacity", "a-cancel kf"),
    // Фоны остальных псевдоэлементов не грузятся.
    (" details empty-a", " empty-a"),
    (" file first-a", " first-a"),
    (" letter line none-a", " none-a"),
    (" placeholder reset-a", " reset-a"),
];

#[derive(Default)]
struct Server {
    seen: Mutex<Vec<String>>,
}

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        let url = request.url.clone();
        self.seen.lock().unwrap().push(url.path().to_owned());
        let png = url.path().starts_with("/bg/");
        let body = if png { DOT.to_vec() } else { Vec::new() };
        reply.send(Ok(Response {
            status: 200,
            headers: vec![("content-type".into(), if png { "image/png" } else { "text/plain" }.into())],
            body,
            url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
            nav: None,
        }));
    }
}

/// Строки страницы и запросы фонов между отметками, как у снятого в Chrome.
fn answers() -> Vec<String> {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let server = Arc::new(Server::default());
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/page.html").unwrap()),
        loader: Some(server.clone()),
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(PAGE.as_bytes(), opts).expect("загрузка");
    for _ in 0..200 {
        if p.evaluate("String(globalThis.DONE)").as_deref() == Ok("1") {
            break;
        }
        let _ = p.run_until_idle(RunLimits { max_tasks: 50, max_time: Duration::from_secs(10) });
    }
    let got = p.evaluate("R.join('\\n')").expect("ответ");
    let mut lines: Vec<String> = got.lines().map(str::to_owned).collect();
    let seen = server.seen.lock().unwrap();
    for (i, part) in seen.split(|p| p.starts_with("/mark/")).enumerate().take(5) {
        let mut names: Vec<&str> = part.iter().filter_map(|p| p.strip_prefix("/bg/")).collect();
        names.sort_unstable();
        lines.push(format!("фон {i}: {}", if names.is_empty() { "-".to_owned() } else { names.join(" ") }));
    }
    lines
}

#[test]
fn as_in_chrome() {
    let got = answers();
    let mut chrome = CHROME.trim().to_owned();
    for (theirs, ours) in DEBTS {
        assert!(chrome.contains(theirs), "{theirs}");
        chrome = chrome.replace(theirs, ours);
    }
    let want: Vec<&str> = chrome.lines().collect();
    let bad: Vec<String> = got
        .iter()
        .zip(&want)
        .filter(|(g, w)| g != *w)
        .map(|(g, w)| format!("untra  {g}\nchrome {w}"))
        .collect();
    assert!(bad.is_empty() && got.len() == want.len(), "{} и {} строк\n{}", got.len(), want.len(), bad.join("\n"));
}
