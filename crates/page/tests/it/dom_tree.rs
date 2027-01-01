//! Дерево DOM: живые коллекции, тождество объектов, атрибуты и узлы `Attr`,
//! вставка и перемещение (в том числе круговые), символьные данные, разбор и
//! сериализация HTML. Ожидания — вывод Chrome 157 (`./x chrome`) на этом сценарии.
#![forbid(unsafe_code)]

use untra_page::{LoadOptions, Page};

const SCRIPT: &str = r####"(() => { const out=[]; const t=(n,f)=>{try{out.push(n+': '+f())}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
const d=document;
t('live nodelist',()=>{const a=d.createElement('div');const n=a.childNodes;const r=[n.length];a.appendChild(d.createElement('i'));r.push(n.length);a.appendChild(d.createTextNode('x'));r.push(n.length,n[1].nodeType,n.item(2));a.removeChild(a.firstChild);r.push(n.length);return r.join()});
t('live children',()=>{const a=d.createElement('div');const c=a.children;a.innerHTML='<i></i>t<b></b>';const r=[c.length];a.firstChild.remove();r.push(c.length,c[0].tagName);a.insertBefore(d.createElement('u'),a.firstChild);r.push(c[0].tagName,c.length);return r.join()});
t('live tag',()=>{const a=d.createElement('div');const c=a.getElementsByTagName('p');a.innerHTML='<p></p><div><p></p></div>';const r=[c.length];a.firstChild.remove();r.push(c.length);return r.join()});
t('live class',()=>{const a=d.createElement('div');a.innerHTML='<p class=x></p><p></p>';const c=a.getElementsByClassName('x');const r=[c.length];a.lastChild.className='x';r.push(c.length);a.firstChild.className='';r.push(c.length);return r.join()});
t('live attrs',()=>{const a=d.createElement('div');const m=a.attributes;const r=[m.length];a.setAttribute('a','1');a.id='z';r.push(m.length,m[1].name,m.a.value);a.removeAttribute('a');r.push(m.length,m[0].name,m.a);return r.join()});
t('live attr node',()=>{const a=d.createElement('div');a.setAttribute('a','1');const n=a.getAttributeNode('a');a.setAttribute('a','2');const r=[n.value,n.ownerElement===a];n.value='3';r.push(a.getAttribute('a'));a.removeAttribute('a');r.push(n.value,n.ownerElement,a.getAttributeNode('a'));a.setAttribute('a','4');r.push(a.getAttributeNode('a')===n,n.value);return r.join()});
t('setAttributeNode',()=>{const a=d.createElement('div');const b=d.createElement('p');a.setAttribute('k','1');const n=d.createAttribute('k');n.value='2';const old=a.setAttributeNode(n);return [old.value,old.ownerElement,n.ownerElement===a,a.getAttribute('k'),a.getAttributeNode('k')===n,a.attributes.length,a.setAttributeNode(n)===n].join()});
t('setNamedItem',()=>{const a=d.createElement('div');const n=d.createAttribute('q');n.value='v';const r=[a.attributes.setNamedItem(n),a.getAttribute('q'),a.attributes.removeNamedItem('q')===n,a.hasAttribute('q')];return r.join()});
t('clone attrs',()=>{const a=d.createElement('div');a.setAttribute('a','1');a.setAttributeNS('http://www.w3.org/1999/xlink','xlink:href','u');const c=a.cloneNode();return [c.getAttribute('a'),c.attributes.length,c.attributes[1].prefix,c.attributes[0]===a.attributes[0],c.attributes[0].isEqualNode(a.attributes[0])].join()});
t('clone attr node',()=>{const a=d.createAttribute('x');a.value='y';const c=a.cloneNode();return [c.name,c.value,c.ownerElement,c===a].join()});
t('clone deep',()=>{const a=d.createElement('div');a.innerHTML='<p>a<!--c--></p>';const c=a.cloneNode(true);return [c.innerHTML,c.firstChild!==a.firstChild,c.firstChild.firstChild.ownerDocument===d, a.cloneNode(false).innerHTML].join()});
t('clone doctype',()=>{const c=d.doctype.cloneNode();return [c.name,c.nodeType,c.ownerDocument===d,c.parentNode].join()});
t('circular',()=>{const a=d.createElement('a'),b=d.createElement('b'),c=d.createElement('c');a.appendChild(b);b.appendChild(c);try{c.appendChild(a)}catch(e){return e.message}});
t('circular2',()=>{const a=d.createElement('a'),b=d.createElement('b');a.appendChild(b);try{b.insertBefore(a,null)}catch(e){return e.message}});
t('circular3',()=>{const a=d.createElement('a'),b=d.createElement('b');a.appendChild(b);try{b.replaceChild(a,d.createTextNode('x'))}catch(e){return e.name+'|'+e.message}});
t('move',()=>{const a=d.createElement('a'),b=d.createElement('b'),x=d.createElement('x');a.appendChild(x);b.appendChild(x);return [a.childNodes.length,b.childNodes.length,x.parentNode===b].join()});
t('append self order',()=>{const a=d.createElement('a');a.innerHTML='<i></i><b></b><u></u>';a.appendChild(a.firstChild);return a.innerHTML});
t('insertBefore self',()=>{const a=d.createElement('a');a.innerHTML='<i></i><b></b>';a.insertBefore(a.lastChild,a.lastChild);return a.innerHTML});
t('frag move',()=>{const a=d.createElement('a');const f=d.createDocumentFragment();f.append('x',d.createElement('i'));a.appendChild(f);return [a.innerHTML,f.childNodes.length].join()});
t('frag doc ok',()=>{const e=d.createDocumentFragment();e.appendChild(d.createComment('c'));d.insertBefore(e,d.documentElement);return d.childNodes.length+','+d.firstChild.nodeType});
t('doc text',()=>d.appendChild(d.createTextNode('x')));
t('doc2 el',()=>d.appendChild(d.createElement('p')));
t('replaceChild el',()=>{const e=d.createElement('html');const old=d.documentElement;d.replaceChild(e,old);const r=d.documentElement===e;d.replaceChild(old,e);return r+','+(d.documentElement===old)});
t('dt move',()=>{const dt=d.doctype;d.removeChild(dt);d.insertBefore(dt,d.firstChild);return d.firstChild===dt});
t('dt append',()=>{const dt=d.doctype;d.removeChild(dt);try{d.appendChild(dt)}catch(e){d.insertBefore(dt,d.firstChild);return e.message}});
t('dt into el',()=>d.createElement('a').appendChild(d.doctype));
t('adopt',()=>{const a=d.createElement('a');a.innerHTML='<i></i>';const r=d.adoptNode(a);return [r===a,a.ownerDocument===d,a.firstChild.ownerDocument===d].join()});
t('adopt in tree',()=>{const a=d.createElement('a');d.body.appendChild(a);d.adoptNode(a);return [a.parentNode,a.isConnected].join()});
t('rootnode',()=>{const a=d.createElement('a');return [a.getRootNode()===a,d.createTextNode('').getRootNode().nodeName].join()});
t('contains',()=>{const a=d.createElement('a');return [a.contains(a),d.contains(d.body),d.body.contains(d),d.contains(d.doctype)].join()});
t('pos child',()=>{const a=d.createElement('a');a.innerHTML='<i></i><b></b>';const[i,b]=a.children;return [i.compareDocumentPosition(b),b.compareDocumentPosition(i),a.compareDocumentPosition(i),i.compareDocumentPosition(a)].join()});
t('pos attr',()=>{const a=d.createElement('a');a.setAttribute('x','1');a.setAttribute('y','2');const[x,y]=a.attributes;return [a.compareDocumentPosition(x),x.compareDocumentPosition(a),x.compareDocumentPosition(y),y.compareDocumentPosition(x)].join()});
t('pos disc',()=>{const a=d.createElement('a'),b=d.createElement('b');const p=a.compareDocumentPosition(b),q=b.compareDocumentPosition(a);return [p&1,q&1,(p&6)!==(q&6),p&32].join()});
t('equal deep',()=>{const a=d.createElement('a'),b=d.createElement('a');a.innerHTML=b.innerHTML='<i x=1 y=2></i>t';const c=d.createElement('a');c.innerHTML='<i y=2 x=1></i>t';return [a.isEqualNode(b),a.isEqualNode(c),d.createTextNode('a').isEqualNode(d.createTextNode('a')),d.createTextNode('a').isEqualNode(d.createComment('a'))].join()});
t('nodeValue el',()=>{const a=d.createElement('a');a.nodeValue='x';return a.nodeValue});
t('textContent set text',()=>{const x=d.createTextNode('a');x.textContent='b';const c=d.createComment('c');c.nodeValue='d';return x.nodeValue+c.nodeValue+c.textContent});
t('textContent get',()=>{const a=d.createElement('a');a.innerHTML='x<!--c--><b>y</b>';return a.textContent});
t('textContent attr',()=>{const a=d.createElement('a');a.id='q';const n=a.getAttributeNode('id');n.textContent='z';return a.id+n.nodeValue});
t('innerHTML special',()=>{const a=d.createElement('div');a.innerHTML='<script>1<2</script><style>a>b{}</style><p>&nbsp;&amp;"</p><img src=x><br/>';return a.innerHTML});
t('innerHTML attr',()=>{const a=d.createElement('div');a.innerHTML='<p a="1&quot;2" b=\'x\' c>';return a.innerHTML});
t('innerHTML table',()=>{const a=d.createElement('table');a.innerHTML='<tr><td>x';return a.innerHTML});
t('innerHTML select',()=>{const a=d.createElement('select');a.innerHTML='<option>1<option>2';return a.innerHTML});
t('outerHTML',()=>{const a=d.createElement('div');a.id='i';a.className='c';return a.outerHTML});
t('outerHTML dt',()=>d.doctype.nodeName+d.documentElement.outerHTML.slice(0,12));
t('outerHTML replace refs',()=>{const a=d.createElement('div');a.innerHTML='<p></p>';const p=a.firstChild;p.outerHTML='<b></b>';return [a.innerHTML,p.parentNode,a.firstChild.tagName].join()});
t('insertAdjacent frag',()=>{const f=d.createDocumentFragment();const p=d.createElement('p');f.appendChild(p);p.insertAdjacentHTML('beforebegin','x');return f.childNodes.length});
t('children frag',()=>{const f=d.createDocumentFragment();f.append(d.createElement('a'),'t',d.createElement('b'));return [f.children.length,f.firstElementChild.tagName,f.lastElementChild.tagName,f.childElementCount,f.textContent].join()});
t('append doc',()=>d.createElement('a').append(d));
t('append attr',()=>d.createElement('a').append(d.createAttribute('x')));
t('prepend to doc',()=>{d.prepend(d.createComment('c'));const r=d.firstChild.nodeType;d.firstChild.remove();return r});
t('replaceChildren doc',()=>d.replaceChildren('x'));
t('before bad',()=>{const a=d.createElement('a');const b=d.createElement('b');a.appendChild(b);b.before(a)});
t('after multiple',()=>{const a=d.createElement('a');a.innerHTML='<i></i>';a.firstChild.after(d.createTextNode('1'),'2',d.createElement('b'));return a.innerHTML});
t('replaceWith self',()=>{const a=d.createElement('a');a.innerHTML='<i></i><b></b>';a.firstChild.replaceWith(a.firstChild,a.lastChild);return a.innerHTML});
t('remove noparent',()=>{d.createElement('a').remove();d.createTextNode('x').remove();return 'ok'});
t('normalize deep',()=>{const a=d.createElement('a');a.innerHTML='<b></b>';const b=a.firstChild;b.append('1','','2');b.appendChild(d.createComment('c'));b.append('3');a.normalize();return [b.childNodes.length,b.firstChild.nodeValue,b.lastChild.nodeValue,b.childNodes[1].nodeType].join()});
t('id class reflect',()=>{const a=d.createElement('a');a.id='x';a.className='a b';return [a.getAttribute('id'),a.getAttribute('class'),a.id,a.className,a.attributes.length].join()});
t('classList live',()=>{const a=d.createElement('a');const c=a.classList;a.className='x y';const r=[c.length,c.contains('y')];c.add('z');r.push(a.className);a.setAttribute('class','');r.push(c.length);c.value='p q';r.push(a.className,c[1]);return r.join()});
t('classList toggle force',()=>{const a=d.createElement('a');return [a.classList.toggle('x',false),a.hasAttribute('class'),a.classList.toggle('x',true),a.className].join()});
t('classList replace dup',()=>{const a=d.createElement('a');a.className='a b c';a.classList.replace('c','a');return a.className});
t('classList add multi',()=>{const a=d.createElement('a');a.classList.add('a','b','a');return a.className});
t('classList item idx',()=>{const a=d.createElement('a');a.className=' a  b ';return [a.classList.length,a.classList.item(1),a.classList[1],a.classList[5],a.classList.value+'|'].join()});
t('classList iter',()=>{const a=d.createElement('a');a.className='a b';return [[...a.classList].join(),[...a.classList.keys()].join(),[...a.classList.entries()].join(';'),typeof a.classList.forEach].join()});
t('attr names order',()=>{const a=d.createElement('a');a.setAttribute('b','1');a.setAttribute('a','2');a.setAttribute('B','3');return a.getAttributeNames().join()});
t('setAttribute value coerce',()=>{const a=d.createElement('a');a.setAttribute('x',null);a.setAttribute('y',undefined);a.setAttribute('z',12);return [a.getAttribute('x'),a.getAttribute('y'),a.getAttribute('z')].join()});
t('getAttribute missing',()=>d.createElement('a').getAttribute('q'));
t('getAttributeNS missing',()=>d.createElement('a').getAttributeNS(null,'q'));
t('getAttributeNS null ns',()=>{const a=d.createElement('a');a.setAttribute('q','1');return [a.getAttributeNS(null,'q'),a.getAttributeNS('','q'),a.getAttributeNS('x','q')].join()});
t('setAttributeNS update',()=>{const a=d.createElement('a');a.setAttributeNS('http://x/','p:q','1');a.setAttributeNS('http://x/','r:q','2');return [a.attributes.length,a.attributes[0].name,a.getAttributeNS('http://x/','q')].join()});
t('hasAttributes',()=>{const a=d.createElement('a');const r=[a.hasAttributes()];a.id='';r.push(a.hasAttributes());return r.join()});
t('attr value types',()=>{const a=d.createElement('a');a.setAttribute('x','1');const n=a.getAttributeNode('x');n.value=5;return [a.getAttribute('x'),typeof n.value,n.specified,Object.prototype.toString.call(n),n instanceof Node,n.nodeType,n.firstChild,n.childNodes.length].join()});
t('attr append child',()=>{const a=d.createElement('a');a.setAttribute('x','1');a.getAttributeNode('x').appendChild(d.createTextNode('x'))});
t('attr in tree',()=>{const a=d.createElement('a');a.setAttribute('x','1');return d.createElement('b').appendChild(a.getAttributeNode('x'))});
t('el ns props',()=>{const e=d.createElementNS('http://www.w3.org/2000/svg','circle');return [e.tagName,e.nodeName,e.localName,e.prefix,e.namespaceURI,e.outerHTML].join()});
t('el ns null',()=>{const e=d.createElementNS(null,'Foo');return [e.tagName,e.localName,e.namespaceURI,e.outerHTML].join()});
t('gebtn svg',()=>{const a=d.createElement('div');a.appendChild(d.createElementNS('http://www.w3.org/2000/svg','Rect'));return [a.getElementsByTagName('rect').length,a.getElementsByTagName('Rect').length,a.getElementsByTagNameNS('http://www.w3.org/2000/svg','Rect').length,a.getElementsByTagNameNS('*','*').length].join()});
t('gebi detached',()=>{const a=d.createElement('div');a.id='zz';return [d.getElementById('zz'),(d.body.appendChild(a),d.getElementById('zz')===a),d.getElementById('')].join()});
t('gebi first',()=>{const a=d.createElement('div');a.innerHTML='<p id=k>1</p><p id=k>2</p>';d.body.appendChild(a);const r=d.getElementById('k').textContent;a.remove();return r});
t('documentElement',()=>[d.documentElement.nodeName,d.body.nodeName,d.doctype.nodeType,d.doctype.publicId===''].join());
t('doctype props',()=>{const x=d.doctype;return [x.name,x.publicId,x.systemId,x.nodeValue,Object.prototype.toString.call(x),x.constructor.name].join()});
t('ctor classes',()=>[Object.prototype.toString.call(new Comment()),Object.prototype.toString.call(new Text()),Object.prototype.toString.call(new DocumentFragment()),Object.prototype.toString.call(d.createComment('')),Object.prototype.toString.call(d.createDocumentFragment())].join());
t('ctor no new',()=>Text('x'));
t('Text split attach',()=>{const a=d.createElement('a');a.innerHTML='abcd';const x=a.firstChild;x.splitText(1).splitText(1);return [a.childNodes.length,a.innerHTML,x.wholeText,a.lastChild.wholeText].join()});
t('Text split orphan',()=>{const x=d.createTextNode('abcd');const y=x.splitText(1);return [x.nodeValue,y.nodeValue,y.parentNode,y.ownerDocument===d].join()});
t('cd utf16',()=>{const x=d.createTextNode('a😀b');return [x.length,x.substringData(1,2)==='😀',x.substringData(1,1).length,x.nodeValue.length].join()});
t('cd big count',()=>{const x=d.createTextNode('abc');x.deleteData(1,4294967295);return x.nodeValue});
t('cd arg coerce',()=>{const x=d.createTextNode('abc');x.insertData(1,undefined);x.appendData(null);return x.nodeValue});
t('cd comment methods',()=>{const c=d.createComment('abc');c.replaceData(1,1,'XYZ');return c.nodeValue+c.length});
t('cd before after',()=>{const a=d.createElement('a');a.innerHTML='x';const t=a.firstChild;t.before('b');t.after('c',d.createElement('i'));return a.innerHTML});
t('cd sibling el',()=>{const a=d.createElement('a');a.innerHTML='<i></i>t<b></b>';return [a.childNodes[1].previousElementSibling.tagName,a.childNodes[1].nextElementSibling.tagName,d.createComment('').nextElementSibling].join()});
t('nodeType consts',()=>[Node.ELEMENT_NODE,Node.ATTRIBUTE_NODE,Node.TEXT_NODE,Node.CDATA_SECTION_NODE,Node.COMMENT_NODE,Node.DOCUMENT_NODE,Node.DOCUMENT_TYPE_NODE,Node.DOCUMENT_FRAGMENT_NODE,Node.DOCUMENT_POSITION_DISCONNECTED,Node.DOCUMENT_POSITION_PRECEDING,Node.DOCUMENT_POSITION_FOLLOWING,Node.DOCUMENT_POSITION_CONTAINS,Node.DOCUMENT_POSITION_CONTAINED_BY,d.body.ELEMENT_NODE].join());
t('nodelist proto',()=>[Object.prototype.toString.call(d.childNodes),typeof d.childNodes.forEach,typeof d.childNodes.entries,[...d.childNodes].length,d.childNodes.length].join());
t('htmlcoll proto',()=>[Object.prototype.toString.call(d.children),typeof d.children.forEach,typeof d.children[Symbol.iterator],[...d.children].length].join());
t('nnm iter',()=>{const a=d.createElement('a');a.id='x';return [typeof a.attributes[Symbol.iterator],[...a.attributes].map(x=>x.name).join()].join()});
t('liveness gc-ish',()=>{let s=0;for(let i=0;i<200;i++){const a=d.createElement('div');const c=a.children;a.innerHTML='<i></i>'.repeat(5);s+=c.length}return s});
t('ownerDoc el',()=>[d.createElement('a').ownerDocument===d,d.createTextNode('').ownerDocument===d,d.createAttribute('a').ownerDocument===d,d.body.ownerDocument===d].join());
t('parentElement',()=>{const a=d.createElement('a');const f=d.createDocumentFragment();f.appendChild(a);return [a.parentElement,a.parentNode===f,d.documentElement.parentElement,d.documentElement.parentNode===d].join()});
t('baseURI',()=>[typeof d.createElement('a').baseURI,d.createElement('a').baseURI===d.baseURI].join());
t('isConnected frag',()=>{const f=d.createDocumentFragment();const a=d.createElement('a');f.appendChild(a);return [a.isConnected,f.isConnected].join()});
t('title via children',()=>{const h=d.documentElement.firstChild;return h.nodeName+h.childNodes.length+h.firstChild.nodeName+h.firstChild.textContent});
return out.join('\n')})()"####;

const EXPECTED: &str = r####"live nodelist: 0,1,2,3,,1
live children: 2,1,B,U,2
live tag: 2,1
live class: 1,2,1
live attrs: 0,2,id,1,1,id,
live attr node: 2,true,3,3,,,false,3
setAttributeNode: 1,,true,2,true,1,true
setNamedItem: ,v,true,false
clone attrs: 1,2,xlink,false,true
clone attr node: x,y,,false
clone deep: <p>a<!--c--></p>,true,true,
clone doctype: html,10,true,
circular: Failed to execute 'appendChild' on 'Node': The new child element contains the parent.
circular2: Failed to execute 'insertBefore' on 'Node': The new child element contains the parent.
circular3: HierarchyRequestError|Failed to execute 'replaceChild' on 'Node': The new child element contains the parent.
move: 0,1,true
append self order: <b></b><u></u><i></i>
insertBefore self: <i></i><b></b>
frag move: x<i></i>,0
frag doc ok: 3,10
doc text: !HierarchyRequestError|Failed to execute 'appendChild' on 'Node': Nodes of type '#text' may not be inserted inside nodes of type '#document'.
doc2 el: !HierarchyRequestError|Failed to execute 'appendChild' on 'Node': Only one element on document allowed.
replaceChild el: true,true
dt move: true
dt append: Failed to execute 'appendChild' on 'Node': Can't insert a doctype after the root element.
dt into el: !HierarchyRequestError|Failed to execute 'appendChild' on 'Node': Nodes of type 'html' may not be inserted inside nodes of type 'A'.
adopt: true,true,true
adopt in tree: ,false
rootnode: true,#text
contains: true,true,false,true
pos child: 4,2,20,10
pos attr: 20,10,36,34
pos disc: 1,1,true,32
equal deep: true,true,true,false
nodeValue el: null
textContent set text: bdd
textContent get: xy
textContent attr: zz
innerHTML special: <script>1<2</script><style>a>b{}</style><p>&nbsp;&amp;"</p><img src="x"><br>
innerHTML attr: <p a="1&quot;2" b="x" c=""></p>
innerHTML table: <tbody><tr><td>x</td></tr></tbody>
innerHTML select: <option>1</option><option>2</option>
outerHTML: <div id="i" class="c"></div>
outerHTML dt: html<html><head>
outerHTML replace refs: <b></b>,,B
insertAdjacent frag: 2
children frag: 2,A,B,2,t
append doc: !HierarchyRequestError|Failed to execute 'append' on 'Element': Nodes of type '#document' may not be inserted inside nodes of type 'A'.
append attr: !HierarchyRequestError|Failed to execute 'append' on 'Element': Nodes of type 'x' may not be inserted inside nodes of type 'A'.
prepend to doc: 8
replaceChildren doc: !HierarchyRequestError|Failed to execute 'replaceChildren' on 'Document': Nodes of type '#text' may not be inserted inside nodes of type '#document'.
before bad: !HierarchyRequestError|Failed to execute 'before' on 'Element': The new child element contains the parent.
after multiple: <i></i>12<b></b>
replaceWith self: <i></i><b></b>
remove noparent: ok
normalize deep: 3,12,3,8
id class reflect: x,a b,x,a b,2
classList live: 2,true,x y z,0,p q,q
classList toggle force: false,false,true,x
classList replace dup: a b
classList add multi: a b
classList item idx: 2,b,b,, a  b |
classList iter: a,b,0,1,0,a;1,b,function
attr names order: b,a
setAttribute value coerce: null,undefined,12
getAttribute missing: null
getAttributeNS missing: null
getAttributeNS null ns: 1,1,
setAttributeNS update: 1,p:q,2
hasAttributes: false,true
attr value types: 5,string,true,[object Attr],true,2,,0
attr append child: !HierarchyRequestError|Failed to execute 'appendChild' on 'Node': This node type does not support this method.
attr in tree: !HierarchyRequestError|Failed to execute 'appendChild' on 'Node': Nodes of type 'x' may not be inserted inside nodes of type 'B'.
el ns props: circle,circle,circle,,http://www.w3.org/2000/svg,<circle></circle>
el ns null: Foo,Foo,,<Foo></Foo>
gebtn svg: 0,1,1,1
gebi detached: ,true,
gebi first: 1
documentElement: HTML,BODY,10,true
doctype props: html,,,,[object DocumentType],DocumentType
ctor classes: [object Comment],[object Text],[object DocumentFragment],[object Comment],[object DocumentFragment]
ctor no new: !TypeError|Failed to construct 'Text': Please use the 'new' operator, this DOM object constructor cannot be called as a function.
Text split attach: 3,abcd,abcd,abcd
Text split orphan: a,bcd,,true
cd utf16: 4,true,1,4
cd big count: a
cd arg coerce: aundefinedbcnull
cd comment methods: aXYZc5
cd before after: bxc<i></i>
cd sibling el: I,B,
nodeType consts: 1,2,3,4,8,9,10,11,1,2,4,8,16,1
nodelist proto: [object NodeList],function,function,3,3
htmlcoll proto: [object HTMLCollection],undefined,function,1
nnm iter: function,id
liveness gc-ish: 1000
ownerDoc el: true,true,true,true
parentElement: ,true,,true
baseURI: string,true
isConnected frag: false,false
title via children: HEAD1TITLEref"####;

#[test]
fn tree_scenario_matches_chrome() {
    let opts = LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(
        b"<!DOCTYPE html><html><head><title>ref</title></head><body></body></html>",
        opts,
    )
    .expect("загрузка");
    let out = p.evaluate(SCRIPT).expect("сценарий");
    let (got, want): (Vec<&str>, Vec<&str>) = (out.lines().collect(), EXPECTED.lines().collect());
    let bad: Vec<String> = got
        .iter()
        .zip(&want)
        .filter(|(g, w)| g != w)
        .map(|(g, w)| format!("  получено: {g}
  Chrome:   {w}"))
        .collect();
    assert!(bad.is_empty() && got.len() == want.len(), "расхождения ({} из {}):
{}", bad.len(), want.len(), bad.join("
"));
}
