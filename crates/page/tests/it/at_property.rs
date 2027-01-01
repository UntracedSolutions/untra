#![forbid(unsafe_code)]
//! `@property` и `CSS.registerProperty`: реестр документа, вычисленные значения, исключения и
//! `CSSPropertyRule`.
//!
//! Случаи — по `css/css-properties-values-api` WPT; ожидания сняты в Chrome for Testing
//! 157.0.8103.78 linux64 (`--headless --no-sandbox --disable-gpu --dump-dom`) на той же странице.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits};

const PAGE: &str = r###"<!DOCTYPE html><meta charset=utf-8><base href="http://base.test/dir/"><style id=main>
@property --len { syntax: "<length>"; inherits: false; initial-value: 3px }
@property --inh { syntax: "<length>"; inherits: true; initial-value: 1in }
@property --col { syntax: "<color>"; inherits: true; initial-value: red }
@property --any { syntax: "*"; inherits: false }
@property --num { syntax: "<integer>+"; inherits: false; initial-value: 1 2 }
@property --bad1 { syntax: "<length>"; inherits: false }
@property --bad2 { syntax: "<length>"; inherits: false; initial-value: 2em }
@property --bad3 { syntax: "<nope>"; inherits: false; initial-value: 1 }
@property --bad4 { inherits: false; initial-value: 1 }
@property --url { syntax: "<url>"; inherits: false; initial-value: url(i.png) }
@property --twice { syntax: "<length>"; inherits: false; initial-value: 1px }
@property --twice { syntax: "<color>"; inherits: false; initial-value: blue }
@layer a, b;
@layer b { @property --lay { syntax: "<length>"; inherits: false; initial-value: 7px } }
@layer a { @property --lay { syntax: "<length>"; inherits: false; initial-value: 8px } }
@media print { @property --med { syntax: "<length>"; inherits: false; initial-value: 9px } }
body { font-size: 20px }
#a { --len: 2em; --inh: calc(1in + 4px); --col: #0f0; --any: x; --num: 3 calc(2 + 2); --fw: 2em; width: var(--len) }
#b { --len: nope; --inh: nope; --col: var(--none); --num: 1.5; height: var(--len); color: var(--col) }
#c { --len: var(--none, 5em); --u: var(--any, dflt); --inh: inherit; font-size: 10px }
#d { --len: initial; --inh: initial; --col: unset; --any: unset }
#e { font-size: var(--len); --len: 2em }
#f { --later: calc(1px + 1px); --cnt: 1; width: 10px }
</style>
<div id=a><p id=b></p><p id=c></p><p id=d></p><p id=e></p></div><div id=f></div><div id=host></div>
<script>
const out = [];
const g = (id, n) => getComputedStyle(document.getElementById(id)).getPropertyValue(n);
const t = (name, f) => { let r; try { r = f() } catch (e) { r = e.name + '|' + e.message + '|' + (e instanceof DOMException) } out.push(name + ' = ' + (typeof r === 'string' ? r : JSON.stringify(r === undefined ? 'undefined' : r))) };
for (const id of 'abcdef')
  t('values ' + id, () => ['--len','--inh','--col','--any','--num','--bad1','--bad2','--bad3','--bad4','--url','--twice','--lay','--med','--u','width','height','color','font-size'].map(n => g(id, n)).join(' ; '));
t('names a', () => [...getComputedStyle(a)].filter(n => n.startsWith('--')));
t('names d', () => [...getComputedStyle(d)].filter(n => n.startsWith('--')));
t('rules', () => [...main.sheet.cssRules].filter(r => r instanceof CSSPropertyRule).map(r => [r.name, r.syntax, r.inherits, r.initialValue, r.type, r.cssText]));
t('shape', () => [String(CSSPropertyRule), Object.getOwnPropertyNames(CSSPropertyRule.prototype), Object.prototype.toString.call(main.sheet.cssRules[0]), CSS.registerProperty.length, CSS.registerProperty.name, String(CSS.registerProperty), JSON.stringify(Object.getOwnPropertyDescriptor(CSS, 'registerProperty'))]);
t('readonly', () => { const r = main.sheet.cssRules[0]; r.name = '--zz'; return r.name });
const reg = d => () => CSS.registerProperty(d);
t('none', () => CSS.registerProperty());
t('null', reg(null));
t('number', reg(1));
t('empty', reg({}));
t('no name', reg({ inherits: true }));
t('name', reg({ name: 'x', inherits: true }));
t('name --', reg({ name: '--', inherits: true, syntax: '<nope>' }));
t('syntax', reg({ name: '--s1', inherits: true, syntax: '<nope>' }));
t('syntax empty', reg({ name: '--s2', inherits: true, syntax: '' }));
t('no initial', reg({ name: '--s3', inherits: true, syntax: '<length>' }));
t('initial', reg({ name: '--s4', inherits: true, syntax: '<length>', initialValue: 'red' }));
t('initial em', reg({ name: '--s5', inherits: true, syntax: '<length>', initialValue: '1em' }));
t('initial var', reg({ name: '--s6', inherits: true, syntax: '*', initialValue: 'var(--x)' }));
t('initial undefined', reg({ name: '--s7', inherits: true, syntax: '<length>', initialValue: undefined }));
t('ok default syntax', reg({ name: '--s8', inherits: false }));
t('ok universal', reg({ name: '--s9', inherits: false, initialValue: ' a b ' }));
t('ok empty initial', reg({ name: '--s10', inherits: false, initialValue: '' }));
t('ok url', reg({ name: '--s11', inherits: false, syntax: '<url>', initialValue: 'url(x.png)' }));
t('read', () => [g('f', '--s8'), g('f', '--s9'), g('f', '--s10'), g('f', '--s11')]);
t('before', () => g('f', '--later'));
t('ok later', reg({ name: '--later', inherits: false, syntax: '<length>', initialValue: '0px' }));
t('after', () => g('f', '--later'));
t('again', reg({ name: '--later', inherits: false, syntax: '<length>', initialValue: '0px' }));
t('again bad syntax', reg({ name: '--later', inherits: false, syntax: '<nope>' }));
t('over rule', () => { const was = g('f', '--len'); CSS.registerProperty({ name: '--len', inherits: false, syntax: '<length>', initialValue: '11px' }); return [was, g('f', '--len'), main.sheet.cssRules[0].initialValue] });
t('layout', () => { const s = document.createElement('style'); s.textContent = '#f { width: var(--w1); height: var(--w1) }'; document.head.append(s); const w = f.offsetWidth; const was = [f.offsetHeight]; CSS.registerProperty({ name: '--w1', inherits: false, syntax: '<length>', initialValue: '33px' }); return [was, f.offsetWidth, f.offsetHeight, w === document.body.clientWidth] });
t('sheet life', () => {
  const r = [g('f', '--dyn')]; const s = document.createElement('style');
  s.textContent = '@property --dyn { syntax: "<length>"; inherits: false; initial-value: 5px }'; document.body.append(s); r.push(g('f', '--dyn'));
  s.sheet.disabled = true; r.push(g('f', '--dyn')); s.sheet.disabled = false; r.push(g('f', '--dyn'));
  s.sheet.insertRule('@property --dyn { syntax: "<length>"; inherits: false; initial-value: 6px }', 1); r.push(g('f', '--dyn'));
  s.sheet.deleteRule(1); r.push(g('f', '--dyn')); s.media = 'print'; r.push(g('f', '--dyn')); s.media = 'all'; r.push(g('f', '--dyn'));
  s.remove(); r.push(g('f', '--dyn')); return r });
t('adopted', () => { const s = new CSSStyleSheet; s.replaceSync('@property --ad { syntax: "<length>"; inherits: false; initial-value: 5px }'); document.adoptedStyleSheets = [s]; const r = g('f', '--ad'); document.adoptedStyleSheets = []; return [r, g('f', '--ad')] });
t('shadow', () => {
  const r = host.attachShadow({ mode: 'open' });
  r.innerHTML = '<style>@property --sh { syntax: "<length>"; inherits: false; initial-value: 4px } p { --len: calc(1px + 1px); --sh: calc(1px + 1px) }</style><p></p>';
  const p = r.querySelector('p'); return [getComputedStyle(p).getPropertyValue('--len'), getComputedStyle(p).getPropertyValue('--sh'), g('f', '--sh')] });
t('inline', () => { f.style.setProperty('--len', 'calc(1px + 2em)'); const r = [f.style.getPropertyValue('--len'), g('f', '--len')]; f.style.setProperty('--len', 'red'); r.push(f.style.getPropertyValue('--len'), g('f', '--len')); return r });
t('other document', () => { const i = document.createElement('iframe'); document.body.append(i); const d = i.contentDocument; const r = [i.contentWindow.getComputedStyle(d.body).getPropertyValue('--later')]; i.contentWindow.CSS.registerProperty({ name: '--later', inherits: false, syntax: '<length>', initialValue: '1px' }); r.push(i.contentWindow.getComputedStyle(d.body).getPropertyValue('--later'), g('f', '--w1')); i.remove(); return r });
const anim = (syntax, initialValue, base, from, to, p, composite) => { const n = '--k' + anim.n++; CSS.registerProperty({ name: n, syntax, inherits: false, initialValue }); const e = document.createElement('div'); e.style.fontSize = '10px'; if (base) e.style.setProperty(n, base); document.body.append(e); const k = from === null ? { [n]: to } : { [n]: [from, to] }; const an = e.animate(k, { duration: 100, fill: 'both', composite: composite || 'replace' }); an.pause(); an.currentTime = p; const r = getComputedStyle(e).getPropertyValue(n); e.remove(); return r }; anim.n = 0;
t('animate length', () => [anim('<length>', '0px', '', '1em', '2em', 50), anim('<length>', '5px', '', null, '15px', 50), anim('<length>', '0px', '7px', '100px', '200px', 50, 'add'), anim('<length>', '0px', '', 'nope', '10px', 50), anim('<length>', '3px', '', 'inherit', '10px', 25)]);
t('animate numbers', () => [anim('<number>', '0', '', '1', '2', 30), anim('<integer>', '0', '', '1', '4', 50), anim('<integer>', '0', '', '-1', '-4', 50), anim('<percentage>', '0%', '', '10%', '35%', 30), anim('<angle>', '0deg', '', '0turn', '1turn', 25), anim('<time>', '0s', '', '100ms', '1s', 50), anim('<resolution>', '0dppx', '', '1dppx', '96dpi', 50)]);
t('animate mixed', () => [anim('<length-percentage>', '0px', '', '10px', '50%', 50), anim('<length-percentage>', '0px', '10%', '10px', '30px', 50, 'add'), anim('<length> | <color>', '0px', '', '10px', 'red', 49), anim('<length> | <color>', '0px', '', '10px', 'red', 51), anim('<number> | <length>', '0', '', '10px', '20px', 50)]);
t('animate color', () => [anim('<color>', 'red', '', 'rgb(0, 0, 0)', 'rgb(100, 200, 50)', 50), anim('<color>', 'red', '', 'transparent', 'rgb(100, 200, 50)', 50)]);
t('animate lists', () => [anim('<length>#', '0px', '', '10px, 20px', '20px, 40px', 50), anim('<length>+', '0px', '', '10px 20px', '20px 40px', 50), anim('<length>+', '0px', '', '10px', '20px 40px', 40), anim('<integer>#', '0', '1, 2', '1, 1', '2, 4', 50, 'add'), anim('<color>#', 'red', '', 'rgb(0, 0, 0), rgb(0, 0, 0)', 'rgb(100, 200, 50), rgb(10, 20, 30)', 50), anim('<length-percentage>+', '0px', '', '10px 10%', '20px 20px', 50)]);
t('animate discrete', () => [anim('*', '0', '', 'a', 'b', 49), anim('*', '0', '', 'a', 'b', 50), anim('<custom-ident>', 'z', '', 'a', 'b', 49), anim('a | b', 'a', '', 'a', 'b', 50), anim('<url>', 'url(x)', '', 'url(a)', 'url(b)', 50)]);
t('inline url', () => { const e = document.createElement('div'); CSS.registerProperty({ name: '--iu', syntax: '<url>', inherits: false, initialValue: 'url(x)' }); e.style.setProperty('--iu', 'url(in.png)'); document.body.append(e); const g = () => getComputedStyle(e).getPropertyValue('--iu'); const r = [g(), e.style.getPropertyValue('--iu')]; e.remove(); return r });
t('animate mismatch', () => [anim('<length>', '3px', '', 'nope', '10px', 25), anim('<length>', '3px', '', '10px', 'nope', 75), anim('<length>', '3px', '', 'var(--nx)', '10px', 25)]);
t('animate used', () => { const e = document.createElement('div'); e.style.width = 'var(--kw)'; CSS.registerProperty({ name: '--kw', syntax: '<length>', inherits: true, initialValue: '0px' }); document.body.append(e); const an = e.animate({ '--kw': ['100px', '200px'] }, 100); an.pause(); an.currentTime = 50; const r = [getComputedStyle(e).width, e.offsetWidth]; e.remove(); return r });
document.body.textContent = ''; const pre = document.createElement('pre'); pre.id = 'out'; pre.textContent = out.join('\n'); document.body.append(pre);
</script>"###;

const CHROME: &str = r###"values a = 40px ; 100px ; rgb(0, 255, 0) ; x ; 3 4 ;  ;  ;  ;  ; url("http://base.test/dir/i.png") ; rgb(0, 0, 255) ; 7px ;  ;  ; 40px ; 3px ; rgb(0, 0, 0) ; 20px
values b = 3px ; 100px ; rgb(0, 255, 0) ;  ; 1 2 ;  ;  ;  ;  ; url("http://base.test/dir/i.png") ; rgb(0, 0, 255) ; 7px ;  ;  ; 40px ; 3px ; rgb(0, 255, 0) ; 20px
values c = 50px ; 100px ; rgb(0, 255, 0) ;  ; 1 2 ;  ;  ;  ;  ; url("http://base.test/dir/i.png") ; rgb(0, 0, 255) ; 7px ;  ; dflt ; 40px ; 0px ; rgb(0, 0, 0) ; 10px
values d = 3px ; 96px ; rgb(0, 255, 0) ;  ; 1 2 ;  ;  ;  ;  ; url("http://base.test/dir/i.png") ; rgb(0, 0, 255) ; 7px ;  ;  ; 40px ; 0px ; rgb(0, 0, 0) ; 20px
values e = 3px ; 100px ; rgb(0, 255, 0) ;  ; 1 2 ;  ;  ;  ;  ; url("http://base.test/dir/i.png") ; rgb(0, 0, 255) ; 7px ;  ;  ; 40px ; 0px ; rgb(0, 0, 0) ; 20px
values f = 3px ; 96px ; rgb(255, 0, 0) ;  ; 1 2 ;  ;  ;  ;  ; url("http://base.test/dir/i.png") ; rgb(0, 0, 255) ; 7px ;  ;  ; 10px ; 0px ; rgb(0, 0, 0) ; 20px
names a = ["--any","--len","--twice","--inh","--fw","--col","--url","--num","--lay"]
names d = ["--any","--len","--twice","--inh","--fw","--col","--url","--num","--lay"]
rules = [["--len","<length>",false,"3px",0,"@property --len { syntax: \"<length>\"; inherits: false; initial-value: 3px; }"],["--inh","<length>",true,"1in",0,"@property --inh { syntax: \"<length>\"; inherits: true; initial-value: 1in; }"],["--col","<color>",true,"red",0,"@property --col { syntax: \"<color>\"; inherits: true; initial-value: red; }"],["--any","*",false,null,0,"@property --any { syntax: \"*\"; inherits: false; }"],["--num","<integer>+",false,"1 2",0,"@property --num { syntax: \"<integer>+\"; inherits: false; initial-value: 1 2; }"],["--url","<url>",false,"url(i.png)",0,"@property --url { syntax: \"<url>\"; inherits: false; initial-value: url(i.png); }"],["--twice","<length>",false,"1px",0,"@property --twice { syntax: \"<length>\"; inherits: false; initial-value: 1px; }"],["--twice","<color>",false,"blue",0,"@property --twice { syntax: \"<color>\"; inherits: false; initial-value: blue; }"]]
shape = ["function CSSPropertyRule() { [native code] }",["name","syntax","inherits","initialValue","constructor"],"[object CSSPropertyRule]",1,"registerProperty","function registerProperty() { [native code] }","{\"writable\":true,\"enumerable\":true,\"configurable\":true}"]
readonly = --len
none = TypeError|Failed to execute 'registerProperty' on 'CSS': 1 argument required, but only 0 present.|false
null = TypeError|Failed to execute 'registerProperty' on 'CSS': The provided value is not of type 'PropertyDefinition'.|false
number = TypeError|Failed to execute 'registerProperty' on 'CSS': The provided value is not of type 'PropertyDefinition'.|false
empty = TypeError|Failed to execute 'registerProperty' on 'CSS': Failed to read the 'inherits' property from 'PropertyDefinition': Required member is undefined.|false
no name = TypeError|Failed to execute 'registerProperty' on 'CSS': Failed to read the 'name' property from 'PropertyDefinition': Required member is undefined.|false
name = SyntaxError|Failed to execute 'registerProperty' on 'CSS': Custom property names must start with '--'.|true
name -- = SyntaxError|Failed to execute 'registerProperty' on 'CSS': Custom property names must start with '--'.|true
syntax = SyntaxError|Failed to execute 'registerProperty' on 'CSS': The syntax provided is not a valid custom property syntax.|true
syntax empty = SyntaxError|Failed to execute 'registerProperty' on 'CSS': The syntax provided is not a valid custom property syntax.|true
no initial = SyntaxError|Failed to execute 'registerProperty' on 'CSS': An initial value must be provided if the syntax is not '*'|true
initial = SyntaxError|Failed to execute 'registerProperty' on 'CSS': The initial value provided does not parse for the given syntax.|true
initial em = SyntaxError|Failed to execute 'registerProperty' on 'CSS': The initial value provided is not computationally independent.|true
initial var = SyntaxError|Failed to execute 'registerProperty' on 'CSS': The initial value provided is not computationally independent.|true
initial undefined = SyntaxError|Failed to execute 'registerProperty' on 'CSS': An initial value must be provided if the syntax is not '*'|true
ok default syntax = "undefined"
ok universal = "undefined"
ok empty initial = "undefined"
ok url = "undefined"
read = ["","a b","","url(\"http://base.test/dir/x.png\")"]
before = calc(1px + 1px)
ok later = "undefined"
after = 2px
again = InvalidModificationError|Failed to execute 'registerProperty' on 'CSS': The name provided has already been registered.|true
again bad syntax = InvalidModificationError|Failed to execute 'registerProperty' on 'CSS': The name provided has already been registered.|true
over rule = ["3px","11px","3px"]
layout = [[0],33,33,true]
sheet life = ["","5px","","5px","6px","5px","","5px",""]
adopted = ["5px",""]
shadow = ["2px","calc(1px + 1px)",""]
inline = ["calc(1px + 2em)","41px","red","11px"]
other document = ["","1px","33px"]
animate length = ["15px","10px","157px","10px","4.75px"]
animate numbers = ["1.3","3","-3","17.5%","90deg","0.55s","1dppx"]
animate mixed = ["calc(25% + 5px)","calc(10% + 20px)","10px","rgb(255, 0, 0)","15px"]
animate color = ["rgb(50, 100, 25)","rgba(100, 200, 50, 0.5)"]
animate lists = ["15px, 30px","15px 30px","10px","3, 5","rgb(50, 100, 25), rgb(5, 10, 15)","15px calc(5% + 10px)"]
animate discrete = ["a","b","a","b","url(\"http://base.test/dir/b\")"]
inline url = ["url(\"http://base.test/dir/in.png\")","url(in.png)"]
animate mismatch = ["3px","3px","4.75px"]
animate used = ["150px",150]"###;

#[test]
fn registered_properties_as_chrome() {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(PAGE.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
    let got = p.evaluate("document.getElementById('out').textContent").expect("вывод страницы");
    let diff: Vec<String> = got
        .lines()
        .zip(CHROME.lines())
        .filter(|(g, c)| g != c)
        .map(|(g, c)| format!("untra  {g}\nchrome {c}"))
        .collect();
    assert!(diff.is_empty(), "{}", diff.join("\n"));
    assert_eq!(got.lines().count(), CHROME.lines().count());
}
