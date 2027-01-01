//! `getComputedStyle(elt, pseudoElt)`: разбор второго аргумента (Blink
//! `CSSSelectorParser::ParsePseudoElement`) и значения shorthand-ов без псевдоэлемента.
//! Ожидания — Chrome 157 (запуск на той же разметке) и WPT
//! `css/cssom/getComputedStyle-pseudo.html` (подтесты, которые Chrome проходит).

use std::sync::Arc;
use untra_page::{LoadOptions, Page};
use untra_profile::Profile;

fn run(script: &str) -> String {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile: Profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let html = b"<!DOCTYPE html><html><head><style>body:after{content:'large';display:none;--x:7px}#d::before{content:'a\\22 b';color:rgb(1,2,3);display:block}</style></head>\
        <body><div id=d></div><ul><li>Item</li></ul></body></html>";
    let mut p = Page::load_with(html, opts).expect("загрузка");
    p.evaluate(script).expect("сценарий")
}

const PRELUDE: &str = "const out=[];const t=(n,f)=>{try{out.push(n+': '+JSON.stringify(f()))}catch(e){out.push(n+': !'+e.name)}};";

fn check(body: &str, want: &[&str]) {
    let got = run(&format!("{PRELUDE}{body};out.join('\\n')"));
    let got: Vec<&str> = got.lines().collect();
    assert_eq!(got, want);
}

/// Длина стиля: 0 — недопустимый аргумент, иначе стиль элемента или псевдоэлемента.
#[test]
fn pseudo_argument_length() {
    check(
        r#"const b=document.body;const n=getComputedStyle(b).length;
const args=[undefined,null,'',' ','foo','after','::after',':after','::AFTER','::after ',' ::after','::after/**/',
'::marker',':marker','::first-line','::selection','::foo',':foo','::-webkit-foo','::cue','::cue(b)',
'::highlight(x)','::highlight(x) ','::slotted(div)','::part(x)','::after::marker','::before,::after',':hover',
':before ','::before\t','::before,','::before@after','::"before"','::before\u0000','::before-->','::before0',
':bef\\oRE','::\\000041fter'];
for(const a of args)t(JSON.stringify(a),()=>getComputedStyle(b,a).length===n?'element':getComputedStyle(b,a).length===n+1?'pseudo':getComputedStyle(b,a).length)"#,
        &[
            "undefined: \"element\"",
            "null: \"element\"",
            "\"\": \"element\"",
            "\" \": \"element\"",
            "\"foo\": \"element\"",
            "\"after\": \"pseudo\"",
            "\"::after\": \"pseudo\"",
            "\":after\": \"pseudo\"",
            "\"::AFTER\": \"pseudo\"",
            "\"::after \": 0",
            "\" ::after\": \"element\"",
            "\"::after/**/\": \"pseudo\"",
            "\"::marker\": \"element\"",
            "\":marker\": 0",
            "\"::first-line\": \"element\"",
            "\"::selection\": \"element\"",
            "\"::foo\": 0",
            "\":foo\": 0",
            "\"::-webkit-foo\": \"element\"",
            "\"::cue\": \"element\"",
            "\"::cue(b)\": 0",
            "\"::highlight(x)\": \"element\"",
            "\"::highlight(x) \": 0",
            "\"::slotted(div)\": 0",
            "\"::part(x)\": 0",
            "\"::after::marker\": 0",
            "\"::before,::after\": 0",
            "\":hover\": 0",
            "\":before \": 0",
            "\"::before\\t\": 0",
            "\"::before,\": 0",
            "\"::before@after\": 0",
            "\"::\\\"before\\\"\": 0",
            "\"::before\\u0000\": 0",
            "\"::before-->\": 0",
            "\"::before0\": 0",
            "\":bef\\\\oRE\": \"element\"",
            "\"::\\\\000041fter\": \"pseudo\"",
        ],
    );
}

/// Значения без псевдоэлемента (Chrome 157): `content` — `normal`, shorthand-ы — из longhand-ов,
/// `all` — пусто; стиль при недопустимом аргументе неизменяем, значения пусты.
#[test]
fn element_values_and_invalid() {
    check(
        r#"const b=document.body,s=getComputedStyle(b),li=document.querySelector('li');
t('content',()=>[s.content,getComputedStyle(b,'foo').content,getComputedStyle(b,' ::after').content]);
t('shorthands',()=>['margin','padding','inset','gap','overflow','flex','text-decoration','list-style','white-space','all'].map(n=>s.getPropertyValue(n)));
t('named shorthand',()=>[s.margin,s.borderRadius]);
t('invalid',()=>{const x=getComputedStyle(b,'::foo');return [x.length,x.content,x.margin,x.item(0),x.cssText]});
t('set invalid',()=>{getComputedStyle(b,'::foo').color='1'});
t('set margin',()=>{getComputedStyle(b,':foo').margin='10px'});
t('colon known',()=>['backdrop','marker','placeholder','spelling-error','highlight(name)'].map(p=>getComputedStyle(li,':'+p).length))"#,
        &[
            "content: [\"normal\",\"normal\",\"normal\"]",
            "shorthands: [\"8px\",\"0px\",\"auto\",\"normal\",\"visible\",\"0 1 auto\",\"none\",\"outside none disc\",\"normal\",\"\"]",
            "named shorthand: [\"8px\",\"0px\"]",
            "invalid: [0,\"\",\"\",\"\",\"\"]",
            "set invalid: !NoModificationAllowedError",
            "set margin: !NoModificationAllowedError",
            "colon known: [0,0,0,0,0]",
        ],
    );
}

/// Значения псевдоэлементов: правила `::before`/`:after`, элемент без правил (`content: normal`
/// у `::before` без `content` — вычисленный `normal`, но `none` у `::before` с `display`),
/// пользовательские свойства, недопустимый аргумент, узел вне документа.
#[test]
fn pseudo_values() {
    check(
        r#"const b=document.body,d=document.getElementById('d'),li=document.querySelector('li');
t('after',()=>[getComputedStyle(b,':after').content,getComputedStyle(b,'::after').display,getComputedStyle(b,'::after').getPropertyValue('--x')]);
t('before',()=>{const s=getComputedStyle(d,'::before');return [s.content,s.color,s.display]});
t('no rules',()=>{const s=getComputedStyle(li,'::before');return [s.content,s.display,s.length>0]});
t('element',()=>[getComputedStyle(b).content,getComputedStyle(b).display,getComputedStyle(b).getPropertyValue('--x')]);
t('invalid',()=>{const s=getComputedStyle(d,'::foo');return [s.content,s.color,s.length]});
t('detached',()=>{const e=document.createElement('p');return [getComputedStyle(e,'::before').content,getComputedStyle(e,'::before').length]})"#,
        &[
            "after: [\"\\\"large\\\"\",\"none\",\"7px\"]",
            "before: [\"\\\"a\\\\\\\"b\\\"\",\"rgb(1, 2, 3)\",\"block\"]",
            "no rules: [\"none\",\"inline\",true]",
            "element: [\"normal\",\"block\",\"\"]",
            "invalid: [\"\",\"\",0]",
            "detached: [\"\",0]",
        ],
    );
}

/// `length`/`item`/индекс: пользовательские свойства идут после встроенных имён; за пределами — пустая строка.
#[test]
fn computed_item_custom_property() {
    check(
        r#"t('custom',()=>{const b=document.body;const n=getComputedStyle(b).length;b.style.setProperty('--zz','1');
const cs=getComputedStyle(b);const l=cs.length;
return [l-n,cs.item(l-1),cs[l-1],cs.item(l),cs[l]===undefined,cs[0]===cs.item(0),cs.item(n-1).startsWith('--')]})"#,
        &["custom: [1,\"--zz\",\"--zz\",\"\",true,true,false]"],
    );
}
