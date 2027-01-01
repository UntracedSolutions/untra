//! Дерево DOM: поведение, сверенное с Chrome 157 (`./x chrome`). Ожидания — вывод
//! Chrome на том же сценарии (документ `<title>ref</title>`); из сценария исключены
//! строки с подклассами HTML-элементов и SVG: их сверяют `dom_elements.rs` и
//! `dom_svg_style.rs`.
#![forbid(unsafe_code)]

use untra_page::{LoadOptions, Page};

fn load(html: &[u8]) -> Page {
    let opts = LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT };
    Page::load_with(html, opts).expect("загрузка")
}

const SCRIPT: &str = r####"(() => { const out=[]; const t=(n,f)=>{try{out.push(n+': '+f())}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
const d=document; const div=d.createElement('div'); div.setAttribute('Class','a b'); div.setAttribute('id','i');
t('cache tag',()=>d.getElementsByTagName('a')===d.getElementsByTagName('a'));
t('cache tag el',()=>div.getElementsByTagName('a')===div.getElementsByTagName('a'));
t('cache cls',()=>d.getElementsByClassName('a')===d.getElementsByClassName('a'));
t('cache ch',()=>div.children===div.children);
t('cache nn',()=>div.childNodes===div.childNodes && div.attributes===div.attributes && div.classList===div.classList);
t('attrnode id',()=>div.getAttributeNode('id')===div.getAttributeNode('id'));
t('attr props',()=>{const a=div.getAttributeNode('class');return [a.name,a.value,a.localName,a.namespaceURI,a.prefix,a.ownerElement===div,a.specified,a.nodeType,a.nodeName,a.parentNode,a.isConnected,a.textContent,a.nodeValue,a.getRootNode()===a,a.ownerDocument===d].join('|')});
t('attr proto',()=>Object.getPrototypeOf(Attr.prototype)===Node.prototype);
t('invalid attr',()=>div.setAttribute('a b','x'));
t('invalid el',()=>d.createElement('a b'));
t('ns prefix',()=>d.createElementNS(null,'a:b'));
t('ns xml',()=>d.createElementNS('http://x','xml:b'));
t('ns xmlns',()=>d.createElementNS('http://x','xmlns:b'));
t('setAttr',()=>{div.setAttribute('FOO','1');return div.getAttributeNames().join(',')+'|'+div.getAttribute('foo')+'|'+div.hasAttribute('FOO')});
t('setAttrNS',()=>{div.setAttributeNS('http://www.w3.org/1999/xlink','xlink:Href','u');const a=div.getAttributeNode('xlink:Href');return [a.name,a.localName,a.prefix,a.namespaceURI,div.getAttributeNS('http://www.w3.org/1999/xlink','Href'),div.getAttribute('xlink:href')].join('|')});
t('setAttrNS bad',()=>div.setAttributeNS(null,'a:b','u'));
t('setAttrNS bad2',()=>div.setAttributeNS('http://x','xmlns:b','u'));
t('toggle',()=>[div.toggleAttribute('zz'),div.toggleAttribute('zz'),div.toggleAttribute('zz',false),div.toggleAttribute('ZZ',true), div.getAttribute('zz')].join(','));
t('toggle bad',()=>div.toggleAttribute('a b'));
t('cl add',()=>{div.classList.add('c');return div.className+'|'+div.classList.length+'|'+div.classList.value});
t('cl empty',()=>div.classList.add(''));
t('cl space',()=>div.classList.add('a b'));
t('cl contains empty',()=>div.classList.contains(''));
t('cl toggle',()=>[div.classList.toggle('x'),div.classList.toggle('x'),div.classList.toggle('x',true),div.classList.toggle('x',true)].join());
t('cl replace',()=>[div.classList.replace('a','q'),div.classList.replace('nope','q'),div.className].join('|'));
t('cl replace bad',()=>div.classList.replace('','q'));
t('cl replace bad2',()=>div.classList.replace('a','q r'));
t('cl supports',()=>div.classList.supports('x'));
t('cl iter',()=>[...div.classList].join()+'|'+Object.prototype.toString.call(div.classList)+'|'+String(div.classList)+'|'+div.classList[0]+'|'+div.classList.item(99));
t('cl rm',()=>{div.classList.remove('x','nope');return div.className});
t('cl add dup',()=>{div.className='a  a b';div.classList.add('b');return div.className});
t('cl remove nonexistent no attr',()=>{const e=d.createElement('p');e.classList.remove('a');return e.hasAttribute('class')});
t('cl add none',()=>{const e=d.createElement('p');e.classList.add();return e.hasAttribute('class')});
t('removeAttr',()=>{div.removeAttribute('nope');return div.removeAttributeNode(div.getAttributeNode('id')).name});
t('removeAttrNode bad',()=>div.removeAttributeNode(d.createAttribute?d.createAttribute('x'):null));
t('setAttrNode inuse',()=>{const e=d.createElement('p');return e.setAttributeNode(div.getAttributeNode('class'))});
t('nnm',()=>{const m=div.attributes;return [m.length,m[0].name,m.item(0).name,m.getNamedItem('class')===div.getAttributeNode('class'),Object.getOwnPropertyNames(m).join(),Object.prototype.toString.call(m)].join('|')});
t('nnm rm',()=>{const m=div.attributes;return m.removeNamedItem('nope')});
t('hasFeature',()=>d.implementation.hasFeature('a','b')+'|'+d.implementation.constructor.name);
t('nodeName',()=>[d.nodeName,d.createTextNode('').nodeName,d.createComment('').nodeName,d.createDocumentFragment().nodeName,d.doctype.nodeName,d.doctype.name,d.doctype.publicId+'|'+d.doctype.systemId].join());
t('nodeValue',()=>{const x=d.createTextNode('abc'); x.nodeValue=null; return [JSON.stringify(x.nodeValue),d.nodeValue,div.nodeValue,d.doctype.nodeValue,d.doctype.textContent,d.createDocumentFragment().textContent].join()});
t('pos',()=>{const a=d.createElement('a'),b=d.createElement('b');a.appendChild(b);return [a.compareDocumentPosition(b),b.compareDocumentPosition(a),a.compareDocumentPosition(d.createElement('x')),a.compareDocumentPosition(a),a.contains(b),a.contains(null),a.isSameNode(null)].join()});
t('contains bad',()=>div.contains(1));
t('getRoot',()=>{const a=d.createElement('a'),b=d.createElement('b');a.appendChild(b);return [b.getRootNode()===a, d.body.getRootNode()===d, d.body.getRootNode({composed:true})===d].join()});
t('clone',()=>{const a=d.createElement('a');a.id='q';a.appendChild(d.createTextNode('t'));const c=a.cloneNode(true);return [c.outerHTML,c===a,c.ownerDocument===d,a.cloneNode().childNodes.length,d.createTextNode('z').cloneNode().nodeValue].join('|')});
t('clone doc',()=>d.cloneNode(false).constructor.name+d.cloneNode(true).childNodes.length);
t('normalize',()=>{const a=d.createElement('a');a.append('x','',  'y');a.appendChild(d.createTextNode(''));a.normalize();return a.childNodes.length+a.firstChild.nodeValue});
t('equal',()=>{const a=d.createElement('a'),b=d.createElement('a');a.id=b.id='x';return [a.isEqualNode(b),a.isEqualNode(null),a.isEqualNode(d.createElement('a'))].join()});
t('append str',()=>{const a=d.createElement('a');a.append('x',d.createElement('b'),1);return a.innerHTML});
t('append null',()=>{const a=d.createElement('a');a.append(null,undefined);return a.innerHTML});
t('prepend',()=>{const a=d.createElement('a');a.innerHTML='<i></i>';a.prepend('p');return a.innerHTML});
t('before parentless',()=>{const a=d.createElement('a');a.before('x');return 'ok'});
t('after/rw',()=>{const a=d.createElement('a');a.innerHTML='<i></i><u></u>';const i=a.firstChild;i.after('A','B');i.before('C');a.lastChild.replaceWith('R',d.createElement('s'));return a.innerHTML});
t('replaceChildren',()=>{const a=d.createElement('a');a.innerHTML='<i></i>';a.replaceChildren('x',d.createElement('b'));return a.innerHTML});
t('childEl',()=>{const a=d.createElement('a');a.innerHTML='t<i></i>u<b></b>v';return [a.childElementCount,a.firstElementChild.tagName,a.lastElementChild.tagName,a.children.length,a.children[1].previousElementSibling.tagName,a.firstChild.nextElementSibling.tagName,a.lastChild.previousElementSibling.tagName].join()});
t('coll',()=>{const a=d.createElement('a');a.innerHTML='<i id=x name=y></i><b></b>';const c=a.children;return [c.length,c.item(1).tagName,c.item(5),c[7],c.namedItem('x').tagName,c.namedItem('y').tagName,c.x.tagName,Object.prototype.toString.call(c),Object.getOwnPropertyNames(c).join(),c.namedItem('')].join('|')});
t('gebi',()=>{const a=d.createElement('a');a.innerHTML='<i id=x></i>';return String(d.getElementById('x'))+d.getElementById('')});
t('frag',()=>{const f=new DocumentFragment();f.appendChild(d.createElement('a'));return [f.nodeType,f.getElementById('zz'),f.childElementCount,f.constructor.name,f.ownerDocument===d].join()});
t('Text ctor',()=>{const x=new Text('a');const y=new Text();const c=new Comment('c');return [x.nodeValue,JSON.stringify(y.nodeValue),c.nodeValue,c.nodeName,x.ownerDocument===d,c.constructor.name,Object.getPrototypeOf(Comment.prototype)===CharacterData.prototype].join()});
t('split',()=>{const a=d.createElement('a');a.innerHTML='abcd';const x=a.firstChild;const y=x.splitText(2);return [x.nodeValue,y.nodeValue,a.childNodes.length,x.wholeText,y.wholeText].join()});
t('split bad',()=>d.createTextNode('ab').splitText(3));
t('cd',()=>{const x=d.createTextNode('abcdef');return [x.substringData(1,2),x.length,x.substringData(2,100)].join()});
t('cd bad',()=>d.createTextNode('ab').substringData(3,1));
t('cd bad2',()=>d.createTextNode('ab').insertData(3,'x'));
t('cd bad3',()=>d.createTextNode('ab').deleteData(3,1));
t('cd bad4',()=>d.createTextNode('ab').replaceData(3,1,'x'));
t('cd ops',()=>{const x=d.createTextNode('a😀b');x.appendData('Z');x.insertData(1,'-');x.deleteData(0,1);x.replaceData(1,2,'**');return x.nodeValue+x.length});
t('title',()=>[d.title].join());
t('body set',()=>{d.body=null});
t('pos2',()=>[Node.DOCUMENT_POSITION_DISCONNECTED,Node.ELEMENT_NODE,Node.prototype.DOCUMENT_NODE,Node.DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC].join());
t('adopt',()=>{const e=d.createElement('p');return d.adoptNode(e)===e});
t('adopt doc',()=>d.adoptNode(d));
t('createDoc',()=>d.createDocumentFragment().constructor.name+d.createComment('x').outerHTML);
t('innerHTML',()=>{const a=d.createElement('div');a.innerHTML='<p class=a>x&amp;&lt;<br><!--c--></p>';return a.innerHTML+'|'+a.firstChild.outerHTML});
t('outerHTML set',()=>{const a=d.createElement('div');a.innerHTML='<p></p>';a.firstChild.outerHTML='<i></i><b></b>';return a.innerHTML});
t('outerHTML set noparent',()=>{const a=d.createElement('div');a.outerHTML='<i></i>'});
t('outerHTML set doc',()=>{d.documentElement.outerHTML='<i></i>'});
t('iAH',()=>{const a=d.createElement('div');a.innerHTML='<p></p>';const p=a.firstChild;p.insertAdjacentHTML('beforebegin','<i></i>');p.insertAdjacentHTML('afterbegin','<b></b>');p.insertAdjacentHTML('beforeend','<u></u>');p.insertAdjacentHTML('AFTEREND','x');return a.innerHTML});
t('iAH bad',()=>d.createElement('p').insertAdjacentHTML('zz','x'));
t('iAH noparent',()=>d.createElement('p').insertAdjacentHTML('beforebegin','x'));
t('textContent set',()=>{const a=d.createElement('div');a.innerHTML='<p></p>';a.textContent='';return a.childNodes.length});
t('doc textContent',()=>{d.textContent='x';return d.childNodes.length});
t('children doc',()=>[d.children.length,d.childElementCount,d.firstElementChild.tagName,d.lastElementChild.tagName].join());
t('ownerDoc',()=>[d.ownerDocument,d.doctype.ownerDocument===d,d.createDocumentFragment().ownerDocument===d].join());
t('parentElement',()=>[d.documentElement.parentElement,d.documentElement.parentNode===d,d.body.parentElement.tagName].join());
t('isConnected',()=>{const a=d.createElement('a');const r=[a.isConnected];d.body.appendChild(a);r.push(a.isConnected);a.remove();r.push(a.isConnected);return r.join()});
t('insert same pos',()=>{const a=d.createElement('a');a.innerHTML='<i></i><b></b>';a.insertBefore(a.firstChild,a.firstChild);return a.innerHTML});
t('rc same',()=>{const a=d.createElement('a');a.innerHTML='<i></i><b></b>';a.replaceChild(a.firstChild,a.firstChild);return a.innerHTML});
t('rc frag',()=>{const a=d.createElement('a');a.innerHTML='<i></i><b></b>';const f=d.createDocumentFragment();f.append('1',d.createElement('u'));a.replaceChild(f,a.firstChild);return a.innerHTML+f.childNodes.length});
t('ib doc dt',()=>{const x=d.implementation});
t('nodeType',()=>[1,2,3].map(()=>0).length);
t('gtn *',()=>{const a=d.createElement('a');a.innerHTML='<i></i><b></b>';return a.getElementsByTagName('*').length+','+a.getElementsByTagName('I').length+','+a.getElementsByTagNameNS('*','b').length+','+a.getElementsByTagNameNS('http://www.w3.org/1999/xhtml','b').length+','+a.getElementsByTagNameNS('','b').length});
t('gcn',()=>{const a=d.createElement('a');a.innerHTML='<i class="x y"></i><b class="y"></b>';return a.getElementsByClassName('y').length+','+a.getElementsByClassName('x y').length+','+a.getElementsByClassName('').length+','+a.getElementsByClassName(' y ').length});
t('live',()=>{const a=d.createElement('a');const c=a.getElementsByTagName('i');const n=a.childNodes;a.innerHTML='<i></i>';return c.length+','+n.length});
return out.join('\n')})()"####;

const EXPECTED: &str = r####"cache tag: true
cache tag el: true
cache cls: true
cache ch: true
cache nn: true
attrnode id: true
attr props: class|a b|class|||true|true|2|class||false|a b|a b|true|true
attr proto: true
invalid attr: !InvalidCharacterError|Failed to execute 'setAttribute' on 'Element': 'a b' is not a valid attribute name.
invalid el: !InvalidCharacterError|Failed to execute 'createElement' on 'Document': The tag name provided ('a b') is not a valid name.
ns prefix: !NamespaceError|Failed to execute 'createElementNS' on 'Document': The namespace URI provided ('') is not valid for the qualified name provided ('a:b').
ns xml: !NamespaceError|Failed to execute 'createElementNS' on 'Document': The namespace URI provided ('http://x') is not valid for the qualified name provided ('xml:b').
ns xmlns: !NamespaceError|Failed to execute 'createElementNS' on 'Document': The namespace URI provided ('http://x') is not valid for the qualified name provided ('xmlns:b').
setAttr: class,id,foo|1|true
setAttrNS: xlink:Href|Href|xlink|http://www.w3.org/1999/xlink|u|
setAttrNS bad: !NamespaceError|Failed to execute 'setAttributeNS' on 'Element': '' is an invalid namespace for attributes.
setAttrNS bad2: !NamespaceError|Failed to execute 'setAttributeNS' on 'Element': 'http://x' is an invalid namespace for attributes.
toggle: true,false,false,true,
toggle bad: !InvalidCharacterError|Failed to execute 'toggleAttribute' on 'Element': 'a b' is not a valid attribute name.
cl add: a b c|3|a b c
cl empty: !SyntaxError|Failed to execute 'add' on 'DOMTokenList': The token provided must not be empty.
cl space: !InvalidCharacterError|Failed to execute 'add' on 'DOMTokenList': The token provided ('a b') contains HTML space characters, which are not valid in tokens.
cl contains empty: false
cl toggle: true,false,true,true
cl replace: true|false|q b c x
cl replace bad: !SyntaxError|Failed to execute 'replace' on 'DOMTokenList': The token provided must not be empty.
cl replace bad2: !InvalidCharacterError|Failed to execute 'replace' on 'DOMTokenList': The token provided ('q r') contains HTML space characters, which are not valid in tokens.
cl supports: !TypeError|Failed to execute 'supports' on 'DOMTokenList': DOMTokenList has no supported tokens.
cl iter: q,b,c,x|[object DOMTokenList]|q b c x|q|null
cl rm: q b c
cl add dup: a b
cl remove nonexistent no attr: false
cl add none: true
removeAttr: id
removeAttrNode bad: !NotFoundError|Failed to execute 'removeAttributeNode' on 'Element': The node provided is owned by another element.
setAttrNode inuse: !InUseAttributeError|Failed to execute 'setAttributeNode' on 'Element': The node provided is an attribute node that is already an attribute of another Element; attribute nodes must be explicitly cloned.
nnm: 4|class|class|true|0,1,2,3,class,foo,zz|[object NamedNodeMap]
nnm rm: !NotFoundError|Failed to execute 'removeNamedItem' on 'NamedNodeMap': No item with name 'nope' was found.
hasFeature: true|DOMImplementation
nodeName: #document,#text,#comment,#document-fragment,html,html,|
nodeValue: "",,,,,
pos: 20,10,37,0,true,false,false
contains bad: !TypeError|Failed to execute 'contains' on 'Node': parameter 1 is not of type 'Node'.
getRoot: true,true,true
clone: <a id="q">t</a>|false|true|0|z
clone doc: HTMLDocument2
normalize: 1xy
equal: true,false,false
append str: x<b></b>1
append null: nullundefined
prepend: p<i></i>
before parentless: ok
after/rw: C<i></i>ABR<s></s>
replaceChildren: x<b></b>
childEl: 2,I,B,2,I,I,B
coll: 2|B|||I|I|I|[object HTMLCollection]|0,1,x,y|
gebi: nullnull
frag: 11,,1,DocumentFragment,true
Text ctor: a,"",c,#comment,true,Comment,true
split: ab,cd,2,abcd,abcd
split bad: !IndexSizeError|Failed to execute 'splitText' on 'Text': The offset 3 is larger than the Text node's length.
cd: bc,6,cdef
cd bad: !IndexSizeError|Failed to execute 'substringData' on 'CharacterData': The offset 3 is greater than the node's length (2).
cd bad2: !IndexSizeError|Failed to execute 'insertData' on 'CharacterData': The offset 3 is greater than the node's length (2).
cd bad3: !IndexSizeError|Failed to execute 'deleteData' on 'CharacterData': The offset 3 is greater than the node's length (2).
cd bad4: !IndexSizeError|Failed to execute 'replaceData' on 'CharacterData': The offset 3 is greater than the node's length (2).
cd ops: -**bZ5
title: ref
body set: !HierarchyRequestError|Failed to set the 'body' property on 'Document': The 1st argument provided is either null, or an invalid HTMLElement object.
pos2: 1,1,9,32
adopt: true
adopt doc: !NotSupportedError|Failed to execute 'adoptNode' on 'Document': The node provided is of type '#document', which may not be adopted.
createDoc: DocumentFragmentundefined
innerHTML: <p class="a">x&amp;&lt;<br><!--c--></p>|<p class="a">x&amp;&lt;<br><!--c--></p>
outerHTML set: <i></i><b></b>
outerHTML set noparent: undefined
outerHTML set doc: !NoModificationAllowedError|Failed to set the 'outerHTML' property on 'Element': This element's parent is a Document, which may not be modified.
iAH: <i></i><p><b></b><u></u></p>x
iAH bad: !SyntaxError|Failed to execute 'insertAdjacentHTML' on 'Element': The value provided ('zz') is not one of 'beforeBegin', 'afterBegin', 'beforeEnd', or 'afterEnd'.
iAH noparent: !NoModificationAllowedError|Failed to execute 'insertAdjacentHTML' on 'Element': The element has no parent.
textContent set: 0
doc textContent: 2
children doc: 1,1,HTML,HTML
ownerDoc: ,true,true
parentElement: ,true,HTML
isConnected: false,true,false
insert same pos: <i></i><b></b>
rc same: <i></i><b></b>
rc frag: 1<u></u><b></b>0
ib doc dt: undefined
nodeType: 3
gtn *: 2,1,1,1,0
gcn: 2,1,0,2
live: 1,1"####;

#[test]
fn scenario_matches_chrome() {
    let mut p = load(b"<!DOCTYPE html><html><head><title>ref</title></head><body></body></html>");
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
