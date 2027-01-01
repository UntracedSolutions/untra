//! Интерфейс элемента по тегу (ADR 028), отражённые атрибуты подклассов HTML (ADR 026) и
//! поведение: `HTMLHyperlinkElementUtils`, `template.content`, `click()` и `PointerEvent`,
//! `InputEvent`, наследуемый `spellcheck`, `DOMImplementation.create*`, `script.src`.
//! Ожидания — вывод Chrome 157 на тех же сценариях (`./x chrome`, документ `<title>ref</title>`).
#![forbid(unsafe_code)]

use untra_page::{LoadOptions, Page};

fn run(script: &str, expected: &str) {
    let opts = LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(b"<!DOCTYPE html><html><head><title>ref</title></head><body></body></html>", opts).expect("загрузка");
    let out = p.evaluate(script).expect("сценарий");
    let got: Vec<&str> = out.lines().collect();
    let want: Vec<&str> = expected.lines().collect();
    let bad: Vec<String> = got
        .iter()
        .zip(&want)
        .filter(|(g, w)| g != w)
        .map(|(g, w)| format!("  получено: {g}\n  Chrome:   {w}"))
        .collect();
    assert!(bad.is_empty() && got.len() == want.len(), "расхождения ({} из {}):\n{}", bad.len(), want.len(), bad.join("\n"));
}

#[test]
fn interfaces_by_tag() {
    run(
        r####"(() => { const out=[]; const t=(n,f)=>{try{out.push(n+': '+f())}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
const d=document; {const b=d.createElement('base');b.setAttribute('href','https://ex.test/dir/page');d.head.append(b);} const P=e=>Object.getPrototypeOf(e).constructor.name;
const tags=['a','abbr','applet','area','audio','b','base','bdi','blockquote','body','br','button','canvas','caption','col','colgroup','data','datalist','dd','del','details','dialog','dir','div','dl','embed','fieldset','font','form','frame','frameset','h1','h6','head','header','hr','html','i','iframe','img','image','input','ins','isindex','keygen','label','legend','li','link','listing','main','map','marquee','menu','meta','meter','nobr','noembed','noframes','noscript','object','ol','optgroup','option','output','p','param','picture','plaintext','pre','progress','q','rb','rp','rt','ruby','s','script','search','section','select','selectedcontent','slot','source','span','style','summary','sub','table','tbody','td','template','textarea','tfoot','th','thead','time','title','tr','track','u','ul','var','video','wbr','xmp','foo','x-y','font-face','annotation-xml','a-$','x-','fencedframe','permission','geolocation'];
t('create',()=>tags.map(x=>x+'='+P(d.createElement(x))).join(' '));
t('createNS',()=>['a','A','x-y','X-y','img','svg'].map(x=>x+'='+P(d.createElementNS('http://www.w3.org/1999/xhtml',x))).join(' '));
t('upper',()=>['A','IMG','X-Y','Foo'].map(x=>x+'='+P(d.createElement(x))).join(' '));
t('svg script',()=>P(d.createElementNS('http://www.w3.org/2000/svg','script')));
t('other ns',()=>P(d.createElementNS('http://x','a'))+' '+P(d.createElementNS(null,'img')));
t('parsed',()=>{const div=d.createElement('div');div.innerHTML='<a></a><img><x-y></x-y><foo></foo><table><tr><td></td></tr></table><svg><script></script></svg>';const r=[];for(const e of div.querySelectorAll('*'))if(e.localName!=='svg')r.push(e.localName+'='+P(e));return r.join(' ')});
t('doc parsed',()=>[d.documentElement,d.head,d.body,d.querySelector('title')].map(P).join(' '));
t('instanceof',()=>{const a=d.createElement('a');return [a instanceof HTMLAnchorElement,a instanceof HTMLElement,a instanceof Element,d.createElement('foo') instanceof HTMLUnknownElement,d.createElement('x-y') instanceof HTMLUnknownElement,Object.getPrototypeOf(d.createElement('img'))===HTMLImageElement.prototype,d.createElement('video') instanceof HTMLMediaElement].join()});
t('toString',()=>['a','img','p','foo','x-y'].map(x=>Object.prototype.toString.call(d.createElement(x))).join(' '));
t('clone/import',()=>{const a=d.createElement('a');return P(a.cloneNode())+' '+P(d.importNode(a))+' '+P(new DOMParser().parseFromString('<p><img>','text/html').querySelector('img'))});
t('img',()=>{const i=d.createElement('img');i.src='https://ex.test/a/b.png';i.alt='x';i.crossOrigin='USE-credentials';return [i.src,i.alt,i.crossOrigin,i.getAttribute('crossorigin'),i.loading,i.decoding,i.useMap,i.isMap,i.referrerPolicy,i.srcset,i.sizes].join('|')});
t('img rel',()=>{const i=d.createElement('img');i.setAttribute('src','x.png');return i.src.endsWith('/x.png')+'|'+i.getAttribute('src')});
t('script',()=>{const s=d.createElement('script');s.type='module';return [s.type,s.charset,s.defer,s.noModule,s.crossOrigin,s.integrity,s.referrerPolicy,s.getAttribute('async')].join('|')});
t('a',()=>{const a=d.createElement('a');a.rel='noopener';a.target='_blank';a.download='f';a.hreflang='en';a.type='text/html';a.ping='https://p.test/';return [a.rel,a.target,a.download,a.hreflang,a.type,a.ping,a.referrerPolicy,a.charset,a.coords,a.name,a.rev,a.shape].join('|')});
t('input',()=>{const i=d.createElement('input');i.name='n';i.placeholder='p';i.maxLength;i.required=true;return [i.name,i.placeholder,i.required,i.getAttribute('required'),i.accept,i.alt,i.dirName,i.formMethod,i.formNoValidate,i.min,i.max,i.pattern,i.step,i.readOnly,i.multiple,i.defaultChecked,i.inputMode].join('|')});
t('meta',()=>{const m=d.createElement('meta');m.content='c';m.name='n';m.httpEquiv='refresh';return [m.content,m.name,m.httpEquiv,m.getAttribute('http-equiv'),m.scheme,m.media].join('|')});
t('link',()=>{const l=d.createElement('link');l.href='https://ex.test/x.css';l.rel='stylesheet';l.as='style';return [l.href,l.rel,l.as,l.media,l.hreflang,l.type,l.crossOrigin,l.integrity,l.disabled,l.fetchPriority].join('|')});
t('misc',()=>{const o=d.createElement('ol');o.reversed=true;const li=d.createElement('li');li.setAttribute('value','12abc');const td=d.createElement('td');td.colSpan;const ifr=d.createElement('iframe');ifr.src='https://ex.test/f';ifr.allowFullscreen=true;const v=d.createElement('video');v.src='https://ex.test/v.mp4';v.controls=true;return [o.reversed,li.value,ifr.src,ifr.allowFullscreen,ifr.name,ifr.loading,v.src,v.controls,v.crossOrigin,v.poster].join('|')});
t('stub members',()=>{const i=d.createElement('input');return [typeof i.checkValidity,typeof d.createElement('canvas').getContext,'value' in i, HTMLInputElement.prototype.hasOwnProperty('value')].join()});
t('select/embed/object',()=>{const s=d.createElement('select');const e=d.createElement('embed');const o=d.createElement('object');s.name='q';e.type='t';o.type='u';return [s.name,typeof s.item,s[0],e.type,o.type,Object.keys(s).length,Object.keys(e).length].join('|')});
return out.join('\n'); })()"####,
        r####"create: a=HTMLAnchorElement abbr=HTMLElement applet=HTMLUnknownElement area=HTMLAreaElement audio=HTMLAudioElement b=HTMLElement base=HTMLBaseElement bdi=HTMLElement blockquote=HTMLQuoteElement body=HTMLBodyElement br=HTMLBRElement button=HTMLButtonElement canvas=HTMLCanvasElement caption=HTMLTableCaptionElement col=HTMLTableColElement colgroup=HTMLTableColElement data=HTMLDataElement datalist=HTMLDataListElement dd=HTMLElement del=HTMLModElement details=HTMLDetailsElement dialog=HTMLDialogElement dir=HTMLDirectoryElement div=HTMLDivElement dl=HTMLDListElement embed=HTMLEmbedElement fieldset=HTMLFieldSetElement font=HTMLFontElement form=HTMLFormElement frame=HTMLFrameElement frameset=HTMLFrameSetElement h1=HTMLHeadingElement h6=HTMLHeadingElement head=HTMLHeadElement header=HTMLElement hr=HTMLHRElement html=HTMLHtmlElement i=HTMLElement iframe=HTMLIFrameElement img=HTMLImageElement image=HTMLUnknownElement input=HTMLInputElement ins=HTMLModElement isindex=HTMLUnknownElement keygen=HTMLUnknownElement label=HTMLLabelElement legend=HTMLLegendElement li=HTMLLIElement link=HTMLLinkElement listing=HTMLPreElement main=HTMLElement map=HTMLMapElement marquee=HTMLMarqueeElement menu=HTMLMenuElement meta=HTMLMetaElement meter=HTMLMeterElement nobr=HTMLElement noembed=HTMLElement noframes=HTMLElement noscript=HTMLElement object=HTMLObjectElement ol=HTMLOListElement optgroup=HTMLOptGroupElement option=HTMLOptionElement output=HTMLOutputElement p=HTMLParagraphElement param=HTMLParamElement picture=HTMLPictureElement plaintext=HTMLElement pre=HTMLPreElement progress=HTMLProgressElement q=HTMLQuoteElement rb=HTMLElement rp=HTMLElement rt=HTMLElement ruby=HTMLElement s=HTMLElement script=HTMLScriptElement search=HTMLElement section=HTMLElement select=HTMLSelectElement selectedcontent=HTMLSelectedContentElement slot=HTMLSlotElement source=HTMLSourceElement span=HTMLSpanElement style=HTMLStyleElement summary=HTMLElement sub=HTMLElement table=HTMLTableElement tbody=HTMLTableSectionElement td=HTMLTableCellElement template=HTMLTemplateElement textarea=HTMLTextAreaElement tfoot=HTMLTableSectionElement th=HTMLTableCellElement thead=HTMLTableSectionElement time=HTMLTimeElement title=HTMLTitleElement tr=HTMLTableRowElement track=HTMLTrackElement u=HTMLElement ul=HTMLUListElement var=HTMLElement video=HTMLVideoElement wbr=HTMLElement xmp=HTMLPreElement foo=HTMLUnknownElement x-y=HTMLElement font-face=HTMLUnknownElement annotation-xml=HTMLUnknownElement a-$=HTMLElement x-=HTMLElement fencedframe=HTMLUnknownElement permission=HTMLUnknownElement geolocation=HTMLGeolocationElement
createNS: a=HTMLAnchorElement A=HTMLUnknownElement x-y=HTMLElement X-y=HTMLUnknownElement img=HTMLImageElement svg=HTMLUnknownElement
upper: A=HTMLAnchorElement IMG=HTMLImageElement X-Y=HTMLElement Foo=HTMLUnknownElement
svg script: SVGScriptElement
other ns: Element Element
parsed: a=HTMLAnchorElement img=HTMLImageElement x-y=HTMLElement foo=HTMLUnknownElement table=HTMLTableElement tbody=HTMLTableSectionElement tr=HTMLTableRowElement td=HTMLTableCellElement script=SVGScriptElement
doc parsed: HTMLHtmlElement HTMLHeadElement HTMLBodyElement HTMLTitleElement
instanceof: true,true,true,true,false,true,true
toString: [object HTMLAnchorElement] [object HTMLImageElement] [object HTMLParagraphElement] [object HTMLUnknownElement] [object HTMLElement]
clone/import: HTMLAnchorElement HTMLAnchorElement HTMLImageElement
img: https://ex.test/a/b.png|x|use-credentials|USE-credentials|auto|auto||false|||
img rel: true|x.png
script: module||false|false||||
a: noopener|_blank|f|en|text/html|https://p.test/||||||
input: n|p|true||||||false|||||false|false|false|
meta: c|n|refresh|refresh||
link: https://ex.test/x.css|stylesheet|style||||||false|auto
misc: true|12|https://ex.test/f|true||auto|https://ex.test/v.mp4|true||
stub members: function,function,true,true
select/embed/object: q|function||t|u|0|0"####,
    );
}

#[test]
fn element_behavior() {
    run(
        r####"(() => { const out=[]; const t=(n,f)=>{try{out.push(n+': '+f())}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
const d=document; {const b=d.createElement('base');b.setAttribute('href','https://ex.test/dir/page?x#y');d.head.append(b);}
const parts=a=>[a.href,a.origin,a.protocol,a.username,a.password,a.host,a.hostname,a.port,a.pathname,a.search,a.hash,String(a)].join('|');
t('a empty',()=>parts(d.createElement('a')));
t('a rel',()=>{const a=d.createElement('a');a.setAttribute('href','../x/y.html?q=1#h');return parts(a)});
t('a abs',()=>{const a=d.createElement('a');a.href='HTTPS://u:p@Example.COM:8443/a/../b?c#d';return parts(a)+'|'+a.getAttribute('href')});
t('a default port',()=>{const a=d.createElement('a');a.href='http://h.test:80/';return parts(a)});
t('a invalid',()=>{const a=d.createElement('a');a.setAttribute('href','http://[::');return parts(a)});
t('a mailto',()=>{const a=d.createElement('a');a.href='mailto:x@y.z';return parts(a)});
t('a blob',()=>{const a=d.createElement('a');a.href='blob:https://o.test/uuid';return a.origin});
t('a file',()=>{const a=d.createElement('a');a.href='file:///tmp/x';return a.origin+'|'+a.host});
t('a set protocol',()=>{const a=d.createElement('a');a.href='https://h.test/p';a.protocol='http';const r1=a.href;a.protocol='mailto';return r1+'|'+a.href+'|'+a.getAttribute('href')});
t('a set host',()=>{const a=d.createElement('a');a.href='https://h.test/p';a.host='n.test:99';const r=a.href;a.hostname='m.test';return r+'|'+a.href});
t('a set port',()=>{const a=d.createElement('a');a.href='https://h.test/p';a.port='443';const r=a.href;a.port='8080x';const r2=a.href;a.port='';return r+'|'+r2+'|'+a.href});
t('a set path',()=>{const a=d.createElement('a');a.href='https://h.test/p';a.pathname='a b/c';return a.href});
t('a set search hash',()=>{const a=d.createElement('a');a.href='https://h.test/p';a.search='?x=1 2';a.hash='#z';const r=a.href;a.search='';a.hash='';return r+'|'+a.href});
t('a set user',()=>{const a=d.createElement('a');a.href='https://h.test/p';a.username='u@';a.password='p:';return a.href});
t('a set on invalid',()=>{const a=d.createElement('a');a.setAttribute('href','http://[::');a.pathname='x';a.hash='h';return a.getAttribute('href')+'|'+a.href});
t('a set on missing',()=>{const a=d.createElement('a');a.hash='h';return String(a.getAttribute('href'))});
t('a text',()=>{const a=d.createElement('a');a.text='hi';return a.text+'|'+a.innerHTML});
t('area',()=>{const a=d.createElement('area');a.setAttribute('href','z');return parts(a)});
t('a proto',()=>['href','origin','protocol','toString'].map(k=>[HTMLAnchorElement.prototype.hasOwnProperty(k),HTMLAreaElement.prototype.hasOwnProperty(k)].join('/')).join(' '));
t('tpl content',()=>{const tp=d.createElement('template');const c=tp.content;return [c===tp.content,c.nodeName,c.ownerDocument===d,c.ownerDocument===tp.content.ownerDocument,c.ownerDocument.constructor.name,c.childNodes.length,tp.childNodes.length].join()});
t('tpl doc shared',()=>d.createElement('template').content.ownerDocument===d.createElement('template').content.ownerDocument);
t('tpl doc props',()=>{const o=d.createElement('template').content.ownerDocument;return [o.URL,o.defaultView,o.documentElement,o.contentType,o.compatMode,o.characterSet].join()});
t('tpl parse',()=>{const x=d.createElement('div');x.innerHTML='<template id=t><p>a</p><b>b</b></template>';const tp=x.firstChild;return [tp.childNodes.length,tp.content.childNodes.length,tp.content.firstChild.nodeName,tp.innerHTML,x.innerHTML,tp.content.firstChild.ownerDocument===tp.content.ownerDocument,x.querySelectorAll('p').length].join('|')});
t('tpl innerHTML set',()=>{const tp=d.createElement('template');tp.innerHTML='<i>x</i>';return [tp.childNodes.length,tp.content.childNodes.length,tp.innerHTML,tp.outerHTML].join('|')});
t('tpl clone',()=>{const tp=d.createElement('template');tp.innerHTML='<i>x</i>';const c=tp.cloneNode(true);const s=tp.cloneNode(false);return [c.content.childNodes.length,c.content===tp.content,s.content.childNodes.length].join()});
t('tpl append',()=>{const tp=d.createElement('template');tp.appendChild(d.createElement('u'));return [tp.childNodes.length,tp.content.childNodes.length,tp.innerHTML].join('|')});
t('tpl nested',()=>{const x=d.createElement('div');x.innerHTML='<template><template><b></b></template></template>';const i=x.firstChild.content.firstChild;return [i.nodeName,i.content.childNodes.length,i.content.ownerDocument===x.firstChild.content.ownerDocument].join()});
t('tpl adopt',()=>{const tp=d.createElement('template');const doc2=d.implementation.createHTMLDocument('');doc2.body.appendChild(tp);return tp.content.ownerDocument===d.createElement('template').content.ownerDocument});
t('click',()=>{const b=d.createElement('button');d.body.append(b);let r='';b.addEventListener('click',e=>{r=[e.constructor.name,e.type,e.isTrusted,e.bubbles,e.cancelable,e.composed,e.detail,e.view===window,e.button,e.buttons,e.clientX,e.screenX,e.pointerId,e.pointerType,e.isPrimary,e.width,e.height,e.pressure,e.which,e.eventPhase,e.target===b].join()});b.click();b.remove();return r});
t('click order',()=>{const p=d.createElement('div');const c=d.createElement('span');p.append(c);d.body.append(p);const log=[];for(const ty of ['pointerdown','mousedown','pointerup','mouseup','click','focus','auxclick'])p.addEventListener(ty,e=>log.push(ty+(e.target===c?'c':'')),true);d.addEventListener('click',()=>log.push('doc'),{once:true});c.click();p.remove();return log.join()});
t('click recursion',()=>{const b=d.createElement('div');let n=0;b.onclick=()=>{n++;b.click()};b.click();return n});
t('click disabled',()=>{const b=d.createElement('button');b.disabled=true;let n=0;b.onclick=()=>n++;b.click();const i=d.createElement('input');i.setAttribute('disabled','');i.onclick=()=>n++;i.click();const f=d.createElement('fieldset');f.disabled=true;const b2=d.createElement('button');f.append(b2);b2.onclick=()=>n++;b2.click();const dv=d.createElement('div');dv.setAttribute('disabled','');dv.onclick=()=>n++;dv.click();return n});
t('click cancel',()=>{const b=d.createElement('div');b.onclick=e=>e.preventDefault();return b.click()});
t('PointerEvent',()=>{const e=new PointerEvent('pointerdown',{pointerId:3,width:2.5,height:4,pressure:0.5,tiltX:10,tiltY:-5,twist:30,pointerType:'pen',isPrimary:true,tangentialPressure:0.25,persistentDeviceId:7,clientX:5,bubbles:true});return [e.pointerId,e.width,e.height,e.pressure,e.tiltX,e.tiltY,e.twist,e.pointerType,e.isPrimary,e.tangentialPressure,e.persistentDeviceId,e.clientX,e.bubbles,e.altitudeAngle,e.azimuthAngle,e instanceof MouseEvent].join()});
t('PointerEvent default',()=>{const e=new PointerEvent('x');return [e.pointerId,e.width,e.height,e.pressure,e.tiltX,e.tiltY,e.twist,JSON.stringify(e.pointerType),e.isPrimary,e.tangentialPressure,e.persistentDeviceId,e.altitudeAngle,e.azimuthAngle,e.button,e.buttons,e.detail].join()});
t('PointerEvent angles',()=>{const a=new PointerEvent('x',{tiltX:45,tiltY:0});const b=new PointerEvent('x',{altitudeAngle:0.5,azimuthAngle:1});const c=new PointerEvent('x',{tiltX:0,tiltY:-30});return [a.altitudeAngle,a.azimuthAngle,b.tiltX,b.tiltY,c.altitudeAngle,c.azimuthAngle].join()});
t('PointerEvent pressure buttons',()=>{const e=new PointerEvent('x',{buttons:1});const f=new PointerEvent('x',{buttons:1,pressure:0.2});return [e.pressure,f.pressure].join()});
t('PointerEvent bad',()=>new PointerEvent('x',{coalescedEvents:[1]}));
t('PointerEvent float',()=>new PointerEvent('x',{pressure:NaN}));
t('createEvent pointer',()=>d.createEvent('PointerEvent').constructor.name);
t('InputEvent',()=>{const e=new InputEvent('input',{data:'a',isComposing:true,inputType:'insertText',dataTransfer:null,targetRanges:[new StaticRange({startContainer:d.body,startOffset:0,endContainer:d.body,endOffset:0})]});return [e.data,e.isComposing,e.inputType,e.dataTransfer,e.detail,e instanceof UIEvent].join()});
t('InputEvent default',()=>{const e=new InputEvent('x');return [e.data,e.isComposing,JSON.stringify(e.inputType),e.dataTransfer].join()});
t('InputEvent bad',()=>new InputEvent('x',{targetRanges:[1]}));
t('InputEvent dt',()=>new InputEvent('x',{dataTransfer:{}}));
t('spellcheck',()=>{const x=d.createElement('div');x.innerHTML='<div spellcheck=false><span><b spellcheck=true><i></i></b></span></div><p spellcheck=""><u></u></p><s spellcheck=FALSE><a></a></s><q spellcheck=bogus><em></em></q>';return ['span','i','u','a','em','q'].map(s=>s+'='+x.querySelector(s).spellcheck).join(' ')});
t('impl doctype',()=>{const dt=d.implementation.createDocumentType('html','-//W3C//DTD','sys');return [dt.nodeName,dt.name,dt.publicId,dt.systemId,dt.ownerDocument===d,dt.parentNode].join()});
t('impl doctype bad',()=>d.implementation.createDocumentType('a b','',''));
t('impl doctype ns',()=>d.implementation.createDocumentType('a:b','','').name);
t('impl html',()=>{const h=d.implementation.createHTMLDocument('T<');return [h.constructor.name,h.documentElement.outerHTML,h.title,h.URL,h.contentType,h.compatMode,h.characterSet,h.defaultView,h.doctype.name,h.childNodes.length].join('|')});
t('impl html notitle',()=>{const h=d.implementation.createHTMLDocument();return h.documentElement.outerHTML+'|'+h.title});
t('impl html elements',()=>{const h=d.implementation.createHTMLDocument('');const a=h.createElement('a');a.setAttribute('href','x');return [a.constructor.name,a.href,h.baseURI,a.ownerDocument===h].join('|')});
t('impl doc',()=>{const x=d.implementation.createDocument('http://www.w3.org/1999/xhtml','html',null);return [x.constructor.name,x.contentType,x.documentElement.outerHTML,x.childNodes.length,x.URL,x.documentElement.constructor.name,x.createElement('A').localName].join('|')});
t('impl doc svg',()=>{const x=d.implementation.createDocument('http://www.w3.org/2000/svg','svg');return [x.contentType,x.documentElement.namespaceURI,x.documentElement.nodeName].join('|')});
t('impl doc empty',()=>{const x=d.implementation.createDocument(null,'');return [x.contentType,x.childNodes.length,x.documentElement].join('|')});
t('impl doc dt',()=>{const dt=d.implementation.createDocumentType('foo','','');const x=d.implementation.createDocument('','foo',dt);return [x.childNodes.length,x.firstChild===dt,dt.ownerDocument===x,x.doctype===dt].join('|')});
t('impl doc bad',()=>d.implementation.createDocument(null,'a:b'));
t('impl doc args',()=>d.implementation.createDocument('x'));
t('impl doc used dt',()=>{const dt=d.implementation.createDocumentType('foo','','');d.implementation.createDocument('','foo',dt);return d.implementation.createDocument('','foo',dt).childNodes.length});
t('script src',()=>{const s=d.createElement('script');const r0=s.src;s.src='s.js';return [JSON.stringify(r0),s.src,s.getAttribute('src')].join('|')});
return out.join('\n'); })()"####,
        r####"a empty: ||:|||||||||
a rel: https://ex.test/x/y.html?q=1#h|https://ex.test|https:|||ex.test|ex.test||/x/y.html|?q=1|#h|https://ex.test/x/y.html?q=1#h
a abs: https://u:p@example.com:8443/b?c#d|https://example.com:8443|https:|u|p|example.com:8443|example.com|8443|/b|?c|#d|https://u:p@example.com:8443/b?c#d|HTTPS://u:p@Example.COM:8443/a/../b?c#d
a default port: http://h.test/|http://h.test|http:|||h.test|h.test||/|||http://h.test/
a invalid: http://[::||:|||||||||http://[::
a mailto: mailto:x@y.z|null|mailto:||||||x@y.z|||mailto:x@y.z
a blob: https://o.test
a file: file://|
a set protocol: http://h.test/p|http://h.test/p|http://h.test/p
a set host: https://n.test:99/p|https://m.test:99/p
a set port: https://h.test/p|https://h.test:8080/p|https://h.test/p
a set path: https://h.test/a%20b/c
a set search hash: https://h.test/p?x=1%202#z|https://h.test/p
a set user: https://u%40:p%3A@h.test/p
a set on invalid: http://[::|http://[::
a set on missing: null
a text: hi|hi
area: https://ex.test/dir/z|https://ex.test|https:|||ex.test|ex.test||/dir/z|||https://ex.test/dir/z
a proto: true/true true/true true/true true/true
tpl content: true,#document-fragment,false,true,HTMLDocument,0,0
tpl doc shared: true
tpl doc props: about:blank,,,text/html,CSS1Compat,UTF-8
tpl parse: 0|2|P|<p>a</p><b>b</b>|<template id="t"><p>a</p><b>b</b></template>|true|0
tpl innerHTML set: 0|1|<i>x</i>|<template><i>x</i></template>
tpl clone: 1,false,0
tpl append: 1|0|
tpl nested: TEMPLATE,1,true
tpl adopt: false
click: PointerEvent,click,false,true,true,true,0,true,0,0,0,0,-1,,false,1,1,0,1,2,true
click order: clickc,doc
click recursion: 1
click disabled: 1
click cancel: undefined
PointerEvent: 3,2.5,4,0.5,10,-5,30,pen,true,0.25,7,5,true,1.3764423266254404,5.822604089275611,true
PointerEvent default: 0,1,1,0,0,0,0,"",false,0,0,1.5707963267948966,0,0,0,0
PointerEvent angles: 0.7853981633974483,0,45,57,1.0471975511965979,4.71238898038469
PointerEvent pressure buttons: 0,0.20000000298023224
PointerEvent bad: !TypeError|Failed to construct 'PointerEvent': Failed to read the 'coalescedEvents' property from 'PointerEventInit': Failed to convert value to 'PointerEvent'.
PointerEvent float: !TypeError|Failed to construct 'PointerEvent': Failed to read the 'pressure' property from 'PointerEventInit': The provided float value is non-finite.
createEvent pointer: !NotSupportedError|Failed to execute 'createEvent' on 'Document': The provided event type ('PointerEvent') is invalid.
InputEvent: a,true,insertText,,0,true
InputEvent default: ,false,"",
InputEvent bad: !TypeError|Failed to construct 'InputEvent': Failed to read the 'targetRanges' property from 'InputEventInit': Failed to convert value to 'StaticRange'.
InputEvent dt: !TypeError|Failed to construct 'InputEvent': Failed to read the 'dataTransfer' property from 'InputEventInit': Failed to convert value to 'DataTransfer'.
spellcheck: span=false i=true u=true a=false em=true q=true
impl doctype: html,html,-//W3C//DTD,sys,true,
impl doctype bad: !InvalidCharacterError|Failed to execute 'createDocumentType' on 'DOMImplementation': The provided doctype name ('a b') contains an invalid character.
impl doctype ns: a:b
impl html: HTMLDocument|<html><head><title>T&lt;</title></head><body></body></html>|T<|about:blank|text/html|CSS1Compat|UTF-8||html|2
impl html notitle: <html><head></head><body></body></html>|
impl html elements: HTMLAnchorElement|x|about:blank|true
impl doc: XMLDocument|application/xhtml+xml|<html xmlns="http://www.w3.org/1999/xhtml"></html>|1|about:blank|HTMLHtmlElement|A
impl doc svg: image/svg+xml|http://www.w3.org/2000/svg|svg
impl doc empty: application/xml|0|
impl doc dt: 2|true|true|true
impl doc bad: !NamespaceError|Failed to execute 'createDocument' on 'DOMImplementation': The namespace URI provided ('') is not valid for the qualified name provided ('a:b').
impl doc args: !TypeError|Failed to execute 'createDocument' on 'DOMImplementation': 2 arguments required, but only 1 present.
impl doc used dt: 2
script src: ""|https://ex.test/dir/s.js|s.js"####,
    );
}

/// Сообщение `IndexSizeError` у `volume` — число как Blink `ExceptionMessages::FormatNumber`.
#[test]
fn media_volume_message() {
    run(
        r####"(() => { const a=document.createElement('audio'); return [1.0000001, 1e21, -1e21, 1.5, -0.5, 1e20, -1.5e20, 123456789, -1.2345678e-7, -2.5e25, 1.7976931348623157e308].map(v => { try { a.volume=v; return 'ok' } catch(e) { return e.name+'|'+e.message.replace(/^.*: /,'') } }).join('\n') })()"####,
        "IndexSizeError|The volume provided (1) is outside the range [0, 1].
IndexSizeError|The volume provided (1e+21) is outside the range [0, 1].
IndexSizeError|The volume provided (-1e+21) is outside the range [0, 1].
IndexSizeError|The volume provided (1.5) is outside the range [0, 1].
IndexSizeError|The volume provided (-0.5) is outside the range [0, 1].
IndexSizeError|The volume provided (1.00000e+20) is outside the range [0, 1].
IndexSizeError|The volume provided (-1.5e+20) is outside the range [0, 1].
IndexSizeError|The volume provided (1.23457e+8) is outside the range [0, 1].
IndexSizeError|The volume provided (-1.23457e-7) is outside the range [0, 1].
IndexSizeError|The volume provided (-2.5e+25) is outside the range [0, 1].
IndexSizeError|The volume provided (1.7976931348623157e+308) is outside the range [0, 1].",
    );
}
