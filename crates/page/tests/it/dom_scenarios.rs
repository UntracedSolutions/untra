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
fn adjacent_import_data_slot_stringifier() {
    run(
        r####"(() => { const out=[]; const t=(n,f)=>{try{out.push(n+': '+f())}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
const d=document;
t('iae',()=>{const a=d.createElement('div');a.innerHTML='<p></p>';const p=a.firstChild;const r=[];for(const pos of ['beforebegin','afterbegin','beforeend','AFTEREND']){const e=d.createElement('i');r.push(p.insertAdjacentElement(pos,e)===e)}return r.join()+a.innerHTML});
t('iae bad',()=>d.createElement('p').insertAdjacentElement('zz',d.createElement('i')));
t('iae noparent',()=>d.createElement('p').insertAdjacentElement('beforebegin',d.createElement('i')));
t('iae noparent2',()=>d.createElement('p').insertAdjacentElement('afterend',d.createElement('i')));
t('iae notel',()=>d.createElement('p').insertAdjacentElement('afterbegin',d.createTextNode('i')));
t('iae doc parent',()=>d.documentElement.insertAdjacentElement('beforebegin',d.createElement('i')));
t('iat',()=>{const a=d.createElement('div');a.innerHTML='<p></p>';const p=a.firstChild;p.insertAdjacentText('beforebegin','1');p.insertAdjacentText('afterbegin','2');p.insertAdjacentText('beforeend','3');p.insertAdjacentText('afterend','4');return a.innerHTML});
t('iat bad',()=>d.createElement('p').insertAdjacentText('zz','x'));
t('iat noparent',()=>d.createElement('p').insertAdjacentText('beforebegin','x'));
t('iat doc',()=>d.documentElement.insertAdjacentText('beforebegin','x'));
t('import',()=>{const a=d.createElement('div');a.innerHTML='<p id=x>t</p>';const r=[d.importNode(a).innerHTML,d.importNode(a,true).innerHTML,d.importNode(a,{selfOnly:true}).innerHTML,d.importNode(a,{}).innerHTML,d.importNode(a,{selfOnly:false}).innerHTML,d.importNode(a,false).innerHTML,d.importNode(a,1).innerHTML];return r.join('|')});
t('import doc',()=>d.importNode(d));
t('import owner',()=>{const a=d.createElement('div');const c=d.importNode(a,true);return [c!==a,c.ownerDocument===d,c.parentNode].join()});
t('import attr',()=>{const a=d.createAttribute('x');a.value='1';const c=d.importNode(a);return c.name+c.value});
t('import frag',()=>{const f=d.createDocumentFragment();f.append('a');return d.importNode(f,true).childNodes.length});
t('import none',()=>d.importNode());
t('import 1',()=>d.importNode(d.createElement('a'),null).nodeName);
t('slot',()=>{const a=d.createElement('div');const r=[JSON.stringify(a.slot)];a.slot='x';r.push(a.getAttribute('slot'));a.setAttribute('slot','y');r.push(a.slot);return r.join()});
t('data',()=>{const x=d.createTextNode('ab');x.data='cd';const c=d.createComment('q');c.data=null;return [x.data,x.nodeValue,JSON.stringify(c.data),c.data.length,Object.getOwnPropertyDescriptor(CharacterData.prototype,'data').set.name].join()});
t('data undefined',()=>{const x=d.createTextNode('ab');x.data=undefined;return x.data});
t('classList str',()=>{const a=d.createElement('div');a.className=' a  b ';return [String(a.classList),a.classList+'',a.classList.toString(),a.classList.value,'x'+a.classList].join('|')});
t('classList toString desc',()=>{const f=DOMTokenList.prototype.toString;return [f.name,f.length,f.call(d.createElement('p').classList)===''].join()});
t('classList toString bad',()=>DOMTokenList.prototype.toString.call({}));
return out.join('\n')})()"####,
        r####"iae: true,true,true,true<i></i><p><i></i><i></i></p><i></i>
iae bad: !SyntaxError|Failed to execute 'insertAdjacentElement' on 'Element': The value provided ('zz') is not one of 'beforeBegin', 'afterBegin', 'beforeEnd', or 'afterEnd'.
iae noparent: null
iae noparent2: null
iae notel: !TypeError|Failed to execute 'insertAdjacentElement' on 'Element': parameter 2 is not of type 'Element'.
iae doc parent: !HierarchyRequestError|Failed to execute 'insertAdjacentElement' on 'Element': Only one element on document allowed.
iat: 1<p>23</p>4
iat bad: !SyntaxError|Failed to execute 'insertAdjacentText' on 'Element': The value provided ('zz') is not one of 'beforeBegin', 'afterBegin', 'beforeEnd', or 'afterEnd'.
iat noparent: undefined
iat doc: !HierarchyRequestError|Failed to execute 'insertAdjacentText' on 'Element': Nodes of type '#text' may not be inserted inside nodes of type '#document'.
import: |<p id="x">t</p>||<p id="x">t</p>|<p id="x">t</p>||<p id="x">t</p>
import doc: !NotSupportedError|Failed to execute 'importNode' on 'Document': The node provided is a document, which may not be imported.
import owner: true,true,
import attr: x1
import frag: 1
import none: !TypeError|Failed to execute 'importNode' on 'Document': 1 argument required, but only 0 present.
import 1: A
slot: "",x,y
data: cd,cd,"",0,set data
data undefined: undefined
classList str:  a  b | a  b | a  b | a  b |x a  b 
classList toString desc: toString,0,true
classList toString bad: !TypeError|Illegal invocation"####,
    );
}


#[test]
fn walker_iterator() {
    run(
        r####"(() => { const out=[]; const t=(n,f)=>{try{out.push(n+': '+f())}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
const d=document;
const mk=()=>{const a=d.createElement('div');a.innerHTML='<p id=p1><b id=b1>x</b><i id=i1></i></p><!--c-->t<p id=p2><u id=u1></u></p>';return a};
t('this fn',()=>{let th;const w=d.createTreeWalker(mk(),1,function(n){th=this;return 1});w.nextNode();return String(th===window)+typeof th});
t('this obj',()=>{let th;const o={acceptNode(n){th=this;return 1}};const w=d.createTreeWalker(mk(),1,o);w.nextNode();return th===o});
t('strict fn',()=>{let th='unset';const w=d.createTreeWalker(mk(),1,function(n){'use strict';th=this;return 1});w.nextNode();return String(th)});
t('arrow',()=>{const w=d.createTreeWalker(mk(),1,(n)=>1);return w.nextNode().id});
t('reentrant',()=>{const w=d.createTreeWalker(mk(),1,function(n){w.nextNode();return 1});return w.nextNode()});
t('reentrant it',()=>{const it=d.createNodeIterator(mk(),1,function(n){it.nextNode();return 1});return it.nextNode()});
t('reentrant other',()=>{const a=mk();const w2=d.createTreeWalker(a,1);const w=d.createTreeWalker(a,1,function(n){return w2.nextNode()?1:3});return w.nextNode().id});
t('throw',()=>{const w=d.createTreeWalker(mk(),1,function(n){throw new RangeError('boom')});return w.nextNode()});
t('throw then ok',()=>{let k=0;const w=d.createTreeWalker(mk(),1,function(n){if(k++==0)throw new Error('e');return 1});try{w.nextNode()}catch(e){}return w.nextNode().id});
t('obj no acceptNode',()=>{const w=d.createTreeWalker(mk(),1,{});return w.nextNode()});
t('obj noncallable',()=>{const w=d.createTreeWalker(mk(),1,{acceptNode:1});return w.nextNode()});
t('filter nonobj',()=>d.createTreeWalker(mk(),1,1));
t('filter undefined',()=>String(d.createTreeWalker(mk(),1,undefined).filter));
t('filter ret',()=>{const f=()=>0;const w=d.createTreeWalker(mk(),1,f);return [w.filter===f,w.nextNode()].join()});
t('result coerce',()=>{const r=[];for(const v of ['1',1.9,65537,-1,true,undefined,null,'x',3,2]){const w=d.createTreeWalker(mk(),1,()=>v);const n=w.nextNode();r.push(n?n.id:null)}return r.join()});
t('args',()=>{const w=d.createTreeWalker(mk());return [w.whatToShow,w.filter,w.root.nodeName,w.currentNode===w.root].join()});
t('args2',()=>{const w=d.createTreeWalker(mk(),0x1ffffffff);return w.whatToShow});
t('args3',()=>{const w=d.createTreeWalker(mk(),-1);return w.whatToShow});
t('args root',()=>d.createTreeWalker(null));
t('args noroot',()=>d.createTreeWalker());
t('args root 1',()=>d.createTreeWalker(1));
t('walk',()=>{const w=d.createTreeWalker(mk(),1);const r=[];let n;while(n=w.nextNode())r.push(n.id||n.nodeName);return r.join()});
t('walk text',()=>{const w=d.createTreeWalker(mk(),4|128);const r=[];let n;while(n=w.nextNode())r.push(n.nodeName);return r.join()});
t('walk back',()=>{const a=mk();const w=d.createTreeWalker(a,1);w.currentNode=a.lastChild;const r=[];let n;while(n=w.previousNode())r.push(n.id||n.nodeName);return r.join()});
t('walk reject',()=>{const w=d.createTreeWalker(mk(),1,n=>n.id=='p1'?2:1);const r=[];let n;while(n=w.nextNode())r.push(n.id);return r.join()});
t('walk skip',()=>{const w=d.createTreeWalker(mk(),1,n=>n.id=='p1'?3:1);const r=[];let n;while(n=w.nextNode())r.push(n.id);return r.join()});
t('firstChild etc',()=>{const a=mk();const w=d.createTreeWalker(a,1);const p=w.firstChild();const r=[p.id,w.nextSibling().id,w.previousSibling().id,w.lastChild().id,w.parentNode().id,w.parentNode()===a,w.parentNode(),w.currentNode.id];return r.join()});
t('sibling root',()=>{const a=mk();const w=d.createTreeWalker(a,1);return [w.nextSibling(),w.previousSibling(),w.parentNode()].join()});
t('currentNode set',()=>{const a=mk();const w=d.createTreeWalker(a,1);w.currentNode=d.body;return [w.currentNode.nodeName,w.nextNode()].join()});
t('currentNode outside',()=>{const a=mk();const w=d.createTreeWalker(a,1);w.currentNode=d.body;return [w.parentNode().nodeName, w.nextSibling()].join()});
t('doc walker',()=>{const w=d.createTreeWalker(d,0x1|0x200);const r=[];let n;while(n=w.nextNode())r.push(n.nodeName);return r.join()});
t('filter shown',()=>{const seen=[];const w=d.createTreeWalker(mk(),4,n=>{seen.push(n.nodeType);return 1});while(w.nextNode());return seen.join()});
t('proto',()=>[Object.prototype.toString.call(d.createTreeWalker(d)),Object.prototype.toString.call(d.createNodeIterator(d)),typeof NodeFilter,NodeFilter.FILTER_SKIP,NodeFilter.SHOW_ALL,NodeFilter.SHOW_TEXT].join());
t('NodeFilter new',()=>new NodeFilter());
t('NI',()=>{const a=mk();const it=d.createNodeIterator(a,1);const r=[];let n;while(n=it.nextNode())r.push(n.id||n.nodeName);r.push('|');while(n=it.previousNode())r.push(n.id||n.nodeName);return r.join()+[it.referenceNode.nodeName,it.pointerBeforeReferenceNode,it.root===a].join()});
t('NI init',()=>{const a=mk();const it=d.createNodeIterator(a);return [it.referenceNode===a,it.pointerBeforeReferenceNode,it.whatToShow,it.filter].join()});
t('NI first prev',()=>{const a=mk();const it=d.createNodeIterator(a);return String(it.previousNode())});
t('NI first next',()=>{const a=mk();const it=d.createNodeIterator(a);return it.nextNode()===a});
t('NI remove ref',()=>{const a=mk();const it=d.createNodeIterator(a,1);it.nextNode();it.nextNode();const p1=a.firstChild;it.nextNode();const b=a.querySelector?0:0;const ref=it.referenceNode;ref.remove();return [it.referenceNode.id||it.referenceNode.nodeName,it.pointerBeforeReferenceNode,it.nextNode()&&it.nextNode().id].join()});
t('NI remove ancestor',()=>{const a=mk();const it=d.createNodeIterator(a,1);it.nextNode();it.nextNode();it.nextNode();const p1=a.firstChild;p1.remove();return [it.referenceNode.nodeName,it.pointerBeforeReferenceNode,String(it.nextNode().id)].join()});
t('NI remove prev',()=>{const a=mk();const it=d.createNodeIterator(a,1);it.nextNode();it.nextNode();it.nextNode();it.nextNode();it.nextNode();const ref=it.referenceNode;const i1=a.firstChild.lastChild;i1.remove();return [it.referenceNode.id,it.pointerBeforeReferenceNode].join()});
t('NI remove ptr before',()=>{const a=mk();const it=d.createNodeIterator(a,1);it.nextNode();it.nextNode();it.previousNode();const r0=[it.referenceNode.nodeName,it.pointerBeforeReferenceNode];it.referenceNode.remove();return r0.join()+'|'+[it.referenceNode.id||it.referenceNode.nodeName,it.pointerBeforeReferenceNode].join()});
t('NI remove last',()=>{const a=mk();const it=d.createNodeIterator(a,1);let n;while(n=it.nextNode());const ref=it.referenceNode;a.lastChild.remove();return [it.referenceNode.id,it.pointerBeforeReferenceNode].join()});
t('NI detach',()=>{const it=d.createNodeIterator(d);it.detach();return typeof it.nextNode()});
t('NI move subtree',()=>{const a=mk();const it=d.createNodeIterator(a,1);it.nextNode();it.nextNode();const p1=it.referenceNode;a.appendChild(p1);return [it.referenceNode.id].join()});
t('NI doc other',()=>{const a=d.createElement('div');const it=d.createNodeIterator(a,1);a.innerHTML='<i></i>';return it.nextNode().nodeName+it.nextNode().nodeName+it.nextNode()});
return out.join('\n')})()"####,
        r####"this fn: trueobject
this obj: true
strict fn: undefined
arrow: p1
reentrant: !InvalidStateError|Failed to execute 'nextNode' on 'TreeWalker': Filter function can't be recursive
reentrant it: !InvalidStateError|Failed to execute 'nextNode' on 'NodeIterator': Filter function can't be recursive
reentrant other: p1
throw: !RangeError|boom
throw then ok: p1
obj no acceptNode: !TypeError|Failed to execute 'nextNode' on 'TreeWalker': Failed to execute 'acceptNode' on 'NodeFilter': The provided callback is not callable.
obj noncallable: !TypeError|Failed to execute 'nextNode' on 'TreeWalker': Failed to execute 'acceptNode' on 'NodeFilter': The provided callback is not callable.
filter nonobj: !TypeError|Failed to execute 'createTreeWalker' on 'Document': parameter 3 is not of type 'Object'.
filter undefined: null
filter ret: true,
result coerce: p1,p1,p1,,p1,,,,,
args: 4294967295,,DIV,true
args2: 4294967295
args3: 4294967295
args root: !TypeError|Failed to execute 'createTreeWalker' on 'Document': parameter 1 is not of type 'Node'.
args noroot: !TypeError|Failed to execute 'createTreeWalker' on 'Document': 1 argument required, but only 0 present.
args root 1: !TypeError|Failed to execute 'createTreeWalker' on 'Document': parameter 1 is not of type 'Node'.
walk: p1,b1,i1,p2,u1
walk text: #text,#comment,#text
walk back: i1,b1,p1,DIV
walk reject: p2,u1
walk skip: b1,i1,p2,u1
firstChild etc: p1,p2,p1,i1,p1,true,,
sibling root: ,,
currentNode set: BODY,
currentNode outside: HTML,
doc walker: html,HTML,HEAD,TITLE,BODY
filter shown: 3,3
proto: [object TreeWalker],[object NodeIterator],function,3,4294967295,4
NodeFilter new: !TypeError|NodeFilter is not a constructor
NI: DIV,p1,b1,i1,p2,u1,|,u1,p2,i1,b1,p1,DIVDIV,true,true
NI init: true,true,4294967295,
NI first prev: null
NI first next: true
NI remove ref: p1,false,p2
NI remove ancestor: DIV,false,p2
NI remove prev: p2,false
NI remove ptr before: P,true|#comment,true
NI remove last: ,false
NI detach: object
NI move subtree: 
NI doc other: DIVInull"####,
    );
}

#[test]
fn range_all() {
    run(
        r####"(() => { const out=[]; const t=(n,f)=>{try{out.push(n+': '+f())}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
const d=document;
const mk=()=>{const a=d.createElement('div');a.innerHTML='<p id=p1>hello <b id=b1>big</b> world</p><!--c--><p id=p2>second<i>x</i></p>tail';return a};
const R=(r)=>[r.startContainer.nodeName,r.startOffset,r.endContainer.nodeName,r.endOffset,r.collapsed].join(':');
t('ctor',()=>{const r=new Range();return R(r)+(r.startContainer===d)});
t('createRange',()=>{const r=d.createRange();return R(r)+[Object.prototype.toString.call(r),r.commonAncestorContainer===d].join()});
t('setStart doctype',()=>d.createRange().setStart(d.doctype,0));
t('setEnd doctype',()=>d.createRange().setEnd(d.doctype,0));
t('setStart big',()=>d.createRange().setStart(d.body,5));
t('setStart text',()=>{const a=mk();const r=d.createRange();r.setStart(a.firstChild.firstChild,3);return R(r)});
t('setStart null',()=>d.createRange().setStart(null,0));
t('setStart noargs',()=>d.createRange().setStart(d.body));
t('setStart neg',()=>{const r=d.createRange();r.setStart(d.body,-1);return R(r)});
t('collapse push end',()=>{const a=mk();const r=d.createRange();r.setStart(a,2);r.setEnd(a,3);r.setStart(a,3);const x=R(r);r.setEnd(a,1);return x+'|'+R(r)});
t('setEnd before start',()=>{const a=mk();const r=d.createRange();r.setStart(a,2);r.setEnd(a,1);return R(r)});
t('diff roots',()=>{const a=mk(),b=mk();const r=d.createRange();r.setStart(a,2);r.setEnd(a,3);r.setStart(b,1);return R(r)+(r.startContainer===b)});
t('setStartBefore',()=>{const a=mk();const r=d.createRange();r.setStartBefore(a.lastChild);r.setEndAfter(a.lastChild);return R(r)});
t('setStartBefore orphan',()=>d.createRange().setStartBefore(d.createElement('a')));
t('setStartAfter orphan',()=>d.createRange().setStartAfter(d.createElement('a')));
t('setEndBefore orphan',()=>d.createRange().setEndBefore(d.createElement('a')));
t('selectNode',()=>{const a=mk();const r=d.createRange();r.selectNode(a.firstChild);return R(r)+r.commonAncestorContainer.nodeName});
t('selectNode orphan',()=>d.createRange().selectNode(d.createElement('a')));
t('selectNode doc',()=>d.createRange().selectNode(d));
t('selectNodeContents',()=>{const a=mk();const r=d.createRange();r.selectNodeContents(a.firstChild);return R(r)});
t('selectNodeContents doctype',()=>d.createRange().selectNodeContents(d.doctype));
t('selectNodeContents text',()=>{const r=d.createRange();r.selectNodeContents(d.createTextNode('abc'));return R(r)});
t('collapse',()=>{const a=mk();const r=d.createRange();r.selectNodeContents(a);const x=[R(r)];r.collapse(true);x.push(R(r));r.selectNodeContents(a);r.collapse();x.push(R(r));r.selectNodeContents(a);r.collapse(false);x.push(R(r));return x.join('|')});
t('cbp',()=>{const a=mk();const r1=d.createRange(),r2=d.createRange();r1.setStart(a,1);r1.setEnd(a,3);r2.setStart(a,2);r2.setEnd(a,4);return [r1.compareBoundaryPoints(0,r2),r1.compareBoundaryPoints(1,r2),r1.compareBoundaryPoints(2,r2),r1.compareBoundaryPoints(3,r2),Range.START_TO_END,Range.END_TO_START].join()});
t('cbp bad',()=>d.createRange().compareBoundaryPoints(4,d.createRange()));
t('cbp wrongdoc',()=>{const r1=d.createRange(),r2=d.createRange();r1.setStart(mk(),0);r2.setStart(mk(),0);r2.setEnd(r2.startContainer,0);r1.setEnd(r1.startContainer,0);return r1.compareBoundaryPoints(0,r2)});
t('cbp notrange',()=>d.createRange().compareBoundaryPoints(0,{}));
t('comparePoint',()=>{const a=mk();const r=d.createRange();r.setStart(a,1);r.setEnd(a,3);return [r.comparePoint(a,0),r.comparePoint(a,1),r.comparePoint(a,2),r.comparePoint(a,3),r.comparePoint(a,4),r.comparePoint(a.firstChild,0),r.comparePoint(a.lastChild,1)].join()});
t('comparePoint err',()=>{const a=mk();const r=d.createRange();r.setStart(a,1);return [(()=>{try{return r.comparePoint(d.doctype,0)}catch(e){return e.name+'|'+e.message}})(),(()=>{try{return r.comparePoint(a,99)}catch(e){return e.name+'|'+e.message}})(),(()=>{try{return r.comparePoint(mk(),0)}catch(e){return e.name+'|'+e.message}})()].join('~')});
t('isPointInRange',()=>{const a=mk();const r=d.createRange();r.setStart(a,1);r.setEnd(a,3);return [r.isPointInRange(a,0),r.isPointInRange(a,1),r.isPointInRange(a,3),r.isPointInRange(a,4),r.isPointInRange(mk(),0)].join()});
t('isPointInRange err',()=>{const a=mk();return d.createRange().isPointInRange(a,99)});
t('isPointInRange doctype',()=>d.createRange().isPointInRange(d.doctype,0));
t('intersectsNode',()=>{const a=mk();const r=d.createRange();r.setStart(a,1);r.setEnd(a,3);return [r.intersectsNode(a.childNodes[0]),r.intersectsNode(a.childNodes[1]),r.intersectsNode(a.childNodes[2]),r.intersectsNode(a.childNodes[3]),r.intersectsNode(a),r.intersectsNode(mk()),r.intersectsNode(d.doctype)].join()});
t('toString',()=>{const a=mk();const r=d.createRange();r.setStart(a.firstChild.firstChild,3);r.setEnd(a.lastChild,2);return r.toString()});
t('toString same',()=>{const a=mk();const r=d.createRange();const t=a.firstChild.firstChild;r.setStart(t,1);r.setEnd(t,4);return r.toString()+'|'+String(r)+'|'+(r+'')});
t('toString empty',()=>JSON.stringify(d.createRange().toString()));
t('cloneContents',()=>{const a=mk();const r=d.createRange();r.setStart(a.firstChild.firstChild,3);r.setEnd(a.childNodes[2].firstChild,3);const f=r.cloneContents();const x=[f.childNodes.length,[...f.childNodes].map(n=>n.outerHTML||n.nodeValue).join('|')];return x.join('#')+'#'+a.innerHTML+'#'+R(r)});
t('cloneContents same text',()=>{const a=mk();const r=d.createRange();const t=a.lastChild;r.setStart(t,1);r.setEnd(t,3);const f=r.cloneContents();return f.textContent+f.childNodes.length+a.innerHTML.slice(-6)});
t('cloneContents collapsed',()=>d.createRange().cloneContents().childNodes.length);
t('cloneContents contained',()=>{const a=mk();const r=d.createRange();r.setStart(a,1);r.setEnd(a,3);const f=r.cloneContents();return [...f.childNodes].map(n=>n.outerHTML||n.nodeName+n.nodeValue).join('|')+(f.ownerDocument===d)+(f.firstChild!==a.childNodes[1])});
t('extractContents',()=>{const a=mk();const r=d.createRange();r.setStart(a.firstChild.firstChild,3);r.setEnd(a.childNodes[2].firstChild,3);const f=r.extractContents();return [[...f.childNodes].map(n=>n.outerHTML||n.nodeValue).join('|'),a.innerHTML,R(r)].join('#')});
t('extractContents same',()=>{const a=mk();const r=d.createRange();const t=a.lastChild;r.setStart(t,1);r.setEnd(t,3);const f=r.extractContents();return [f.textContent,a.innerHTML.slice(-8),R(r)].join('#')});
t('extractContents contained',()=>{const a=mk();const r=d.createRange();r.setStart(a,1);r.setEnd(a,3);const f=r.extractContents();return [[...f.childNodes].map(n=>n.outerHTML||n.nodeName).join('|'),a.innerHTML,R(r)].join('#')});
t('extract moves',()=>{const a=mk();const p=a.firstChild;const r=d.createRange();r.selectNode(p);const f=r.extractContents();return [f.firstChild===p,a.childNodes.length,R(r)].join()});
t('deleteContents',()=>{const a=mk();const r=d.createRange();r.setStart(a.firstChild.firstChild,3);r.setEnd(a.childNodes[2].firstChild,3);r.deleteContents();return [a.innerHTML,R(r)].join('#')});
t('deleteContents contained',()=>{const a=mk();const r=d.createRange();r.setStart(a,1);r.setEnd(a,3);r.deleteContents();return [a.innerHTML,R(r)].join('#')});
t('deleteContents text',()=>{const a=mk();const r=d.createRange();const t=a.lastChild;r.setStart(t,1);r.setEnd(t,3);r.deleteContents();return [a.lastChild.nodeValue,R(r)].join('#')});
t('cloneContents doctype',()=>{const r=d.createRange();r.setStart(d,0);r.setEnd(d,2);r.cloneContents()});
t('extract doctype',()=>{const r=d.createRange();r.setStart(d,0);r.setEnd(d,2);r.extractContents()});
t('deleteContents doctype',()=>{const r=d.createRange();r.setStart(d,0);r.setEnd(d,1);r.deleteContents();const x=d.childNodes.length;return x+'|'+R(r)});
t('text offset big',()=>d.createRange().setStart(d.createTextNode('abc'),5));
t('comment offset big',()=>d.createRange().setEnd(d.createComment('abc'),5));
t('selectNodeContents attr',()=>d.createRange().selectNodeContents(d.createAttribute('x')));
t('setStart attr',()=>d.createRange().setStart(d.createAttribute('x'),0));
t('isPoint big text',()=>d.createRange().isPointInRange(d.createTextNode('abc'),9));
t('comparePoint text big',()=>d.createRange().comparePoint(d.createTextNode('abc'),9));
t('insertNode',()=>{const a=mk();const r=d.createRange();r.setStart(a,1);r.setEnd(a,1);const n=d.createElement('hr');r.insertNode(n);return [a.innerHTML.slice(0,60),R(r)].join('#')});
t('insertNode text split',()=>{const a=mk();const t=a.lastChild;const r=d.createRange();r.setStart(t,2);r.setEnd(t,3);r.insertNode(d.createElement('hr'));return [a.innerHTML.slice(-30),R(r),a.childNodes.length].join('#')});
t('insertNode frag',()=>{const a=mk();const r=d.createRange();r.setStart(a,0);r.collapse(true);const f=d.createDocumentFragment();f.append('x',d.createElement('i'));r.insertNode(f);return [a.innerHTML.slice(0,30),R(r)].join('#')});
t('insertNode self',()=>{const a=mk();const r=d.createRange();r.setStart(a,0);r.insertNode(a)});
t('insertNode comment start',()=>{const a=mk();const r=d.createRange();r.setStart(a.childNodes[1],0);r.insertNode(d.createElement('i'))});
t('insertNode text orphan',()=>{const r=d.createRange();r.setStart(d.createTextNode('abc'),1);r.insertNode(d.createElement('i'))});
t('insertNode moves',()=>{const a=mk();const r=d.createRange();r.setStart(a,0);r.collapse(true);const p=a.lastChild;r.insertNode(p);return [a.firstChild===p,a.childNodes.length,R(r)].join()});
t('surround',()=>{const a=mk();const r=d.createRange();r.setStart(a.firstChild.firstChild,1);r.setEnd(a.firstChild.firstChild,4);const e=d.createElement('em');r.surroundContents(e);return [a.firstChild.innerHTML,R(r)].join('#')});
t('surround partial',()=>{const a=mk();const r=d.createRange();r.setStart(a.firstChild.firstChild,1);r.setEnd(a.lastChild,2);r.surroundContents(d.createElement('em'))});
t('surround doc',()=>{const a=mk();const r=d.createRange();r.selectNodeContents(a.firstChild);r.surroundContents(d.createDocumentFragment())});
t('surround doctype',()=>{const a=mk();const r=d.createRange();r.selectNodeContents(a.firstChild);r.surroundContents(d.doctype)});
t('surround children',()=>{const a=mk();const r=d.createRange();r.selectNodeContents(a.firstChild);const e=d.createElement('em');e.innerHTML='old';r.surroundContents(e);return a.firstChild.innerHTML});
t('cloneRange',()=>{const a=mk();const r=d.createRange();r.setStart(a,1);r.setEnd(a,3);const c=r.cloneRange();r.collapse();return [R(c),R(r),c!==r,typeof r.detach(),R(r)].join('|')});
t('cca',()=>{const a=mk();const r=d.createRange();r.setStart(a.firstChild.firstChild,1);r.setEnd(a.lastChild,2);return r.commonAncestorContainer===a});
t('live insert',()=>{const a=mk();const r=d.createRange();r.setStart(a,2);r.setEnd(a,3);a.insertBefore(d.createElement('x'),a.firstChild);const x=R(r);a.appendChild(d.createElement('y'));return x+'|'+R(r)});
t('live insert at',()=>{const a=mk();const r=d.createRange();r.setStart(a,1);r.setEnd(a,2);a.insertBefore(d.createElement('x'),a.childNodes[1]);return R(r)});
t('live remove',()=>{const a=mk();const r=d.createRange();r.setStart(a,2);r.setEnd(a,3);a.removeChild(a.firstChild);return R(r)});
t('live remove inside',()=>{const a=mk();const r=d.createRange();r.setStart(a.firstChild.firstChild,3);r.setEnd(a.lastChild,2);a.firstChild.remove();return R(r)+(r.startContainer===a)});
t('live remove end inside',()=>{const a=mk();const r=d.createRange();r.setStart(a,0);r.setEnd(a.childNodes[2].firstChild,2);a.childNodes[2].remove();return R(r)});
t('live data',()=>{const a=mk();const t=a.firstChild.firstChild;const r=d.createRange();r.setStart(t,2);r.setEnd(t,5);t.insertData(0,'XY');const x=R(r);t.deleteData(3,2);const y=R(r);t.replaceData(0,100,'q');return [x,y,R(r)].join('|')});
t('live data set',()=>{const t=d.createTextNode('abcdef');const r=d.createRange();r.setStart(t,2);r.setEnd(t,4);t.data='xy';return R(r)});
t('live data append',()=>{const t=d.createTextNode('abc');const r=d.createRange();r.setStart(t,3);r.setEnd(t,3);t.appendData('zz');return R(r)});
t('live split',()=>{const a=d.createElement('div');a.textContent='abcdef';const t=a.firstChild;const r=d.createRange();r.setStart(t,2);r.setEnd(t,5);const n=t.splitText(3);return R(r)+(r.endContainer===n)+(r.startContainer===t)});
t('live split parent',()=>{const a=d.createElement('div');a.textContent='abcdef';const t=a.firstChild;const r=d.createRange();r.setStart(a,1);r.setEnd(a,1);t.splitText(3);return R(r)});
t('live normalize',()=>{const a=d.createElement('div');a.append('ab','cd','ef');const r=d.createRange();r.setStart(a.childNodes[1],1);r.setEnd(a,3);a.normalize();return R(r)+a.childNodes.length});
t('live textContent',()=>{const a=mk();const r=d.createRange();r.setStart(a.firstChild.firstChild,3);r.setEnd(a,3);a.textContent='z';return R(r)});
t('live innerHTML',()=>{const a=mk();const r=d.createRange();r.setStart(a.firstChild.firstChild,3);r.setEnd(a,3);a.innerHTML='<p></p>';return R(r)});
t('live move',()=>{const a=mk();const b=mk();const r=d.createRange();r.setStart(a.firstChild,0);r.setEnd(a.firstChild,1);b.appendChild(a.firstChild);return R(r)});
t('live replaceChild',()=>{const a=mk();const r=d.createRange();r.setStart(a,2);r.setEnd(a,3);a.replaceChild(d.createElement('z'),a.childNodes[1]);return R(r)});
t('static',()=>{const a=mk();const r=new StaticRange({startContainer:a,startOffset:1,endContainer:a,endOffset:2});a.removeChild(a.firstChild);return [R(r),Object.prototype.toString.call(r),r instanceof AbstractRange,r instanceof Range].join()});
t('static err',()=>new StaticRange({startContainer:d.doctype,startOffset:0,endContainer:d,endOffset:0}));
t('static missing',()=>new StaticRange({startContainer:d,startOffset:0}));
t('static noarg',()=>new StaticRange());
t('static big',()=>{const r=new StaticRange({startContainer:d.body,startOffset:99,endContainer:d,endOffset:0});return R(r)});
t('static attr',()=>new StaticRange({startContainer:d.createAttribute('x'),startOffset:0,endContainer:d,endOffset:0}));
t('proto',()=>[Object.getPrototypeOf(Range.prototype)===AbstractRange.prototype,Object.getPrototypeOf(StaticRange.prototype)===AbstractRange.prototype,Object.getOwnPropertyNames(AbstractRange.prototype).join(),Range.END_TO_START,new Range().END_TO_START].join());
t('cCF',()=>{const a=mk();const r=d.createRange();r.selectNodeContents(a.firstChild);const f=r.createContextualFragment('<i>x</i>y');return [f.childNodes.length,f.firstChild.outerHTML,f.ownerDocument===d].join()});
t('cCF doc',()=>{const r=d.createRange();r.setStart(d,0);const f=r.createContextualFragment('<td>x</td>');return f.childNodes.length+f.textContent});
t('cCF text',()=>{const a=mk();const r=d.createRange();r.setStart(a.firstChild.firstChild,1);const f=r.createContextualFragment('<b>q</b>');return f.firstChild.outerHTML});
t('gbcr',()=>typeof d.createRange().getBoundingClientRect);
return out.join('\n')})()"####,
        r####"ctor: #document:0:#document:0:truetrue
createRange: #document:0:#document:0:true[object Range],true
setStart doctype: !InvalidNodeTypeError|Failed to execute 'setStart' on 'Range': The node provided is of type 'html'.
setEnd doctype: !InvalidNodeTypeError|Failed to execute 'setEnd' on 'Range': The node provided is of type 'html'.
setStart big: !IndexSizeError|Failed to execute 'setStart' on 'Range': There is no child at offset 5.
setStart text: #text:3:#text:3:true
setStart null: !TypeError|Failed to execute 'setStart' on 'Range': parameter 1 is not of type 'Node'.
setStart noargs: !TypeError|Failed to execute 'setStart' on 'Range': 2 arguments required, but only 1 present.
setStart neg: !IndexSizeError|Failed to execute 'setStart' on 'Range': The offset 4294967295 is invalid.
collapse push end: DIV:3:DIV:3:true|DIV:1:DIV:1:true
setEnd before start: DIV:1:DIV:1:true
diff roots: DIV:1:DIV:1:truetrue
setStartBefore: DIV:3:DIV:4:false
setStartBefore orphan: !InvalidNodeTypeError|Failed to execute 'setStartBefore' on 'Range': the given Node has no parent.
setStartAfter orphan: !InvalidNodeTypeError|Failed to execute 'setStartAfter' on 'Range': the given Node has no parent.
setEndBefore orphan: !InvalidNodeTypeError|Failed to execute 'setEndBefore' on 'Range': the given Node has no parent.
selectNode: DIV:0:DIV:1:falseDIV
selectNode orphan: !InvalidNodeTypeError|Failed to execute 'selectNode' on 'Range': the given Node has no parent.
selectNode doc: !InvalidNodeTypeError|Failed to execute 'selectNode' on 'Range': the given Node has no parent.
selectNodeContents: P:0:P:3:false
selectNodeContents doctype: !InvalidNodeTypeError|Failed to execute 'selectNodeContents' on 'Range': The node provided is of type 'html'.
selectNodeContents text: #text:0:#text:3:false
collapse: DIV:0:DIV:4:false|DIV:0:DIV:0:true|DIV:4:DIV:4:true|DIV:4:DIV:4:true
cbp: -1,1,-1,-1,1,3
cbp bad: !NotSupportedError|Failed to execute 'compareBoundaryPoints' on 'Range': The comparison method provided must be one of 'START_TO_START', 'START_TO_END', 'END_TO_END', or 'END_TO_START'.
cbp wrongdoc: !WrongDocumentError|Failed to execute 'compareBoundaryPoints' on 'Range': The source range is in a different document than this range.
cbp notrange: !TypeError|Failed to execute 'compareBoundaryPoints' on 'Range': parameter 2 is not of type 'Range'.
comparePoint: -1,0,0,0,1,-1,1
comparePoint err: WrongDocumentError|Failed to execute 'comparePoint' on 'Range': The node provided and the Range are not in the same tree.~IndexSizeError|Failed to execute 'comparePoint' on 'Range': There is no child at offset 99.~WrongDocumentError|Failed to execute 'comparePoint' on 'Range': The node provided and the Range are not in the same tree.
isPointInRange: false,true,true,false,false
isPointInRange err: false
isPointInRange doctype: !InvalidNodeTypeError|Failed to execute 'isPointInRange' on 'Range': The node provided is of type 'html'.
intersectsNode: false,true,true,false,true,false,false
toString: lo big worldsecondxta
toString same: ell|ell|ell
toString empty: ""
cloneContents: 3#<p id="p1">lo <b id="b1">big</b> world</p>|c|<p id="p2">sec</p>#<p id="p1">hello <b id="b1">big</b> world</p><!--c--><p id="p2">second<i>x</i></p>tail##text:3:#text:3:false
cloneContents same text: ai1p>tail
cloneContents collapsed: 0
cloneContents contained: #commentc|<p id="p2">second<i>x</i></p>truetrue
extractContents: <p id="p1">lo <b id="b1">big</b> world</p>|c|<p id="p2">sec</p>#<p id="p1">hel</p><p id="p2">ond<i>x</i></p>tail#DIV:1:DIV:1:true
extractContents same: ai#i></p>tl##text:1:#text:1:true
extractContents contained: #comment|<p id="p2">second<i>x</i></p>#<p id="p1">hello <b id="b1">big</b> world</p>tail#DIV:1:DIV:1:true
extract moves: true,3,DIV:0:DIV:0:true
deleteContents: <p id="p1">hel</p><p id="p2">ond<i>x</i></p>tail#DIV:1:DIV:1:true
deleteContents contained: <p id="p1">hello <b id="b1">big</b> world</p>tail#DIV:1:DIV:1:true
deleteContents text: tl##text:1:#text:1:true
cloneContents doctype: !HierarchyRequestError|Failed to execute 'cloneContents' on 'Range': Nodes of type 'html' may not be inserted inside nodes of type '#document-fragment'.
extract doctype: !HierarchyRequestError|Failed to execute 'extractContents' on 'Range': The Range contains a doctype node.
deleteContents doctype: 1|#document:0:#document:0:true
text offset big: !IndexSizeError|Failed to execute 'setStart' on 'Range': The offset 5 is larger than the node's length (3).
comment offset big: !IndexSizeError|Failed to execute 'setEnd' on 'Range': The offset 5 is larger than the node's length (3).
selectNodeContents attr: undefined
setStart attr: undefined
isPoint big text: false
comparePoint text big: !WrongDocumentError|Failed to execute 'comparePoint' on 'Range': The node provided and the Range are not in the same tree.
insertNode: <p id="p1">hello <b id="b1">big</b> world</p><hr><!--c--><p #DIV:1:DIV:2:false
insertNode text split: p2">second<i>x</i></p>ta<hr>il##text:2:#text:1:false#6
insertNode frag: x<i></i><p id="p1">hello <b id#DIV:0:DIV:2:false
insertNode self: !HierarchyRequestError|Failed to execute 'insertNode' on 'Range': Unable to insert a node into a Range starting from the node itself.
insertNode comment start: !HierarchyRequestError|Failed to execute 'insertNode' on 'Range': Nodes of type 'I' may not be inserted inside nodes of type '#comment'.
insertNode text orphan: !HierarchyRequestError|Failed to execute 'insertNode' on 'Range': This operation would split a text node, but there's no parent into which to insert.
insertNode moves: true,4,DIV:0:DIV:1:false
surround: h<em>ell</em>o <b id="b1">big</b> world#P:1:P:2:false
surround partial: !InvalidStateError|Failed to execute 'surroundContents' on 'Range': The Range has partially selected a non-Text node.
surround doc: !InvalidNodeTypeError|Failed to execute 'surroundContents' on 'Range': The node provided is of type '#document-fragment'.
surround doctype: !TypeError|Failed to execute 'surroundContents' on 'Range': parameter 1 is not of type 'Node'.
surround children: <em>hello <b id="b1">big</b> world</em>
cloneRange: DIV:1:DIV:3:false|DIV:3:DIV:3:true|true|undefined|DIV:3:DIV:3:true
cca: true
live insert: DIV:3:DIV:4:false|DIV:3:DIV:4:false
live insert at: DIV:1:DIV:3:false
live remove: DIV:1:DIV:2:false
live remove inside: DIV:0:#text:2:falsetrue
live remove end inside: DIV:0:DIV:2:false
live data: #text:4:#text:7:false|#text:3:#text:5:false|#text:0:#text:0:true
live data set: #text:0:#text:0:true
live data append: #text:3:#text:3:true
live split: #text:2:#text:2:falsetruetrue
live split parent: DIV:2:DIV:2:true
live normalize: #text:3:DIV:1:false1
live textContent: DIV:0:DIV:0:true
live innerHTML: DIV:0:DIV:0:true
live move: DIV:0:DIV:0:true
live replaceChild: DIV:1:DIV:3:false
static: DIV:1:DIV:2:false,[object StaticRange],true,false
static err: !TypeError|Failed to construct 'StaticRange': Failed to read the 'startContainer' property from 'StaticRangeInit': Failed to convert value to 'Node'.
static missing: !TypeError|Failed to construct 'StaticRange': Failed to read the 'endContainer' property from 'StaticRangeInit': Required member is undefined.
static noarg: !TypeError|Failed to construct 'StaticRange': 1 argument required, but only 0 present.
static big: BODY:99:#document:0:false
static attr: !InvalidNodeTypeError|Failed to construct 'StaticRange': Neither startContainer nor endContainer can be a DocumentType or Attribute node.
proto: false,false,startOffset,endOffset,collapsed,constructor,3,3
cCF: 2,<i>x</i>,true
cCF doc: 1x
cCF text: <b>q</b>
gbcr: function"####,
    );
}

#[test]
fn domparser_xmlserializer() {
    run(
        r####"(() => { const out=[]; const t=(n,f)=>{try{out.push(n+': '+f())}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
const d=document; const X=n=>new XMLSerializer().serializeToString(n);
const mk=h=>{const a=d.createElement('div');a.innerHTML=h;return a};
t('div',()=>X(d.createElement('div')));
t('nested',()=>X(mk('<p class=a id="x&y">t&amp;<b>q</b><br><img src=u><!--c--></p>')));
t('text',()=>X(d.createTextNode('a<b>&"\'>')));
t('comment',()=>X(d.createComment('c')));
t('attr',()=>X(mk('<p a="1&quot;<>&amp;\n\t">').firstChild));
t('frag',()=>{const f=d.createDocumentFragment();f.append(d.createElement('i'),'x');return X(f)});
t('doctype',()=>X(d.doctype));
t('svg',()=>{const s=d.createElementNS('http://www.w3.org/2000/svg','svg');s.appendChild(d.createElementNS('http://www.w3.org/2000/svg','rect'));return X(s)});
t('svg in div',()=>{const a=mk('');const s=d.createElementNS('http://www.w3.org/2000/svg','svg');a.appendChild(s);s.appendChild(d.createElement('p'));return X(a)});
t('prefix',()=>{const e=d.createElementNS('http://x/','a:b');e.setAttributeNS('http://y/','c:d','1');e.appendChild(d.createElementNS('http://x/','a:e'));return X(e)});
t('nons',()=>X(d.createElementNS(null,'foo')));
t('script',()=>X(mk('<script>a<b&&c</script><style>a>b{}</style>')));
t('doc',()=>X(new DOMParser().parseFromString('<!DOCTYPE html><title>t</title><p>x','text/html')));
t('xmlns attr',()=>{const e=d.createElement('div');e.setAttribute('xmlns','http://www.w3.org/1999/xhtml');return X(e)});
t('textarea',()=>X(mk('<textarea></textarea><input><p></p>')));
t('null',()=>X(null));
t('noarg',()=>X());
t('dp html',()=>{const x=new DOMParser().parseFromString('<p>a<p>b','text/html');return [x.documentElement.outerHTML,x.nodeName,x.readyState,x.body.childNodes.length,Object.prototype.toString.call(x),x.ownerDocument,x.childNodes.length].join('|')});
t('dp doctype',()=>{const x=new DOMParser().parseFromString('<!DOCTYPE html PUBLIC "-//W3C//DTD HTML 4.01//EN" "http://www.w3.org/TR/html4/strict.dtd"><b>','text/html');return [x.doctype.name,x.doctype.publicId,x.doctype.systemId].join('|')});
t('dp empty',()=>{const x=new DOMParser().parseFromString('','text/html');return x.documentElement.outerHTML});
t('dp bad type',()=>new DOMParser().parseFromString('x','text/plain'));
t('dp noargs',()=>new DOMParser().parseFromString());
t('dp one',()=>new DOMParser().parseFromString('x'));
t('dp script',()=>{window.__ran=0;const x=new DOMParser().parseFromString('<script>window.__ran=1</script><noscript><p>n</p></noscript>','text/html');return [window.__ran,x.body.innerHTML,x.documentElement.firstChild.innerHTML].join('|')});
t('dp nodes',()=>{const x=new DOMParser().parseFromString('<p id=a>x</p>','text/html');const p=x.getElementById('a');return [p.ownerDocument===x,p.ownerDocument===d,d.adoptNode(p).ownerDocument===d,x.getElementById('a'),d.importNode(x.body,true).nodeName].join()});
t('dp doc ctor',()=>[typeof DOMParser,DOMParser.length,typeof XMLSerializer,XMLSerializer.length].join());
t('dp tostring',()=>Object.prototype.toString.call(new DOMParser())+Object.prototype.toString.call(new XMLSerializer()));
return out.join('\n')})()"####,
        r####"div: <div xmlns="http://www.w3.org/1999/xhtml"></div>
nested: <div xmlns="http://www.w3.org/1999/xhtml"><p class="a" id="x&amp;y">t&amp;<b>q</b><br /><img src="u" /><!--c--></p></div>
text: a&lt;b&gt;&amp;"'&gt;
comment: <!--c-->
attr: <p xmlns="http://www.w3.org/1999/xhtml" a="1&quot;&lt;&gt;&amp;&#10;&#9;"></p>
frag: <i xmlns="http://www.w3.org/1999/xhtml"></i>x
doctype: <!DOCTYPE html>
svg: <svg xmlns="http://www.w3.org/2000/svg"><rect/></svg>
svg in div: <div xmlns="http://www.w3.org/1999/xhtml"><svg xmlns="http://www.w3.org/2000/svg"><p xmlns="http://www.w3.org/1999/xhtml"></p></svg></div>
prefix: <a:b xmlns:a="http://x/" xmlns:c="http://y/" c:d="1"><a:e/></a:b>
nons: <foo/>
script: <div xmlns="http://www.w3.org/1999/xhtml"><script>a&lt;b&amp;&amp;c</script><style>a&gt;b{}</style></div>
doc: <!DOCTYPE html><html xmlns="http://www.w3.org/1999/xhtml"><head><title>t</title></head><body><p>x</p></body></html>
xmlns attr: <div xmlns="http://www.w3.org/1999/xhtml"></div>
textarea: <div xmlns="http://www.w3.org/1999/xhtml"><textarea></textarea><input /><p></p></div>
null: !TypeError|Failed to execute 'serializeToString' on 'XMLSerializer': parameter 1 is not of type 'Node'.
noarg: !TypeError|Failed to execute 'serializeToString' on 'XMLSerializer': parameter 1 is not of type 'Node'.
dp html: <html><head></head><body><p>a</p><p>b</p></body></html>|#document|complete|2|[object HTMLDocument]||1
dp doctype: html|-//W3C//DTD HTML 4.01//EN|http://www.w3.org/TR/html4/strict.dtd
dp empty: <html><head></head><body></body></html>
dp bad type: !TypeError|Failed to execute 'parseFromString' on 'DOMParser': The provided value 'text/plain' is not a valid enum value of type SupportedType.
dp noargs: !TypeError|Failed to execute 'parseFromString' on 'DOMParser': 2 arguments required, but only 0 present.
dp one: !TypeError|Failed to execute 'parseFromString' on 'DOMParser': 2 arguments required, but only 1 present.
dp script: 0|<p>n</p>|<script>window.__ran=1</script><noscript></noscript>
dp nodes: true,false,true,,BODY
dp doc ctor: function,0,function,0
dp tostring: [object DOMParser][object XMLSerializer]"####,
    );
}

#[test]
fn create_event() {
    run(
        r####"(() => { const out=[]; const d=document;
const names=['Event','event','EVENT','Events','HTMLEvents','htmlevents','SVGEvents','svgevents','CustomEvent','customevent','HashChangeEvent','hashchangeevent','TouchEvent','ErrorEvent','PopStateEvent','PromiseRejectionEvent','PointerEvent','WheelEvent','AnimationEvent','ClipboardEvent','CloseEvent','Foo','','MutationEvent','MutationEvents','OverconstrainedErrorEvent','SecurityPolicyViolationEvent','ProgressEvent','PageTransitionEvent','InputEvent','BeforeInstallPromptEvent'];
for(const n of names){try{const e=d.createEvent(n);out.push(JSON.stringify(n)+' -> '+Object.prototype.toString.call(e)+' type='+JSON.stringify(e.type)+' bubbles='+e.bubbles+' trusted='+e.isTrusted)}catch(e){out.push(JSON.stringify(n)+' !'+e.name+'|'+e.message)}}
const t=(n,f)=>{try{out.push(n+': '+f())}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
t('uninit dispatch',()=>d.dispatchEvent(d.createEvent('Event')));
t('init then dispatch',()=>{const e=d.createEvent('Event');e.initEvent('zz',true,true);let got;d.addEventListener('zz',x=>got=[x===e,x.bubbles,x.cancelable,x.isTrusted,x.eventPhase].join(),{once:true});return d.dispatchEvent(e)+'|'+got});
t('custom',()=>{const e=d.createEvent('CustomEvent');e.initCustomEvent('c',false,true,{k:1});return [e.type,e.detail.k,e.cancelable].join()});
t('init after dispatch',()=>{const e=d.createEvent('Event');e.initEvent('a',false,false);d.dispatchEvent(e);e.initEvent('b',true,true);return e.type});
t('init during dispatch',()=>{const e=d.createEvent('Event');e.initEvent('a2',false,false);d.addEventListener('a2',()=>e.initEvent('b2',true,true),{once:true});d.dispatchEvent(e);return [e.type,e.bubbles].join()});
t('len',()=>[d.createEvent.length,d.createEvent.name].join());
t('noarg',()=>d.createEvent());
t('hashchange fields',()=>{const e=d.createEvent('HashChangeEvent');return [e.oldURL,e.newURL].join('|')});
t('timeStamp',()=>typeof d.createEvent('Event').timeStamp);
t('default',()=>{const e=d.createEvent('Event');return [e.type,e.cancelable,e.composed,e.defaultPrevented,e.eventPhase,e.target,e.srcElement,e.returnValue,e.cancelBubble].join()});
return out.join('\n')})()"####,
        r####""Event" -> [object Event] type="" bubbles=false trusted=false
"event" -> [object Event] type="" bubbles=false trusted=false
"EVENT" -> [object Event] type="" bubbles=false trusted=false
"Events" -> [object Event] type="" bubbles=false trusted=false
"HTMLEvents" -> [object Event] type="" bubbles=false trusted=false
"htmlevents" -> [object Event] type="" bubbles=false trusted=false
"SVGEvents" -> [object Event] type="" bubbles=false trusted=false
"svgevents" -> [object Event] type="" bubbles=false trusted=false
"CustomEvent" -> [object CustomEvent] type="" bubbles=false trusted=false
"customevent" -> [object CustomEvent] type="" bubbles=false trusted=false
"HashChangeEvent" -> [object HashChangeEvent] type="" bubbles=false trusted=false
"hashchangeevent" -> [object HashChangeEvent] type="" bubbles=false trusted=false
"TouchEvent" !NotSupportedError|Failed to execute 'createEvent' on 'Document': The provided event type ('TouchEvent') is invalid.
"ErrorEvent" !NotSupportedError|Failed to execute 'createEvent' on 'Document': The provided event type ('ErrorEvent') is invalid.
"PopStateEvent" !NotSupportedError|Failed to execute 'createEvent' on 'Document': The provided event type ('PopStateEvent') is invalid.
"PromiseRejectionEvent" !NotSupportedError|Failed to execute 'createEvent' on 'Document': The provided event type ('PromiseRejectionEvent') is invalid.
"PointerEvent" !NotSupportedError|Failed to execute 'createEvent' on 'Document': The provided event type ('PointerEvent') is invalid.
"WheelEvent" !NotSupportedError|Failed to execute 'createEvent' on 'Document': The provided event type ('WheelEvent') is invalid.
"AnimationEvent" !NotSupportedError|Failed to execute 'createEvent' on 'Document': The provided event type ('AnimationEvent') is invalid.
"ClipboardEvent" !NotSupportedError|Failed to execute 'createEvent' on 'Document': The provided event type ('ClipboardEvent') is invalid.
"CloseEvent" !NotSupportedError|Failed to execute 'createEvent' on 'Document': The provided event type ('CloseEvent') is invalid.
"Foo" !NotSupportedError|Failed to execute 'createEvent' on 'Document': The provided event type ('Foo') is invalid.
"" !NotSupportedError|Failed to execute 'createEvent' on 'Document': The provided event type ('') is invalid.
"MutationEvent" !NotSupportedError|Failed to execute 'createEvent' on 'Document': The provided event type ('MutationEvent') is invalid.
"MutationEvents" !NotSupportedError|Failed to execute 'createEvent' on 'Document': The provided event type ('MutationEvents') is invalid.
"OverconstrainedErrorEvent" !NotSupportedError|Failed to execute 'createEvent' on 'Document': The provided event type ('OverconstrainedErrorEvent') is invalid.
"SecurityPolicyViolationEvent" !NotSupportedError|Failed to execute 'createEvent' on 'Document': The provided event type ('SecurityPolicyViolationEvent') is invalid.
"ProgressEvent" !NotSupportedError|Failed to execute 'createEvent' on 'Document': The provided event type ('ProgressEvent') is invalid.
"PageTransitionEvent" !NotSupportedError|Failed to execute 'createEvent' on 'Document': The provided event type ('PageTransitionEvent') is invalid.
"InputEvent" !NotSupportedError|Failed to execute 'createEvent' on 'Document': The provided event type ('InputEvent') is invalid.
"BeforeInstallPromptEvent" !NotSupportedError|Failed to execute 'createEvent' on 'Document': The provided event type ('BeforeInstallPromptEvent') is invalid.
uninit dispatch: !InvalidStateError|Failed to execute 'dispatchEvent' on 'EventTarget': The event provided is uninitialized.
init then dispatch: true|true,true,true,false,2
custom: c,1,true
init after dispatch: b
init during dispatch: a2,false
len: 1,createEvent
noarg: !TypeError|Failed to execute 'createEvent' on 'Document': 1 argument required, but only 0 present.
hashchange fields: |
timeStamp: number
default: ,false,false,false,0,,,true,false"####,
    );
}

#[test]
fn structured_clone() {
    run(
        r####"(() => { const out=[]; const t=(n,f)=>{try{out.push(n+': '+f())}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
t('prims',()=>[structuredClone(1),structuredClone('s'),structuredClone(null),structuredClone(undefined),structuredClone(true),structuredClone(1n),structuredClone(-0)===0&&Object.is(structuredClone(-0),-0),structuredClone(NaN)].join());
t('obj',()=>{const o={a:1,b:[1,2,{c:3}],d:new Date(5),e:/x/gi,f:new Map([[1,2]]),g:new Set([1]),h:new Error('m'),u:undefined};const c=structuredClone(o);return [c!==o,JSON.stringify(c.b),c.d.getTime(),String(c.e),c.f.get(1),c.g.has(1),c.h.message,c.h instanceof Error,'u' in c,c.e.lastIndex].join()});
t('cycle',()=>{const o={};o.self=o;const c=structuredClone(o);return [c.self===c,c!==o].join()});
t('shared',()=>{const x={};const c=structuredClone({a:x,b:x});return c.a===c.b});
t('proto',()=>{class A{constructor(){this.x=1}get y(){return 2}}const c=structuredClone(new A());return [c.constructor===Object,c.x,c.y].join()});
t('fn',()=>structuredClone(function f(){}));
t('fn in obj',()=>structuredClone({a(){}}));
t('symbol',()=>structuredClone(Symbol('x')));
t('window',()=>structuredClone(window));
t('none',()=>structuredClone());
t('buf',()=>{const b=new Uint8Array([1,2,3]);const c=structuredClone(b);return [c!==b,c.join(),c.buffer!==b.buffer,Object.prototype.toString.call(c)].join()});
t('transfer obj',()=>structuredClone({}, {transfer:[{}]}));
t('transfer dup',()=>{const b=new ArrayBuffer(8);return structuredClone(b,{transfer:[b,b]})});
t('transfer notarray',()=>structuredClone(1,{transfer:5}));
t('transfer empty',()=>structuredClone({a:1},{transfer:[]}).a);
t('options null',()=>structuredClone(1,null));
t('options str',()=>structuredClone(1,'x'));
t('getter',()=>{const o={get a(){throw new RangeError('g')}};return structuredClone(o)});
t('dom exc',()=>{try{structuredClone(()=>1)}catch(e){return [e instanceof DOMException,e.name,e.code].join()}});
t('typed',()=>{const c=structuredClone([new Float64Array([1.5]),new DataView(new ArrayBuffer(2))]);return [c[0][0],c[1].byteLength].join()});
t('boxed',()=>{const c=structuredClone([new Number(1),new String('s'),new Boolean(false)]);return c.map(x=>typeof x+x).join()});
t('sparse',()=>{const a=[1,,3];const c=structuredClone(a);return [c.length,1 in c].join()});
t('len',()=>[structuredClone.length,structuredClone.name].join());
return out.join('\n')})()"####,
        r####"prims: 1,s,,,true,1,true,NaN
obj: true,[1,2,{"c":3}],5,/x/gi,2,true,m,true,true,0
cycle: true,true
shared: true
proto: true,1,
fn: !DataCloneError|Failed to execute 'structuredClone' on 'Window': function f(){} could not be cloned.
fn in obj: !DataCloneError|Failed to execute 'structuredClone' on 'Window': a(){} could not be cloned.
symbol: !DataCloneError|Failed to execute 'structuredClone' on 'Window': Symbol(x) could not be cloned.
window: !DataCloneError|Failed to execute 'structuredClone' on 'Window': #<Window> could not be cloned.
none: !TypeError|Failed to execute 'structuredClone' on 'Window': 1 argument required, but only 0 present.
buf: true,1,2,3,true,[object Uint8Array]
transfer obj: !DataCloneError|Failed to execute 'structuredClone' on 'Window': Value at index 0 does not have a transferable type.
transfer dup: !DataCloneError|Failed to execute 'structuredClone' on 'Window': ArrayBuffer at index 1 is a duplicate of an earlier ArrayBuffer.
transfer notarray: !TypeError|Failed to execute 'structuredClone' on 'Window': Failed to read the 'transfer' property from 'StructuredSerializeOptions': The provided value cannot be converted to a sequence.
transfer empty: 1
options null: 1
options str: !TypeError|Failed to execute 'structuredClone' on 'Window': The provided value is not of type 'StructuredSerializeOptions'.
getter: !RangeError|g
dom exc: true,DataCloneError,25
typed: 1.5,2
boxed: object1,objects,objectfalse
sparse: 3,false
len: 1,structuredClone"####,
    );
}

#[test]
fn reflected_attributes() {
    run(
        r####"(() => { const out=[]; const t=(n,f)=>{try{out.push(n+': '+JSON.stringify(f()))}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
const d=document; const mk=()=>d.createElement('div');
t('id',()=>{const e=mk();const r=[e.id];e.id='a';r.push(e.getAttribute('id'));e.id=null;r.push(e.getAttribute('id'));e.id=undefined;r.push(e.id);e.id=5;r.push(e.id);return r});
t('className',()=>{const e=mk();e.className=' a  b';return [e.className,e.getAttribute('class'),e.classList.length]});
t('slot',()=>{const e=mk();e.slot='s';return [e.slot,e.getAttribute('slot')]});
t('title',()=>{const e=mk();const r=[e.title];e.title='t';r.push(e.getAttribute('title'));e.title=null;r.push(e.title);return r});
t('lang',()=>{const e=mk();e.lang='en';return [e.lang,e.getAttribute('lang')]});
t('accessKey',()=>{const e=mk();e.accessKey='k';return [e.accessKey,e.getAttribute('accesskey')]});
t('inert',()=>{const e=mk();const r=[e.inert];e.inert=true;r.push(e.getAttribute('inert'),e.inert);e.inert=false;r.push(e.hasAttribute('inert'));e.setAttribute('inert','no');r.push(e.inert);return r});
t('inputMode',()=>{const e=mk();const r=[e.inputMode];e.inputMode='NUMERIC';r.push(e.inputMode,e.getAttribute('inputmode'));e.inputMode='zzz';r.push(e.inputMode,e.getAttribute('inputmode'));e.setAttribute('inputmode','TEL');r.push(e.inputMode);return r});
t('enterKeyHint',()=>{const e=mk();const r=[e.enterKeyHint];e.enterKeyHint='Go';r.push(e.enterKeyHint,e.getAttribute('enterkeyhint'));return r});
t('popover',()=>{const e=mk();const r=[e.popover];e.popover='';r.push(e.popover,e.getAttribute('popover'));e.popover='bad';r.push(e.popover);e.popover=null;r.push(e.popover,e.hasAttribute('popover'));e.setAttribute('popover','HINT');r.push(e.popover);return r});
t('aria',()=>{const e=mk();const r=[e.ariaLabel];e.ariaLabel='x';r.push(e.getAttribute('aria-label'),e.ariaLabel);e.ariaLabel=null;r.push(e.hasAttribute('aria-label'));e.ariaHidden='true';r.push(e.getAttribute('aria-hidden'));e.ariaSort='ascending';r.push(e.getAttribute('aria-sort'));e.ariaRoleDescription='r';r.push(e.getAttribute('aria-roledescription'));e.role='button';r.push(e.getAttribute('role'),e.role);return r});
t('virtualKeyboardPolicy',()=>{const e=mk();e.virtualKeyboardPolicy='MANUAL';return [e.virtualKeyboardPolicy,e.getAttribute('virtualkeyboardpolicy')]});
t('names',()=>[Object.getOwnPropertyDescriptor(Element.prototype,'id').get.name,Object.getOwnPropertyDescriptor(Element.prototype,'id').set.name,Object.getOwnPropertyDescriptor(HTMLElement.prototype,'title').get.length,Object.getOwnPropertyDescriptor(HTMLElement.prototype,'title').set.length]);
t('title bad this',()=>Object.getOwnPropertyDescriptor(HTMLElement.prototype,'title').get.call({}));
t('observer',()=>{const e=mk();const mo=new MutationObserver(()=>{});mo.observe(e,{attributes:true,attributeOldValue:true});e.id='a';e.id='b';e.className='c';e.title='t';e.slot='s';const r=mo.takeRecords().map(x=>x.attributeName+':'+x.oldValue);return r});
t('own',()=>{const e=mk();return [Object.getOwnPropertyNames(e).length,'id' in e,e.hasOwnProperty('id')]});
return out.join('\n')})()"####,
        r####"id: ["","a","null","undefined","5"]
className: [" a  b"," a  b",2]
slot: ["s","s"]
title: ["","t","null"]
lang: ["en","en"]
accessKey: ["k","k"]
inert: [false,"",true,false,true]
inputMode: ["","numeric","NUMERIC","","zzz","tel"]
enterKeyHint: ["","go","Go"]
popover: [null,"auto","","manual",null,false,"hint"]
aria: [null,"x","x",false,"true","ascending","r","button","button"]
virtualKeyboardPolicy: ["manual","MANUAL"]
names: ["get id","set id",0,1]
title bad this: !TypeError|Illegal invocation
observer: ["id:null","id:a","class:null","title:null","slot:null"]
own: [0,true,false]"####,
    );
}

#[test]
fn html_element_attributes() {
    run(
        r####"(() => { const out=[]; const t=(n,f)=>{try{out.push(n+': '+JSON.stringify(f()))}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
const d=document; const mk=(n='div')=>d.createElement(n);
t('dir',()=>{const e=mk();const r=[e.dir];for(const v of ['ltr','RTL','Auto','bad','']){e.dir=v;r.push(e.dir,e.getAttribute('dir'))}e.setAttribute('dir','AUTO');r.push(e.dir);return r});
t('dir null',()=>{const e=mk();e.dir=null;return [e.dir,e.getAttribute('dir')]});
t('hidden',()=>{const e=mk();const r=[e.hidden];e.hidden=true;r.push(e.hidden,e.getAttribute('hidden'));e.hidden=false;r.push(e.hidden,e.hasAttribute('hidden'));e.hidden='until-found';r.push(e.hidden,e.getAttribute('hidden'));e.hidden='UNTIL-FOUND';r.push(e.hidden);e.hidden='x';r.push(e.hidden,e.getAttribute('hidden'));e.hidden='';r.push(e.hidden,e.hasAttribute('hidden'));e.hidden=0;r.push(e.hidden,e.hasAttribute('hidden'));e.hidden=1;r.push(e.hidden,e.getAttribute('hidden'));e.hidden=null;r.push(e.hidden,e.hasAttribute('hidden'));e.hidden=undefined;r.push(e.hidden);e.setAttribute('hidden','until-found');r.push(e.hidden);e.setAttribute('hidden','Until-Found');r.push(e.hidden);e.setAttribute('hidden','');r.push(e.hidden);e.hidden=NaN;r.push(e.hidden);e.hidden={};r.push(e.hidden,e.getAttribute('hidden'));return r});
t('translate',()=>{const e=mk();const r=[e.translate];e.translate=false;r.push(e.translate,e.getAttribute('translate'));e.translate=true;r.push(e.translate,e.getAttribute('translate'));e.setAttribute('translate','');r.push(e.translate);e.setAttribute('translate','no');r.push(e.translate);e.setAttribute('translate','NO');r.push(e.translate);e.setAttribute('translate','x');r.push(e.translate);return r});
t('translate inherit',()=>{const p=mk(),c=mk();p.appendChild(c);p.setAttribute('translate','no');const r=[c.translate];c.setAttribute('translate','yes');r.push(c.translate);return r});
t('draggable',()=>{const e=mk();const r=[e.draggable];e.draggable=true;r.push(e.draggable,e.getAttribute('draggable'));e.draggable=false;r.push(e.draggable,e.getAttribute('draggable'));e.setAttribute('draggable','TRUE');r.push(e.draggable);e.setAttribute('draggable','auto');r.push(e.draggable);e.setAttribute('draggable','x');r.push(e.draggable);return r});
t('draggable el',()=>[mk('img').draggable,mk('a').draggable,(()=>{const a=mk('a');a.setAttribute('href','x');return a.draggable})(),mk('span').draggable]);
t('spellcheck',()=>{const e=mk();const r=[e.spellcheck];e.spellcheck=false;r.push(e.spellcheck,e.getAttribute('spellcheck'));e.spellcheck=true;r.push(e.spellcheck,e.getAttribute('spellcheck'));e.setAttribute('spellcheck','');r.push(e.spellcheck);e.setAttribute('spellcheck','x');r.push(e.spellcheck);e.setAttribute('spellcheck','FALSE');r.push(e.spellcheck);return r});
t('autocapitalize',()=>{const e=mk();const r=[e.autocapitalize];for(const v of ['none','off','sentences','on','words','characters','WORDS','bad','']){e.autocapitalize=v;r.push(e.autocapitalize,e.getAttribute('autocapitalize'))}return r});
t('tabIndex',()=>{const r=[];for(const n of ['div','a','button','input','select','textarea','span','iframe','area','img','body','summary','details','object','embed','video']){r.push(n+':'+mk(n).tabIndex)}const e=mk();e.tabIndex=5;r.push(e.tabIndex,e.getAttribute('tabindex'));e.tabIndex=-1;r.push(e.tabIndex);e.setAttribute('tabindex','abc');r.push(e.tabIndex);e.setAttribute('tabindex',' 3x');r.push(e.tabIndex);e.setAttribute('tabindex','1.9');r.push(e.tabIndex);e.setAttribute('tabindex','99999999999');r.push(e.tabIndex);e.tabIndex='7';r.push(e.tabIndex);e.tabIndex=2.7;r.push(e.getAttribute('tabindex'));e.tabIndex=NaN;r.push(e.getAttribute('tabindex'));const a=mk('a');a.setAttribute('href','x');r.push(a.tabIndex);a.setAttribute('tabindex','-5');r.push(a.tabIndex);return r});
t('nonce',()=>{const e=mk();const r=[e.nonce];e.nonce='abc';r.push(e.nonce,e.getAttribute('nonce'));e.setAttribute('nonce','xyz');r.push(e.nonce,e.getAttribute('nonce'));return r});
t('nonce parsed',()=>{const dv=d.createElement('div');dv.innerHTML='<script nonce="n1"></script><i nonce="q"></i>';return [dv.firstChild.nonce,dv.firstChild.getAttribute('nonce'),dv.lastChild.nonce,dv.lastChild.getAttribute('nonce')]});
t('descs',()=>['dir','hidden','translate','draggable','spellcheck','autocapitalize','tabIndex','nonce'].map(n=>{const o=HTMLElement.prototype;const ds=Object.getOwnPropertyDescriptor(o,n);return n+':'+(ds?typeof ds.get+typeof ds.set:'none')}));
t('observer',()=>{const e=mk();const mo=new MutationObserver(()=>{});mo.observe(e,{attributes:true,attributeOldValue:true});e.dir='rtl';e.hidden=true;e.translate=false;e.tabIndex=3;e.draggable=true;e.spellcheck=false;e.autocapitalize='words';return mo.takeRecords().map(x=>x.attributeName+':'+x.oldValue)});
return out.join('\n')})()"####,
        r####"dir: ["","ltr","ltr","rtl","RTL","auto","Auto","","bad","","","auto"]
dir null: ["","null"]
hidden: [false,true,"",false,false,"until-found","until-found","until-found",true,"",false,false,false,false,true,"",false,false,false,"until-found","until-found",true,false,true,""]
translate: [true,false,"no",true,"yes",true,false,false,true]
translate inherit: [false,true]
draggable: [false,true,"true",false,"false",true,false,false]
draggable el: [true,false,true,false]
spellcheck: [true,false,"false",true,"true",true,true,false]
autocapitalize: ["","none","none","none","off","sentences","sentences","sentences","on","words","words","characters","characters","words","WORDS","sentences","bad","",""]
tabIndex: ["div:-1","a:0","button:0","input:0","select:0","textarea:0","span:-1","iframe:0","area:0","img:-1","body:-1","summary:-1","details:-1","object:0","embed:-1","video:0",5,"5",-1,-1,3,1,-1,7,"2","0",0,-5]
nonce: ["","abc",null,"xyz","xyz"]
nonce parsed: ["n1","n1","q","q"]
descs: ["dir:functionfunction","hidden:functionfunction","translate:functionfunction","draggable:functionfunction","spellcheck:functionfunction","autocapitalize:functionfunction","tabIndex:functionfunction","nonce:functionfunction"]
observer: ["dir:null","hidden:null","translate:null","tabindex:null","draggable:null","spellcheck:null","autocapitalize:null"]"####,
    );
}

#[test]
fn document_properties() {
    run(
        r####"(() => { const out=[]; const t=(n,f)=>{try{out.push(n+': '+JSON.stringify(f()))}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
const d=document;
const nm=n=>n?n.nodeName.toLowerCase()+(n.id?'#'+n.id:''):null;
d.body.innerHTML='<form id=f1 name=fn><input name=i1></form><img id=im1 name=imn><a id=a1 href=x name=an>l</a><a id=a2 name=only>a</a><a id=a3 href=z>l</a><area id=ar1 href=y><area id=ar2><embed id=e1><object id=o1></object><script id=s1>1</script><form id=f2></form><img id=im2><div name=nm id=dn></div><span name=nm id=sn></span><input name=nm id=in><embed id=e2 name=nm>';
t('head',()=>[nm(d.head),d.head===d.documentElement.firstElementChild,Object.prototype.toString.call(d.head)]);
t('forms',()=>[[...d.forms].map(nm),d.forms===d.forms,Object.prototype.toString.call(d.forms),d.forms.fn===d.getElementById('f1'),d.forms.f2===d.getElementById('f2'),d.forms.length]);
t('images',()=>[[...d.images].map(nm),d.images.imn===d.getElementById('im1'),d.images.im2&&d.images.im2.id]);
t('links',()=>[[...d.links].map(nm),d.links.a1&&d.links.a1.id,'an' in d.links]);
t('anchors',()=>[[...d.anchors].map(nm),d.anchors.an&&d.anchors.an.id]);
t('embeds',()=>[[...d.embeds].map(nm),d.embeds===d.plugins,[...d.plugins].map(nm),Object.prototype.toString.call(d.plugins)]);
t('scripts',()=>[[...d.scripts].map(nm),d.scripts.length]);
t('live',()=>{const f=d.createElement('form');f.id='f3';d.body.appendChild(f);const r=[d.forms.length];f.remove();r.push(d.forms.length);const a=d.createElement('a');a.setAttribute('href','q');d.body.appendChild(a);r.push(d.links.length);a.removeAttribute('href');r.push(d.links.length);a.setAttribute('name','nn');r.push(d.anchors.length);a.remove();return r});
t('svg a',()=>{const s=d.createElementNS('http://www.w3.org/2000/svg','a');s.setAttribute('href','x');d.body.appendChild(s);const n=d.links.length;s.remove();return n});
t('getElementsByName',()=>{const l=d.getElementsByName('nm');return [[...l].map(nm),Object.prototype.toString.call(l),l===d.getElementsByName('nm'),l.length,d.getElementsByName('').length,d.getElementsByName().length]});
t('gebn live',()=>{const l=d.getElementsByName('zz');const e=d.createElement('p');e.setAttribute('name','zz');d.body.appendChild(e);const r=[l.length];e.remove();r.push(l.length);return r});
t('gebn case',()=>[d.getElementsByName('NM').length]);
t('defaultView',()=>[d.defaultView===window,d.defaultView===globalThis]);
t('dp view',()=>[new DOMParser().parseFromString('<p>','text/html').defaultView]);
t('compat',()=>[d.compatMode,new DOMParser().parseFromString('<p>','text/html').compatMode,new DOMParser().parseFromString('<!DOCTYPE html><p>','text/html').compatMode,new DOMParser().parseFromString('<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Transitional//EN" "x"><p>','text/html').compatMode,new DOMParser().parseFromString('<!DOCTYPE html PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN"><p>','text/html').compatMode,new DOMParser().parseFromString('<!DOCTYPE html PUBLIC "-//W3C//DTD HTML 4.01//EN" "http://www.w3.org/TR/html4/strict.dtd"><p>','text/html').compatMode]);
t('contentType',()=>[d.contentType,new DOMParser().parseFromString('<p>','text/html').contentType]);
t('visibility',()=>[d.hidden,d.visibilityState,new DOMParser().parseFromString('<p>','text/html').visibilityState,new DOMParser().parseFromString('<p>','text/html').hidden]);
t('activeElement',()=>[nm(d.activeElement),nm(new DOMParser().parseFromString('<p>','text/html').activeElement)]);
t('activeElement nobody',()=>{const x=new DOMParser().parseFromString('<p>','text/html');x.body.remove();const r=[nm(x.activeElement)];x.documentElement.remove();r.push(x.activeElement);return r});
t('dir',()=>{const r=[d.dir];d.dir='rtl';r.push(d.dir,d.documentElement.getAttribute('dir'),d.documentElement.dir);d.dir='';r.push(d.documentElement.getAttribute('dir'));d.documentElement.removeAttribute('dir');return r});
t('dir noroot',()=>{const x=new DOMParser().parseFromString('<p>','text/html');x.documentElement.remove();x.dir='rtl';return [x.dir]});
t('domain dp',()=>[new DOMParser().parseFromString('<p>','text/html').domain===d.domain]);
t('title',()=>{const r=[d.title];d.title='  a   b\n c ';r.push(d.title,d.querySelector&&0);const x=new DOMParser().parseFromString('<p>','text/html');x.title='t';r.push(x.title,x.head.innerHTML);return r});
t('title nohead',()=>{const x=new DOMParser().parseFromString('<p>','text/html');x.head.remove();x.title='t';return [x.title,x.documentElement.innerHTML]});
t('title dp',()=>{const x=new DOMParser().parseFromString('<title> x  y </title><p>','text/html');const r=[x.title];x.title='new';r.push(x.title,x.getElementsByTagName('title').length);return r});
t('title svg',()=>{const x=new DOMParser().parseFromString('<svg><title>st</title></svg><p>','text/html');return [x.title]});
t('props desc',()=>['head','scripts','forms','images','links','anchors','embeds','plugins','defaultView','characterSet','charset','inputEncoding','compatMode','contentType','hidden','visibilityState','activeElement','dir','domain'].map(n=>{const ds=Object.getOwnPropertyDescriptor(Document.prototype,n);return n+':'+(ds?(typeof ds.get)+(typeof ds.set):'none')}));
return out.join('\n')})()"####,
        r####"head: ["head",true,"[object HTMLHeadElement]"]
forms: [["form#f1","form#f2"],true,"[object HTMLCollection]",true,true,2]
images: [["img#im1","img#im2"],true,"im2"]
links: [["a#a1","a#a3","area#ar1"],"a1",true]
anchors: [["a#a1","a#a2"],"a1"]
embeds: [["embed#e1","embed#e2"],true,["embed#e1","embed#e2"],"[object HTMLCollection]"]
scripts: [["script#s1"],1]
live: [3,2,4,3,3]
svg a: 3
getElementsByName: !TypeError|Failed to execute 'getElementsByName' on 'Document': 1 argument required, but only 0 present.
gebn live: [1,0]
gebn case: [0]
defaultView: [true,true]
dp view: [null]
compat: ["CSS1Compat","BackCompat","CSS1Compat","CSS1Compat","BackCompat","CSS1Compat"]
contentType: ["text/html","text/html"]
visibility: [false,"visible","hidden",true]
activeElement: ["body","body"]
activeElement nobody: [null,null]
dir: ["","rtl","rtl","rtl",""]
dir noroot: [""]
domain dp: [true]
title: ["ref","a b c",0,"t","<title>t</title>"]
title nohead: ["","<body><p></p></body>"]
title dp: ["x y","new",1]
title svg: [""]
props desc: ["head:functionundefined","scripts:functionundefined","forms:functionundefined","images:functionundefined","links:functionundefined","anchors:functionundefined","embeds:functionundefined","plugins:functionundefined","defaultView:functionundefined","characterSet:functionundefined","charset:functionundefined","inputEncoding:functionundefined","compatMode:functionundefined","contentType:functionundefined","hidden:functionundefined","visibilityState:functionundefined","activeElement:functionundefined","dir:functionfunction","domain:functionfunction"]"####,
    );
}

#[test]
fn document_get_elements_by_name() {
    run(
        r####"(() => { const out=[]; const t=(n,f)=>{try{out.push(n+': '+JSON.stringify(f()))}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
const d=document; const nm=n=>n?n.nodeName.toLowerCase()+(n.id?'#'+n.id:''):null;
d.body.innerHTML='<div name=nm id=dn></div><span name=nm id=sn></span><input name=nm id=in><embed id=e2 name=nm><p name=NM id=up></p><svg><a name=nm id=sv></a></svg>';
t('gebn',()=>{const l=d.getElementsByName('nm');return [[...l].map(nm),Object.prototype.toString.call(l),l===d.getElementsByName('nm'),l.length,d.getElementsByName('').length,l.item(1)&&l.item(1).id,l[2].id,typeof l.forEach,typeof l.entries,l[9]]});
t('gebn case',()=>[d.getElementsByName('NM').length,d.getElementsByName('NM')[0].id]);
t('gebn doc order',()=>{const x=new DOMParser().parseFromString('<b name=q id=1></b><i name=q id=2></i>','text/html');return [...x.getElementsByName('q')].map(e=>e.id)});
t('own',()=>Object.getOwnPropertyNames(d.getElementsByName('nm')));
return out.join('\n')})()"####,
        r####"gebn: [["div#dn","span#sn","input#in","embed#e2"],"[object NodeList]",true,4,0,"sn","in","function","function",null]
gebn case: [1,"up"]
gebn doc order: ["1","2"]
own: ["0","1","2","3"]"####,
    );
}

#[test]
fn selectors_all() {
    run(
        r####"(() => { const out=[]; const d=document;
d.body.innerHTML='<div id=root class="a b" data-x="1"><p id=p1 class="Foo bar" lang=en-US>t<b id=b1></b><i id=i1 class=bar></i></p><p id=p2 title="Hello World" data-v="a-b"><span id=s1 class="x y"></span><span id=s2></span><em id=e1>e</em></p><ul id=ul><li id=l1>1</li><li id=l2 class=sel>2</li><li id=l3>3</li><li id=l4>4</li></ul><input id=in1 type=checkbox checked><input id=in2 type=TEXT disabled><input id=in3 required><button id=bt>b</button><a id=a1 href=x>l</a><a id=a2>n</a><svg id=sv><circle id=ci /></svg><div id=empty></div><div id=ws> </div><p id=p3 data-q="a b" class="  c1   c2 "></p><section id=sec dir=rtl><div id=in_rtl></div></section><label id=lb for=in1>l</label><select id=sl><option id=o1 selected>1</option><option id=o2>2</option></select><textarea id=ta></textarea><div id=ce contenteditable>x</div></div>';
const id=n=>n.id||n.nodeName;
const q=(s,r=d)=>{try{return [...r.querySelectorAll(s)].map(id).join(',')}catch(e){return '!'+e.name+'|'+e.message}};
const sels=['p','P','div#root','#root','.a','.A','.a.b','.b.a','[data-x]','[data-x="1"]','[data-x=1]','[data-X]','[DATA-x="1"]','[data-x="1" i]','[data-x="1" s]','[title~="Hello"]','[title|="Hello"]','[title^="Hel"]','[title$="rld"]','[title*="o W"]','[title^=""]','[type=text]','[type=TEXT]','[type="TEXT" s]','[class="a b"]','[class~="bar"]','p > b','p b','p + p','b ~ i','p ~ ul','div p','div > p','div > * > b','*','* > #p1','p:first-child','p:last-child','li:nth-child(2)','li:nth-child(odd)','li:nth-child(even)','li:nth-child(2n+1)','li:nth-child(-n+2)','li:nth-last-child(1)','li:nth-of-type(3)','li:nth-child(2 of .sel)','li:nth-child(1 of li:not(.sel))','li:only-child','b:only-child','p:only-of-type','ul:empty','#empty:empty','#ws:empty','p:not(.bar)','p:not(#p1, #p2)',':not(div)','li:is(.sel, :first-child)','li:where(.sel)',':is()','p:has(b)','p:has(> span)','p:has(+ ul)','div:has(> p > b)','li:has(~ li.sel)',':has(.nothing)',':root','html:root',':root > body','body:root','input:checked','input:disabled','input:enabled','input:required','input:optional','input:read-only','input:read-write','textarea:read-write','#ce:read-write','p:read-only','a:link','a:any-link','a:visited','a:hover','a:focus','a:active','a:target',':defined','p:lang(en)','p:lang(en-US)','p:lang(de)',':lang("en")','section:dir(rtl)','#in_rtl:dir(rtl)','#p1:dir(ltr)','circle','svg circle','svg|circle','*|circle','|circle','CIRCLE','svg > circle','option:checked','option:disabled','::before','p::before','p::after','p::first-line','p::marker',':before','p:first-line','::selection','::foo','p::foo',':foo','p:hover:foo','','  ',',','p,','p,,b','p, b','p , b ',' p','p ','p>b','p>>b','p b >','> p','+ p','~ p','#1a','#\\31 a','.1a','#-','#--a','.-a','[1a]','[a b]','[a=b c]','[a="b" x]','[a=b i]','[a=b I]','[a|=b]','[|a=b]','[*|a=b]','[a*=""]','[a~=""]','[a~="b c"]','p:nth-child()','p:nth-child(foo)','p:nth-child(2n+)','li:nth-child(n)','li:nth-child(0)','li:nth-child(+2)','li:nth-child( 2 )','li:nth-child(2n + 1)','li:nth-child(-2n+3)','li:nth-child(2 of)','p:not()','p:not(p p)','p:not(:not(p))','p:is(p b)','p:is(,)','p:is(:foo)','p:where(:foo, p)','p:has()','p:has(:foo)','p:has(> )','a:not(:hover)','a:is(:hover, :link)','\\3A','\\:','div\\:x','#a\\:b','[data\\-x]','p\\','.\\','#\\','\\31','p.Foo','p.foo','.Foo.bar','.bar.Foo','div.a > p.Foo','&','& p','p &',':scope',':scope > p','div:scope','html:scope','*|*','|*','svg|*','xlink|a','[xlink|href]','p!','p@','p$','p%','p^','p{','p}','p[','p]','p(','p)','p\\n','p/**/b','p/*x*/','/**/p','p /**/ b','<!-- p','p -->','p <!-- b','@media','p;','p:','p::','::','::before:hover','::before::after','p:not(::before)','p:is(::before)','p:has(::before)','li:first-child:last-child','li:nth-child(2):nth-child(3)','ul > li:nth-child(2n):not(.sel)','ul li ~ li + li','input[type=checkbox]:checked + input','h1','H1','section[dir=RTL]','section[dir=RTL i]','[dir]','[DIR]','a[href]','a[href=""]','a:not([href])','em','EM','ul li:nth-child(n+3)','ul li:nth-child(-n+2)','ul li:nth-last-of-type(2)','ul > :first-child','ul > :last-child','ul > :nth-child(2)','p:first-of-type','p:last-of-type','span:nth-of-type(2)','span:only-of-type','b:only-of-type','div:only-child'];
for(const s of sels) out.push(JSON.stringify(s)+' => '+q(s));
const R=d.getElementById('p2');
const qe=(s)=>q(s,R);
for(const s of ['span','p span','#p2 span','div span','em',':scope > span',':scope span','span:first-child','* > span','body span',':scope','> span','+ ul','span ~ em','span + span','p:has(em)','div > :scope','div :scope']) out.push('EL '+JSON.stringify(s)+' => '+qe(s));
for(const s of ['p','#p2','div p','p#p2.nope','[title]','span','#root > p','p:not(.x)','p:has(span)',':scope','*|p','p, span',':hover',':is(p)','::before','p::before','']) { let r; try{r=R.matches(s)}catch(e){r='!'+e.name+'|'+e.message} out.push('MATCHES '+JSON.stringify(s)+' => '+r); }
for(const s of ['p','#root','div','div.a','body','html','span','*','p:has(em)',':scope','#p2','.nope','p, div','','>','::before']) { let r; try{const c=d.getElementById('s1').closest(s);r=c&&id(c)}catch(e){r='!'+e.name+'|'+e.message} out.push('CLOSEST '+JSON.stringify(s)+' => '+r); }
out.push('webkit: '+[R.webkitMatchesSelector('p'),R.webkitMatchesSelector('div')].join());
let r; try{R.webkitMatchesSelector('')}catch(e){r=e.message} out.push('webkit err: '+r);
const f=d.createDocumentFragment();const fp=d.createElement('p');fp.id='fp';fp.innerHTML='<b id=fb></b><i></i>';f.append(fp,d.createElement('div'));
out.push('FRAG '+[[...f.querySelectorAll('p, b, div')].map(id).join(),f.querySelector('b').id,f.querySelector('nothing'),[...f.querySelectorAll(':scope > p')].map(id).join(),[...f.querySelectorAll(':root')].map(id).join(),[...f.querySelectorAll('p:first-child')].map(id).join()].join('|'));
const det=d.createElement('div');det.innerHTML='<p id=dp><b id=db></b></p>';
out.push('DETACHED '+[[...det.querySelectorAll('p b')].map(id).join(),det.querySelector('b').id,det.querySelector(':scope > p').id,det.firstChild.matches(':root'),det.matches(':root'),[...det.querySelectorAll('div p')].map(id).join(),det.querySelector('div p').id].join('|'));
out.push('DOC '+[d.querySelector('html').nodeName,d.querySelector(':root').nodeName,d.querySelector(':scope').nodeName,d.querySelectorAll('*').length>10,Object.prototype.toString.call(d.querySelectorAll('p')),d.querySelectorAll('p')===d.querySelectorAll('p'),d.querySelectorAll('nope').length,d.querySelector('nope')].join('|'));
const sl=d.querySelectorAll('p');d.body.appendChild(d.createElement('p'));out.push('STATIC '+[sl.length,d.querySelectorAll('p').length,typeof sl.forEach,typeof sl.entries].join());
out.push('ARGS '+[(()=>{try{d.querySelector()}catch(e){return e.name+'|'+e.message}})(),(()=>{try{return d.querySelector(null)}catch(e){return e.name+'|'+e.message}})(),(()=>{try{return d.querySelector(undefined)}catch(e){return e.name+'|'+e.message}})(),(()=>{try{return d.querySelector(1)}catch(e){return e.name+'|'+e.message}})(),(()=>{try{return d.querySelector({toString(){return 'p'}}).id}catch(e){return e.name+'|'+e.message}})()].join(' ~ '));
out.push('ERRTEXT '+[(()=>{try{R.querySelector('::foo')}catch(e){return e.message}})(),(()=>{try{R.querySelectorAll('')}catch(e){return e.message}})(),(()=>{try{R.matches('p:')}catch(e){return e.message}})(),(()=>{try{R.closest('[')}catch(e){return e.message}})(),(()=>{try{f.querySelector('!')}catch(e){return e.message}})(),(()=>{try{d.querySelectorAll('!')}catch(e){return e.message}})(),(()=>{try{R.querySelectorAll('p','q');return 'ok'}catch(e){return e.message}})()].join(' ~ '));
out.push('QUIRKS '+(()=>{const x=new DOMParser().parseFromString('<p id=P1 class=Foo>a</p>','text/html');const y=new DOMParser().parseFromString('<!DOCTYPE html><p id=P1 class=Foo>a</p>','text/html');return [x.compatMode,x.querySelectorAll('#p1').length,x.querySelectorAll('.foo').length,x.querySelectorAll('p.FOO').length,y.compatMode,y.querySelectorAll('#p1').length,y.querySelectorAll('.foo').length].join()})());
out.push('PROTO '+[Object.getOwnPropertyNames(Element.prototype).filter(n=>/query|matches|closest|Matches/.test(n)).join(),Object.getOwnPropertyNames(Document.prototype).filter(n=>/query/.test(n)).join(),Object.getOwnPropertyNames(DocumentFragment.prototype).filter(n=>/query/.test(n)).join(),Element.prototype.querySelector.length,Element.prototype.matches.length,Element.prototype.closest.length,Element.prototype.webkitMatchesSelector===Element.prototype.matches].join('|'));
out.push('NOTELEM '+(()=>{const t=d.createTextNode('x');try{return Element.prototype.matches.call(t,'p')}catch(e){return e.name+'|'+e.message}})());
return out.join('\n')})()"####,
        r####""p" => p1,p2,p3
"P" => p1,p2,p3
"div#root" => root
"#root" => root
".a" => root
".A" => 
".a.b" => root
".b.a" => root
"[data-x]" => root
"[data-x=\"1\"]" => root
"[data-x=1]" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': '[data-x=1]' is not a valid selector.
"[data-X]" => root
"[DATA-x=\"1\"]" => root
"[data-x=\"1\" i]" => root
"[data-x=\"1\" s]" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': '[data-x="1" s]' is not a valid selector.
"[title~=\"Hello\"]" => p2
"[title|=\"Hello\"]" => 
"[title^=\"Hel\"]" => p2
"[title$=\"rld\"]" => p2
"[title*=\"o W\"]" => p2
"[title^=\"\"]" => 
"[type=text]" => in2
"[type=TEXT]" => in2
"[type=\"TEXT\" s]" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': '[type="TEXT" s]' is not a valid selector.
"[class=\"a b\"]" => root
"[class~=\"bar\"]" => p1,i1
"p > b" => b1
"p b" => b1
"p + p" => p2
"b ~ i" => i1
"p ~ ul" => ul
"div p" => p1,p2,p3
"div > p" => p1,p2,p3
"div > * > b" => b1
"*" => HTML,HEAD,TITLE,BODY,root,p1,b1,i1,p2,s1,s2,e1,ul,l1,l2,l3,l4,in1,in2,in3,bt,a1,a2,sv,ci,empty,ws,p3,sec,in_rtl,lb,sl,o1,o2,ta,ce
"* > #p1" => p1
"p:first-child" => p1
"p:last-child" => 
"li:nth-child(2)" => l2
"li:nth-child(odd)" => l1,l3
"li:nth-child(even)" => l2,l4
"li:nth-child(2n+1)" => l1,l3
"li:nth-child(-n+2)" => l1,l2
"li:nth-last-child(1)" => l4
"li:nth-of-type(3)" => l3
"li:nth-child(2 of .sel)" => 
"li:nth-child(1 of li:not(.sel))" => l1
"li:only-child" => 
"b:only-child" => 
"p:only-of-type" => 
"ul:empty" => 
"#empty:empty" => empty
"#ws:empty" => 
"p:not(.bar)" => p2,p3
"p:not(#p1, #p2)" => p3
":not(div)" => HTML,HEAD,TITLE,BODY,p1,b1,i1,p2,s1,s2,e1,ul,l1,l2,l3,l4,in1,in2,in3,bt,a1,a2,sv,ci,p3,sec,lb,sl,o1,o2,ta
"li:is(.sel, :first-child)" => l1,l2
"li:where(.sel)" => l2
":is()" => 
"p:has(b)" => p1
"p:has(> span)" => p2
"p:has(+ ul)" => p2
"div:has(> p > b)" => root
"li:has(~ li.sel)" => l1
":has(.nothing)" => 
":root" => HTML
"html:root" => HTML
":root > body" => BODY
"body:root" => 
"input:checked" => in1
"input:disabled" => in2
"input:enabled" => in1,in3
"input:required" => in3
"input:optional" => in1,in2
"input:read-only" => in1,in2
"input:read-write" => in3
"textarea:read-write" => ta
"#ce:read-write" => ce
"p:read-only" => p1,p2,p3
"a:link" => a1
"a:any-link" => a1
"a:visited" => 
"a:hover" => 
"a:focus" => 
"a:active" => 
"a:target" => 
":defined" => HTML,HEAD,TITLE,BODY,root,p1,b1,i1,p2,s1,s2,e1,ul,l1,l2,l3,l4,in1,in2,in3,bt,a1,a2,sv,ci,empty,ws,p3,sec,in_rtl,lb,sl,o1,o2,ta,ce
"p:lang(en)" => p1
"p:lang(en-US)" => p1
"p:lang(de)" => 
":lang(\"en\")" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': ':lang("en")' is not a valid selector.
"section:dir(rtl)" => sec
"#in_rtl:dir(rtl)" => in_rtl
"#p1:dir(ltr)" => p1
"circle" => ci
"svg circle" => ci
"svg|circle" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'svg|circle' is not a valid selector.
"*|circle" => ci
"|circle" => 
"CIRCLE" => ci
"svg > circle" => ci
"option:checked" => o1
"option:disabled" => 
"::before" => 
"p::before" => 
"p::after" => 
"p::first-line" => 
"p::marker" => 
":before" => 
"p:first-line" => 
"::selection" => 
"::foo" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': '::foo' is not a valid selector.
"p::foo" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p::foo' is not a valid selector.
":foo" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': ':foo' is not a valid selector.
"p:hover:foo" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p:hover:foo' is not a valid selector.
"" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': The provided selector is empty.
"  " => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': '  ' is not a valid selector.
"," => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': ',' is not a valid selector.
"p," => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p,' is not a valid selector.
"p,,b" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p,,b' is not a valid selector.
"p, b" => p1,b1,p2,p3
"p , b " => p1,b1,p2,p3
" p" => p1,p2,p3
"p " => p1,p2,p3
"p>b" => b1
"p>>b" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p>>b' is not a valid selector.
"p b >" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p b >' is not a valid selector.
"> p" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': '> p' is not a valid selector.
"+ p" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': '+ p' is not a valid selector.
"~ p" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': '~ p' is not a valid selector.
"#1a" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': '#1a' is not a valid selector.
"#\\31 a" => 
".1a" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': '.1a' is not a valid selector.
"#-" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': '#-' is not a valid selector.
"#--a" => 
".-a" => 
"[1a]" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': '[1a]' is not a valid selector.
"[a b]" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': '[a b]' is not a valid selector.
"[a=b c]" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': '[a=b c]' is not a valid selector.
"[a=\"b\" x]" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': '[a="b" x]' is not a valid selector.
"[a=b i]" => 
"[a=b I]" => 
"[a|=b]" => 
"[|a=b]" => 
"[*|a=b]" => 
"[a*=\"\"]" => 
"[a~=\"\"]" => 
"[a~=\"b c\"]" => 
"p:nth-child()" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p:nth-child()' is not a valid selector.
"p:nth-child(foo)" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p:nth-child(foo)' is not a valid selector.
"p:nth-child(2n+)" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p:nth-child(2n+)' is not a valid selector.
"li:nth-child(n)" => l1,l2,l3,l4
"li:nth-child(0)" => 
"li:nth-child(+2)" => l2
"li:nth-child( 2 )" => l2
"li:nth-child(2n + 1)" => l1,l3
"li:nth-child(-2n+3)" => l1,l3
"li:nth-child(2 of)" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'li:nth-child(2 of)' is not a valid selector.
"p:not()" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p:not()' is not a valid selector.
"p:not(p p)" => p1,p2,p3
"p:not(:not(p))" => p1,p2,p3
"p:is(p b)" => 
"p:is(,)" => 
"p:is(:foo)" => 
"p:where(:foo, p)" => p1,p2,p3
"p:has()" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p:has()' is not a valid selector.
"p:has(:foo)" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p:has(:foo)' is not a valid selector.
"p:has(> )" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p:has(> )' is not a valid selector.
"a:not(:hover)" => a1,a2
"a:is(:hover, :link)" => a1
"\\3A" => 
"\\:" => 
"div\\:x" => 
"#a\\:b" => 
"[data\\-x]" => root
"p\\" => 
".\\" => 
"#\\" => 
"\\31" => 
"p.Foo" => p1
"p.foo" => 
".Foo.bar" => p1
".bar.Foo" => p1
"div.a > p.Foo" => p1
"&" => HTML
"& p" => p1,p2,p3
"p &" => 
":scope" => HTML
":scope > p" => 
"div:scope" => 
"html:scope" => HTML
"*|*" => HTML,HEAD,TITLE,BODY,root,p1,b1,i1,p2,s1,s2,e1,ul,l1,l2,l3,l4,in1,in2,in3,bt,a1,a2,sv,ci,empty,ws,p3,sec,in_rtl,lb,sl,o1,o2,ta,ce
"|*" => 
"svg|*" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'svg|*' is not a valid selector.
"xlink|a" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'xlink|a' is not a valid selector.
"[xlink|href]" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': '[xlink|href]' is not a valid selector.
"p!" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p!' is not a valid selector.
"p@" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p@' is not a valid selector.
"p$" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p$' is not a valid selector.
"p%" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p%' is not a valid selector.
"p^" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p^' is not a valid selector.
"p{" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p{' is not a valid selector.
"p}" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p}' is not a valid selector.
"p[" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p[' is not a valid selector.
"p]" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p]' is not a valid selector.
"p(" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p(' is not a valid selector.
"p)" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p)' is not a valid selector.
"p\\n" => 
"p/**/b" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p/**/b' is not a valid selector.
"p/*x*/" => p1,p2,p3
"/**/p" => p1,p2,p3
"p /**/ b" => b1
"<!-- p" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': '<!-- p' is not a valid selector.
"p -->" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p -->' is not a valid selector.
"p <!-- b" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p <!-- b' is not a valid selector.
"@media" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': '@media' is not a valid selector.
"p;" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p;' is not a valid selector.
"p:" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p:' is not a valid selector.
"p::" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p::' is not a valid selector.
"::" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': '::' is not a valid selector.
"::before:hover" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': '::before:hover' is not a valid selector.
"::before::after" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': '::before::after' is not a valid selector.
"p:not(::before)" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p:not(::before)' is not a valid selector.
"p:is(::before)" => 
"p:has(::before)" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Document': 'p:has(::before)' is not a valid selector.
"li:first-child:last-child" => 
"li:nth-child(2):nth-child(3)" => 
"ul > li:nth-child(2n):not(.sel)" => l4
"ul li ~ li + li" => l3,l4
"input[type=checkbox]:checked + input" => in2
"h1" => 
"H1" => 
"section[dir=RTL]" => sec
"section[dir=RTL i]" => sec
"[dir]" => sec
"[DIR]" => sec
"a[href]" => a1
"a[href=\"\"]" => 
"a:not([href])" => a2
"em" => e1
"EM" => e1
"ul li:nth-child(n+3)" => l3,l4
"ul li:nth-child(-n+2)" => l1,l2
"ul li:nth-last-of-type(2)" => l3
"ul > :first-child" => l1
"ul > :last-child" => l4
"ul > :nth-child(2)" => l2
"p:first-of-type" => p1
"p:last-of-type" => p3
"span:nth-of-type(2)" => s2
"span:only-of-type" => 
"b:only-of-type" => b1
"div:only-child" => root,in_rtl
EL "span" => s1,s2
EL "p span" => s1,s2
EL "#p2 span" => s1,s2
EL "div span" => s1,s2
EL "em" => e1
EL ":scope > span" => s1,s2
EL ":scope span" => s1,s2
EL "span:first-child" => s1
EL "* > span" => s1,s2
EL "body span" => s1,s2
EL ":scope" => 
EL "> span" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Element': '> span' is not a valid selector.
EL "+ ul" => !SyntaxError|Failed to execute 'querySelectorAll' on 'Element': '+ ul' is not a valid selector.
EL "span ~ em" => e1
EL "span + span" => s2
EL "p:has(em)" => 
EL "div > :scope" => 
EL "div :scope" => 
MATCHES "p" => true
MATCHES "#p2" => true
MATCHES "div p" => true
MATCHES "p#p2.nope" => false
MATCHES "[title]" => true
MATCHES "span" => false
MATCHES "#root > p" => true
MATCHES "p:not(.x)" => true
MATCHES "p:has(span)" => true
MATCHES ":scope" => true
MATCHES "*|p" => true
MATCHES "p, span" => true
MATCHES ":hover" => false
MATCHES ":is(p)" => true
MATCHES "::before" => false
MATCHES "p::before" => false
MATCHES "" => !SyntaxError|Failed to execute 'matches' on 'Element': The provided selector is empty.
CLOSEST "p" => p2
CLOSEST "#root" => root
CLOSEST "div" => root
CLOSEST "div.a" => root
CLOSEST "body" => BODY
CLOSEST "html" => HTML
CLOSEST "span" => s1
CLOSEST "*" => s1
CLOSEST "p:has(em)" => p2
CLOSEST ":scope" => s1
CLOSEST "#p2" => p2
CLOSEST ".nope" => null
CLOSEST "p, div" => p2
CLOSEST "" => !SyntaxError|Failed to execute 'closest' on 'Element': The provided selector is empty.
CLOSEST ">" => !SyntaxError|Failed to execute 'closest' on 'Element': '>' is not a valid selector.
CLOSEST "::before" => null
webkit: true,false
webkit err: Failed to execute 'webkitMatchesSelector' on 'Element': The provided selector is empty.
FRAG fp,fb,DIV|fb||||fp
DETACHED db|db|dp|false|false|dp|dp
DOC HTML|HTML|HTML|true|[object NodeList]|false|0|
STATIC 3,4,function,function
ARGS TypeError|Failed to execute 'querySelector' on 'Document': 1 argument required, but only 0 present. ~  ~  ~ SyntaxError|Failed to execute 'querySelector' on 'Document': '1' is not a valid selector. ~ p1
ERRTEXT Failed to execute 'querySelector' on 'Element': '::foo' is not a valid selector. ~ Failed to execute 'querySelectorAll' on 'Element': The provided selector is empty. ~ Failed to execute 'matches' on 'Element': 'p:' is not a valid selector. ~ Failed to execute 'closest' on 'Element': '[' is not a valid selector. ~ Failed to execute 'querySelector' on 'DocumentFragment': '!' is not a valid selector. ~ Failed to execute 'querySelectorAll' on 'Document': '!' is not a valid selector. ~ ok
QUIRKS BackCompat,1,1,1,CSS1Compat,0,0
PROTO closest,matches,querySelector,querySelectorAll,webkitMatchesSelector|queryCommandEnabled,queryCommandIndeterm,queryCommandState,queryCommandSupported,queryCommandValue,querySelector,querySelectorAll|querySelector,querySelectorAll|1|1|1|false
NOTELEM TypeError|Illegal invocation"####,
    );
}

#[test]
fn ui_event_interfaces() {
    run(
        r####"(() => { const out=[]; const t=(n,f)=>{try{out.push(n+': '+JSON.stringify(f()))}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
const d=document;
const keys=o=>{const r={};for(const k of ['type','bubbles','cancelable','composed','isTrusted','view','detail','which','screenX','screenY','clientX','clientY','x','y','pageX','pageY','offsetX','offsetY','layerX','layerY','movementX','movementY','ctrlKey','shiftKey','altKey','metaKey','button','buttons','relatedTarget','key','code','location','repeat','isComposing','charCode','keyCode','data','lengthComputable','loaded','total','persisted'])if(k in o)r[k]=(o[k]&&typeof o[k]=='object')?(o[k]===window?'WINDOW':Object.prototype.toString.call(o[k])):o[k];return r};
t('UIEvent',()=>keys(new UIEvent('x')));
t('UIEvent init',()=>keys(new UIEvent('x',{bubbles:true,view:window,detail:5,which:7})));
t('UIEvent view bad',()=>new UIEvent('x',{view:{}}));
t('UIEvent view bad2',()=>new UIEvent('x',{view:1}));
t('UIEvent view null',()=>keys(new UIEvent('x',{view:null})));
t('UIEvent view undefined',()=>keys(new UIEvent('x',{view:undefined})));
t('UIEvent noarg',()=>new UIEvent());
t('UIEvent proto',()=>[Object.getPrototypeOf(UIEvent.prototype)===Event.prototype,UIEvent.length,Object.getOwnPropertyNames(UIEvent.prototype).join()]);
t('UIEvent init method',()=>{const e=new UIEvent('a');e.initUIEvent('b',true,true,window,3);return keys(e)});
t('UIEvent init method short',()=>{const e=new UIEvent('a');e.initUIEvent('b');return keys(e)});
t('UIEvent init noarg',()=>new UIEvent('a').initUIEvent());
t('detail neg',()=>keys(new UIEvent('x',{detail:-1.9})));
t('detail big',()=>keys(new UIEvent('x',{detail:2147483648})));
t('MouseEvent',()=>keys(new MouseEvent('x')));
t('MouseEvent init',()=>keys(new MouseEvent('x',{clientX:10.5,clientY:20,screenX:1,screenY:2,ctrlKey:true,shiftKey:true,altKey:true,metaKey:true,button:2,buttons:5,movementX:3,movementY:4,relatedTarget:window,detail:2,view:window})));
t('MouseEvent button',()=>[0,1,2,3,4,-1,70000].map(b=>{const e=new MouseEvent('x',{button:b,buttons:b});return [e.button,e.buttons,e.which]}));
t('MouseEvent relatedTarget bad',()=>new MouseEvent('x',{relatedTarget:{}}));
t('MouseEvent relatedTarget win',()=>new MouseEvent('x',{relatedTarget:window}).relatedTarget===window);
t('MouseEvent relatedTarget null',()=>new MouseEvent('x',{relatedTarget:null}).relatedTarget);
t('MouseEvent modifier',()=>{const e=new MouseEvent('x',{ctrlKey:true,modifierCapsLock:true,modifierAltGraph:true});return ['Control','Shift','Alt','Meta','CapsLock','AltGraph','Fn','FnLock','NumLock','ScrollLock','Symbol','SymbolLock','Hyper','Super','control','','x',undefined].map(k=>e.getModifierState(k))});
t('MouseEvent modifier noarg',()=>new MouseEvent('x').getModifierState());
t('MouseEvent init method',()=>{const e=new MouseEvent('a');e.initMouseEvent('b',true,true,window,1,2,3,4,5,true,false,true,false,1,window);return keys(e)});
t('MouseEvent init method short',()=>{const e=new MouseEvent('a');e.initMouseEvent('b');return keys(e)});
t('MouseEvent proto',()=>[Object.getPrototypeOf(MouseEvent.prototype)===UIEvent.prototype,MouseEvent.length,Object.getOwnPropertyNames(MouseEvent.prototype).join()]);
t('KeyboardEvent',()=>keys(new KeyboardEvent('x')));
t('KeyboardEvent init',()=>keys(new KeyboardEvent('keydown',{key:'a',code:'KeyA',location:1,repeat:true,isComposing:true,charCode:97,keyCode:65,ctrlKey:true,bubbles:true})));
t('KeyboardEvent which',()=>[new KeyboardEvent('x',{keyCode:65}).which,new KeyboardEvent('x',{charCode:97}).which,new KeyboardEvent('x',{keyCode:65,charCode:97}).which,new KeyboardEvent('x',{key:'a'}).which]);
t('KeyboardEvent consts',()=>[KeyboardEvent.DOM_KEY_LOCATION_STANDARD,KeyboardEvent.DOM_KEY_LOCATION_LEFT,KeyboardEvent.DOM_KEY_LOCATION_RIGHT,KeyboardEvent.DOM_KEY_LOCATION_NUMPAD,new KeyboardEvent('x').DOM_KEY_LOCATION_NUMPAD]);
t('KeyboardEvent modifier',()=>new KeyboardEvent('x',{shiftKey:true,modifierNumLock:true}).getModifierState('Shift')+','+new KeyboardEvent('x',{modifierNumLock:true}).getModifierState('NumLock'));
t('KeyboardEvent init method',()=>{const e=new KeyboardEvent('a');e.initKeyboardEvent('b',true,true,window,'k',2,true,true,true,true);return keys(e)});
t('KeyboardEvent init method short',()=>{const e=new KeyboardEvent('a');e.initKeyboardEvent('b');return keys(e)});
t('KeyboardEvent proto',()=>[Object.getPrototypeOf(KeyboardEvent.prototype)===UIEvent.prototype,KeyboardEvent.length,Object.getOwnPropertyNames(KeyboardEvent.prototype).join()]);
t('FocusEvent',()=>keys(new FocusEvent('focus')));
t('FocusEvent init',()=>keys(new FocusEvent('focus',{relatedTarget:window,view:window,detail:1,bubbles:true})));
t('FocusEvent bad',()=>new FocusEvent('focus',{relatedTarget:1}));
t('FocusEvent proto',()=>[Object.getPrototypeOf(FocusEvent.prototype)===UIEvent.prototype,FocusEvent.length,Object.getOwnPropertyNames(FocusEvent.prototype).join()]);
t('CompositionEvent',()=>keys(new CompositionEvent('x')));
t('CompositionEvent init',()=>keys(new CompositionEvent('x',{data:'d',view:window})));
t('CompositionEvent init method',()=>{const e=new CompositionEvent('a');e.initCompositionEvent('b',true,true,window,'zz');const s=new CompositionEvent('a');s.initCompositionEvent('b');return [keys(e),s.data]});
t('CompositionEvent proto',()=>[Object.getOwnPropertyNames(CompositionEvent.prototype).join(),CompositionEvent.length]);
t('ProgressEvent',()=>keys(new ProgressEvent('x')));
t('ProgressEvent init',()=>keys(new ProgressEvent('x',{lengthComputable:true,loaded:5,total:10})));
t('ProgressEvent bad',()=>new ProgressEvent('x',{loaded:'a'}));
t('ProgressEvent nan',()=>new ProgressEvent('x',{loaded:NaN}));
t('ProgressEvent proto',()=>[Object.getPrototypeOf(ProgressEvent.prototype)===Event.prototype,Object.getOwnPropertyNames(ProgressEvent.prototype).join()]);
t('PageTransitionEvent',()=>keys(new PageTransitionEvent('x')));
t('PageTransitionEvent init',()=>keys(new PageTransitionEvent('x',{persisted:true})));
t('PageTransitionEvent proto',()=>Object.getOwnPropertyNames(PageTransitionEvent.prototype).join());
t('order',()=>{const log=[];const o={};for(const k of ['view','detail','bubbles','cancelable','composed','screenX','clientX','button','buttons','relatedTarget','ctrlKey','altKey','shiftKey','metaKey','movementX','region','modifierAltGraph','modifierSymbol','sourceCapabilities']){Object.defineProperty(o,k,{get(){log.push(k);return undefined}})}new MouseEvent('x',o);return log});
t('order kb',()=>{const log=[];const o={};for(const k of ['key','code','location','repeat','isComposing','charCode','keyCode','ctrlKey','view','detail','bubbles']){Object.defineProperty(o,k,{get(){log.push(k);return undefined}})}new KeyboardEvent('x',o);return log});
t('createEvent',()=>['UIEvent','UIEvents','MouseEvent','MouseEvents','KeyboardEvent','KeyboardEvents','FocusEvent','CompositionEvent','mouseevent','uievent','Foo',''].map(n=>{try{return n+':'+Object.prototype.toString.call(d.createEvent(n))}catch(e){return n+':!'+e.name}}));
t('createEvent mouse',()=>{const e=d.createEvent('MouseEvents');return keys(e)});
t('which mouse dispatched',()=>{const e=new MouseEvent('click',{button:1});return e.which});
return out.join('\n')})()"####,
        r####"UIEvent: {"type":"x","bubbles":false,"cancelable":false,"composed":false,"isTrusted":false,"view":null,"detail":0,"which":0}
UIEvent init: {"type":"x","bubbles":true,"cancelable":false,"composed":false,"isTrusted":false,"view":"WINDOW","detail":5,"which":0}
UIEvent view bad: !TypeError|Failed to construct 'UIEvent': Failed to read the 'view' property from 'UIEventInit': Failed to convert value to 'Window'.
UIEvent view bad2: !TypeError|Failed to construct 'UIEvent': Failed to read the 'view' property from 'UIEventInit': Failed to convert value to 'Window'.
UIEvent view null: {"type":"x","bubbles":false,"cancelable":false,"composed":false,"isTrusted":false,"view":null,"detail":0,"which":0}
UIEvent view undefined: {"type":"x","bubbles":false,"cancelable":false,"composed":false,"isTrusted":false,"view":null,"detail":0,"which":0}
UIEvent noarg: !TypeError|Failed to construct 'UIEvent': 1 argument required, but only 0 present.
UIEvent proto: [true,1,"view,detail,sourceCapabilities,which,initUIEvent,pseudoTarget,constructor"]
UIEvent init method: {"type":"b","bubbles":true,"cancelable":true,"composed":false,"isTrusted":false,"view":"WINDOW","detail":3,"which":0}
UIEvent init method short: {"type":"b","bubbles":false,"cancelable":false,"composed":false,"isTrusted":false,"view":null,"detail":0,"which":0}
UIEvent init noarg: !TypeError|Failed to execute 'initUIEvent' on 'UIEvent': 1 argument required, but only 0 present.
detail neg: {"type":"x","bubbles":false,"cancelable":false,"composed":false,"isTrusted":false,"view":null,"detail":-1,"which":0}
detail big: {"type":"x","bubbles":false,"cancelable":false,"composed":false,"isTrusted":false,"view":null,"detail":-2147483648,"which":0}
MouseEvent: {"type":"x","bubbles":false,"cancelable":false,"composed":false,"isTrusted":false,"view":null,"detail":0,"which":1,"screenX":0,"screenY":0,"clientX":0,"clientY":0,"x":0,"y":0,"pageX":0,"pageY":0,"offsetX":0,"offsetY":0,"layerX":0,"layerY":0,"movementX":0,"movementY":0,"ctrlKey":false,"shiftKey":false,"altKey":false,"metaKey":false,"button":0,"buttons":0,"relatedTarget":null}
MouseEvent init: {"type":"x","bubbles":false,"cancelable":false,"composed":false,"isTrusted":false,"view":"WINDOW","detail":2,"which":3,"screenX":1,"screenY":2,"clientX":10,"clientY":20,"x":10,"y":20,"pageX":10,"pageY":20,"offsetX":11,"offsetY":20,"layerX":10,"layerY":20,"movementX":3,"movementY":4,"ctrlKey":true,"shiftKey":true,"altKey":true,"metaKey":true,"button":2,"buttons":5,"relatedTarget":"WINDOW"}
MouseEvent button: [[0,0,1],[1,1,2],[2,2,3],[3,3,4],[4,4,5],[0,65535,0],[4464,4464,4465]]
MouseEvent relatedTarget bad: !TypeError|Failed to construct 'MouseEvent': Failed to read the 'relatedTarget' property from 'MouseEventInit': Failed to convert value to 'EventTarget'.
MouseEvent relatedTarget win: true
MouseEvent relatedTarget null: null
MouseEvent modifier: [true,false,false,false,true,true,false,false,false,false,false,false,false,false,false,false,false,false]
MouseEvent modifier noarg: !TypeError|Failed to execute 'getModifierState' on 'MouseEvent': 1 argument required, but only 0 present.
MouseEvent init method: {"type":"b","bubbles":true,"cancelable":true,"composed":false,"isTrusted":false,"view":"WINDOW","detail":1,"which":2,"screenX":2,"screenY":3,"clientX":4,"clientY":5,"x":4,"y":5,"pageX":4,"pageY":5,"offsetX":4,"offsetY":5,"layerX":4,"layerY":5,"movementX":0,"movementY":0,"ctrlKey":true,"shiftKey":true,"altKey":false,"metaKey":false,"button":1,"buttons":0,"relatedTarget":"WINDOW"}
MouseEvent init method short: {"type":"b","bubbles":false,"cancelable":false,"composed":false,"isTrusted":false,"view":null,"detail":0,"which":1,"screenX":0,"screenY":0,"clientX":0,"clientY":0,"x":0,"y":0,"pageX":0,"pageY":0,"offsetX":0,"offsetY":0,"layerX":0,"layerY":0,"movementX":0,"movementY":0,"ctrlKey":false,"shiftKey":false,"altKey":false,"metaKey":false,"button":0,"buttons":0,"relatedTarget":null}
MouseEvent proto: [true,1,"screenX,screenY,clientX,clientY,ctrlKey,shiftKey,altKey,metaKey,button,buttons,relatedTarget,pageX,pageY,x,y,offsetX,offsetY,movementX,movementY,fromElement,toElement,layerX,layerY,getModifierState,initMouseEvent,constructor"]
KeyboardEvent: {"type":"x","bubbles":false,"cancelable":false,"composed":false,"isTrusted":false,"view":null,"detail":0,"which":0,"ctrlKey":false,"shiftKey":false,"altKey":false,"metaKey":false,"key":"","code":"","location":0,"repeat":false,"isComposing":false,"charCode":0,"keyCode":0}
KeyboardEvent init: {"type":"keydown","bubbles":true,"cancelable":false,"composed":false,"isTrusted":false,"view":null,"detail":0,"which":65,"ctrlKey":true,"shiftKey":false,"altKey":false,"metaKey":false,"key":"a","code":"KeyA","location":1,"repeat":true,"isComposing":true,"charCode":97,"keyCode":65}
KeyboardEvent which: [65,0,65,0]
KeyboardEvent consts: [0,1,2,3,3]
KeyboardEvent modifier: "true,true"
KeyboardEvent init method: {"type":"b","bubbles":true,"cancelable":true,"composed":false,"isTrusted":false,"view":"WINDOW","detail":0,"which":0,"ctrlKey":true,"shiftKey":true,"altKey":true,"metaKey":true,"key":"","code":"","location":2,"repeat":false,"isComposing":false,"charCode":0,"keyCode":0}
KeyboardEvent init method short: {"type":"b","bubbles":false,"cancelable":false,"composed":false,"isTrusted":false,"view":null,"detail":0,"which":0,"ctrlKey":false,"shiftKey":false,"altKey":false,"metaKey":false,"key":"","code":"","location":0,"repeat":false,"isComposing":false,"charCode":0,"keyCode":0}
KeyboardEvent proto: [true,1,"key,code,location,ctrlKey,shiftKey,altKey,metaKey,repeat,isComposing,charCode,keyCode,DOM_KEY_LOCATION_STANDARD,DOM_KEY_LOCATION_LEFT,DOM_KEY_LOCATION_RIGHT,DOM_KEY_LOCATION_NUMPAD,getModifierState,initKeyboardEvent,constructor"]
FocusEvent: {"type":"focus","bubbles":false,"cancelable":false,"composed":false,"isTrusted":false,"view":null,"detail":0,"which":0,"relatedTarget":null}
FocusEvent init: {"type":"focus","bubbles":true,"cancelable":false,"composed":false,"isTrusted":false,"view":"WINDOW","detail":1,"which":0,"relatedTarget":"WINDOW"}
FocusEvent bad: !TypeError|Failed to construct 'FocusEvent': Failed to read the 'relatedTarget' property from 'FocusEventInit': Failed to convert value to 'EventTarget'.
FocusEvent proto: [true,1,"relatedTarget,constructor"]
CompositionEvent: {"type":"x","bubbles":false,"cancelable":false,"composed":false,"isTrusted":false,"view":null,"detail":0,"which":0,"data":""}
CompositionEvent init: {"type":"x","bubbles":false,"cancelable":false,"composed":false,"isTrusted":false,"view":"WINDOW","detail":0,"which":0,"data":"d"}
CompositionEvent init method: [{"type":"b","bubbles":true,"cancelable":true,"composed":false,"isTrusted":false,"view":"WINDOW","detail":0,"which":0,"data":"zz"},"undefined"]
CompositionEvent proto: ["data,initCompositionEvent,constructor",1]
ProgressEvent: {"type":"x","bubbles":false,"cancelable":false,"composed":false,"isTrusted":false,"lengthComputable":false,"loaded":0,"total":0}
ProgressEvent init: {"type":"x","bubbles":false,"cancelable":false,"composed":false,"isTrusted":false,"lengthComputable":true,"loaded":5,"total":10}
ProgressEvent bad: !TypeError|Failed to construct 'ProgressEvent': Failed to read the 'loaded' property from 'ProgressEventInit': The provided double value is non-finite.
ProgressEvent nan: !TypeError|Failed to construct 'ProgressEvent': Failed to read the 'loaded' property from 'ProgressEventInit': The provided double value is non-finite.
ProgressEvent proto: [true,"lengthComputable,loaded,total,constructor"]
PageTransitionEvent: {"type":"x","bubbles":false,"cancelable":false,"composed":false,"isTrusted":false,"persisted":false}
PageTransitionEvent init: {"type":"x","bubbles":false,"cancelable":false,"composed":false,"isTrusted":false,"persisted":true}
PageTransitionEvent proto: "persisted,constructor"
order: ["bubbles","cancelable","composed","detail","sourceCapabilities","view","altKey","ctrlKey","metaKey","modifierAltGraph","modifierSymbol","shiftKey","button","buttons","clientX","movementX","region","relatedTarget","screenX"]
order kb: ["bubbles","detail","view","ctrlKey","charCode","code","isComposing","key","keyCode","location","repeat"]
createEvent: ["UIEvent:[object UIEvent]","UIEvents:[object UIEvent]","MouseEvent:[object MouseEvent]","MouseEvents:[object MouseEvent]","KeyboardEvent:[object KeyboardEvent]","KeyboardEvents:[object KeyboardEvent]","FocusEvent:[object FocusEvent]","CompositionEvent:[object CompositionEvent]","mouseevent:[object MouseEvent]","uievent:[object UIEvent]","Foo:!NotSupportedError",":!NotSupportedError"]
createEvent mouse: {"type":"","bubbles":false,"cancelable":false,"composed":false,"isTrusted":false,"view":null,"detail":0,"which":1,"screenX":0,"screenY":0,"clientX":0,"clientY":0,"x":0,"y":0,"pageX":0,"pageY":0,"offsetX":0,"offsetY":0,"layerX":0,"layerY":0,"movementX":0,"movementY":0,"ctrlKey":false,"shiftKey":false,"altKey":false,"metaKey":false,"button":0,"buttons":0,"relatedTarget":null}
which mouse dispatched: 2"####,
    );
}

#[test]
fn focus_blur_events() {
    run(
        r####"(() => { const out=[]; const d=document;
const nm=n=>n?(n.nodeName.toLowerCase()+(n.id?'#'+n.id:'')):String(n);
d.body.innerHTML='<div id=a tabindex=0></div><div id=b tabindex=-1></div><div id=c></div><button id=bt></button><button id=bd disabled></button><a id=an href=x></a><a id=an2></a><input id=in1><input id=in2 type=hidden><input id=in3 disabled><textarea id=ta></textarea><select id=sl></select><div id=ce contenteditable></div><div id=hid hidden tabindex=0></div><span id=sp tabindex=0><i id=ch></i></span><iframe id=if></iframe><summary id=su></summary><div id=bad tabindex=abc></div><area id=ar href=y><video id=vi controls></video><object id=ob></object>';
const log=[];
const rec=(t)=>{for(const ty of ['focus','blur','focusin','focusout'])t.addEventListener(ty,e=>log.push(ty+':'+nm(e.target)+'>'+nm(e.relatedTarget)+':'+[e.isTrusted,e.bubbles,e.composed,e.cancelable,e.eventPhase,e.view===window,e.detail,Object.prototype.toString.call(e)].join('/')),true)};
rec(d);rec(window);
const t=(n,f)=>{log.length=0;let r;try{r=f()}catch(e){r='!'+e.name+'|'+e.message}out.push(n+': '+JSON.stringify(r)+' || '+log.join(' ; '))};
for(const id of ['a','b','c','bt','bd','an','an2','in1','in2','in3','ta','sl','ce','hid','sp','ch','if','su','bad','ar','vi','ob']){const e=d.getElementById(id);t('focus '+id,()=>{e.focus();const r=nm(d.activeElement);e.blur();return [r,nm(d.activeElement)]})}
t('focus twice',()=>{const a=d.getElementById('a');a.focus();log.length=0;a.focus();return nm(d.activeElement)});
t('switch',()=>{d.getElementById('a').focus();log.length=0;d.getElementById('bt').focus();return nm(d.activeElement)});
t('blur other',()=>{d.getElementById('a').focus();log.length=0;d.getElementById('bt').blur();return nm(d.activeElement)});
t('blur none',()=>{d.getElementById('a').blur();return nm(d.activeElement)});
t('focus detached',()=>{const e=d.createElement('div');e.tabIndex=0;e.focus();return nm(d.activeElement)});
t('focus removed',()=>{const e=d.getElementById('a');e.focus();e.remove();return nm(d.activeElement)});
t('removed restore',()=>{d.body.appendChild(Object.assign(d.createElement('div'),{id:'a',tabIndex:0}));return nm(d.activeElement)});
t('handler focus inside',()=>{const a=d.getElementById('a'),b=d.getElementById('bt');const h=()=>b.focus();a.addEventListener('focus',h,{once:true});a.focus();return nm(d.activeElement)});
t('options',()=>{const a=d.getElementById('a');a.focus({preventScroll:true});const r=nm(d.activeElement);a.blur();a.focus(null);a.focus(undefined);try{a.focus(1)}catch(e){return e.message}return r});
t('focus props',()=>[d.getElementById('a').focus.length,d.getElementById('a').blur.length,typeof window.focus,typeof window.blur,window.focus.length,window.focus()===undefined,window.blur()===undefined,d.hasFocus()]);
t('body active',()=>{d.getElementById('bt').focus();d.body.focus();return nm(d.activeElement)});
t('body tabindex',()=>{d.body.tabIndex=0;d.body.focus();const r=nm(d.activeElement);d.body.removeAttribute('tabindex');return r});
t('html focus',()=>{d.documentElement.tabIndex=0;d.documentElement.focus();const r=nm(d.activeElement);d.documentElement.removeAttribute('tabindex');return r});
t('focusin handler removes',()=>{const bt=d.getElementById('bt');bt.addEventListener('focusin',()=>bt.remove(),{once:true});bt.focus();return nm(d.activeElement)});
t('prev focus then',()=>{d.getElementById('a').focus();d.getElementById('a').addEventListener('blur',e=>{log.push('B')},{once:true});d.getElementById('in1').focus();return nm(d.activeElement)});
t('event type',()=>{const a=d.getElementById('a');let ev;a.addEventListener('focus',e=>ev=e,{once:true});a.focus();return [ev instanceof FocusEvent,ev.type]});
t('activeElement dp',()=>{const x=new DOMParser().parseFromString('<p tabindex=0 id=pp>','text/html');x.getElementById('pp').focus();return nm(x.activeElement)});
return out.join('\n')})()"####,
        r####"focus a: ["div#a","body"] || focus:div#a>null:true/false/true/false/1/true/0/[object FocusEvent] ; focus:div#a>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusin:div#a>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusin:div#a>null:true/true/true/false/1/true/0/[object FocusEvent] ; blur:div#a>null:true/false/true/false/1/true/0/[object FocusEvent] ; blur:div#a>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusout:div#a>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusout:div#a>null:true/true/true/false/1/true/0/[object FocusEvent]
focus b: ["div#b","body"] || focus:div#b>null:true/false/true/false/1/true/0/[object FocusEvent] ; focus:div#b>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusin:div#b>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusin:div#b>null:true/true/true/false/1/true/0/[object FocusEvent] ; blur:div#b>null:true/false/true/false/1/true/0/[object FocusEvent] ; blur:div#b>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusout:div#b>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusout:div#b>null:true/true/true/false/1/true/0/[object FocusEvent]
focus c: ["body","body"] || 
focus bt: ["button#bt","body"] || focus:button#bt>null:true/false/true/false/1/true/0/[object FocusEvent] ; focus:button#bt>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusin:button#bt>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusin:button#bt>null:true/true/true/false/1/true/0/[object FocusEvent] ; blur:button#bt>null:true/false/true/false/1/true/0/[object FocusEvent] ; blur:button#bt>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusout:button#bt>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusout:button#bt>null:true/true/true/false/1/true/0/[object FocusEvent]
focus bd: ["body","body"] || 
focus an: ["a#an","body"] || focus:a#an>null:true/false/true/false/1/true/0/[object FocusEvent] ; focus:a#an>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusin:a#an>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusin:a#an>null:true/true/true/false/1/true/0/[object FocusEvent] ; blur:a#an>null:true/false/true/false/1/true/0/[object FocusEvent] ; blur:a#an>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusout:a#an>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusout:a#an>null:true/true/true/false/1/true/0/[object FocusEvent]
focus an2: ["body","body"] || 
focus in1: ["input#in1","body"] || focus:input#in1>null:true/false/true/false/1/true/0/[object FocusEvent] ; focus:input#in1>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusin:input#in1>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusin:input#in1>null:true/true/true/false/1/true/0/[object FocusEvent] ; blur:input#in1>null:true/false/true/false/1/true/0/[object FocusEvent] ; blur:input#in1>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusout:input#in1>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusout:input#in1>null:true/true/true/false/1/true/0/[object FocusEvent]
focus in2: ["body","body"] || 
focus in3: ["body","body"] || 
focus ta: ["textarea#ta","body"] || focus:textarea#ta>null:true/false/true/false/1/true/0/[object FocusEvent] ; focus:textarea#ta>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusin:textarea#ta>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusin:textarea#ta>null:true/true/true/false/1/true/0/[object FocusEvent] ; blur:textarea#ta>null:true/false/true/false/1/true/0/[object FocusEvent] ; blur:textarea#ta>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusout:textarea#ta>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusout:textarea#ta>null:true/true/true/false/1/true/0/[object FocusEvent]
focus sl: ["select#sl","body"] || focus:select#sl>null:true/false/true/false/1/true/0/[object FocusEvent] ; focus:select#sl>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusin:select#sl>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusin:select#sl>null:true/true/true/false/1/true/0/[object FocusEvent] ; blur:select#sl>null:true/false/true/false/1/true/0/[object FocusEvent] ; blur:select#sl>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusout:select#sl>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusout:select#sl>null:true/true/true/false/1/true/0/[object FocusEvent]
focus ce: ["div#ce","body"] || focus:div#ce>null:true/false/true/false/1/true/0/[object FocusEvent] ; focus:div#ce>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusin:div#ce>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusin:div#ce>null:true/true/true/false/1/true/0/[object FocusEvent] ; blur:div#ce>null:true/false/true/false/1/true/0/[object FocusEvent] ; blur:div#ce>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusout:div#ce>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusout:div#ce>null:true/true/true/false/1/true/0/[object FocusEvent]
focus hid: ["body","body"] || 
focus sp: ["span#sp","body"] || focus:span#sp>null:true/false/true/false/1/true/0/[object FocusEvent] ; focus:span#sp>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusin:span#sp>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusin:span#sp>null:true/true/true/false/1/true/0/[object FocusEvent] ; blur:span#sp>null:true/false/true/false/1/true/0/[object FocusEvent] ; blur:span#sp>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusout:span#sp>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusout:span#sp>null:true/true/true/false/1/true/0/[object FocusEvent]
focus ch: ["body","body"] || 
focus if: ["iframe#if","body"] || focus:iframe#if>null:true/false/true/false/1/true/0/[object FocusEvent] ; focus:iframe#if>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusin:iframe#if>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusin:iframe#if>null:true/true/true/false/1/true/0/[object FocusEvent] ; blur:iframe#if>null:true/false/true/false/1/true/0/[object FocusEvent] ; blur:iframe#if>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusout:iframe#if>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusout:iframe#if>null:true/true/true/false/1/true/0/[object FocusEvent]
focus su: ["body","body"] || 
focus bad: ["body","body"] || 
focus ar: ["body","body"] || 
focus vi: ["video#vi","body"] || focus:video#vi>null:true/false/true/false/1/true/0/[object FocusEvent] ; focus:video#vi>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusin:video#vi>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusin:video#vi>null:true/true/true/false/1/true/0/[object FocusEvent] ; blur:video#vi>null:true/false/true/false/1/true/0/[object FocusEvent] ; blur:video#vi>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusout:video#vi>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusout:video#vi>null:true/true/true/false/1/true/0/[object FocusEvent]
focus ob: ["object#ob","body"] || focus:object#ob>null:true/false/true/false/1/true/0/[object FocusEvent] ; focus:object#ob>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusin:object#ob>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusin:object#ob>null:true/true/true/false/1/true/0/[object FocusEvent] ; blur:object#ob>null:true/false/true/false/1/true/0/[object FocusEvent] ; blur:object#ob>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusout:object#ob>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusout:object#ob>null:true/true/true/false/1/true/0/[object FocusEvent]
focus twice: "div#a" || 
switch: "button#bt" || blur:div#a>button#bt:true/false/true/false/1/true/0/[object FocusEvent] ; blur:div#a>button#bt:true/false/true/false/1/true/0/[object FocusEvent] ; focusout:div#a>button#bt:true/true/true/false/1/true/0/[object FocusEvent] ; focusout:div#a>button#bt:true/true/true/false/1/true/0/[object FocusEvent] ; focus:button#bt>div#a:true/false/true/false/1/true/0/[object FocusEvent] ; focus:button#bt>div#a:true/false/true/false/1/true/0/[object FocusEvent] ; focusin:button#bt>div#a:true/true/true/false/1/true/0/[object FocusEvent] ; focusin:button#bt>div#a:true/true/true/false/1/true/0/[object FocusEvent]
blur other: "div#a" || 
blur none: "body" || blur:div#a>null:true/false/true/false/1/true/0/[object FocusEvent] ; blur:div#a>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusout:div#a>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusout:div#a>null:true/true/true/false/1/true/0/[object FocusEvent]
focus detached: "body" || 
focus removed: "body" || focus:div#a>null:true/false/true/false/1/true/0/[object FocusEvent] ; focus:div#a>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusin:div#a>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusin:div#a>null:true/true/true/false/1/true/0/[object FocusEvent] ; blur:div#a>null:true/false/true/false/1/true/0/[object FocusEvent] ; blur:div#a>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusout:div#a>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusout:div#a>null:true/true/true/false/1/true/0/[object FocusEvent]
removed restore: "body" || 
handler focus inside: "button#bt" || focus:div#a>null:true/false/true/false/1/true/0/[object FocusEvent] ; focus:div#a>null:true/false/true/false/1/true/0/[object FocusEvent] ; blur:div#a>button#bt:true/false/true/false/1/true/0/[object FocusEvent] ; blur:div#a>button#bt:true/false/true/false/1/true/0/[object FocusEvent] ; focusout:div#a>button#bt:true/true/true/false/1/true/0/[object FocusEvent] ; focusout:div#a>button#bt:true/true/true/false/1/true/0/[object FocusEvent] ; focus:button#bt>div#a:true/false/true/false/1/true/0/[object FocusEvent] ; focus:button#bt>div#a:true/false/true/false/1/true/0/[object FocusEvent] ; focusin:button#bt>div#a:true/true/true/false/1/true/0/[object FocusEvent] ; focusin:button#bt>div#a:true/true/true/false/1/true/0/[object FocusEvent]
options: "Failed to execute 'focus' on 'HTMLElement': The provided value is not of type 'FocusOptions'." || blur:button#bt>div#a:true/false/true/false/1/true/0/[object FocusEvent] ; blur:button#bt>div#a:true/false/true/false/1/true/0/[object FocusEvent] ; focusout:button#bt>div#a:true/true/true/false/1/true/0/[object FocusEvent] ; focusout:button#bt>div#a:true/true/true/false/1/true/0/[object FocusEvent] ; focus:div#a>button#bt:true/false/true/false/1/true/0/[object FocusEvent] ; focus:div#a>button#bt:true/false/true/false/1/true/0/[object FocusEvent] ; focusin:div#a>button#bt:true/true/true/false/1/true/0/[object FocusEvent] ; focusin:div#a>button#bt:true/true/true/false/1/true/0/[object FocusEvent] ; blur:div#a>null:true/false/true/false/1/true/0/[object FocusEvent] ; blur:div#a>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusout:div#a>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusout:div#a>null:true/true/true/false/1/true/0/[object FocusEvent] ; focus:div#a>null:true/false/true/false/1/true/0/[object FocusEvent] ; focus:div#a>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusin:div#a>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusin:div#a>null:true/true/true/false/1/true/0/[object FocusEvent]
focus props: [0,0,"function","function",0,true,true,true] || 
body active: "button#bt" || blur:div#a>button#bt:true/false/true/false/1/true/0/[object FocusEvent] ; blur:div#a>button#bt:true/false/true/false/1/true/0/[object FocusEvent] ; focusout:div#a>button#bt:true/true/true/false/1/true/0/[object FocusEvent] ; focusout:div#a>button#bt:true/true/true/false/1/true/0/[object FocusEvent] ; focus:button#bt>div#a:true/false/true/false/1/true/0/[object FocusEvent] ; focus:button#bt>div#a:true/false/true/false/1/true/0/[object FocusEvent] ; focusin:button#bt>div#a:true/true/true/false/1/true/0/[object FocusEvent] ; focusin:button#bt>div#a:true/true/true/false/1/true/0/[object FocusEvent]
body tabindex: "body" || blur:button#bt>body:true/false/true/false/1/true/0/[object FocusEvent] ; blur:button#bt>body:true/false/true/false/1/true/0/[object FocusEvent] ; focusout:button#bt>body:true/true/true/false/1/true/0/[object FocusEvent] ; focusout:button#bt>body:true/true/true/false/1/true/0/[object FocusEvent] ; focus:body>button#bt:true/false/true/false/1/true/0/[object FocusEvent] ; focus:body>button#bt:true/false/true/false/1/true/0/[object FocusEvent] ; focusin:body>button#bt:true/true/true/false/1/true/0/[object FocusEvent] ; focusin:body>button#bt:true/true/true/false/1/true/0/[object FocusEvent] ; blur:body>null:true/false/true/false/1/true/0/[object FocusEvent] ; blur:body>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusout:body>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusout:body>null:true/true/true/false/1/true/0/[object FocusEvent]
html focus: "html" || focus:html>null:true/false/true/false/1/true/0/[object FocusEvent] ; focus:html>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusin:html>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusin:html>null:true/true/true/false/1/true/0/[object FocusEvent] ; blur:html>null:true/false/true/false/1/true/0/[object FocusEvent] ; blur:html>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusout:html>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusout:html>null:true/true/true/false/1/true/0/[object FocusEvent]
focusin handler removes: "body" || focus:button#bt>null:true/false/true/false/1/true/0/[object FocusEvent] ; focus:button#bt>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusin:button#bt>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusin:button#bt>null:true/true/true/false/1/true/0/[object FocusEvent] ; blur:button#bt>null:true/false/true/false/1/true/0/[object FocusEvent] ; blur:button#bt>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusout:button#bt>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusout:button#bt>null:true/true/true/false/1/true/0/[object FocusEvent]
prev focus then: "input#in1" || focus:div#a>null:true/false/true/false/1/true/0/[object FocusEvent] ; focus:div#a>null:true/false/true/false/1/true/0/[object FocusEvent] ; focusin:div#a>null:true/true/true/false/1/true/0/[object FocusEvent] ; focusin:div#a>null:true/true/true/false/1/true/0/[object FocusEvent] ; blur:div#a>input#in1:true/false/true/false/1/true/0/[object FocusEvent] ; blur:div#a>input#in1:true/false/true/false/1/true/0/[object FocusEvent] ; B ; focusout:div#a>input#in1:true/true/true/false/1/true/0/[object FocusEvent] ; focusout:div#a>input#in1:true/true/true/false/1/true/0/[object FocusEvent] ; focus:input#in1>div#a:true/false/true/false/1/true/0/[object FocusEvent] ; focus:input#in1>div#a:true/false/true/false/1/true/0/[object FocusEvent] ; focusin:input#in1>div#a:true/true/true/false/1/true/0/[object FocusEvent] ; focusin:input#in1>div#a:true/true/true/false/1/true/0/[object FocusEvent]
event type: [true,"focus"] || blur:input#in1>div#a:true/false/true/false/1/true/0/[object FocusEvent] ; blur:input#in1>div#a:true/false/true/false/1/true/0/[object FocusEvent] ; focusout:input#in1>div#a:true/true/true/false/1/true/0/[object FocusEvent] ; focusout:input#in1>div#a:true/true/true/false/1/true/0/[object FocusEvent] ; focus:div#a>input#in1:true/false/true/false/1/true/0/[object FocusEvent] ; focus:div#a>input#in1:true/false/true/false/1/true/0/[object FocusEvent] ; focusin:div#a>input#in1:true/true/true/false/1/true/0/[object FocusEvent] ; focusin:div#a>input#in1:true/true/true/false/1/true/0/[object FocusEvent]
activeElement dp: "body" || "####,
    );
}
