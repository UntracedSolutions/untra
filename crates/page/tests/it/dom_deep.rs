//! Глубокие деревья: клонирование, сравнение, сериализация (HTML и XML), `textContent`,
//! `normalize`, обходчики, диапазоны, перенос между документами — на дереве глубиной
//! 100000, собранном в цикле, без рекурсии по стеку (тест идёт на стеке 2 МБ). Ожидания
//! выведены из сценария Chrome 157 (тот же сценарий при глубине 5000: Chrome считает
//! `outerHTML` как 7·N+12, `innerHTML` как 7·N+1, XML как 7·N+49).
#![forbid(unsafe_code)]

use untra_page::{LoadOptions, Page};

const SCRIPT: &str = r####"(() => { const out=[]; const t=(n,f)=>{try{out.push(n+': '+f())}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
const d=document; const N=100000;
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
return out.join('\n')})()"####;

#[test]
fn deep_tree_operations() {
    let opts = LoadOptions { virtual_time: true, script_timeout: Some(std::time::Duration::from_secs(120)), ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(b"<!DOCTYPE html><html><head></head><body></body></html>", opts).expect("загрузка");
    let out = p.evaluate(SCRIPT).expect("сценарий");
    let n = 100000;
    let want = [
        format!("built: {}", n + 1),
        format!("clone: {},true,true", n + 1),
        "isEqual: true".to_string(),
        "isEqual diff: false".to_string(),
        format!("outerHTML: {}", 7 * n + 12),
        format!("innerHTML: {}", 7 * n + 1),
        format!("xml: {}", 7 * n + 49),
        "textContent: x".to_string(),
        format!("normalize: {}", n + 1),
        "contains: true,false,20,10,true,false".to_string(),
        format!("gebtn: {n}"),
        format!("walker: {n}"),
        "iterator: 1".to_string(),
        "append body: true,true".to_string(),
        "range text: x".to_string(),
        "range cca: true".to_string(),
        format!("remove: false,{}", n + 1),
        "textContent set: 1".to_string(),
        "adopt: true,true".to_string(),
    ];
    assert_eq!(out.lines().collect::<Vec<_>>(), want.iter().map(String::as_str).collect::<Vec<_>>());
}

/// `Range`: `cloneContents`/`extractContents`/`deleteContents`/`surroundContents` на дереве
/// глубиной 100000 (частично содержащиеся предки) без рекурсии. Ожидания — сценарий Chrome 157
/// при глубине 3000 (числа 3000 и 3001 заменены на 100000 и 100001).
#[test]
fn deep_range_operations() {
    let opts = LoadOptions { virtual_time: true, script_timeout: Some(std::time::Duration::from_secs(300)), ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(b"<!DOCTYPE html><html><head></head><body></body></html>", opts).expect("загрузка");
    let out = p.evaluate(r####"(() => { const out=[]; const t=(n,f)=>{try{out.push(n+': '+f())}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
const d=document; const N=100000;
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
return out.join('\n')})()"####).expect("сценарий");
    let want = r####"clone start: 3,100000,TAIL,cdef,100001,abcdef
extract start: 3,100000,TAIL,cdef,ab,1,X:1:DIV:1:true
delete start: ab,1,P,X:1:DIV:1:true
clone end: 1,100000,abc,100001
extract end: 1,100000,abc,def,3,100001,X:0:DIV:0:true
delete both: true,X:0:DIV:0:true
both deep: bcd1
two branches: 2,100001,100001,YZUV,YZUV,X,W,X:1:DIV:1:true,XW
surround deep: bc,100001
surround partial deep: !InvalidStateError|Failed to execute 'surroundContents' on 'Range': The Range has partially selected a non-Text node.
cca: true
toString: bcdef"####;
    assert_eq!(out.lines().collect::<Vec<_>>(), want.lines().collect::<Vec<_>>());
}
