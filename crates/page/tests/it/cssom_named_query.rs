#![forbid(unsafe_code)]
//! Запрос имени `CSSStyleDeclaration` (Blink `NamedPropertyQuery`, css_style_declaration.cc):
//! `in`, `hasOwnProperty` и дескриптор проверяют имя разбором, а не перечнем. Ожидания сняты с
//! Chrome for Testing 157 по этим же сценариям.

use std::sync::Arc;
use untra_page::{LoadOptions, Page};

const HTML: &str = "<!DOCTYPE html><html><head><style>@font-face{font-family:x;src:url(x)}b{color:red;--x:1}</style></head><body style='color:red;--x:1'></body></html>";

const PRELUDE: &str = "const D=(o,n)=>{const d=Object.getOwnPropertyDescriptor(o,n);return d?typeof d.value+(+d.writable)+(+d.enumerable)+(+d.configurable):'-'};\
const T=(o,l)=>l.map(n=>n+' '+(+(n in o))+(+Object.prototype.hasOwnProperty.call(o,n))+(+Object.prototype.propertyIsEnumerable.call(o,n))+' '+D(o,n)).join('\\n');\
const S={inline:document.body.style,face:document.styleSheets[0].cssRules[0].style,rule:document.styleSheets[0].cssRules[1].style,computed:getComputedStyle(document.body)};";

fn run(script: &str) -> String {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("профиль");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(HTML.as_bytes(), opts).expect("загрузка");
    p.evaluate(&format!("{{{PRELUDE}{script}}}")).expect("сценарий")
}

/// Имена-свойства: через дефис, `webkit`/`Webkit`, алиасы, дескрипторы.
const PROPERTIES: &str = "['margin-top','marginTop','backface-visibility','transition-timing-function','WebkitTransform',\
'webkitTransform','-webkit-transform','webkit-transform','WebkitTransitionTimingFunction','float','word-wrap','all','src','unicode-range']";

#[test]
fn property_names_are_own_in_every_declaration() {
    for kind in ["inline", "rule", "computed", "face"] {
        let got = run(&format!("{PROPERTIES}.filter(n=>T(S.{kind},[n])!==n+' 111 string111').join()"));
        assert_eq!(got, "", "{kind}");
    }
}

#[test]
fn other_names_are_not_own() {
    for kind in ["inline", "rule", "computed", "face"] {
        let got = run(&format!(
            "T(S.{kind},['cssFloat','cssText','css-float','Float','MarginTop','margin-Top','MARGIN-TOP','-Webkit-transform','WordWrap','--x','--y','nosuch','','epubCaptionSide'])"
        ));
        let want = "cssFloat 100 -\ncssText 100 -\ncss-float 000 -\nFloat 000 -\nMarginTop 000 -\nmargin-Top 000 -\nMARGIN-TOP 000 -\n\
            -Webkit-transform 000 -\nWordWrap 000 -\n--x 000 -\n--y 000 -\nnosuch 000 -\n 000 -\nepubCaptionSide 000 -";
        assert_eq!(got, want, "{kind}");
    }
}

#[test]
fn enumeration_lists_js_names_only() {
    let got = run(
        "const s=S.inline,f=[];for(const n in s)f.push(n);const k=Object.keys(s);\
         [k.includes('marginTop'),k.includes('webkitTransform'),k.filter(n=>n.includes('-')).length,k.filter(n=>/^Webkit/.test(n)).length,\
         k.every(n=>n in s),f.includes('margin-top'),f.includes('marginTop')].join()",
    );
    assert_eq!(got, "true,true,0,0,true,false,true");
}

#[test]
fn write_define_delete_and_inheritance() {
    let got = run(
        "'use strict';const s=document.createElement('a').style,o=[];\
         for(const n of ['margin-top','WebkitTransform','nosuch','--x'])o.push(delete s[n]);\
         s.nosuch=5;s['--x']=7;o.push(D(s,'nosuch'),D(s,'--x'),s.cssText);\
         const h=Object.create(s);o.push('margin-top' in h,h.hasOwnProperty('margin-top'));\
         h['margin-top']='3px';o.push(D(h,'margin-top'),s.marginTop);\
         Object.defineProperty(s,'margin-top',{value:'4px'});o.push(s.marginTop,D(s,'margin-top'),delete s['margin-top'],s.marginTop);\
         o.join()",
    );
    assert_eq!(got, "true,true,true,true,number111,number111,,true,false,string111,,4px,string111,true,4px");
}

/// `Object.keys` пустого объявления — 741 имя в порядке Chrome 157 (`cssom_style_keys.txt`); девять
/// имён `epub*` есть только в `getOwnPropertyNames`: запрос имени их не находит.
#[test]
fn keys_are_complete_and_ordered() {
    let want: Vec<&str> = include_str!("cssom_style_keys.txt").lines().collect();
    assert_eq!(want.len(), 741);
    let keys = run("Object.keys(document.createElement('a').style).join()");
    let got: Vec<&str> = keys.split(',').collect();
    let missing: Vec<_> = want.iter().filter(|n| !got.contains(n)).collect();
    let extra: Vec<_> = got.iter().filter(|n| !want.contains(n)).collect();
    assert!(missing.is_empty() && extra.is_empty(), "нет: {missing:?}, лишние: {extra:?}");
    assert_eq!(got, want);

    let got = run(
        "const s=document.createElement('a').style,k=Object.keys(s),f=[];for(const n in s)if(Object.getOwnPropertyNames(s).includes(n))f.push(n);\
         [f.join()===k.join(),Object.getOwnPropertyNames(s).length,...Object.getOwnPropertyNames(s).filter(n=>!k.includes(n)).map(n=>T(s,[n])+typeof s[n])].join('\\n')",
    );
    let epub = ["CaptionSide", "TextCombine", "TextEmphasis", "TextEmphasisColor", "TextEmphasisStyle", "TextOrientation", "TextTransform", "WordBreak", "WritingMode"];
    let want = epub.iter().fold("true\n750".to_owned(), |o, n| o + "\nepub" + n + " 000 -undefined");
    assert_eq!(got, want);
}
