//! Сценарии DOM с ожиданиями — вывод Chrome 157 (`./x chrome`): каждая строка —
//! `имя: результат` или `имя: !Ошибка|текст`.
#![forbid(unsafe_code)]

use untra_page::{LoadOptions, Page};

fn run(script: &str, expected: &str) {
    let opts = LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(
        b"<!DOCTYPE html><html><head><title>ref</title></head><body></body></html>",
        opts,
    )
    .expect("загрузка");
    let out = p.evaluate(script).expect("сценарий");
    let (got, want): (Vec<&str>, Vec<&str>) = (out.lines().collect(), expected.lines().collect());
    let bad: Vec<String> = got
        .iter()
        .zip(&want)
        .filter(|(g, w)| g != w)
        .map(|(g, w)| format!("  получено: {g}\n  Chrome:   {w}"))
        .collect();
    assert!(bad.is_empty() && got.len() == want.len(), "расхождения ({} из {}):\n{}", bad.len(), want.len(), bad.join("\n"));
}

#[test]
fn cross_document_move() {
    run(
        r####"(() => { const out=[]; const t=(n,f)=>{try{out.push(n+': '+f())}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
const d=document;
t('cross doc range',()=>{const a=d.createElement('div');a.innerHTML='<i></i><b></b><u></u>';d.body.appendChild(a);const r=d.createRange();r.setStart(a,2);r.setEnd(a,3);const it=d.createNodeIterator(a,1);it.nextNode();it.nextNode();it.nextNode();const o=new DOMParser().parseFromString('<p>','text/html');o.body.appendChild(a.firstChild);return [r.startOffset,r.endOffset,it.referenceNode.nodeName,it.pointerBeforeReferenceNode].join()});
t('cross doc deletes',()=>{const a=d.createElement('div');a.textContent='abcdef';const r=d.createRange();r.setStart(a.firstChild,4);r.setEnd(a.firstChild,6);const o=new DOMParser().parseFromString('<p>','text/html');o.body.appendChild(a.firstChild);r.deleteContents();r.extractContents();return [r.startContainer.nodeName,r.startOffset].join()});
t('adopt range',()=>{const a=d.createElement('div');a.innerHTML='<i></i><b></b>';const r=d.createRange();r.setStart(a,2);r.setEnd(a,2);const o=new DOMParser().parseFromString('<p>','text/html');o.adoptNode(a.firstChild);return [r.startOffset,a.childNodes.length].join()});
t('importNode keeps',()=>{const a=d.createElement('div');a.innerHTML='<i></i>';const o=new DOMParser().parseFromString('<p>','text/html');const c=o.importNode(a,true);return [c.ownerDocument===o,c.firstChild.ownerDocument===o,a.ownerDocument===d].join()});
return out.join('\n')})()"####,
        r####"cross doc range: 1,2,B,false
cross doc deletes: DIV,0
adopt range: 1,1
importNode keeps: true,true,true"####,
    );
}

#[test]
fn name_rules_table() {
    run(
        r####"(() => { const d=document;
const names=['a','A','a1','1a','-a','.a','a-','a.','a_','_a',':a','a:','a:b','a:b:c',':','::','@x','a@','a<b','a>b','a=b','a/b','a\\b','a b','a\tb','a\nb','a\0b','','é1','éa','☃','a☃','·a','a·','̀a','à','\ud800','a😀','😀','a"b',"a'b",'a&b','a;b','a,b','a(b','a[b','a{b','a!b','a#b','a$b','a%b','a*b','a+b','a?b','a^b','a|b','a~b','a`b','xml','xmlns','xmlns:a','xml:a','a b','a　b',' a','a b','\u0001','a\u007fb','a\u0080b','￾','a‍b'];
const ok=(f)=>{try{f();return 'Y'}catch(e){return e.name[0]}};
const rows=[];
for(const n of names){
  const cE=ok(()=>d.createElement(n));
  const sA=ok(()=>d.createElement('div').setAttribute(n,'v'));
  const cA=ok(()=>d.createAttribute(n));
  const tA=ok(()=>d.createElement('div').toggleAttribute(n));
  const cN=ok(()=>d.createElementNS('http://x/',n));
  const sN=ok(()=>d.createElement('div').setAttributeNS('http://x/',n,'v'));
  const cN0=ok(()=>d.createElementNS(null,n));
  const cNs=ok(()=>d.createElementNS('http://www.w3.org/2000/svg',n));
  rows.push(JSON.stringify(n)+' cE'+cE+' sA'+sA+' cA'+cA+' tA'+tA+' cN'+cN+' sN'+sN+' cN0'+cN0+' cNs'+cNs);
}
return rows.join('\n')})()"####,
        r####""a" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"A" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a1" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"1a" cEI sAY cAY tAY cNI sNY cN0I cNsI
"-a" cEI sAY cAY tAY cNI sNY cN0I cNsI
".a" cEI sAY cAY tAY cNI sNY cN0I cNsI
"a-" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a." cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a_" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"_a" cEY sAY cAY tAY cNY sNY cN0Y cNsY
":a" cEY sAY cAY tAY cNI sNI cN0I cNsI
"a:" cEY sAY cAY tAY cNI sNI cN0I cNsI
"a:b" cEY sAY cAY tAY cNY sNY cN0N cNsY
"a:b:c" cEY sAY cAY tAY cNY sNY cN0N cNsY
":" cEY sAY cAY tAY cNI sNI cN0I cNsI
"::" cEY sAY cAY tAY cNI sNI cN0I cNsI
"@x" cEI sAY cAY tAY cNI sNY cN0I cNsI
"a@" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a<b" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a>b" cEI sAI cAI tAI cNI sNI cN0I cNsI
"a=b" cEY sAI cAI tAI cNY sNI cN0Y cNsY
"a/b" cEI sAI cAI tAI cNI sNI cN0I cNsI
"a\\b" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a b" cEI sAI cAI tAI cNI sNI cN0I cNsI
"a\tb" cEI sAI cAI tAI cNI sNI cN0I cNsI
"a\nb" cEI sAI cAI tAI cNI sNI cN0I cNsI
"a\u0000b" cEI sAI cAI tAI cNI sNI cN0I cNsI
"" cEI sAI cAI tAI cNI sNI cN0I cNsI
"é1" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"éa" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"☃" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a☃" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"·a" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a·" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"̀a" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"à" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"\ud800" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a😀" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"😀" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a\"b" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a'b" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a&b" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a;b" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a,b" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a(b" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a[b" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a{b" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a!b" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a#b" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a$b" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a%b" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a*b" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a+b" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a?b" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a^b" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a|b" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a~b" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a`b" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"xml" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"xmlns" cEY sAY cAY tAY cNN sNN cN0N cNsN
"xmlns:a" cEY sAY cAY tAY cNN sNN cN0N cNsN
"xml:a" cEY sAY cAY tAY cNN sNN cN0N cNsN
"a b" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a　b" cEY sAY cAY tAY cNY sNY cN0Y cNsY
" a" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a b" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"\u0001" cEI sAY cAY tAY cNI sNY cN0I cNsI
"ab" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"ab" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"￾" cEY sAY cAY tAY cNY sNY cN0Y cNsY
"a‍b" cEY sAY cAY tAY cNY sNY cN0Y cNsY"####,
    );
}

#[test]
fn deep_semantics_5000() {
    run(
        r####"(() => { const out=[]; const t=(n,f)=>{try{out.push(n+': '+f())}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
const d=document; const N=5000;
const root=d.createElement('div'); let cur=root; for(let i=0;i<N;i++){const e=d.createElement('p'); cur.appendChild(e); cur=e;} cur.appendChild(d.createTextNode('x'));
const depth=n=>{let k=0;while(n=n.firstChild)k++;return k};
t('built',()=>depth(root));
t('clone',()=>{const c=root.cloneNode(true);return [depth(c),c!==root,c.firstChild!==root.firstChild].join()});
t('isEqual',()=>root.isEqualNode(root.cloneNode(true)));
t('isEqual diff',()=>{const c=root.cloneNode(true);let x=c;while(x.firstChild)x=x.firstChild;x.nodeValue='y';return root.isEqualNode(c)});
t('outerHTML',()=>root.outerHTML.length);
t('innerHTML',()=>root.innerHTML.length);
t('xml',()=>new XMLSerializer().serializeToString(root).length);
t('textContent',()=>root.textContent);
t('normalize',()=>{root.normalize();return depth(root)});
t('contains',()=>[root.contains(cur),cur.contains(root),root.compareDocumentPosition(cur),cur.compareDocumentPosition(root),cur.getRootNode()===root,cur.isConnected].join());
t('gebtn',()=>root.getElementsByTagName('p').length);
t('walker',()=>{const w=d.createTreeWalker(root,1);let n=0;while(w.nextNode())n++;return n});
t('iterator',()=>{const w=d.createNodeIterator(root,4);let n=0;while(w.nextNode())n++;return n});
t('append body',()=>{d.body.appendChild(root);return [root.isConnected,cur.isConnected].join()});
t('range text',()=>{const r=d.createRange();r.selectNodeContents(root);return r.toString()});
t('range cca',()=>{const r=d.createRange();r.setStart(cur.firstChild,0);r.setEnd(root,0);return r.commonAncestorContainer===root});
t('remove',()=>{root.remove();return [root.isConnected,depth(root)].join()});
t('textContent set',()=>{root.textContent='z';return root.childNodes.length});
t('adopt',()=>{const x=d.createElement('div');let c=x;for(let i=0;i<50000;i++){const e=d.createElement('i');c.appendChild(e);c=e}const o=new DOMParser().parseFromString('<p>','text/html');o.body.appendChild(x);return [x.ownerDocument===o,c.ownerDocument===o].join()});
return out.join('\n')})()"####,
        r####"built: 5001
clone: 5001,true,true
isEqual: true
isEqual diff: false
outerHTML: 35012
innerHTML: 35001
xml: 35049
textContent: x
normalize: 5001
contains: true,false,20,10,true,false
gebtn: 5000
walker: 5000
iterator: 1
append body: true,true
range text: x
range cca: true
remove: false,5001
textContent set: 1
adopt: true,true"####,
    );
}

#[test]
fn atob_btoa_report_error() {
    run(
        r####"(() => { const out=[]; const t=(n,f)=>{try{out.push(n+': '+JSON.stringify(f()))}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
t('btoa',()=>[btoa(''),btoa('a'),btoa('ab'),btoa('abc'),btoa('\xff\xfe\x00'),btoa(123),btoa(null),btoa(undefined),btoa({})]);
t('btoa wide',()=>btoa('Ā'));
t('btoa none',()=>btoa());
t('atob',()=>[atob(''),atob('YQ=='),atob('YQ'),atob('YWI='),atob('YWJj'),atob(' Y W J j '),atob('YW\nJj'),atob('//79'),atob(null)]);
t('atob bad',()=>atob('Y'));
t('atob bad2',()=>atob('YQ=a'));
t('atob bad3',()=>atob('Y!Q='));
t('atob bad4',()=>atob('YQ==='));
t('atob bad5',()=>atob('YQ=='+'='));
t('atob bad6',()=>atob('-_'));
t('atob wide',()=>atob('Ā'));
t('atob none',()=>atob());
t('atob pad mid',()=>atob('YQ==YQ=='));
t('atob 5',()=>atob('YWJjZA'));
t('atob 1pad',()=>atob('YWJjZA='));
t('atob nonpad',()=>atob('YQ=') );
t('lens',()=>[btoa.length,atob.length,reportError.length,btoa.name,typeof reportError]);
t('reportError',()=>{let got;const h=e=>{got=[e.message,e.error&&e.error.message,e.lineno,e.type,e.defaultPrevented];};window.addEventListener('error',h);const r=reportError(new Error('boom'));window.removeEventListener('error',h);return [r,got]});
t('reportError nonerror',()=>{let got;const h=e=>{got=[e.message,e.error];e.preventDefault()};window.addEventListener('error',h);reportError(5);window.removeEventListener('error',h);return got});
t('reportError none',()=>reportError());
return out.join('\n')})()"####,
        r####"btoa: ["","YQ==","YWI=","YWJj","//4A","MTIz","bnVsbA==","dW5kZWZpbmVk","W29iamVjdCBPYmplY3Rd"]
btoa wide: !InvalidCharacterError|Failed to execute 'btoa' on 'Window': The string to be encoded contains characters outside of the Latin1 range.
btoa none: !TypeError|Failed to execute 'btoa' on 'Window': 1 argument required, but only 0 present.
atob: ["","a","a","ab","abc","abc","abc","ÿþý","ée"]
atob bad: !InvalidCharacterError|Failed to execute 'atob' on 'Window': The string to be decoded is not correctly encoded.
atob bad2: !InvalidCharacterError|Failed to execute 'atob' on 'Window': The string to be decoded is not correctly encoded.
atob bad3: !InvalidCharacterError|Failed to execute 'atob' on 'Window': The string to be decoded is not correctly encoded.
atob bad4: !InvalidCharacterError|Failed to execute 'atob' on 'Window': The string to be decoded is not correctly encoded.
atob bad5: !InvalidCharacterError|Failed to execute 'atob' on 'Window': The string to be decoded is not correctly encoded.
atob bad6: !InvalidCharacterError|Failed to execute 'atob' on 'Window': The string to be decoded is not correctly encoded.
atob wide: !InvalidCharacterError|Failed to execute 'atob' on 'Window': The string to be decoded contains characters outside of the Latin1 range.
atob none: !TypeError|Failed to execute 'atob' on 'Window': 1 argument required, but only 0 present.
atob pad mid: !InvalidCharacterError|Failed to execute 'atob' on 'Window': The string to be decoded is not correctly encoded.
atob 5: "abcd"
atob 1pad: !InvalidCharacterError|Failed to execute 'atob' on 'Window': The string to be decoded is not correctly encoded.
atob nonpad: !InvalidCharacterError|Failed to execute 'atob' on 'Window': The string to be decoded is not correctly encoded.
lens: [1,1,1,"btoa","function"]
reportError: [null,["Uncaught Error: boom","boom",19,"error",false]]
reportError nonerror: ["Uncaught 5",5]
reportError none: !TypeError|Failed to execute 'reportError' on 'Window': 1 argument required, but only 0 present."####,
    );
}

#[test]
fn name_rules_non_letter_start() {
    run(
        r####"(() => { const d=document;
const names=['_a!',':a$','éa!','_a@b','_a-','_a.b','_a:b','_9','_a b','_a/','_a>','_a<','_a=','_a\\','_a"','_a\'','_a`','_a&','_a%','_a#','_a*','_a(','_a[','_a{','_a|','_a~','_a?','_a+','_a,','_a;','_a^','_a\u0080','_a·','_a☃','_a😀','_a\u0000',':','::',':-',':9',':_','é','é-','é.','é:','é_','é9','é!','☃!','☃-','😀!','😀a','a!','A!','z9!','_',':a:b','a:b!','-a','.a','9a','!a','@x','\u0001a',' a','a '];
const ok=(f)=>{try{f();return 'Y'}catch(e){return e.name[0]}};
const rows=[];
for(const n of names){ rows.push(JSON.stringify(n)+' cE'+ok(()=>d.createElement(n))+' cN'+ok(()=>d.createElementNS('http://x/',n))+' cN0'+ok(()=>d.createElementNS(null,n)))}
return rows.join('\n')})()"####,
        r####""_a!" cEI cNI cN0I
":a$" cEI cNI cN0I
"éa!" cEI cNI cN0I
"_a@b" cEI cNI cN0I
"_a-" cEY cNY cN0Y
"_a.b" cEY cNY cN0Y
"_a:b" cEY cNY cN0N
"_9" cEY cNY cN0Y
"_a b" cEI cNI cN0I
"_a/" cEI cNI cN0I
"_a>" cEI cNI cN0I
"_a<" cEI cNI cN0I
"_a=" cEI cNI cN0I
"_a\\" cEI cNI cN0I
"_a\"" cEI cNI cN0I
"_a'" cEI cNI cN0I
"_a`" cEI cNI cN0I
"_a&" cEI cNI cN0I
"_a%" cEI cNI cN0I
"_a#" cEI cNI cN0I
"_a*" cEI cNI cN0I
"_a(" cEI cNI cN0I
"_a[" cEI cNI cN0I
"_a{" cEI cNI cN0I
"_a|" cEI cNI cN0I
"_a~" cEI cNI cN0I
"_a?" cEI cNI cN0I
"_a+" cEI cNI cN0I
"_a," cEI cNI cN0I
"_a;" cEI cNI cN0I
"_a^" cEI cNI cN0I
"_a" cEY cNY cN0Y
"_a·" cEY cNY cN0Y
"_a☃" cEY cNY cN0Y
"_a😀" cEY cNY cN0Y
"_a\u0000" cEI cNI cN0I
":" cEY cNI cN0I
"::" cEY cNI cN0I
":-" cEY cNI cN0I
":9" cEY cNI cN0I
":_" cEY cNI cN0I
"é" cEY cNY cN0Y
"é-" cEY cNY cN0Y
"é." cEY cNY cN0Y
"é:" cEY cNI cN0I
"é_" cEY cNY cN0Y
"é9" cEY cNY cN0Y
"é!" cEI cNI cN0I
"☃!" cEI cNI cN0I
"☃-" cEY cNY cN0Y
"😀!" cEI cNI cN0I
"😀a" cEY cNY cN0Y
"a!" cEY cNY cN0Y
"A!" cEY cNY cN0Y
"z9!" cEY cNY cN0Y
"_" cEY cNY cN0Y
":a:b" cEY cNI cN0I
"a:b!" cEY cNY cN0N
"-a" cEI cNI cN0I
".a" cEI cNI cN0I
"9a" cEI cNI cN0I
"!a" cEI cNI cN0I
"@x" cEI cNI cN0I
"\u0001a" cEI cNI cN0I
" a" cEY cNY cN0Y
"a " cEY cNY cN0Y"####,
    );
}

#[test]
fn range_deep_3000() {
    run(
        r####"(() => { const out=[]; const t=(n,f)=>{try{out.push(n+': '+f())}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
const d=document; const N=3000;
const build=()=>{const root=d.createElement('div');let cur=root;for(let i=0;i<N;i++){const e=d.createElement('p');cur.appendChild(e);if(i%1000==0)cur.appendChild(d.createElement('s'));cur=e;}cur.appendChild(d.createTextNode('abcdef'));root.appendChild(d.createElement('tail'));return [root,cur.firstChild];};
const depth=n=>{let k=0;while(n=n.firstChild)k++;return k};
const R=r=>[r.startContainer.nodeName,r.startOffset,r.endContainer.nodeName,r.endOffset,r.collapsed].join(':');
t('clone start',()=>{const [root,tx]=build();const r=d.createRange();r.setStart(tx,2);r.setEnd(root,root.childNodes.length);const f=r.cloneContents();return [f.childNodes.length,depth(f.firstChild),f.lastChild.nodeName,f.textContent,depth(root),tx.data].join()});
t('extract start',()=>{const [root,tx]=build();const r=d.createRange();r.setStart(tx,2);r.setEnd(root,root.childNodes.length);const f=r.extractContents();return [f.childNodes.length,depth(f.firstChild),f.lastChild.nodeName,f.textContent,tx.data,root.childNodes.length,R(r).replace(/^[A-Z#a-z]+:/,'X:')].join()});
t('delete start',()=>{const [root,tx]=build();const r=d.createRange();r.setStart(tx,2);r.setEnd(root,root.childNodes.length);r.deleteContents();return [tx.data,root.childNodes.length,root.lastChild.nodeName,R(r).replace(/^[A-Z#a-z]+:/,'X:')].join()});
t('clone end',()=>{const [root,tx]=build();const r=d.createRange();r.setStart(root,0);r.setEnd(tx,3);const f=r.cloneContents();return [f.childNodes.length,depth(f.firstChild),f.textContent,depth(root)].join()});
t('extract end',()=>{const [root,tx]=build();const r=d.createRange();r.setStart(root,0);r.setEnd(tx,3);const f=r.extractContents();return [f.childNodes.length,depth(f.firstChild),f.textContent,tx.data,root.childNodes.length,depth(root),R(r).replace(/^[A-Z#a-z]+:/,'X:')].join()});
t('delete both',()=>{const [root,tx]=build();const p1=root.firstChild;const r=d.createRange();r.setStart(tx,1);r.setEnd(root,0);return [r.collapsed,R(r).replace(/^[A-Z#a-z]+:/,'X:')].join()});
t('both deep',()=>{const [root,tx]=build();const r=d.createRange();r.setStart(tx,1);r.setEnd(tx,4);const f=r.cloneContents();return f.textContent+f.childNodes.length});
t('two branches',()=>{const root=d.createElement('div');const a=d.createElement('a'),b=d.createElement('b');root.append(a,b);let x=a,y=b;for(let i=0;i<N;i++){const e=d.createElement('i'),g=d.createElement('i');x.appendChild(e);y.appendChild(g);x=e;y=g}x.append('XYZ');y.append('UVW');const r=d.createRange();r.setStart(x.firstChild,1);r.setEnd(y.firstChild,2);const f=r.cloneContents();const c=f.cloneNode(true);const r2=r.cloneRange();const g=r2.extractContents();return [f.childNodes.length,depth(f.firstChild),depth(f.lastChild),f.textContent,g.textContent,x.firstChild.data,y.firstChild.data,R(r2).replace(/^[A-Z#a-z]+:/,'X:'),root.textContent].join()});
t('surround deep',()=>{const [root,tx]=build();const r=d.createRange();r.setStart(tx,1);r.setEnd(tx,3);const e=d.createElement('em');r.surroundContents(e);return [e.textContent,depth(root)].join()});
t('surround partial deep',()=>{const [root,tx]=build();const r=d.createRange();r.setStart(tx,1);r.setEnd(root,1);r.surroundContents(d.createElement('em'))});
t('cca',()=>{const [root,tx]=build();const r=d.createRange();r.setStart(tx,1);r.setEnd(root,0);return r.commonAncestorContainer===root});
t('toString',()=>{const [root,tx]=build();const r=d.createRange();r.setStart(tx,1);r.setEnd(root,root.childNodes.length);return r.toString()});
return out.join('\n')})()"####,
        r####"clone start: 3,3000,TAIL,cdef,3001,abcdef
extract start: 3,3000,TAIL,cdef,ab,1,X:1:DIV:1:true
delete start: ab,1,P,X:1:DIV:1:true
clone end: 1,3000,abc,3001
extract end: 1,3000,abc,def,3,3001,X:0:DIV:0:true
delete both: true,X:0:DIV:0:true
both deep: bcd1
two branches: 2,3001,3001,YZUV,YZUV,X,W,X:1:DIV:1:true,XW
surround deep: bc,3001
surround partial deep: !InvalidStateError|Failed to execute 'surroundContents' on 'Range': The Range has partially selected a non-Text node.
cca: true
toString: bcdef"####,
    );
}

#[test]
fn filter_tonumber_and_unrelated_order() {
    run(
        r####"(() => { const out=[]; const d=document;
const mk=()=>{const a=d.createElement('div');a.innerHTML='<p id=p1></p><p id=p2></p>';return a};
const first=(v)=>{try{const w=d.createTreeWalker(mk(),1,()=>v);const n=w.nextNode();return n?n.id:'null'}catch(e){return '!'+e.name+'|'+e.message}};
const cases={
 valueOf:{valueOf(){return 1}}, str2:{toString(){return '2'},valueOf(){return 1}}, toStringOnly:{toString(){return '1'}},
 bom:'﻿1', ws:' 1 ', hex:'0x1', bigint:1n, sym:Symbol('s'), throwing:{valueOf(){throw new RangeError('vo')}}, objret:{valueOf(){return {}}, toString(){return {}}},
 nullo:Object.create(null), arr:[1], arr2:[1,2], emptystr:'', neg:-65535, big:131073, frac:1.9, inf:Infinity, nan:NaN, tru:true, fals:false, undef:undefined, nul:null, e1:'1e0', plus:'+1', bin:'0b1', oct:'0o1', dot:'1.', sp:'\n1\t', nbsp:' 1',
};
for(const k of Object.keys(cases)) out.push(k+': '+first(cases[k]));
const it=(v)=>{try{const w=d.createNodeIterator(mk(),1,()=>v);w.nextNode();const n=w.nextNode();return n?n.id:'null'}catch(e){return '!'+e.name+'|'+e.message}};
out.push('NI bigint: '+it(1n)); out.push('NI valueOf: '+it({valueOf(){return 3}})); out.push('NI one: '+it({valueOf(){return 1}}));
// compareDocumentPosition unrelated trees
const a=d.createElement('a'),b=d.createElement('b'),c=d.createElement('c'),e=d.createElement('e');
const ps=[a,b,c,e];const res=[];
for(const x of ps)for(const y of ps){if(x!==y){const p=x.compareDocumentPosition(y);res.push(p&6,p&1,p&32)}}
out.push('cmp flags: '+[...new Set(res)].sort().join());
let consistent=true;for(const x of ps)for(const y of ps){if(x!==y){const p=x.compareDocumentPosition(y),q=y.compareDocumentPosition(x);if(((p&6)===2)===((q&6)===2))consistent=false;}}
out.push('antisymmetric: '+consistent);
let trans=true;for(const x of ps)for(const y of ps)for(const z of ps){if(x!==y&&y!==z&&x!==z){const f=(u,v)=>(u.compareDocumentPosition(v)&4)!==0;if(f(x,y)&&f(y,z)&&!f(x,z))trans=false}}
out.push('transitive: '+trans);
const x1=d.createElement('x');const kid=d.createElement('k');x1.appendChild(kid);
out.push('subtree consistent: '+((a.compareDocumentPosition(x1)&6)===(a.compareDocumentPosition(kid)&6)));
const t1=d.createTextNode('t'),t2=d.createTextNode('u');out.push('text pair: '+[t1.compareDocumentPosition(t2)&1,(t1.compareDocumentPosition(t2)&6)!==(t2.compareDocumentPosition(t1)&6)]);
const at=d.createAttribute('x'),at2=d.createAttribute('y');out.push('attr pair: '+[at.compareDocumentPosition(at2)&1,(at.compareDocumentPosition(at2)&6)!==(at2.compareDocumentPosition(at)&6),at.compareDocumentPosition(a)&32]);
return out.join('\n')})()"####,
        r####"valueOf: p1
str2: p1
toStringOnly: p1
bom: p1
ws: p1
hex: p1
bigint: !TypeError|Failed to execute 'acceptNode' on 'NodeFilter': Failed to execute 'nextNode' on 'TreeWalker': Cannot convert a BigInt value to a number
sym: !TypeError|Failed to execute 'acceptNode' on 'NodeFilter': Failed to execute 'nextNode' on 'TreeWalker': Cannot convert a Symbol value to a number
throwing: !RangeError|Failed to execute 'acceptNode' on 'NodeFilter': vo
objret: !TypeError|Failed to execute 'acceptNode' on 'NodeFilter': Failed to execute 'nextNode' on 'TreeWalker': Cannot convert object to primitive value
nullo: !TypeError|Failed to execute 'acceptNode' on 'NodeFilter': Failed to execute 'nextNode' on 'TreeWalker': Cannot convert object to primitive value
arr: p1
arr2: null
emptystr: null
neg: p1
big: p1
frac: p1
inf: null
nan: null
tru: p1
fals: null
undef: null
nul: null
e1: p1
plus: p1
bin: p1
oct: p1
dot: p1
sp: p1
nbsp: p1
NI bigint: !TypeError|Failed to execute 'acceptNode' on 'NodeFilter': Failed to execute 'nextNode' on 'NodeIterator': Cannot convert a BigInt value to a number
NI valueOf: null
NI one: p1
cmp flags: 1,2,32,4
antisymmetric: true
transitive: true
subtree consistent: true
text pair: 1,true
attr pair: 1,true,32"####,
    );
}
