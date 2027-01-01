//! Правила с `::selection`, `::placeholder`, `::backdrop`, `::checkmark`, `::picker-icon`,
//! `::picker(select)`, `::highlight(name)` и др. попадают в корзины псевдоэлементов `style`
//! (`Pseudo::of`), а не к элементу и не к `::before`: стиль хозяина и раскладка не меняются
//! (Blink: `ElementRuleCollector` сопоставляет такие правила только в режиме псевдоэлемента,
//! css/element_rule_collector.cc:1385). Значения `getComputedStyle(el, '::вид')` — на стороне
//! `dom` (разбор `pseudoElt`), здесь проверяется только отсутствие утечки правил.

use std::sync::Arc;
use untra_page::{LoadOptions, Page};
use untra_profile::Profile;

fn run(css: &str, script: &str) -> String {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile: Profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let html = format!(
        "<!DOCTYPE html><html><head><style>{css}</style></head><body><div id=d>text</div>\
         <input id=i placeholder=hint><dialog id=g></dialog></body></html>"
    );
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.evaluate(script).expect("сценарий")
}

const PROBE: &str = "(()=>{const o=[];for(const id of ['d','i','g']){const e=document.getElementById(id);\
    const s=getComputedStyle(e);const b=getComputedStyle(e,'::before');\
    o.push([id,s.color,s.display,s.backgroundColor,s.width,s.height,b.color,b.display,e.offsetWidth,e.offsetHeight].join('|'))}return o.join('\\n')})()";

#[test]
fn rules_for_new_pseudo_kinds_do_not_leak() {
    let kinds = [
        "::selection", "::target-text", "::spelling-error", "::grammar-error", "::placeholder",
        "::-webkit-input-placeholder", "::backdrop", "::checkmark", "::picker-icon",
        "::picker(select)", "::file-selector-button", "::details-content", "::highlight(x)",
    ];
    let base = run("", PROBE);
    assert_eq!(base.lines().count(), 3);
    let css: String = kinds
        .iter()
        .map(|k| format!("#d{k},#i{k},#g{k}{{color:red;background-color:blue;display:none;width:1px;height:1px}}"))
        .collect();
    assert_eq!(run(&css, PROBE), base);
}
