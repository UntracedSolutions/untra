#![forbid(unsafe_code)]
//! Доступ к `cssRules` и правка таблицы как в Blink 157 (`css_style_sheet.cc`,
//! `css_grouping_rule.cc`): объект правила создаётся по обращению, содержимое копируется один раз
//! (`WillMutateRules`). Стоимость — по счётчикам `untra_dom::cssom_rule_work_for_testing`, не по
//! времени; верность — по ожиданиям, снятым с Chrome for Testing 157 по тем же сценариям.

use std::time::Duration;
use untra_dom::cssom_rule_work_for_testing as work;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome, Url};
use untra_profile::Profile;

const HTML: &str = "<!DOCTYPE html><html><head><style>.a0{color:red}.a1{color:green}.a2{color:blue}.a3{color:black}@media all{.m0{color:red}.m1{color:green}.m2{color:blue}}@layer x{.l0{color:red;.n0{color:blue}}.l1{color:green}}@keyframes k{from{opacity:0}50%{opacity:.5}to{opacity:1}}</style><style>.t{color:red}.u{color:green}</style><style>.t{color:red}.u{color:green}</style></head><body><p id=p class=q>x</p></body></html>";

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

const PRELUDE: &str = "const out=[];const t=(n,f)=>{try{out.push(n+': '+JSON.stringify(f()))}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};const sh=document.styleSheets[0],R=sh.cssRules,name=r=>r.selectorText||r.keyText||r.constructor.name,sel=l=>[...l].map(name).join(),col=()=>getComputedStyle(document.getElementById('p')).color;";

fn check(body: &str, want: &[&str]) {
    let mut p = page();
    let got = p.evaluate(&format!("{PRELUDE}{body};out.join('\\n')")).expect("сценарий");
    let got: Vec<&str> = got.lines().collect();
    assert_eq!(got, want);
}

const S_INSERT: &str = r#"const old=[...R],m=[...R[4].cssRules];
t('front',()=>[sh.insertRule('.f{color:red}',0),sel(R),old.map(name).join(),old.every((r,i)=>R[i+1]===r)]);
t('middle',()=>[sh.insertRule('.g{color:red}',3),sel(R),old.map(name).join(),R[2]===old[1],R[4]===old[2]]);
t('end',()=>[sh.insertRule('.e{color:red}',R.length),sel(R),R[R.length-1].selectorText]);
t('nested',()=>[m.map(name).join(),m.every((r,i)=>R[6].cssRules[i]===r),m[2].parentRule===old[4],m[2].parentStyleSheet===sh]);
t('late',()=>{const r=R[0];sh.insertRule('.h{}',0);sh.insertRule('.i{}',0);return [r.selectorText,r===R[2],R[0].selectorText,R[1].selectorText,sel(R)]});
t('write',()=>{old[3].style.color='yellow';m[1].style.color='pink';old[0].selectorText='.z';return [R[7].cssText,R[8].cssText,R[3].cssText,sel(R)]});
t('bad',()=>{const b=sel(R);for(const a of [['x',0],['.y{}',99],['@import "a";',5]])try{sh.insertRule(...a);out.push('нет ошибки')}catch(e){out.push(e.name)}return sel(R)===b})"#;

const S_DELETE: &str = r#"const old=[...R],m=old[4],m1=m.cssRules[1],l0=old[5].cssRules[0],n0=l0.cssRules[0];
t('front',()=>{sh.deleteRule(0);return [sel(R),old.map(name).join(),R[0]===old[1],old[0].parentStyleSheet,old[0].cssText]});
t('middle',()=>{sh.deleteRule(1);return [sel(R),old.map(name).join(),R[1]===old[3],old[2].cssText]});
t('own',()=>{old[0].style.color='pink';old[0].selectorText='.own';return [old[0].cssText,sh.cssRules[0].cssText,sel(R)]});
t('media',()=>{sh.deleteRule(2);return [sel(R),m.parentStyleSheet,m.cssRules.length,m1.selectorText,m1.parentRule===m,m1.parentStyleSheet,m.cssRules[1]===m1,m.cssRules[2].selectorText]});
t('nestedWrite',()=>{m1.style.color='yellow';return [m1.cssText,m.cssText]});
t('deep',()=>[n0.selectorText,n0.parentRule===l0,n0.parentStyleSheet===sh,R[2].cssRules[0].cssRules[0]===n0]);
t('deepDeleted',()=>{sh.deleteRule(2);n0.style.color='white';return [n0.cssText,l0.cssText,n0.parentStyleSheet,sel(R)]});
t('untouched',()=>{sh.insertRule('.v{color:red}',0);sh.insertRule('.w{color:red}',0);sh.deleteRule(1);return [sel(R),old[1]===R[1],old[3]===R[2]]});
t('all',()=>{while(R.length)sh.deleteRule(0);return [R.length,R[0]===undefined,R.item(0),old[1].cssText,old[6].cssRules.length]});
t('empty',()=>{try{sh.deleteRule(0)}catch(e){return e.name}});
t('refill',()=>{sh.insertRule('.r{color:red}');return [sel(R),R[0]===R[0],R[0]===old[0]]})"#;

const S_LIST: &str = r#"t('same',()=>[sh.cssRules===R,R[2]===R[2],R.item(2)===R[2],R[4].cssRules===R[4].cssRules,R[4].cssRules[1]===R[4].cssRules[1],R[6][1]===R[6].cssRules[1]]);
t('backwards',()=>{const b=[];for(let i=R.length-1;i>=0;i--)b.push(R[i]);return b.reverse().every((r,i)=>r===R[i])});
t('expando',()=>{R[3].mark=1;sh.insertRule('.x{}',1);return [R[3].mark,R[4].mark]});
t('live',()=>{const n=[R.length];sh.insertRule('.y{}',0);n.push(R.length);sh.deleteRule(0);sh.deleteRule(0);n.push(R.length);return n});
t('during',()=>{const seen=[];let c=0;for(const r of R){seen.push(name(r));if(c++<2)sh.insertRule('.d'+c+'{}',0)}return seen.join()});
t('range',()=>[R[99]===undefined,R.item(99),R[4].cssRules.item(99)]);
t('holder',()=>{const l=R[R.length-3].cssRules,s=sel(l);sh.insertRule('.o{}',0);return [s,sel(l),l[2].parentRule===R[R.length-3]]});
t('keyframes',()=>{const K=R[R.length-1],a=K[0],c=K[2];K.deleteRule('50%');K.appendRule('75%{opacity:.7}');return [sel(K.cssRules),K[0]===a,K[1]===c,c.keyText,c.parentRule===K]})"#;

const S_SHARED: &str = r#"const A=document.styleSheets[1],B=document.styleSheets[2];
t('before',()=>[A===B,A.cssRules[0]===B.cssRules[0]]);
t('first',()=>{A.cssRules[0].style.color='blue';A.insertRule('.n{}',1);return [sel(A.cssRules),sel(B.cssRules),A.cssRules[0].cssText,B.cssRules[0].cssText]});
t('second',()=>{B.deleteRule(0);return [sel(A.cssRules),sel(B.cssRules)]});
t('cascade',()=>{const c=[col()];A.insertRule('.q{color:rgb(1,2,3)}',A.cssRules.length);c.push(col());const r=A.cssRules[A.cssRules.length-1];r.style.color='rgb(4,5,6)';c.push(col());r.style.color='rgb(7,8,9)';r.style.color='rgb(9,9,9)';c.push(col());A.insertRule('.q{color:rgb(1,1,1)}',A.cssRules.length);A.insertRule('.q{color:rgb(2,2,2)}',A.cssRules.length);c.push(col());A.deleteRule(A.cssRules.length-1);c.push(col());r.selectorText='.none';A.deleteRule(A.cssRules.length-1);c.push(col());return c})"#;

const S_REPLACE: &str = r#"const s=new CSSStyleSheet();s.replaceSync('.a{color:red}.b{color:green}@media all{.c{color:blue}}');document.adoptedStyleSheets=[s];const L=s.cssRules,a=L[0],m=L[2],c=m.cssRules[0];
t('replace',()=>{s.replaceSync('.q{color:rgb(1,2,3)}');return [L===s.cssRules,sel(L),a.cssText,m.cssText,c.selectorText,a===L[0],col()]});
t('edit',()=>{s.insertRule('.q{color:rgb(3,2,1)}',1);return [sel(L),col(),a.selectorText]});
t('again',()=>{const q=L[1];s.replaceSync('');return [L.length,q.cssText,col()]})"#;

const E_INSERT: &[&str] = &[
    "front: [0,\".f,.a0,.a1,.a2,.a3,CSSMediaRule,CSSLayerBlockRule,CSSKeyframesRule\",\".a0,.a1,.a2,.a3,CSSMediaRule,CSSLayerBlockRule,CSSKeyframesRule\",true]",
    "middle: [3,\".f,.a0,.a1,.g,.a2,.a3,CSSMediaRule,CSSLayerBlockRule,CSSKeyframesRule\",\".a0,.a1,.a2,.a3,CSSMediaRule,CSSLayerBlockRule,CSSKeyframesRule\",true,true]",
    "end: [9,\".f,.a0,.a1,.g,.a2,.a3,CSSMediaRule,CSSLayerBlockRule,CSSKeyframesRule,.e\",\".e\"]",
    "nested: [\".m0,.m1,.m2\",true,true,true]",
    "late: [\".f\",true,\".i\",\".h\",\".i,.h,.f,.a0,.a1,.g,.a2,.a3,CSSMediaRule,CSSLayerBlockRule,CSSKeyframesRule,.e\"]",
    "write: [\".a3 { color: yellow; }\",\"@media all {\\n  .m0 { color: red; }\\n  .m1 { color: pink; }\\n  .m2 { color: blue; }\\n}\",\".z { color: red; }\",\".i,.h,.f,.z,.a1,.g,.a2,.a3,CSSMediaRule,CSSLayerBlockRule,CSSKeyframesRule,.e\"]",
    "SyntaxError",
    "IndexSizeError",
    "HierarchyRequestError",
    "bad: true",
];
const E_DELETE: &[&str] = &[
    "front: [\".a1,.a2,.a3,CSSMediaRule,CSSLayerBlockRule,CSSKeyframesRule\",\".a0,.a1,.a2,.a3,CSSMediaRule,CSSLayerBlockRule,CSSKeyframesRule\",true,null,\".a0 { color: red; }\"]",
    "middle: [\".a1,.a3,CSSMediaRule,CSSLayerBlockRule,CSSKeyframesRule\",\".a0,.a1,.a2,.a3,CSSMediaRule,CSSLayerBlockRule,CSSKeyframesRule\",true,\".a2 { color: blue; }\"]",
    "own: [\".own { color: pink; }\",\".a1 { color: green; }\",\".a1,.a3,CSSMediaRule,CSSLayerBlockRule,CSSKeyframesRule\"]",
    "media: [\".a1,.a3,CSSLayerBlockRule,CSSKeyframesRule\",null,3,\".m1\",true,null,true,\".m2\"]",
    "nestedWrite: [\".m1 { color: yellow; }\",\"@media all {\\n  .m0 { color: red; }\\n  .m1 { color: yellow; }\\n  .m2 { color: blue; }\\n}\"]",
    "deep: [\"& .n0\",true,true,true]",
    "deepDeleted: [\"& .n0 { color: white; }\",\".l0 {\\n  color: red;\\n  & .n0 { color: white; }\\n}\",null,\".a1,.a3,CSSKeyframesRule\"]",
    "untouched: [\".w,.a1,.a3,CSSKeyframesRule\",true,true]",
    "all: [0,true,null,\".a1 { color: green; }\",3]",
    "empty: \"IndexSizeError\"",
    "refill: [\".r\",true,false]",
];
const E_LIST: &[&str] = &[
    "same: [true,true,true,true,true,true]",
    "backwards: true",
    "expando: [null,1]",
    "live: [8,9,7]",
    "during: \".x,.x,.x,.a1,.a2,.a3,CSSMediaRule,CSSLayerBlockRule,CSSKeyframesRule\"",
    "range: [true,null,null]",
    "holder: [\".m0,.m1,.m2\",\".m0,.m1,.m2\",true]",
    "keyframes: [\"0%,100%,75%\",true,true,\"100%\",true]",
];
const E_SHARED: &[&str] = &[
    "before: [false,false]",
    "first: [\".t,.n,.u\",\".t,.u\",\".t { color: blue; }\",\".t { color: red; }\"]",
    "second: [\".t,.n,.u\",\".u\"]",
    "cascade: [\"rgb(0, 0, 0)\",\"rgb(1, 2, 3)\",\"rgb(4, 5, 6)\",\"rgb(9, 9, 9)\",\"rgb(2, 2, 2)\",\"rgb(1, 1, 1)\",\"rgb(0, 0, 0)\"]",
];
const E_REPLACE: &[&str] = &[
    "replace: [true,\".q\",\".a { color: red; }\",\"@media all {\\n  .c { color: blue; }\\n}\",\".c\",false,\"rgb(1, 2, 3)\"]",
    "edit: [\".q,.q\",\"rgb(3, 2, 1)\",\".a\"]",
    "again: [0,\".q { color: rgb(3, 2, 1); }\",\"rgb(0, 0, 0)\"]",
];

#[test]
fn insert_keeps_indices() {
    check(S_INSERT, E_INSERT);
}

#[test]
fn deleted_rules_keep_their_data() {
    check(S_DELETE, E_DELETE);
}

#[test]
fn list_is_live_and_objects_are_same() {
    check(S_LIST, E_LIST);
}

#[test]
fn shared_contents_are_copied_before_mutation() {
    check(S_SHARED, E_SHARED);
}

#[test]
fn replaced_rules_keep_their_data() {
    check(S_REPLACE, E_REPLACE);
}

/// Работа сценария `body` над таблицей из `n` правил: копии списков правил и шаги поиска места.
fn cost(setup: &str, body: &str, n: usize) -> (u64, u64) {
    let mut p = page();
    let gen_ = "const N=__N__,rules=(p)=>Array.from({length:N},(_,i)=>'.'+p+i+'{color:red}').join(''),add=t=>{const s=document.createElement('style');s.textContent=t;document.head.append(s);return s.sheet};let k=0;";
    p.evaluate(&format!("{gen_}{setup};0").replace("__N__", &n.to_string())).expect("подготовка");
    let before = work();
    p.evaluate(&format!("{body};0")).expect("сценарий");
    let after = work();
    (after.0 - before.0, after.1 - before.1)
}

/// Копий не больше `copies`, шагов — не больше `per_rule` на правило при любом `n`.
fn linear(setup: &str, body: &str, copies: u64, per_rule: u64) {
    for n in [50usize, 400] {
        let (c, s) = cost(setup, body, n);
        assert!(c <= copies, "{body}: копий {c} при n = {n}, допустимо {copies}");
        assert!(s <= per_rule * n as u64, "{body}: шагов {s} при n = {n}, допустимо {per_rule} на правило");
    }
}

#[test]
fn reading_does_not_copy_or_search() {
    let read = "for(const r of L)k+=r.selectorText.length+r.cssText.length+r.style.length+r.cssRules.length";
    linear("const L=add(rules('a')).cssRules", read, 0, 8);
    linear("const L=add('@media all{'+rules('a')+'}').cssRules[0].cssRules", read, 0, 16);
    linear("const L=add('@layer x{@media all{'+rules('a')+'}}').cssRules[0].cssRules[0].cssRules", read, 0, 24);
}

#[test]
fn mutations_copy_contents_once() {
    linear("const s=add('')", "for(let i=0;i<N;i++)s.insertRule('.b'+i+'{color:red}',s.cssRules.length)", 1, 2);
    linear("const s=add('a{}');s.cssRules[0]", "for(let i=0;i<N;i++)s.insertRule('.b'+i+'{color:red}',0)", 1, 2);
    linear("const s=add(rules('a'))", "for(const r of s.cssRules)r.style.setProperty('color','blue')", 1, 8);
    linear("const s=add('@media all{'+rules('a')+'}')", "for(const r of s.cssRules[0].cssRules)r.style.setProperty('color','blue')", 1, 16);
    linear("const s=add(rules('a'));for(const r of s.cssRules)k+=r.type", "while(s.cssRules.length)s.deleteRule(0)", 1, 2);
    linear("const s=new CSSStyleSheet();s.replaceSync(rules('a'));const held=[...s.cssRules]", "s.replaceSync('');for(const r of held)k+=r.selectorText.length", 0, 2);
}

/// Чтение ранее полученных объектов после сдвига индексов: места пересчитываются один раз.
#[test]
fn held_rules_are_renumbered_once() {
    let body = "s.insertRule('.x{}',0);for(const r of held)k+=r.selectorText.length;s.deleteRule(0);for(const r of held)k+=r.selectorText.length";
    linear("const s=add(rules('a')),held=[...s.cssRules]", body, 1, 8);
}
