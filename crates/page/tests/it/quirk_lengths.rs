//! Длины без единицы в quirks: тот же документ без doctype и с ним; `calc()` с `sign()` в
//! `<resolution>`. Ожидания сняты настоящим Chrome 157.0.8103.78 (linux x64).

use std::sync::Arc;
use std::time::Duration;

use untra_page::{LoadOptions, Page, RunLimits};

const PAGE: &str = r###"<meta charset=utf-8><style>
body{margin:0;width:800px} div{position:relative;border-style:solid;border-width:0;width:40px}
#a{width:5;height:6;margin-top:-3;margin-left:7;padding-top:2;top:-4;left:9;min-width:1;max-height:50}
#b{margin:1 2 3 4;padding:5 6;border-width:7 8;text-align:left}
#c{inline-size:5;margin-block-start:5;padding-inline-start:5;inset:5;border-top:5 solid;border-block-start-width:5;column-width:5;gap:5;width:calc(5);margin-top:max(5,1px)}
#d{width:-5;padding-left:-5;border-left-width:-5;margin-left:-5}
#e{--v:11;width:var(--v);margin:var(--v) 0;inset:var(--v)}
@supports (width: 5){#f{height:13}}
#g{background-position:5 -6;letter-spacing:-1;word-spacing:2;vertical-align:-3;font-size:15;border-spacing:3 4}
@property --p { syntax: "<resolution>"; inherits: false; initial-value: calc(15dppx + (sign(100vh - 10px) * 5dpi)) }
</style>
<div id=a></div><div id=b></div><div id=c></div><div id=d></div><div id=e></div><div id=f></div><div id=g></div>
<div id=h style="width:21;margin:-2;top:8"></div><div id=i></div><div id=j></div>
<script>
const out=[];const g=(id,names)=>names.split(' ').map(n=>getComputedStyle(document.getElementById(id)).getPropertyValue(n)).join(' | ');
const t=(k,f)=>{let r;try{r=f()}catch(e){r=e.name}out.push(k+' = '+r)};
t('mode',()=>document.compatMode);
t('a',()=>g('a','width height margin-top margin-left padding-top top left min-width max-height'));
t('b',()=>g('b','margin-top margin-right margin-bottom margin-left padding-top padding-right border-top-width border-right-width'));
t('c',()=>g('c','width margin-top padding-left top border-top-width column-width row-gap'));
t('d',()=>g('d','width padding-left border-left-width margin-left'));
t('e',()=>g('e','width margin-top top left'));
t('f',()=>g('f','height'));
t('g',()=>g('g','background-position-x background-position-y letter-spacing word-spacing vertical-align font-size border-spacing'));
t('h',()=>g('h','width margin-top top'));
t('cssom',()=>{i.style.width='22';i.style.setProperty('margin-left','-6');i.style.height='-6';return i.getAttribute('style')+' | '+g('i','width margin-left')});
t('cssText',()=>{j.style.cssText='padding:4;inset:4;inline-size:4';return j.style.cssText});
t('attr',()=>{j.setAttribute('style','height:23');return g('j','height')});
t('supports',()=>[CSS.supports('width','5'),CSS.supports('(width: 5)'),CSS.supports('margin','-5')].join(' '));
t('register',()=>{CSS.registerProperty({name:'--len',syntax:'<length>',inherits:false,initialValue:'5'});return 'ok'});
t('svg attr',()=>{const s=document.createElementNS('http://www.w3.org/2000/svg','svg');s.setAttribute('width','30');document.body.append(s);return getComputedStyle(s).width});
t('resolution',()=>{const v=getComputedStyle(document.body).getPropertyValue('--p');CSS.registerProperty({name:'--r',syntax:'<resolution>',inherits:false,initialValue:'calc(15dppx + (sign(100vh - 10px) * 5dpi))'});return v+' | '+g('a','--r')});
const pre=document.createElement('pre');pre.id='out';pre.textContent=out.join('\n');document.body.append(pre);
</script>
"###;

const QUIRKS: &str = r###"mode = BackCompat
a = 5px | 6px | -3px | 7px | 2px | -4px | 9px | 1px | 50px
b = 1px | 2px | 3px | 4px | 5px | 6px | 7px | 8px
c = 40px | 0px | 0px | 0px | 0px | auto | normal
d = 40px | 0px | 0px | -5px
e = 11px | 11px | 0px | 0px
f = 13px
g = 5px | -6px | -1px | 2px | -3px | 15px | 3px 4px
h = 21px | -2px | 8px
cssom = width: 22px; margin-left: -6px; | 22px | -6px
cssText = padding: 4px;
attr = 23px
supports = false false false
register = SyntaxError
svg attr = 30px
resolution = 15.0521dppx | 15.0521dppx"###;

const STANDARD: &str = r###"mode = CSS1Compat
a = 40px | 0px | 0px | 0px | 0px | 0px | 0px | 0px | none
b = 0px | 0px | 0px | 0px | 0px | 0px | 0px | 0px
c = 40px | 0px | 0px | 0px | 0px | auto | normal
d = 40px | 0px | 0px | 0px
e = 800px | 0px | 0px | 0px
f = 0px
g = 0% | 0% | normal | 0px | baseline | 16px | 0px
h = 40px | 0px | 0px
cssom = null | 40px | 0px
cssText = 
attr = 0px
supports = false false false
register = SyntaxError
svg attr = 30px
resolution = 15.0521dppx | 15.0521dppx"###;

fn check(doctype: &str, chrome: &str) {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    let html = format!("{doctype}{PAGE}");
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
    let got = p.evaluate("document.getElementById('out').textContent").expect("вывод страницы");
    let diff: Vec<String> = got
        .lines()
        .zip(chrome.lines())
        .filter(|(g, c)| g != c)
        .map(|(g, c)| format!("untra  {g}\nchrome {c}"))
        .collect();
    assert!(diff.is_empty(), "{}", diff.join("\n"));
    assert_eq!(got.lines().count(), chrome.lines().count());
}

#[test]
fn unitless_lengths_without_doctype_as_chrome() {
    check("", QUIRKS);
}

#[test]
fn unitless_lengths_with_doctype_as_chrome() {
    check("<!DOCTYPE html>", STANDARD);
}
