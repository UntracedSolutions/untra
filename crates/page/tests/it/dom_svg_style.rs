//! `ElementCSSInlineStyle` и `HTMLOrSVGOrMathMLElement` у `SVGElement` и `MathMLElement`
//! (`svg_element.rs`): `style` (`[SameObject]`, `[PutForwards=cssText]`), атрибут `style` ↔
//! объект, `getComputedStyle`, `dataset`, `nonce`, `tabIndex`, `autofocus`, обработчики,
//! `focus`/`blur`; `SVGElement.className` (`SVGAnimatedString`).
//! Ожидания — вывод Chrome 157 на том же сценарии (`chrome --headless
//! --dump-dom`); строки `wpt …` — WPT `svg/types/scripted/SVGAnimatedString.html`,
//! `mathml/relations/html5-tree/css-inline-style-interface.html` и
//! `html-or-svg-or-mathml-element-interfaces.html` (у Chrome 157 `MathML a` — -1: признак
//! `MathMLAnchorElement` — `test`).

use std::sync::Arc;
use untra_page::{LoadOptions, Page};
use untra_profile::Profile;

const HTML: &str = r#"<!DOCTYPE html><body><svg id=s><rect id="r"/><g id=g><foreignObject id=fo><div><svg id=in2><rect id="rr"/></svg></div></foreignObject></g></svg>
<math id=m><mi id=mi>x</mi></math><svg id=ps style="margin-bottom: 7px"></svg><math id=pm style="color: red"></math>"#;

const SCRIPT: &str = r#"function run() {
const d=document, NS='http://www.w3.org/2000/svg', MNS='http://www.w3.org/1998/Math/MathML';
const out=[]; const t=(n,f)=>{let v;try{v=f()}catch(e){v='E:'+e.name+':'+e.message}out.push(n+': '+v)};
const s=d.getElementById('s'), m=d.getElementById('m'), r=d.getElementById('r'), mi=d.getElementById('mi');
t('proto', ()=>[s instanceof SVGElement, r instanceof SVGElement, m instanceof MathMLElement, mi instanceof MathMLElement, Object.prototype.toString.call(m), Object.prototype.toString.call(mi), Object.getPrototypeOf(MathMLElement.prototype)===Element.prototype].join());
for (const [n,e] of [['svg',s],['rect',r],['math',m],['mi',mi]]) {
  t(n+' style', ()=>[typeof e.style, e.style===e.style, e.style instanceof CSSStyleDeclaration, e.style.cssText, e.style.length].join('|'));
  t(n+' set', ()=>{e.style.marginTop='1px'; e.style.marginBottom='2px'; return e.getAttribute('style')});
  t(n+' cssText', ()=>{e.style.cssText='color: red; width: 3px'; return [e.getAttribute('style'), e.style.color, e.style.length].join('|')});
  t(n+' setProperty', ()=>{e.style.setProperty('margin-left','4px','important'); return [e.style.cssText, e.style.getPropertyPriority('margin-left'), e.style.getPropertyValue('margin-left')].join('|')});
  t(n+' attr->obj', ()=>{e.setAttribute('style','top: 5px; color: blue'); return [e.style.top, e.style.color, e.style.length].join('|')});
  t(n+' putForwards', ()=>{const o=e.style; e.style='color: green'; return [o===e.style, e.getAttribute('style'), o.color].join('|')});
  t(n+' gcs', ()=>{const c=getComputedStyle(e); return [c.color, c.length>100].join('|')});
  t(n+' remove', ()=>{e.removeAttribute('style'); return [e.style.color==='', e.style.length].join('|')});
  t(n+' dataset', ()=>{e.dataset.fooBar='1'; return [e.getAttribute('data-foo-bar'), e.dataset===e.dataset, Object.keys(e.dataset).join()].join('|')});
  t(n+' nonce', ()=>{e.setAttribute('nonce','abc'); const a=e.nonce; e.nonce='x'; return [a, e.nonce, e.getAttribute('nonce')].join('|')});
  t(n+' tabIndex', ()=>{const a=e.tabIndex; e.tabIndex=3; const b=[a, e.tabIndex, e.getAttribute('tabindex')]; e.removeAttribute('tabindex'); return b.join('|')});
  t(n+' autofocus', ()=>{const a=e.autofocus; e.autofocus=true; const b=[a, e.getAttribute('autofocus')]; e.removeAttribute('autofocus'); return b.join('|')});
  t(n+' onclick', ()=>{const a=e.onclick; e.setAttribute('onclick','return 1'); return [a, typeof e.onclick, 'onclick' in e, 'onload' in e, 'oncopy' in e].join('|')});
  t(n+' focus', ()=>{e.setAttribute('tabindex','0'); e.focus(); const a=d.activeElement===e; e.blur(); const b=d.activeElement===d.body; e.removeAttribute('tabindex'); return [a,b].join('|')});
}
t('own style', ()=>['style' in Element.prototype, Object.getOwnPropertyNames(SVGElement.prototype).filter(k=>!k.startsWith('on')).join(','), Object.getOwnPropertyNames(MathMLElement.prototype).filter(k=>!k.startsWith('on')).join(',')].join('|'));
t('className', ()=>{const c=r.className; const a=[c instanceof SVGAnimatedString, c===r.className, JSON.stringify(c.baseVal), c.animVal]; r.setAttribute('class','a b'); a.push(c.baseVal, c.animVal); return a.join('|')});
t('className set', ()=>{const recs=[]; const mo=new MutationObserver(l=>{}); mo.observe(r,{attributes:true}); r.className.baseVal='x y'; const n=mo.takeRecords().length; return [r.getAttribute('class'), r.classList.length, r.className.animVal, n, d.getElementsByClassName('y').length].join('|')});
t('className str', ()=>{r.className='q'; return [typeof r.className, r.getAttribute('class')].join('|')});
t('svg a', ()=>{const a=d.createElementNS(NS,'a'); s.appendChild(a); const v=[a.tabIndex]; a.setAttribute('href','#'); a.focus(); v.push(d.activeElement===a); a.blur(); a.remove(); return v.join('|')});
t('create', ()=>[d.createElementNS(NS,'foo').constructor.name, d.createElementNS(MNS,'mfrac').constructor.name, d.createElementNS(MNS,'a').constructor.name, d.createElementNS(MNS,'foo').constructor.name].join());
t('parsed style', ()=>[d.getElementById('ps').style.marginBottom, d.getElementById('pm').style.color, getComputedStyle(d.getElementById('ps')).marginBottom].join('|'));
t('wpt animstr', ()=>{const x=d.createElementNS(NS,'svg'), a=x.className; const v=[a.baseVal, a.animVal, x.getAttribute('class')]; a.baseVal='class'; v.push(a.baseVal, a.animVal, x.getAttribute('class')); a.baseVal=''; v.push(a.baseVal, a.animVal, x.getAttribute('class')); return JSON.stringify(v)});
t('wpt math bg', ()=>{m.style.backgroundColor='lime'; const a=getComputedStyle(m).backgroundColor; mi.style.backgroundColor='blue'; return [a, getComputedStyle(mi).backgroundColor].join('|')});
t('wpt math tabindex', ()=>{const q=d.createElementNS(MNS,'a'); q.setAttribute('href','#'); return [m.tabIndex, q.tabIndex].join('|')});
t('tags', ()=>['a','svg','path','g','feBlend','feFuncA','mpath','tspan','animateColor','set','textPath','foreignObject','discard','PATH','script','style'].map(x=>Object.prototype.toString.call(d.createElementNS(NS,x)).slice(8,-1)).join());
t('path style', ()=>{const q=d.createElementNS(NS,'path'); q.style.marginBottom='3px'; return [q instanceof SVGPathElement, q instanceof SVGGeometryElement, q instanceof SVGElement, q.getAttribute('style')].join('|')});
return out.join('\n');

}
run()"#;

const CHROME: &str = r#"proto: true,true,true,true,[object MathMLElement],[object MathMLElement],true
svg style: object|true|true||0
svg set: margin-top: 1px; margin-bottom: 2px;
svg cssText: color: red; width: 3px;|red|2
svg setProperty: color: red; width: 3px; margin-left: 4px !important;|important|4px
svg attr->obj: 5px|blue|2
svg putForwards: true|color: green;|green
svg gcs: rgb(0, 128, 0)|true
svg remove: true|0
svg dataset: 1|true|fooBar
svg nonce: abc|x|abc
svg tabIndex: -1|3|3
svg autofocus: false|
svg onclick: |function|true|true|true
svg focus: true|true
rect style: object|true|true||0
rect set: margin-top: 1px; margin-bottom: 2px;
rect cssText: color: red; width: 3px;|red|2
rect setProperty: color: red; width: 3px; margin-left: 4px !important;|important|4px
rect attr->obj: 5px|blue|2
rect putForwards: true|color: green;|green
rect gcs: rgb(0, 128, 0)|true
rect remove: true|0
rect dataset: 1|true|fooBar
rect nonce: abc|x|abc
rect tabIndex: -1|3|3
rect autofocus: false|
rect onclick: |function|true|true|true
rect focus: true|true
math style: object|true|true||0
math set: margin-top: 1px; margin-bottom: 2px;
math cssText: color: red; width: 3px;|red|2
math setProperty: color: red; width: 3px; margin-left: 4px !important;|important|4px
math attr->obj: 5px|blue|2
math putForwards: true|color: green;|green
math gcs: rgb(0, 128, 0)|true
math remove: true|0
math dataset: 1|true|fooBar
math nonce: abc|x|abc
math tabIndex: -1|3|3
math autofocus: false|
math onclick: |function|true|true|true
math focus: true|true
mi style: object|true|true||0
mi set: margin-top: 1px; margin-bottom: 2px;
mi cssText: color: red; width: 3px;|red|2
mi setProperty: color: red; width: 3px; margin-left: 4px !important;|important|4px
mi attr->obj: 5px|blue|2
mi putForwards: true|color: green;|green
mi gcs: rgb(0, 128, 0)|true
mi remove: true|0
mi dataset: 1|true|fooBar
mi nonce: abc|x|abc
mi tabIndex: -1|3|3
mi autofocus: false|
mi onclick: |function|true|true|true
mi focus: true|true
own style: false|className,ownerSVGElement,viewportElement,dataset,nonce,autofocus,tabIndex,style,attributeStyleMap,blur,focus,focusGroup,focusGroupStart,constructor|dataset,nonce,autofocus,tabIndex,style,attributeStyleMap,blur,focus,focusGroup,focusGroupStart,constructor
className: true|true|""||a b|a b
className set: x y|2|x y|0|1
className str: object|x y
svg a: 0|true
create: SVGElement,MathMLElement,MathMLElement,MathMLElement
parsed style: 7px|red|7px
wpt animstr: ["","",null,"class","class","class","","",""]
wpt math bg: rgb(0, 255, 0)|rgb(0, 0, 255)
wpt math tabindex: -1|-1
tags: SVGAElement,SVGSVGElement,SVGPathElement,SVGGElement,SVGFEBlendElement,SVGFEFuncAElement,SVGMPathElement,SVGTSpanElement,SVGElement,SVGSetElement,SVGTextPathElement,SVGForeignObjectElement,SVGElement,SVGElement,SVGScriptElement,SVGStyleElement
path style: true|true|true|margin-bottom: 3px;"#;

#[test]
fn svg_mathml_inline_style_and_mixins_match_chrome() {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile: Profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(HTML.as_bytes(), opts).expect("загрузка");
    let got = p.evaluate(SCRIPT).expect("сценарий");
    for (g, c) in got.lines().zip(CHROME.lines()) {
        assert_eq!(g, c);
    }
    assert_eq!(got.lines().count(), CHROME.lines().count());
}

/// Свойства SVG из JS: `CSS.supports`, `element.style` и `getComputedStyle` —
/// съёмка Chrome 157.0.8103.78 (CfT Linux) `crates/css/tests/fixtures/svg.tsv`.
#[test]
fn svg_properties_match_chrome() {
    let rows = include_str!("../../../css/tests/fixtures/svg.tsv");
    let html = "<!DOCTYPE html><div id=t style='font-size: 20px; color: rgb(1, 2, 3)'></div>";
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile: Profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let script = format!(
        "{rows:?}.trimEnd().split('\\n').map(row => {{
            const [p, v] = row.split('\\t'), t = document.getElementById('t');
            t.style.setProperty(p, v);
            const out = [p, v, t.style.getPropertyValue(p), getComputedStyle(t).getPropertyValue(p)];
            t.style.removeProperty(p);
            return out.join('\\t') + (CSS.supports(p, v) === (out[2] !== '') ? '' : ' supports');
        }}).join('\\n')"
    );
    let got = p.evaluate(&script).expect("сценарий");
    let bad: Vec<_> = got.lines().zip(rows.lines()).filter(|(got, want)| got != want).collect();
    assert_eq!(got.lines().count(), rows.lines().count());
    assert!(bad.is_empty(), "{} расхождений:\n{bad:#?}", bad.len());
}
