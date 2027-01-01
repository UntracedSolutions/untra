//! Логические сокращения рамок (`border-block-end` и др.): разбор, `var()`, раскрытие в
//! логические longhands и сопоставление с физическими по `writing-mode`; сериализация (Blink
//! `shorthands_custom.cc`, `style_property_serializer.cc`).

use std::sync::Arc;
use untra_page::{LoadOptions, Page};
use untra_profile::Profile;

const HTML: &str = r#"<!DOCTYPE html><html><head><style>
:root{--w:3px;--s:dashed;--c:rgb(0, 128, 0)}
#a{border-block-end:1px solid red}
#b{border-block-end:var(--w) var(--s) var(--c)}
#c{border-block:2px dotted blue}
#d{border-inline:5px solid;writing-mode:vertical-rl}
#e{border-inline-width:1px 4px;border-inline-style:solid}
</style></head><body>
<div id=a></div><div id=b></div><div id=c></div><div id=d></div><div id=e></div>
</body></html>"#;

fn page() -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile: Profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    Page::load_with(HTML.as_bytes(), opts).expect("загрузка")
}

#[test]
fn logical_border_shorthands() {
    let mut p = page();
    let got = p
        .evaluate(
            r#"var g=(id,q)=>getComputedStyle(document.getElementById(id))[q];
var s=id=>document.getElementById(id).style;
var out=[g('a','borderBottomWidth'),g('a','borderBottomStyle'),g('a','borderBottomColor'),g('a','borderTopWidth'),
g('b','borderBottomWidth'),g('b','borderBottomStyle'),g('b','borderBottomColor'),
g('c','borderTopWidth'),g('c','borderBottomStyle'),
g('d','borderLeftWidth'),g('d','borderRightWidth'),g('d','borderTopWidth'),
g('e','borderLeftWidth'),g('e','borderRightWidth')];
var x=document.createElement('div');
x.style.borderBlockEnd='1px solid red';
out.push(x.style.borderBlockEnd,x.style.borderBottomWidth,x.style.getPropertyValue('border-block-end-style'));
x.style.cssText='border-block:2px dotted blue';
out.push(x.style.borderBlock,x.style.borderBlockStart,x.style.borderBlockWidth,x.style.cssText);
x.style.cssText='border-block-end:var(--w) solid red';
out.push(x.style.borderBlockEnd);
out.join('|')"#,
        )
        .expect("сценарий");
    assert_eq!(
        got,
        // `#d`: при `vertical-rl` строчная ось вертикальна — `border-inline` даёт верх и низ.
        // Строчный стиль хранит логические longhands: физическое `borderBottomWidth` пусто.
        "1px|solid|rgb(255, 0, 0)|0px|3px|dashed|rgb(0, 128, 0)|2px|dotted|0px|0px|5px|1px|4px|\
         1px solid red||solid|2px dotted blue|2px dotted blue|2px|\
         border-block: 2px dotted blue;|\
         var(--w) solid red"
    );
}
