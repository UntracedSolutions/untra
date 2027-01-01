#![forbid(unsafe_code)]
//! Конструируемые таблицы и `adoptedStyleSheets` как в Chrome 157 (Blink `CSSStyleSheet::Create`,
//! `replace`/`replaceSync`, `TreeScope::OnAdoptedStyleSheetSet`/`Delete`,
//! `ObservableArrayExoticObjectHandler`; ожидания — WPT `css/cssom/CSSStyleSheet-constructable*`
//! и WebIDL «observable array exotic object»): `new CSSStyleSheet()`, `replace` — исполненный
//! промис с той же таблицей, `document.adoptedStyleSheets` и `shadowRoot.adoptedStyleSheets` —
//! прокси массива: присваивание, `push`/`pop`, `length`, индексы; принятые таблицы действуют в
//! своём дереве после его таблиц `<style>`.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome, Url};
use untra_profile::Profile;

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn page(head: &str, body: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile: Profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/dir/page.html").unwrap()),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let html = format!("<!DOCTYPE html><html><head>{head}</head><body>{body}</body></html>");
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

const PRELUDE: &str = "globalThis.out=[];globalThis.t=(n,f)=>{try{out.push(n+': '+JSON.stringify(f()))}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};\
globalThis.mt=e=>getComputedStyle(e||document.querySelector('p')).marginTop;";

/// Сценарий, затем очередь задач и микрозадач до простоя, затем `after` (чтение итогов промисов).
fn check(p: &mut Page, body: &str, after: &str, want: &[&str]) {
    p.evaluate(&format!("{PRELUDE}{body}")).expect("сценарий");
    idle(p);
    let got = p.evaluate(&format!("{after};out.join('\\n')")).expect("итог");
    let got: Vec<&str> = got.lines().collect();
    assert_eq!(got, want);
}

#[test]
fn constructed_sheet_replace() {
    let mut p = page("<style>p { margin-top: 2px }</style>", "<p>x</p>");
    check(
        &mut p,
        r#"const s=new CSSStyleSheet();
t('new',()=>[String(s),s.href,s.ownerNode,s.ownerRule,s.title,s.disabled,s.cssRules.length]);
t('call',()=>CSSStyleSheet());
t('init',()=>[new CSSStyleSheet({disabled:true}).disabled,new CSSStyleSheet({media:'print',alternate:true}).disabled]);
t('proto',()=>['replace' in CSSStyleSheet.prototype,'replaceSync' in CSSStyleSheet.prototype,CSSStyleSheet.length,CSSStyleSheet.prototype.replace.length]);
t('sync',()=>{s.replaceSync('@import url(x.css); p { margin-top: 3px }');return [s.cssRules.length,s.cssRules[0].cssText]});
t('insert',()=>s.insertRule('@import url(x.css);'));
const pr=s.replace('p { margin-top: 4px }');
t('replace',()=>[pr instanceof Promise,s.cssRules[0].cssText]);
pr.then(r=>out.push('resolved: '+(r===s)));
const doc=document.styleSheets[0];
t('sync-doc',()=>doc.replaceSync('p{}'));
doc.replace('p{}').then(()=>out.push('replace-doc: ok'),e=>out.push('replace-doc: !'+e.name+'|'+e.message));"#,
        "",
        &[
            "new: [\"[object CSSStyleSheet]\",null,null,null,null,false,0]",
            "call: !TypeError|Failed to construct 'CSSStyleSheet': Please use the 'new' operator, this DOM object constructor cannot be called as a function.",
            "init: [true,false]",
            "proto: [true,true,0,1]",
            "sync: [1,\"p { margin-top: 3px; }\"]",
            "insert: !SyntaxError|Failed to execute 'insertRule' on 'CSSStyleSheet': Can't insert @import rules into a constructed stylesheet.",
            "replace: [true,\"p { margin-top: 4px; }\"]",
            "sync-doc: !NotAllowedError|Failed to execute 'replaceSync' on 'CSSStyleSheet': Can't call replaceSync on non-constructed CSSStyleSheets.",
            "resolved: true",
            "replace-doc: !NotAllowedError|Failed to execute 'replace' on 'CSSStyleSheet': Can't call replace on non-constructed CSSStyleSheets.",
        ],
    );
}

#[test]
fn document_adopted_style_sheets() {
    let mut p = page("<style>p { margin-top: 2px }</style>", "<p>x</p>");
    check(
        &mut p,
        r#"const a=document.adoptedStyleSheets;
t('empty',()=>[Array.isArray(a),a.length,a===document.adoptedStyleSheets,Object.prototype.toString.call(a),a[0]]);
const s=new CSSStyleSheet();s.replaceSync('p { margin-top: 5px }');
t('before',()=>mt());
t('assign',()=>{document.adoptedStyleSheets=[s];return [a.length,a[0]===s,a===document.adoptedStyleSheets,mt()]});
t('live',()=>{s.replaceSync('p { margin-top: 6px }');return mt()});
const s2=new CSSStyleSheet();s2.replaceSync('p { margin-top: 7px }');
t('push',()=>[a.push(s2),a.length,mt()]);
t('desc',()=>[Object.keys(a),Object.getOwnPropertyDescriptor(a,'length'),Object.getOwnPropertyDescriptor(a,1).value===s2,Object.getOwnPropertyDescriptor(a,1).writable,0 in a,2 in a,'length' in a]);
t('pop',()=>[a.pop()===s2,a.length,mt()]);
t('disabled',()=>{s.disabled=true;const x=mt();s.disabled=false;return [x,mt()]});
t('media',()=>{const m=new CSSStyleSheet({media:'print'});m.replaceSync('p { margin-top: 8px }');a.push(m);const x=mt();a.pop();return [x,mt()]});
t('alternate',()=>{const m=new CSSStyleSheet({alternate:true});m.replaceSync('p { margin-top: 8px }');a.push(m);const x=mt();a.pop();return [x,mt()]});
t('foreign',()=>{document.adoptedStyleSheets=[s,document.styleSheets[0]]});
t('after-foreign',()=>[a.length,a[0]===s,mt()]);
t('type',()=>{document.adoptedStyleSheets=[1]});
t('not-seq',()=>{document.adoptedStyleSheets=5});
t('index',()=>{a[0]=s;a[1]=s;return [a.length,a[0]===a[1],mt()]});
t('index-type',()=>{a[0]={}});
t('gap',()=>[Reflect.set(a,5,s),a.length]);
t('del',()=>[Reflect.deleteProperty(a,0),Reflect.deleteProperty(a,1),a.length,Reflect.deleteProperty(a,'length')]);
t('len',()=>{a.length=0;return [a.length,mt()]});
t('badlen',()=>{a.length=-1});
t('grow',()=>[Reflect.set(a,'length',3),a.length]);
t('define',()=>[Reflect.defineProperty(a,0,{value:s}),Reflect.defineProperty(a,1,{value:s,writable:false}),a.length]);
t('splice',()=>{a.splice(0,1);return [a.length,mt()]});
t('extend',()=>[Reflect.preventExtensions(a),Object.isExtensible(a)]);
t('other-doc',()=>{document.implementation.createHTMLDocument('').adoptedStyleSheets=[s]});"#,
        "",
        &[
            "empty: [true,0,true,\"[object Array]\",null]",
            "before: \"2px\"",
            "assign: [1,true,true,\"5px\"]",
            "live: \"6px\"",
            "push: [2,2,\"7px\"]",
            "desc: [[\"0\",\"1\"],{\"value\":2,\"writable\":true,\"enumerable\":false,\"configurable\":false},true,true,true,false,true]",
            "pop: [true,1,\"6px\"]",
            "disabled: [\"2px\",\"6px\"]",
            "media: [\"6px\",\"6px\"]",
            "alternate: [\"6px\",\"6px\"]",
            "foreign: !NotAllowedError|Can't adopt non-constructed stylesheets.",
            "after-foreign: [1,true,\"6px\"]",
            "type: !TypeError|Failed to convert value to 'CSSStyleSheet'.",
            "not-seq: !TypeError|The provided value cannot be converted to a sequence.",
            "index: [2,true,\"6px\"]",
            "index-type: !TypeError|Failed to convert value to 'CSSStyleSheet'.",
            "gap: [false,2]",
            "del: [false,true,1,false]",
            "len: [0,\"2px\"]",
            "badlen: !RangeError|The provided length is invalid.",
            "grow: [false,0]",
            "define: [true,false,1]",
            "splice: [0,\"2px\"]",
            "extend: [false,true]",
            "other-doc: !NotAllowedError|Sharing constructed stylesheets in multiple documents is not allowed",
        ],
    );
}

#[test]
fn shadow_root_adopted_style_sheets() {
    let mut p = page("<style>body { margin: 0 }</style>", "<div id=h></div><p>x</p>");
    check(
        &mut p,
        r#"const h=document.getElementById('h');const r=h.attachShadow({mode:'open'});r.innerHTML='<style>p { margin-top: 1px }</style><p id=i>y</p>';
const i=r.getElementById('i');
const s=new CSSStyleSheet();s.replaceSync(':host { display: block; height: 20px; color: rgb(1, 2, 3) } p { margin-top: 9px }');
t('before',()=>[r.adoptedStyleSheets.length,r.adoptedStyleSheets===document.adoptedStyleSheets,mt(i)]);
t('assign',()=>{r.adoptedStyleSheets=[s];return [r.adoptedStyleSheets.length,r.adoptedStyleSheets[0]===s,mt(i),h.offsetHeight,mt(),getComputedStyle(h).color]});
t('shared',()=>{document.adoptedStyleSheets=[s];return [mt(),mt(i)]});
t('live',()=>{s.replaceSync('p { margin-top: 4px }');return [mt(),mt(i),getComputedStyle(h).color]});
t('clear',()=>{r.adoptedStyleSheets=[];document.adoptedStyleSheets.length=0;return [mt(),mt(i)]});
t('closed',()=>{const c=document.createElement('div').attachShadow({mode:'closed'});c.adoptedStyleSheets.push(s);return c.adoptedStyleSheets.length});
t('page-proxy',()=>{const P=Proxy;globalThis.Proxy=function(){throw new Error('page Proxy')};const c=document.createElement('div').attachShadow({mode:'open'});const a=c.adoptedStyleSheets;a.push(s);globalThis.Proxy=P;return [Array.isArray(a),a.length,a[0]===s]});"#,
        "",
        &[
            "before: [0,false,\"1px\"]",
            "assign: [1,true,\"9px\",20,\"16px\",\"rgb(1, 2, 3)\"]",
            "shared: [\"9px\",\"9px\"]",
            "live: [\"4px\",\"4px\",\"rgb(0, 0, 0)\"]",
            "clear: [\"16px\",\"1px\"]",
            "closed: 1",
            "page-proxy: [true,1,true]",
        ],
    );
}
