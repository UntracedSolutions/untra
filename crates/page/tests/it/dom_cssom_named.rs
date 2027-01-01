//! Именованный сеттер `CSSStyleDeclaration` (Blink `AnonymousNamedSetter`): имя не
//! CSS-свойство — не перехвачено (обычное свойство объекта), запись в вычисленный стиль —
//! `NoModificationAllowedError`, ошибка преобразования значения — исключение; символ —
//! обычный [[Set]].
#![forbid(unsafe_code)]

use std::sync::Arc;
use untra_page::{LoadOptions, Page};
use untra_profile::Profile;

fn run(script: &str) -> String {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile: Profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(b"<!DOCTYPE html><html><body><div id=d></div></body></html>", opts).expect("загрузка");
    p.evaluate(script).expect("сценарий")
}

const PRELUDE: &str = "const out=[];const t=(n,f)=>{try{out.push(n+': '+JSON.stringify(f()))}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};";

fn check(body: &str, want: &[&str]) {
    let got = run(&format!("{PRELUDE}{body};out.join('\\n')"));
    let got: Vec<&str> = got.lines().collect();
    assert_eq!(got, want);
}

#[test]
fn inline_style_named_setter() {
    check(
        r####"const d=document.getElementById('d');const s=d.style;
t('expando',()=>{s.foo=1;return [s.hasOwnProperty('foo'),typeof s.foo,s.foo,Object.keys(s).includes('foo'),d.getAttribute('style')]});
t('expando again',()=>{s.foo=2;return s.foo});
t('expando define',()=>{Object.defineProperty(s,'bar',{value:3});return [s.bar,Object.getOwnPropertyDescriptor(s,'bar').writable]});
t('property',()=>{s.color='red';s.backgroundColor='blue';return [s.color,s['background-color'],d.getAttribute('style')]});
t('null',()=>{s.color=null;return [s.color,d.getAttribute('style')]});
t('symbol',()=>{const k=Symbol('k');s[k]=4;return [s[k],Object.getOwnPropertySymbols(s).length]});
t('symbol value',()=>{s.color=Symbol()});
t('symbol value expando',()=>{s.baz=Symbol();return typeof s.baz});
t('throwing value',()=>{s.color={toString(){throw new RangeError('нет')}}});
t('strict expando',()=>{'use strict';s.qux=5;return s.qux})"####,
        &[
            "expando: [true,\"number\",1,true,null]",
            "expando again: 2",
            "expando define: [3,false]",
            "property: [\"red\",\"blue\",\"color: red; background-color: blue;\"]",
            "null: [\"\",\"background-color: blue;\"]",
            "symbol: [4,1]",
            "symbol value: !TypeError|Cannot convert a Symbol value to a string",
            "symbol value expando: \"symbol\"",
            "throwing value: !RangeError|нет",
            "strict expando: 5",
        ],
    );
}

#[test]
fn computed_style_named_setter() {
    check(
        r####"const d=document.getElementById('d');const c=getComputedStyle(d);
t('property',()=>{c.color='red'});
t('dashed',()=>{c['background-color']='red'});
t('value unchanged',()=>c.color);
t('expando',()=>{c.foo=1;return [c.hasOwnProperty('foo'),c.foo]});
t('strict',()=>{'use strict';c.display='none'})"####,
        &[
            "property: !NoModificationAllowedError|These styles are computed, and therefore the 'color' property is read-only.",
            "dashed: !NoModificationAllowedError|These styles are computed, and therefore the 'background-color' property is read-only.",
            "value unchanged: \"rgb(0, 0, 0)\"",
            "expando: [true,1]",
            "strict: !NoModificationAllowedError|These styles are computed, and therefore the 'display' property is read-only.",
        ],
    );
}
