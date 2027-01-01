//! Тождество таблицы `<style>` и цена обращения к ней (Blink `StyleElement::sheet_`): объект живёт
//! на элементе, пока не менялись дети, данные ребёнка, `type` или связь с документом.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome, Url};

/// Мутации одного `<style>`: та же ли таблица, что с прежней, `ownerNode`, `cssRules`, место в
/// `document.styleSheets`.
const PROBE: &str = r#"(() => {
  const out = [];
  const head = document.head;
  const text = s => [...s.cssRules].map(r => r.selectorText).join(' ');
  const sheet = s => [...document.styleSheets].find(x => x.ownerNode === s) || null;
  function run(name, act, opt = {}) {
    const box = head.appendChild(document.createElement('div'));
    const s = opt.svg ? document.createElementNS('http://www.w3.org/2000/svg', 'style') : document.createElement('style');
    if (opt.type) s.setAttribute('type', opt.type);
    if (opt.media) s.setAttribute('media', opt.media);
    if (opt.comment) s.append(document.createComment('c'));
    s.append('a{color:red}');
    box.append(s);
    const old = sheet(s), rules = old && old.cssRules;
    if (opt.rule) old.insertRule('p{color:lime}', 1);
    const r = act(s, box);
    const now = sheet(s), all = [...document.styleSheets];
    out.push(name + ': ' + [
      now ? (now === old ? 'та же' : 'новая') : 'нет',
      'прежняя ' + (old ? (old.ownerNode === s ? 'с владельцем' : old.ownerNode === null ? 'без' : 'чужой') + ' ' + (old.cssRules === rules) + ' ' + text(old) : '-'),
      now ? (now.ownerNode === s) + ' ' + text(now) : '-',
      all.length + ' ' + all.indexOf(now) + ' ' + all.indexOf(old),
    ].join('; ') + (r === undefined ? '' : '; ' + r));
    box.remove();
  }
  const d = document;
  const p = d.body.appendChild(d.createElement('p'));
  const color = () => getComputedStyle(p).color;
  run('без изменений', () => d.styleSheets[1] === d.styleSheets[1]);
  run('textContent', s => { s.textContent = 'b{color:red}'; });
  run('textContent тот же', s => { s.textContent = 'a{color:red}'; });
  run('textContent пустой', s => { s.textContent = ''; });
  run('append текста', s => { s.append('b{color:red}'); });
  run('append пустого текста', s => { s.append(''); });
  run('append комментария', s => { s.append(d.createComment('x')); });
  run('append элемента', s => { s.append(d.createElement('i')); });
  run('правка внутри вложенного элемента', s => { const i = d.createElement('i'); s.append(i); const t = s.sheet; i.append('b{}'); return s.sheet === t; });
  run('data', s => { s.firstChild.data = 'b{color:red}'; });
  run('data то же', s => { s.firstChild.data = 'a{color:red}'; });
  run('appendData', s => { s.firstChild.appendData('b{color:red}'); });
  run('data комментария', s => { s.firstChild.data = 'y'; }, { comment: true });
  run('удаление комментария', s => { s.firstChild.remove(); }, { comment: true });
  run('удаление текста', s => { s.firstChild.remove(); });
  run('splitText', s => { s.firstChild.splitText(3); });
  run('normalize', s => { s.normalize(); });
  run('innerHTML', s => { s.innerHTML = 'b{color:red}'; });
  run('media', s => { s.media = 'print'; });
  run('media то же', s => { s.media = 'print'; }, { media: 'print' });
  run('снятие media', s => { s.removeAttribute('media'); }, { media: 'print' });
  run('type text/css', s => { s.type = 'text/css'; });
  run('type тот же', s => { s.type = 'text/css'; }, { type: 'text/css' });
  run('type пустой', s => { s.setAttribute('type', ''); });
  run('type text/plain', s => { s.type = 'text/plain'; });
  run('type text/plain и обратно', s => { s.type = 'text/plain'; s.sheet; s.type = 'text/css'; });
  run('снятие type', s => { s.removeAttribute('type'); }, { type: 'text/css' });
  run('снятие отсутствующего type', s => { s.removeAttribute('type'); });
  run('type из text/plain', s => { s.type = 'text/css'; }, { type: 'text/plain' });
  run('type чужого пространства', s => { s.setAttributeNS('urn:x', 'x:type', 'text/plain'); });
  run('class', s => { s.className = 'k'; });
  run('title', s => { s.title = 't'; });
  run('отсоединение', s => { s.remove(); });
  run('повторная вставка', (s, b) => { s.remove(); b.append(s); });
  run('перестановка', (s, b) => { b.append(s); });
  run('вставка соседа', (s, b) => { b.prepend(d.createElement('i')); });
  run('отсоединение предка', (s, b) => { b.remove(); });
  run('повторная вставка предка', (s, b) => { b.remove(); head.append(b); });
  run('правка отсоединённого', (s, b) => { s.remove(); s.append('b{}'); b.append(s); });
  run('base', (s, b) => { const e = d.createElement('base'); e.href = 'https://b.example/'; b.prepend(e); });
  run('svg data', s => { s.firstChild.data = 'b{color:red}'; }, { svg: true });
  run('svg type', s => { s.setAttribute('type', 'text/plain'); }, { svg: true });
  run('svg media', s => { s.setAttribute('media', 'print'); }, { svg: true });
  run('insertRule', () => color(), { rule: true });
  run('insertRule, base', (s, b) => { const e = d.createElement('base'); e.href = 'https://b.example/'; b.prepend(e); return color(); }, { rule: true });
  run('insertRule, data то же', s => { const c = color(); s.firstChild.data = 'a{color:red}'; return c + ' ' + color(); }, { rule: true });
  run('insertRule, type', s => { const c = color(); s.type = ''; return c + ' ' + color(); }, { rule: true });
  run('insertRule, media', s => { const c = color(); s.media = 'all'; return c + ' ' + color(); }, { rule: true });
  run('insertRule, повторная вставка', (s, b) => { const c = color(); s.remove(); const m = color(); b.append(s); return c + ' ' + m + ' ' + color(); }, { rule: true });
  run('disabled, type', s => { s.sheet.insertRule('p{color:lime}'); const o = s.sheet; o.disabled = true; const c = color(); s.type = ''; return [c, s.sheet.disabled, s.sheet !== o, color()]; });
  run('тень', (s, b) => {
    const h = b.appendChild(d.createElement('div')), r = h.attachShadow({ mode: 'open' });
    r.append(s);
    const a = s.sheet, l = r.styleSheets;
    const same = s.sheet === a && l[0] === a;
    h.remove();
    const gone = s.sheet === null && a.ownerNode === null;
    b.append(h);
    return [same, gone, s.sheet !== a, s.sheet.ownerNode === s, l.length, l[0] === s.sheet];
  });
  run('другой документ', (s, b) => {
    const f = b.appendChild(d.createElement('iframe')), fd = f.contentDocument;
    fd.head.append(s);
    const a = s.sheet, n = fd.styleSheets.length, same = fd.styleSheets[0] === a;
    f.remove();
    return [n, same, s.sheet === a, a.ownerNode === s, fd.styleSheets.length];
  });
  run('document.write', (s, b) => {
    const f = b.appendChild(d.createElement('iframe')), fd = f.contentDocument;
    fd.open();
    fd.write('<style>a{color:red}');
    const e = fd.querySelector('style');
    const r = [e.sheet === null, fd.styleSheets.length];
    fd.write('b{color:red}</style>');
    const a = e.sheet;
    r.push(a !== null && a.cssRules.length, fd.styleSheets.length, e.sheet === a);
    fd.close();
    r.push(e.sheet === a);
    return r;
  });
  return out.join('\n');
})()"#;

/// Съёмка [`PROBE`] в Chrome for Testing 157.0.8103.78.
const CHROME: &str = "\
без изменений: та же; прежняя с владельцем true a; true a; 2 1 1; true
textContent: новая; прежняя без true a; true b; 2 1 -1
textContent тот же: та же; прежняя с владельцем true a; true a; 2 1 1
textContent пустой: новая; прежняя без true a; true ; 2 1 -1
append текста: новая; прежняя без true a; true a b; 2 1 -1
append пустого текста: новая; прежняя без true a; true a; 2 1 -1
append комментария: новая; прежняя без true a; true a; 2 1 -1
append элемента: новая; прежняя без true a; true a; 2 1 -1
правка внутри вложенного элемента: новая; прежняя без true a; true a; 2 1 -1; true
data: новая; прежняя без true a; true b; 2 1 -1
data то же: новая; прежняя без true a; true a; 2 1 -1
appendData: новая; прежняя без true a; true a b; 2 1 -1
data комментария: новая; прежняя без true a; true a; 2 1 -1
удаление комментария: новая; прежняя без true a; true a; 2 1 -1
удаление текста: новая; прежняя без true a; true ; 2 1 -1
splitText: новая; прежняя без true a; true a; 2 1 -1
normalize: та же; прежняя с владельцем true a; true a; 2 1 1
innerHTML: новая; прежняя без true a; true b; 2 1 -1
media: та же; прежняя с владельцем true a; true a; 2 1 1
media то же: та же; прежняя с владельцем true a; true a; 2 1 1
снятие media: та же; прежняя с владельцем true a; true a; 2 1 1
type text/css: новая; прежняя без true a; true a; 2 1 -1
type тот же: новая; прежняя без true a; true a; 2 1 -1
type пустой: новая; прежняя без true a; true a; 2 1 -1
type text/plain: нет; прежняя без true a; -; 1 -1 -1
type text/plain и обратно: новая; прежняя без true a; true a; 2 1 -1
снятие type: новая; прежняя без true a; true a; 2 1 -1
снятие отсутствующего type: та же; прежняя с владельцем true a; true a; 2 1 1
type из text/plain: новая; прежняя -; true a; 2 1 -1
type чужого пространства: та же; прежняя с владельцем true a; true a; 2 1 1
class: та же; прежняя с владельцем true a; true a; 2 1 1
title: та же; прежняя с владельцем true a; true a; 2 1 1
отсоединение: нет; прежняя без true a; -; 1 -1 -1
повторная вставка: новая; прежняя без true a; true a; 2 1 -1
перестановка: новая; прежняя без true a; true a; 2 1 -1
вставка соседа: та же; прежняя с владельцем true a; true a; 2 1 1
отсоединение предка: нет; прежняя без true a; -; 1 -1 -1
повторная вставка предка: новая; прежняя без true a; true a; 2 1 -1
правка отсоединённого: новая; прежняя без true a; true a b; 2 1 -1
base: та же; прежняя с владельцем true a; true a; 2 1 1
svg data: новая; прежняя без true a; true b; 2 1 -1
svg type: нет; прежняя без true a; -; 1 -1 -1
svg media: та же; прежняя с владельцем true a; true a; 2 1 1
insertRule: та же; прежняя с владельцем true a p; true a p; 2 1 1; rgb(0, 255, 0)
insertRule, base: та же; прежняя с владельцем true a p; true a p; 2 1 1; rgb(0, 255, 0)
insertRule, data то же: новая; прежняя без true a p; true a; 2 1 -1; rgb(0, 255, 0) rgb(0, 0, 0)
insertRule, type: новая; прежняя без true a p; true a; 2 1 -1; rgb(0, 255, 0) rgb(0, 0, 0)
insertRule, media: та же; прежняя с владельцем true a p; true a p; 2 1 1; rgb(0, 255, 0) rgb(0, 255, 0)
insertRule, повторная вставка: новая; прежняя без true a p; true a; 2 1 -1; rgb(0, 255, 0) rgb(0, 0, 0) rgb(0, 0, 0)
disabled, type: новая; прежняя без true p a; true a; 2 1 -1; rgb(0, 0, 0),false,true,rgb(0, 0, 0)
тень: нет; прежняя без true a; -; 1 -1 -1; true,true,true,true,1,true
другой документ: нет; прежняя без true a; -; 1 -1 -1; 1,true,true,true,1
document.write: та же; прежняя с владельцем true a; true a; 2 1 1; true,0,2,1,true,true";

#[test]
fn style_sheet_identity_as_chrome() {
    let profile = untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref.json")).expect("пример профиля");
    let opts = LoadOptions { profile: Some(std::sync::Arc::new(profile)), ..LoadOptions::DEFAULT };
    let html = "<!DOCTYPE html><html><head><style>z{color:red}</style></head><body></body></html>";
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let got = p.evaluate(PROBE).expect("evaluate");
    let got: Vec<&str> = got.lines().collect();
    let want: Vec<&str> = CHROME.lines().collect();
    let diff: Vec<String> =
        want.iter().zip(&got).filter(|(w, g)| w != g).map(|(w, g)| format!("Chrome {w}\n здесь {g}")).collect();
    assert!(diff.is_empty(), "{}", diff.join("\n"));
    assert_eq!(got.len(), want.len());
}

/// `<link>`: правка CSSOM, текст внутри, отсоединение и повторная вставка самого элемента и его
/// предка (Blink `LinkStyle::sheet_`, `RemovedFrom` → `ClearSheet`); итог — в `window.r` после
/// всех `load`.
const LINK_PROBE: &str = r#"(() => {
  const d = document, l = d.querySelector('link'), box = l.parentNode, out = [];
  const color = () => getComputedStyle(d.querySelector('p')).color;
  let old = l.sheet;
  old.insertRule('i{color:red}', 1);
  const say = name => {
    const now = l.sheet, all = [...d.styleSheets];
    out.push(name + ': ' + [
      now ? (now === old ? 'та же' : 'новая') + ' ' + (now.ownerNode === l) + ' ' + now.cssRules.length : String(now),
      'прежняя ' + (old.ownerNode === l ? 'с владельцем' : old.ownerNode) + ' ' + old.cssRules.length + ' ' + (old.href === l.href),
      all.length + ' ' + all.indexOf(now) + ' ' + all.indexOf(old),
      color(),
    ].join('; '));
  };
  const loaded = () => new Promise(r => l.addEventListener('load', r, { once: true }));
  window.r = '';
  (async () => {
    say('до');
    l.append('x');
    say('текст внутри');
    l.remove();
    say('снят');
    let w = loaded();
    box.append(l);
    say('вставлен');
    await null;
    say('после микрозадачи');
    await w;
    say('load');
    old = l.sheet;
    w = loaded();
    box.append(l);
    say('переставлен');
    await w;
    say('load');
    old = l.sheet;
    box.remove();
    say('снят предок');
    w = loaded();
    d.head.append(box);
    say('вставлен предок');
    await w;
    say('load');
    window.r = out.join('\n');
  })();
})()"#;

/// Съёмка [`LINK_PROBE`] в Chrome for Testing 157.0.8103.78, таблица из `data:` (3 прогона
/// одинаковы). По http Chrome после второй и третьей вставки отдаёт `null` до `load` (повторное
/// использование ответа из кэша памяти) — здесь таблица сразу, как у `data:`; это расхождение
/// загрузки, не жизни таблицы на элементе.
const CHROME_LINK: &str = "\
до: та же true 2; прежняя с владельцем 2 true; 1 0 0; rgb(0, 255, 0)
текст внутри: та же true 2; прежняя с владельцем 2 true; 1 0 0; rgb(0, 255, 0)
снят: null; прежняя null 2 true; 0 -1 -1; rgb(0, 0, 0)
вставлен: новая true 1; прежняя null 2 true; 1 0 -1; rgb(0, 255, 0)
после микрозадачи: новая true 1; прежняя null 2 true; 1 0 -1; rgb(0, 255, 0)
load: новая true 1; прежняя null 2 true; 1 0 -1; rgb(0, 255, 0)
переставлен: новая true 1; прежняя null 1 true; 1 0 -1; rgb(0, 255, 0)
load: новая true 1; прежняя null 1 true; 1 0 -1; rgb(0, 255, 0)
снят предок: null; прежняя null 1 true; 0 -1 -1; rgb(0, 0, 0)
вставлен предок: новая true 1; прежняя null 1 true; 1 0 -1; rgb(0, 255, 0)
load: новая true 1; прежняя null 1 true; 1 0 -1; rgb(0, 255, 0)";

#[test]
fn link_sheet_identity_as_chrome() {
    let profile = untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref.json")).expect("пример профиля");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/page.html").unwrap()),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let html = "<!DOCTYPE html><html><head><div><link rel=stylesheet href=\"data:text/css,p{color:lime}\"></div></head><body><p>x</p></body></html>";
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p.evaluate(LINK_PROBE).expect("сценарий");
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    let got = p.evaluate("r").expect("итог");
    let got: Vec<&str> = got.lines().collect();
    let want: Vec<&str> = CHROME_LINK.lines().collect();
    assert_eq!(got, want);
}
