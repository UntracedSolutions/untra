#![forbid(unsafe_code)]
//! `CSSKeyframesRule` и `CSSKeyframeRule` как в Chrome 157 (Blink `css_keyframes_rule.cc`,
//! `css_keyframe_rule.cc`): `name`, `cssRules`, `length`, индексный геттер, `appendRule`,
//! `deleteRule`, `findRule`, `keyText`, `style`, судьба объектов после `deleteRule`.
//! Ожидания сняты с Chrome for Testing 157 по тем же текстам сценариев (`tools/chrome`).

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome, Url};
use untra_profile::Profile;

const HTML: &str = "<!DOCTYPE html><html><head><style>@keyframes k{from{opacity:0}50%{opacity:.5}to{opacity:1}} @-webkit-keyframes w{0%{color:red}} @keyframes \"q r\"{to{opacity:1}} @media all{@keyframes m{to{opacity:1}}}</style><style>#a{animation:k 10s linear -5s paused both}</style></head><body><p id=a>x</p></body></html>";

fn page() -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile: Profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/page.html").unwrap()),
        profile: Some(std::sync::Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(HTML.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p
}

const PRELUDE: &str = "const out=[];const t=(n,f)=>{try{out.push(n+': '+JSON.stringify(f()))}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};const sh=document.styleSheets[0],R=sh.cssRules,K=R[0],W=R[1],Q=R[2],M=R[3].cssRules[0],op=()=>getComputedStyle(document.getElementById('a')).opacity;";

fn check(body: &str, want: &[&str]) {
    let mut p = page();
    let got = p.evaluate(&format!("{PRELUDE}{body};out.join('\\n')")).expect("сценарий");
    let got: Vec<&str> = got.lines().collect();
    assert_eq!(got, want);
}

const S_SHAPE: &str = r#"const P=CSSKeyframesRule.prototype,B=CSSKeyframeRule.prototype;
t('chain',()=>[Object.getPrototypeOf(P)===CSSRule.prototype,Object.getPrototypeOf(B)===CSSRule.prototype,Object.getPrototypeOf(K)===P,Object.getPrototypeOf(K[0])===B]);
t('names',()=>Object.getOwnPropertyNames(P).join());
t('namesB',()=>Object.getOwnPropertyNames(B).join());
t('desc',()=>['name','cssRules','length'].map(k=>{const d=Object.getOwnPropertyDescriptor(P,k);return k+':'+typeof d.get+typeof d.set+d.enumerable+d.configurable}).join());
t('descB',()=>['keyText','style'].map(k=>{const d=Object.getOwnPropertyDescriptor(B,k);return k+':'+typeof d.get+typeof d.set+d.enumerable+d.configurable}).join());
t('arity',()=>[P.appendRule.length,P.deleteRule.length,P.findRule.length]);
t('tag',()=>[String(K),String(K[0]),String(W),K.constructor===CSSKeyframesRule,K[0].constructor===CSSKeyframeRule]);
t('own',()=>[Object.getOwnPropertyNames(K).join(),Object.keys(K).join(),0 in K,3 in K,'length' in K]);
t('assign',()=>{K[0]='x';K[7]='y';return [typeof K[0],K[7],K.length]});
t('keys',()=>{const a=[];for(const k in K)a.push(k);return a.join()});
t('iter',()=>typeof K[Symbol.iterator]);
t('item',()=>typeof K.item)"#;

const S_READ: &str = r#"t('type',()=>[K.type,W.type,Q.type,M.type,K[0].type,CSSRule.KEYFRAMES_RULE,CSSRule.KEYFRAME_RULE,CSSRule.WEBKIT_KEYFRAMES_RULE]);
t('name',()=>[K.name,W.name,Q.name,M.name]);
t('length',()=>[K.length,W.length,Q.length,K.cssRules.length]);
t('list',()=>[K.cssRules===K.cssRules,String(K.cssRules),K.cssRules[0]===K[0],K[1]===K.cssRules.item(1),K.cssRules.item(3),K[3],K.cssRules[3]]);
t('keyText',()=>[K[0].keyText,K[1].keyText,K[2].keyText,W[0].keyText]);
t('cssText',()=>[K.cssText,W.cssText,Q.cssText,M.cssText]);
t('kcss',()=>[K[0].cssText,K[1].cssText,K[2].cssText]);
t('parents',()=>[K[0].parentRule===K,K[0].parentStyleSheet===sh,K.parentRule,K.parentStyleSheet===sh,M.parentRule===R[3],M.parentStyleSheet===sh,K[1].parentRule===K]);
t('style',()=>[K[0].style===K[0].style,String(K[0].style),K[0].style.opacity,K[0].style.cssText,K[1].style.length,K[0].style.parentRule===K[0]]);
t('same',()=>[K[0]===K[0],R[0]===K,R[0][1]===K[1]]);
t('setCssText',()=>{K.cssText='x';K[0].cssText='y';return [K.cssText,K[0].cssText]})"#;

const S_NAME: &str = r#"t('set',()=>{K.name='kk';return [K.name,K.cssText]});
t('quoted',()=>{K.name='a b';return [K.name,K.cssText]});
t('empty',()=>{K.name='';return [K.name,K.cssText]});
t('digits',()=>{K.name='1x';return [K.name,K.cssText]});
t('none',()=>{K.name='none';return [K.name,K.cssText]});
t('prefixed',()=>{W.name='ww';return [W.name,W.cssText]});
t('rules',()=>[R[0]===K,R.length,K.length])"#;

const S_APPEND: &str = r#"t('append',()=>{K.appendRule('25% {opacity:.25}');return [K.length,K[3].keyText,K[3].cssText,K.cssRules.length]});
t('bad',()=>{K.appendRule('bad');K.appendRule('foo {color:red}');K.appendRule('');K.appendRule('50% {opacity:1} 60% {opacity:1}');K.appendRule('@media all{}');return K.length});
t('multi',()=>{K.appendRule('10%, 20% {opacity:.1}');return [K.length,K[4].keyText]});
t('range',()=>{K.appendRule('150% {opacity:.1}');K.appendRule('-1% {opacity:.1}');K.appendRule('from, to {}');return [K.length,K[5].keyText,K[5].cssText]});
t('decls',()=>{K.appendRule('90% {opacity:.9; color:red; animation-duration:3s; animation-timing-function:linear; bogus:1}');return [K[6].cssText,K[6].style.length]});
t('number',()=>{K.appendRule('33.333% {opacity:.3}');K.appendRule('1e1% {opacity:.1}');return [K[7].keyText,K[8].keyText]});
t('text',()=>K.cssText);
t('arg',()=>K.appendRule());
t('prefixed',()=>{W.appendRule('to{color:blue}');return [W.length,W.cssText]});
t('nested',()=>{M.appendRule('from{opacity:0}');return [M.length,R[3].cssText]});
t('old',()=>{const o=K[0];K.appendRule('99% {opacity:.99}');return [K[0]===o,K.length]})"#;

const S_FIND: &str = r#"t('find',()=>[K.findRule('50%')===K[1],K.findRule('0%')===K[0],K.findRule('from')===K[0],K.findRule('to')===K[2],K.findRule('100%')===K[2]]);
t('miss',()=>[K.findRule('bad'),K.findRule('25%'),K.findRule(''),K.findRule('50')]);
t('arg',()=>K.findRule());
t('last',()=>{K.appendRule('50% {opacity:.9}');return [K.findRule('50%')===K[3],K.findRule('50%').style.opacity,K.length]});
t('list',()=>{K.appendRule('10%, 20% {opacity:.1}');return [K.findRule('10%, 20%')===K[4],K.findRule('10%'),K.findRule('20%, 10%')]});
t('space',()=>[K.findRule(' 50% ')===K[3],K.findRule('50 %')]);
t('delete',()=>{const o=K.findRule('50%'),first=K[1],st=o.style;K.deleteRule('50%');return [K.length,K[1]===first,K[3]===o,o.parentRule,o.parentStyleSheet,o.keyText,o.cssText,o.style===st,st.opacity,K.findRule('50%')===first,K.cssRules.length,o.type]});
t('deleted',()=>{const o=K.findRule('50%');K.deleteRule('50%');o.keyText='60%';o.style.opacity='.1';return [o.cssText,K.length,K.findRule('60%'),K.cssText.includes('60%')]});
t('after',()=>Array.from(K.cssRules,x=>x.keyText).join());
t('miss',()=>{K.deleteRule('77%');K.deleteRule('bad');K.deleteRule('');return K.length});
t('from',()=>{const o=K[0];K.deleteRule('from');return [o.parentRule,o.keyText,K.length,K[0].keyText]});
t('all',()=>{K.deleteRule('100%');K.deleteRule('50%');K.deleteRule('10%, 20%');return [K.length,K.cssRules.length,K.cssText,K[0]]});
t('arg',()=>K.deleteRule());
t('detached',()=>{const o=W[0];W.deleteRule('0%');o.keyText='5%';o.style.opacity='.5';return [o.keyText,o.cssText,W.length,o.parentRule]})"#;

const S_KEYTEXT: &str = r#"const k=K[1];
t('set',()=>{k.keyText='30%';return [k.keyText,k.cssText,K.cssText]});
t('from',()=>{k.keyText='from';return k.keyText});
t('to',()=>{k.keyText='to';return k.keyText});
t('multi',()=>{k.keyText='from, 50%,to';return k.keyText});
t('dup',()=>{k.keyText='10%, 10%';return k.keyText});
t('space',()=>{k.keyText='  40% ';return k.keyText});
t('decimal',()=>{k.keyText='12.5%';return k.keyText});
t('bad',()=>{k.keyText='bad';return k.keyText});
t('range',()=>{k.keyText='101%';return k.keyText});
t('neg',()=>{k.keyText='-1%';return k.keyText});
t('empty',()=>{k.keyText='';return k.keyText});
t('comma',()=>{k.keyText='10%,';return k.keyText});
t('num',()=>{k.keyText='10';return k.keyText});
t('upper',()=>{k.keyText='FROM';return k.keyText});
t('after',()=>[k.keyText,K[1]===k,K.length]);
t('detached',()=>{K.deleteRule('0%');k.keyText='5%';return [k.keyText,k.parentRule,K.length,K.cssText]})"#;

const S_STYLE: &str = r#"const st=K[1].style;
t('type',()=>[String(st),st.constructor.name,st.parentRule===K[1],st.length,st.opacity]);
t('set',()=>{st.opacity='.7';return [st.opacity,K[1].cssText,K.cssText]});
t('prop',()=>{st.setProperty('color','blue');return [st.length,st.getPropertyValue('color'),K[1].cssText]});
t('cssText',()=>{st.cssText='opacity:.2;color:red';return [st.cssText,st.length,K[1].cssText]});
t('forward',()=>{K[1].style='opacity:.4';return K[1].cssText});
t('anim',()=>{st.cssText='animation-duration:2s;animation-timing-function:ease-in;animation-name:foo;opacity:.3;transition:none';return [st.cssText,st.length,K[1].cssText]});
t('anim-set',()=>{st.cssText='';st.setProperty('animation-name','foo');return [st.cssText,st.length,K[1].cssText]});
t('anim-x',()=>{st.animationName='foo';return [st.cssText,st.length,K[1].cssText]});
t('color-imp',()=>{st.setProperty('color','red','important');return [st.cssText,st.getPropertyPriority('color'),K[1].cssText]});
t('var-imp',()=>{st.setProperty('--x','1','important');return [st.cssText,st.getPropertyPriority('--x'),st.length]});
t('remove',()=>{st.removeProperty('opacity');return [st.cssText,K[1].cssText]});
t('invalid',()=>{st.opacity='bad';st.setProperty('nope','1');return st.cssText});
t('important',()=>{st.setProperty('opacity','.5','important');return [st.cssText,st.getPropertyPriority('opacity')]});
t('prio',()=>{st.cssText='opacity:.6 !important';return [st.cssText,K[1].cssText]});
t('webkit',()=>{W[0].style.cssText='-webkit-transform:none;color:red';return W[0].cssText})"#;

const S_LIFE: &str = r#"const k0=K[0],kk=K;
t('detach',()=>{sh.deleteRule(0);return [kk.parentStyleSheet,kk.parentRule,k0.parentRule===kk,k0.parentStyleSheet,kk.length,kk.name,kk[0]===k0,kk.cssText]});
t('mutate',()=>{kk.appendRule('75% {opacity:.75}');kk.name='z';k0.keyText='1%';k0.style.opacity='.1';return [kk.length,kk.cssText,k0.cssText]});
t('delete',()=>{kk.deleteRule('1%');return [kk.length,k0.parentRule,k0.keyText]});
t('sheet',()=>[R.length,R[0]===W,op()]);
t('insert',()=>{sh.insertRule('@keyframes ins{from{opacity:0}to{opacity:1}}',0);const n=R[0];return [n.name,n.length,n.cssRules[1].keyText,n.parentStyleSheet===sh,n.cssText]});
t('inserted',()=>{R[0].appendRule('50% {opacity:.5}');R[0].cssRules[0].style.opacity='.3';return [sh.cssRules[0].cssText,R[0].cssRules[2].keyText]});
t('constructed',()=>{const s=new CSSStyleSheet();s.replaceSync('@keyframes c{to{opacity:1}}');const c=s.cssRules[0];c.appendRule('from{opacity:0}');return [c.name,c.length,c[1].keyText,c.parentStyleSheet===s,c[0].parentStyleSheet===s,c.cssText]});
t('replace',()=>{const s=new CSSStyleSheet();s.replaceSync('@keyframes c{to{opacity:1}}');const c=s.cssRules[0],f=c[0];s.replaceSync('p{}');return [c.parentStyleSheet,f.parentStyleSheet,c.length,f.keyText]})"#;

const S_BRAND: &str = r#"const P=CSSKeyframesRule.prototype,B=CSSKeyframeRule.prototype;
const g=(o,k)=>Object.getOwnPropertyDescriptor(o,k).get;
t('len-media',()=>g(P,'length').call(R[3]));
t('len-obj',()=>g(P,'length').call({}));
t('name-media',()=>g(P,'name').call(R[3]));
t('append-obj',()=>P.appendRule.call({},'to{}'));
t('find-media',()=>P.findRule.call(R[3],'to'));
t('key-keyframes',()=>g(B,'keyText').call(K));
t('key-obj',()=>g(B,'keyText').call({}));
t('style-keyframes',()=>g(B,'style').call(K));
t('ctor',()=>new CSSKeyframesRule());
t('ctorB',()=>new CSSKeyframeRule());
t('name-set',()=>{Object.getOwnPropertyDescriptor(P,'name').set.call(R[3],'x')});
t('cssRules-keyframe',()=>g(P,'cssRules').call(K[0]))"#;

const S_NESTED: &str = r#"t('media',()=>[M.name,M.length,M.cssText,M.parentRule===R[3],M.parentStyleSheet===sh,R[3].cssRules[0]===M,R[3].cssRules.length]);
t('keyText',()=>{M[0].keyText='20%';return [M.cssText,R[3].cssText,sh.cssRules[3].cssRules[0][0].parentRule===M]});
t('style',()=>{M[0].style.opacity='.2';return R[3].cssText})"#;

#[test]
fn shape() {
    check(S_SHAPE, E_SHAPE);
}

#[test]
fn read() {
    check(S_READ, E_READ);
}

#[test]
fn name() {
    check(S_NAME, E_NAME);
}

#[test]
fn append() {
    check(S_APPEND, E_APPEND);
}

#[test]
fn find() {
    check(S_FIND, E_FIND);
}

#[test]
fn keytext() {
    check(S_KEYTEXT, E_KEYTEXT);
}

#[test]
fn style() {
    check(S_STYLE, E_STYLE);
}

#[test]
fn life() {
    check(S_LIFE, E_LIFE);
}

#[test]
fn brand() {
    check(S_BRAND, E_BRAND);
}

#[test]
fn nested() {
    check(S_NESTED, E_NESTED);
}

const E_SHAPE: &[&str] = &[
    "chain: [true,true,true,true]",
    "names: \"name,cssRules,appendRule,deleteRule,findRule,length,constructor\"",
    "namesB: \"keyText,style,constructor\"",
    "desc: \"name:functionfunctiontruetrue,cssRules:functionundefinedtruetrue,length:functionundefinedtruetrue\"",
    "descB: \"keyText:functionfunctiontruetrue,style:functionfunctiontruetrue\"",
    "arity: [1,1,1]",
    "tag: [\"[object CSSKeyframesRule]\",\"[object CSSKeyframeRule]\",\"[object CSSKeyframesRule]\",true,true]",
    "own: [\"0,1,2\",\"0,1,2\",true,false,true]",
    "assign: [\"object\",null,3]",
    "keys: \"0,1,2,name,cssRules,appendRule,deleteRule,findRule,length,type,cssText,parentRule,parentStyleSheet,STYLE_RULE,CHARSET_RULE,IMPORT_RULE,MEDIA_RULE,FONT_FACE_RULE,PAGE_RULE,MARGIN_RULE,NAMESPACE_RULE,KEYFRAMES_RULE,KEYFRAME_RULE,COUNTER_STYLE_RULE,FONT_FEATURE_VALUES_RULE,SUPPORTS_RULE\"",
    "iter: \"function\"",
    "item: \"undefined\"",
];
const E_READ: &[&str] = &[
    "type: [7,7,7,7,8,7,8,null]",
    "name: [\"k\",\"w\",\"q r\",\"m\"]",
    "length: [3,1,1,3]",
    "list: [true,\"[object CSSRuleList]\",true,true,null,null,null]",
    "keyText: [\"0%\",\"50%\",\"100%\",\"0%\"]",
    "cssText: [\"@keyframes k { \\n  0% { opacity: 0; }\\n  50% { opacity: 0.5; }\\n  100% { opacity: 1; }\\n}\",\"@-webkit-keyframes w { \\n  0% { color: red; }\\n}\",\"@keyframes q\\\\ r { \\n  100% { opacity: 1; }\\n}\",\"@keyframes m { \\n  100% { opacity: 1; }\\n}\"]",
    "kcss: [\"0% { opacity: 0; }\",\"50% { opacity: 0.5; }\",\"100% { opacity: 1; }\"]",
    "parents: [true,true,null,true,true,true,true]",
    "style: [true,\"[object CSSStyleDeclaration]\",\"0\",\"opacity: 0;\",1,true]",
    "same: [true,true,true]",
    "setCssText: [\"@keyframes k { \\n  0% { opacity: 0; }\\n  50% { opacity: 0.5; }\\n  100% { opacity: 1; }\\n}\",\"0% { opacity: 0; }\"]",
];
const E_NAME: &[&str] = &[
    "set: [\"kk\",\"@keyframes kk { \\n  0% { opacity: 0; }\\n  50% { opacity: 0.5; }\\n  100% { opacity: 1; }\\n}\"]",
    "quoted: [\"a b\",\"@keyframes a\\\\ b { \\n  0% { opacity: 0; }\\n  50% { opacity: 0.5; }\\n  100% { opacity: 1; }\\n}\"]",
    "empty: [\"\",\"@keyframes  { \\n  0% { opacity: 0; }\\n  50% { opacity: 0.5; }\\n  100% { opacity: 1; }\\n}\"]",
    "digits: [\"1x\",\"@keyframes \\\\31 x { \\n  0% { opacity: 0; }\\n  50% { opacity: 0.5; }\\n  100% { opacity: 1; }\\n}\"]",
    "none: [\"none\",\"@keyframes none { \\n  0% { opacity: 0; }\\n  50% { opacity: 0.5; }\\n  100% { opacity: 1; }\\n}\"]",
    "prefixed: [\"ww\",\"@-webkit-keyframes ww { \\n  0% { color: red; }\\n}\"]",
    "rules: [true,4,3]",
];
const E_APPEND: &[&str] = &[
    "append: [4,\"25%\",\"25% { opacity: 0.25; }\",4]",
    "bad: 4",
    "multi: [5,\"10%, 20%\"]",
    "range: [6,\"0%, 100%\",\"0%, 100% { }\"]",
    "decls: [\"90% { opacity: 0.9; color: red; animation-timing-function: linear; }\",3]",
    "number: [\"33.333%\",\"10%\"]",
    "text: \"@keyframes k { \\n  0% { opacity: 0; }\\n  50% { opacity: 0.5; }\\n  100% { opacity: 1; }\\n  25% { opacity: 0.25; }\\n  10%, 20% { opacity: 0.1; }\\n  0%, 100% { }\\n  90% { opacity: 0.9; color: red; animation-timing-function: linear; }\\n  33.333% { opacity: 0.3; }\\n  10% { opacity: 0.1; }\\n}\"",
    "arg: !TypeError|Failed to execute 'appendRule' on 'CSSKeyframesRule': 1 argument required, but only 0 present.",
    "prefixed: [2,\"@-webkit-keyframes w { \\n  0% { color: red; }\\n  100% { color: blue; }\\n}\"]",
    "nested: [2,\"@media all {\\n  @keyframes m { \\n  100% { opacity: 1; }\\n  0% { opacity: 0; }\\n}\\n}\"]",
    "old: [true,10]",
];
const E_FIND: &[&str] = &[
    "find: [true,true,true,true,true]",
    "miss: [null,null,null,null]",
    "arg: !TypeError|Failed to execute 'findRule' on 'CSSKeyframesRule': 1 argument required, but only 0 present.",
    "last: [true,\"0.9\",4]",
    "list: [true,null,null]",
    "space: [true,null]",
    "delete: [4,true,false,null,null,\"50%\",\"50% { opacity: 0.9; }\",true,\"0.9\",true,4,8]",
    "deleted: [\"60% { opacity: 0.1; }\",3,null,false]",
    "after: \"0%,100%,10%, 20%\"",
    "miss: 3",
    "from: [null,\"0%\",2,\"100%\"]",
    "all: [0,0,\"@keyframes k { \\n}\",null]",
    "arg: !TypeError|Failed to execute 'deleteRule' on 'CSSKeyframesRule': 1 argument required, but only 0 present.",
    "detached: [\"5%\",\"5% { color: red; opacity: 0.5; }\",0,null]",
];
const E_KEYTEXT: &[&str] = &[
    "set: [\"30%\",\"30% { opacity: 0.5; }\",\"@keyframes k { \\n  0% { opacity: 0; }\\n  30% { opacity: 0.5; }\\n  100% { opacity: 1; }\\n}\"]",
    "from: \"0%\"",
    "to: \"100%\"",
    "multi: \"0%, 50%, 100%\"",
    "dup: \"10%, 10%\"",
    "space: \"40%\"",
    "decimal: \"12.5%\"",
    "bad: !SyntaxError|Failed to set the 'keyText' property on 'CSSKeyframeRule': The key 'bad' is invalid and cannot be parsed",
    "range: !SyntaxError|Failed to set the 'keyText' property on 'CSSKeyframeRule': The key '101%' is invalid and cannot be parsed",
    "neg: !SyntaxError|Failed to set the 'keyText' property on 'CSSKeyframeRule': The key '-1%' is invalid and cannot be parsed",
    "empty: !SyntaxError|Failed to set the 'keyText' property on 'CSSKeyframeRule': The key '' is invalid and cannot be parsed",
    "comma: !SyntaxError|Failed to set the 'keyText' property on 'CSSKeyframeRule': The key '10%,' is invalid and cannot be parsed",
    "num: !SyntaxError|Failed to set the 'keyText' property on 'CSSKeyframeRule': The key '10' is invalid and cannot be parsed",
    "upper: \"0%\"",
    "after: [\"0%\",true,3]",
    "detached: [\"5%\",null,2,\"@keyframes k { \\n  0% { opacity: 0; }\\n  100% { opacity: 1; }\\n}\"]",
];
const E_STYLE: &[&str] = &[
    "type: [\"[object CSSStyleDeclaration]\",\"CSSStyleDeclaration\",true,1,\"0.5\"]",
    "set: [\"0.7\",\"50% { opacity: 0.7; }\",\"@keyframes k { \\n  0% { opacity: 0; }\\n  50% { opacity: 0.7; }\\n  100% { opacity: 1; }\\n}\"]",
    "prop: [2,\"blue\",\"50% { opacity: 0.7; color: blue; }\"]",
    "cssText: [\"opacity: 0.2; color: red;\",2,\"50% { opacity: 0.2; color: red; }\"]",
    "forward: \"50% { opacity: 0.4; }\"",
    "anim: [\"animation-timing-function: ease-in; opacity: 0.3; transition: none;\",7,\"50% { animation-timing-function: ease-in; opacity: 0.3; transition: none; }\"]",
    "anim-set: [\"\",0,\"50% { }\"]",
    "anim-x: [\"\",0,\"50% { }\"]",
    "color-imp: [\"color: red !important;\",\"important\",\"50% { color: red !important; }\"]",
    "var-imp: [\"color: red !important; --x: 1 !important;\",\"important\",2]",
    "remove: [\"color: red !important; --x: 1 !important;\",\"50% { color: red !important; --x: 1 !important; }\"]",
    "invalid: \"color: red !important; --x: 1 !important;\"",
    "important: [\"color: red !important; --x: 1 !important; opacity: 0.5 !important;\",\"important\"]",
    "prio: [\"\",\"50% { }\"]",
    "webkit: \"0% { transform: none; color: red; }\"",
];
const E_LIFE: &[&str] = &[
    "detach: [null,null,true,null,3,\"k\",true,\"@keyframes k { \\n  0% { opacity: 0; }\\n  50% { opacity: 0.5; }\\n  100% { opacity: 1; }\\n}\"]",
    "mutate: [4,\"@keyframes z { \\n  1% { opacity: 0.1; }\\n  50% { opacity: 0.5; }\\n  100% { opacity: 1; }\\n  75% { opacity: 0.75; }\\n}\",\"1% { opacity: 0.1; }\"]",
    "delete: [3,null,\"1%\"]",
    "sheet: [3,true,\"1\"]",
    "insert: [\"ins\",2,\"100%\",true,\"@keyframes ins { \\n  0% { opacity: 0; }\\n  100% { opacity: 1; }\\n}\"]",
    "inserted: [\"@keyframes ins { \\n  0% { opacity: 0.3; }\\n  100% { opacity: 1; }\\n  50% { opacity: 0.5; }\\n}\",\"50%\"]",
    "constructed: [\"c\",2,\"0%\",true,true,\"@keyframes c { \\n  100% { opacity: 1; }\\n  0% { opacity: 0; }\\n}\"]",
    "replace: [null,null,1,\"100%\"]",
];
const E_BRAND: &[&str] = &[
    "len-media: !TypeError|Illegal invocation",
    "len-obj: !TypeError|Illegal invocation",
    "name-media: !TypeError|Illegal invocation",
    "append-obj: !TypeError|Illegal invocation",
    "find-media: !TypeError|Illegal invocation",
    "key-keyframes: !TypeError|Illegal invocation",
    "key-obj: !TypeError|Illegal invocation",
    "style-keyframes: !TypeError|Illegal invocation",
    "ctor: !TypeError|Failed to construct 'CSSKeyframesRule': Illegal constructor",
    "ctorB: !TypeError|Failed to construct 'CSSKeyframeRule': Illegal constructor",
    "name-set: !TypeError|Illegal invocation",
    "cssRules-keyframe: !TypeError|Illegal invocation",
];
const E_NESTED: &[&str] = &[
    "media: [\"m\",1,\"@keyframes m { \\n  100% { opacity: 1; }\\n}\",true,true,true,1]",
    "keyText: [\"@keyframes m { \\n  20% { opacity: 1; }\\n}\",\"@media all {\\n  @keyframes m { \\n  20% { opacity: 1; }\\n}\\n}\",true]",
    "style: \"@media all {\\n  @keyframes m { \\n  20% { opacity: 0.2; }\\n}\\n}\"",
];
