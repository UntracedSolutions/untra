//! Сценарии с доставкой в микрозадачах и таймерах; ожидания — вывод Chrome 157
//! (`./x chrome`). Тело сценария получает `done(строка)`.
#![forbid(unsafe_code)]

use untra_page::{LoadOptions, Page};

fn run_async(body: &str, expected: &str) {
    let opts = LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(
        b"<!DOCTYPE html><html><head><title>ref</title></head><body></body></html>",
        opts,
    )
    .expect("загрузка");
    p.evaluate(&format!("(() => {{ const done = s => {{ globalThis.__res = s }}; {body} }})(); 0"))
        .expect("сценарий");
    p.run_until_idle(Default::default());
    let out = p.evaluate("globalThis.__res").expect("результат");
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
fn mutation_observer_all() {
    run_async(
        r####"const d=document; const log=[];
const nm=n=>n?(n.nodeType==1?n.tagName.toLowerCase()+(n.id?'#'+n.id:''):n.nodeType==3?'"'+n.data+'"':n.nodeName):'-';
const names=l=>[...l].map(nm).join(',');
const R=r=>[r.type,nm(r.target),'a['+names(r.addedNodes)+']','r['+names(r.removedNodes)+']','p:'+nm(r.previousSibling),'n:'+nm(r.nextSibling),r.attributeName,r.attributeNamespace,r.oldValue].join('/');
const watch=(label,node,opts)=>{const mo=new MutationObserver((recs,o)=>{log.push(label+(o===mo?'':'!obs')+': '+recs.map(R).join(' ; '))});mo.observe(node,opts);return mo};
const mk=h=>{const a=d.createElement('div');a.id='root';a.innerHTML=h;return a};
const T=(n,f)=>{try{const r=f();if(r!==undefined)log.push(n+' => '+r)}catch(e){log.push(n+' !'+e.name+'|'+e.message)}};
// 1 childList
{const a=mk('<i id=i></i><b id=b></b>');watch('cl',a,{childList:true});
 a.appendChild(d.createElement('u'));a.insertBefore(d.createElement('s'),a.firstChild);a.removeChild(a.lastChild);a.replaceChild(d.createElement('em'),a.childNodes[1]);
 const f=d.createDocumentFragment();f.append('x',d.createElement('q'));a.append(f);a.prepend('P');a.firstChild.remove();}
{const a=mk('<i id=i></i><b id=b></b>');watch('rc',a,{childList:true});a.innerHTML='<p id=p1></p>x';a.textContent='t';a.textContent='';a.textContent='';a.replaceChildren();a.replaceChildren('a',d.createElement('hr'));a.append();}
{const a=mk('<i id=i>ab</i>');const i=a.firstChild;watch('sub',a,{childList:true,subtree:true});i.appendChild(d.createElement('x'));i.firstChild.splitText(1);i.insertAdjacentHTML('beforeend','<z></z>t');i.normalize();}
{const a=mk('');a.append('a','b','c');watch('norm',a,{childList:true,characterData:true,characterDataOldValue:true});a.normalize();}
{const a=mk('<i></i>');watch('nosub',a,{childList:true});a.firstChild.appendChild(d.createElement('x'));}
// 2 attributes
{const a=mk('');watch('at',a,{attributes:true});a.setAttribute('x','1');a.setAttribute('x','2');a.setAttribute('x','2');a.removeAttribute('x');a.removeAttribute('nope');a.id='q';a.className='c';a.classList.add('d');a.classList.add('d');a.toggleAttribute('t');a.toggleAttribute('t');a.setAttributeNS('http://n/','p:y','v');a.setAttribute('slot','s');}
{const a=mk('');watch('ato',a,{attributeOldValue:true});a.setAttribute('x','1');a.setAttribute('x','2');a.removeAttribute('x');a.setAttributeNS('http://n/','p:y','v');a.setAttributeNS('http://n/','p:y','w');}
{const a=mk('');watch('atf',a,{attributeFilter:['x','id']});a.setAttribute('x','1');a.setAttribute('z','1');a.id='i';a.setAttributeNS('http://n/','x','v');}
{const a=mk('');a.setAttribute('k','1');watch('atn',a,{attributes:true,attributeOldValue:true});const n=a.getAttributeNode('k');n.value='2';a.attributes[0].value='3';const m=d.createAttribute('k');m.value='9';a.setAttributeNode(m);a.removeAttributeNode(m);}
{const a=mk('<i></i>');watch('atsub',a,{attributes:true,subtree:true});a.firstChild.setAttribute('x','1');a.setAttribute('y','1');}
// 3 characterData
{const t=d.createTextNode('abc');watch('cd',t,{characterData:true});t.data='x';t.appendData('y');t.insertData(0,'z');t.deleteData(0,1);t.replaceData(0,1,'');t.nodeValue='n';t.textContent='m';t.splitText(0);}
{const t=d.createTextNode('abc');watch('cdo',t,{characterDataOldValue:true});t.data='x';t.appendData('y');}
{const a=mk('t');const t=a.firstChild;watch('cdsub',a,{characterData:true,subtree:true});t.data='q';const c=d.createComment('c');a.appendChild(c);c.data='d';}
{const t=d.createComment('c');watch('cdc',t,{characterData:true});t.data='1';}
// 4 transient
{const a=mk('<i id=i><b id=b></b></i>');watch('tr',a,{childList:true,subtree:true,attributes:true});const i=a.firstChild;const b=i.firstChild;a.removeChild(i);b.setAttribute('x','1');i.appendChild(d.createElement('late'));}
{const a=mk('<i id=i><b id=b></b></i>');watch('tr2',a,{childList:true,subtree:true});const i=a.firstChild;const b=i.firstChild;a.removeChild(i);d.body.appendChild(i);i.setAttribute('x','1');i.appendChild(d.createElement('late2'));d.body.removeChild(i);}
// 5 options errors and semantics
const mo0=new MutationObserver(()=>{});
T('e none',()=>mo0.observe(d.body,{}));
T('e noargs',()=>mo0.observe());
T('e nonnode',()=>mo0.observe({}, {childList:true}));
T('e ao',()=>mo0.observe(d.body,{attributes:false,attributeOldValue:true}));
T('e af',()=>mo0.observe(d.body,{attributes:false,attributeFilter:['x']}));
T('e cdo',()=>mo0.observe(d.body,{characterData:false,characterDataOldValue:true}));
T('e cl false',()=>mo0.observe(d.body,{childList:false}));
T('e attrs false',()=>mo0.observe(d.body,{attributes:false}));
T('ok ao',()=>{mo0.observe(d.body,{attributeOldValue:true});mo0.disconnect()});
T('ok af empty',()=>{mo0.observe(d.body,{attributeFilter:[]});mo0.disconnect()});
T('ctor',()=>new MutationObserver());
T('ctor nonfn',()=>new MutationObserver({}));
T('ctor call',()=>MutationObserver(()=>{}));
T('proto',()=>[Object.prototype.toString.call(mo0),typeof WebKitMutationObserver,MutationObserver.length,mo0.observe.length,Object.getOwnPropertyNames(MutationObserver.prototype).join()].join());
T('takeRecords',()=>{const a=mk('');const mo=new MutationObserver(()=>log.push('never?'));mo.observe(a,{attributes:true});a.setAttribute('x','1');const r=mo.takeRecords();const r2=mo.takeRecords();return [r.length,r2.length,R(r[0]),Array.isArray(r)].join()});
T('disconnect',()=>{const a=mk('');const mo=new MutationObserver(()=>log.push('disc fired'));mo.observe(a,{attributes:true});a.setAttribute('x','1');mo.disconnect();a.setAttribute('x','2');return mo.takeRecords().length});
T('reobserve',()=>{const a=mk('');const mo=new MutationObserver(r=>log.push('reob: '+r.map(R).join(';')));mo.observe(a,{attributes:true});mo.observe(a,{childList:true});a.setAttribute('x','1');a.appendChild(d.createElement('i'))});
T('two nodes',()=>{const a=mk(''),b=mk('');const mo=new MutationObserver(r=>log.push('two: '+r.map(R).join(';')));mo.observe(a,{attributes:true});mo.observe(b,{attributes:true});b.setAttribute('x','1');a.setAttribute('y','1')});
T('two obs',()=>{const a=mk('');const m1=new MutationObserver(r=>log.push('m1: '+r.length));const m2=new MutationObserver(r=>log.push('m2: '+r.length));m2.observe(a,{attributes:true});m1.observe(a,{attributes:true});a.setAttribute('x','1')});
T('anc both',()=>{const a=mk('<i></i>');const mo=new MutationObserver(r=>log.push('anc: '+r.map(R).join(';')));mo.observe(a,{attributes:true,attributeOldValue:true,subtree:true});mo.observe(a.firstChild,{attributes:true});a.firstChild.setAttribute('x','1');a.firstChild.setAttribute('x','2')});
T('oldvalue mix',()=>{const a=mk('');const m=new MutationObserver(r=>log.push('mix: '+r.map(R).join(';')));m.observe(a,{attributes:true});const m2=new MutationObserver(r=>log.push('mix2: '+r.map(R).join(';')));m2.observe(a,{attributeOldValue:true});a.setAttribute('x','1');a.setAttribute('x','2')});
// ordering vs microtasks
T('order',()=>{const a=mk('');new MutationObserver(()=>log.push('mo1')).observe(a,{attributes:true});Promise.resolve().then(()=>log.push('p1'));a.setAttribute('x','1');queueMicrotask(()=>log.push('q1'));Promise.resolve().then(()=>log.push('p2'));a.setAttribute('x','2')});
T('nested',()=>{const a=mk('');let n=0;const mo=new MutationObserver(r=>{log.push('nest '+r.length);if(n++<2)a.setAttribute('x',String(n))});mo.observe(a,{attributes:true});a.setAttribute('x','0')});
T('throw',()=>{const a=mk('');const mo=new MutationObserver(()=>{log.push('thrower');throw new Error('boom')});mo.observe(a,{attributes:true});const mo2=new MutationObserver(()=>log.push('after thrower'));mo2.observe(a,{attributes:true});a.setAttribute('x','1')});
T('cb args',()=>{const a=mk('');const mo=new MutationObserver(function(r,o){log.push('args '+[this===mo,o===mo,Array.isArray(r),r.length,r[0] instanceof MutationRecord,typeof r[0].addedNodes.item,r[0].addedNodes===r[0].addedNodes,Object.prototype.toString.call(r[0])].join())});mo.observe(a,{attributes:true});a.setAttribute('x','1')});
T('rec props',()=>{const a=mk('');const mo=new MutationObserver(()=>{});mo.observe(a,{childList:true,attributes:true});a.append('x');a.setAttribute('q','1');const r=mo.takeRecords();return [Object.getOwnPropertyNames(MutationRecord.prototype).join(),r[0].addedNodes.length,r[0].addedNodes[0].data,r[0].removedNodes.length,r[0].attributeName,r[1].addedNodes.length,r[1].target===a,Object.isFrozen(r),Object.isFrozen(r[0])].join()});
// range
{const a=mk('<p>hello <b>big</b> world</p>tail');watch('rg',a,{childList:true,characterData:true,characterDataOldValue:true,subtree:true});const r=d.createRange();r.setStart(a.firstChild.firstChild,3);r.setEnd(a.lastChild,2);const f=r.extractContents();r.insertNode(d.createElement('hr'));const r2=d.createRange();r2.selectNodeContents(a.firstChild);r2.surroundContents(d.createElement('em'));r2.deleteContents();}
// mutation events not fired
{const a=mk('');let n=0;for(const t of ['DOMNodeInserted','DOMNodeRemoved','DOMSubtreeModified','DOMAttrModified','DOMCharacterDataModified','DOMNodeInsertedIntoDocument'])d.addEventListener(t,()=>n++,true);d.body.appendChild(a);a.setAttribute('x','1');a.textContent='t';a.remove();log.push('mutation events '+n)}
// document level / parser
{watch('doc',d.body,{childList:true,subtree:true});const x=d.createElement('div');d.body.appendChild(x);x.innerHTML='<p>y</p>';x.remove()}
// extra
{const a=mk('');a.append('a','b','c');watch('norm2',a,{childList:true,characterData:true,characterDataOldValue:true,subtree:true});a.normalize();}
{const a=mk('abcdef');watch('split',a,{childList:true,characterData:true,characterDataOldValue:true,subtree:true});a.firstChild.splitText(2);}
{const a=mk('');a.append('x');watch('rd',a,{childList:true,characterData:true,subtree:true});const t=a.firstChild;t.remove();t.data='z';a.appendChild(t);t.data='y';}
{const a=mk('<i></i>');watch('adopt',a,{childList:true,subtree:true});const o=new DOMParser().parseFromString('<p>','text/html');o.body.appendChild(a.firstChild);}
{const a=mk('<i>t</i>');const b=mk('');watch('mv',a,{childList:true,subtree:true});watch('mv2',b,{childList:true,subtree:true});b.appendChild(a.firstChild);}
{const a=mk('<i></i><b></b>');watch('same',a,{childList:true});a.appendChild(a.firstChild);a.insertBefore(a.lastChild,a.firstChild);}
{const a=mk('<i></i><b></b>');watch('repl',a,{childList:true});a.replaceChild(a.lastChild,a.firstChild);}
{const a=mk('<i></i><b></b>');watch('replf',a,{childList:true});const f=d.createDocumentFragment();f.append('1','2');a.replaceChild(f,a.firstChild);}
{const a=mk('<i></i>');const f=d.createDocumentFragment();f.append('1','2');watch('frag',f,{childList:true});watch('fragt',a,{childList:true});a.appendChild(f);}
{const a=mk('<i></i>');watch('ra',a,{childList:true});a.replaceWith('x')}
{const a=mk('');const p=d.createElement('p');a.appendChild(p);watch('b4',a,{childList:true});p.before('1',d.createElement('u'));p.after('2');p.replaceWith('3','4');}
{const a=mk('<i class=a></i>');watch('cl2',a,{attributes:true,attributeOldValue:true,subtree:true});const i=a.firstChild;i.classList.toggle('b');i.classList.remove('a','b');i.classList.replace('x','y');i.className='';}
setTimeout(()=>done(log.join('\n')),10);"####,
        r####"e none !TypeError|Failed to execute 'observe' on 'MutationObserver': The options object must set at least one of 'attributes', 'characterData', or 'childList' to true.
e noargs !TypeError|Failed to execute 'observe' on 'MutationObserver': 1 argument required, but only 0 present.
e nonnode !TypeError|Failed to execute 'observe' on 'MutationObserver': parameter 1 is not of type 'Node'.
e ao !TypeError|Failed to execute 'observe' on 'MutationObserver': The options object may only set 'attributeOldValue' to true when 'attributes' is true or not present.
e af !TypeError|Failed to execute 'observe' on 'MutationObserver': The options object may only set 'attributeFilter' when 'attributes' is true or not present.
e cdo !TypeError|Failed to execute 'observe' on 'MutationObserver': The options object may only set 'characterDataOldValue' to true when 'characterData' is true or not present.
e cl false !TypeError|Failed to execute 'observe' on 'MutationObserver': The options object must set at least one of 'attributes', 'characterData', or 'childList' to true.
e attrs false !TypeError|Failed to execute 'observe' on 'MutationObserver': The options object must set at least one of 'attributes', 'characterData', or 'childList' to true.
ctor !TypeError|Failed to construct 'MutationObserver': 1 argument required, but only 0 present.
ctor nonfn !TypeError|Failed to construct 'MutationObserver': parameter 1 is not of type 'Function'.
ctor call !TypeError|Failed to construct 'MutationObserver': Please use the 'new' operator, this DOM object constructor cannot be called as a function.
proto => [object MutationObserver],function,1,1,disconnect,observe,takeRecords,constructor
takeRecords => 1,0,attributes/div#root/a[]/r[]/p:-/n:-/x//,true
disconnect => 0
rec props => type,target,addedNodes,removedNodes,previousSibling,nextSibling,attributeName,attributeNamespace,oldValue,constructor,1,x,0,,0,true,false,false
mutation events 0
cl: childList/div#root/a[u]/r[]/p:b#b/n:-/// ; childList/div#root/a[s]/r[]/p:-/n:i#i/// ; childList/div#root/a[]/r[u]/p:b#b/n:-/// ; childList/div#root/a[em]/r[i#i]/p:s/n:b#b/// ; childList/div#root/a["x",q]/r[]/p:b#b/n:-/// ; childList/div#root/a["P"]/r[]/p:-/n:s/// ; childList/div#root/a[]/r["P"]/p:-/n:s///
rc: childList/div#root/a[p#p1,"x"]/r[i#i,b#b]/p:-/n:-/// ; childList/div#root/a["t"]/r[p#p1,"x"]/p:-/n:-/// ; childList/div#root/a[]/r["t"]/p:-/n:-/// ; childList/div#root/a["a",hr]/r[]/p:-/n:-///
sub: childList/i#i/a[x]/r[]/p:"ab"/n:-/// ; childList/i#i/a["b"]/r[]/p:"ab"/n:x/// ; childList/i#i/a[z,"t"]/r[]/p:x/n:-/// ; childList/i#i/a[]/r["b"]/p:"ab"/n:x///
norm: childList/div#root/a[]/r["b"]/p:"abc"/n:"c"/// ; childList/div#root/a[]/r["c"]/p:"abc"/n:-///
at: attributes/div#q/a[]/r[]/p:-/n:-/x// ; attributes/div#q/a[]/r[]/p:-/n:-/x// ; attributes/div#q/a[]/r[]/p:-/n:-/x// ; attributes/div#q/a[]/r[]/p:-/n:-/x// ; attributes/div#q/a[]/r[]/p:-/n:-/id// ; attributes/div#q/a[]/r[]/p:-/n:-/class// ; attributes/div#q/a[]/r[]/p:-/n:-/class// ; attributes/div#q/a[]/r[]/p:-/n:-/class// ; attributes/div#q/a[]/r[]/p:-/n:-/t// ; attributes/div#q/a[]/r[]/p:-/n:-/t// ; attributes/div#q/a[]/r[]/p:-/n:-/y/http://n// ; attributes/div#q/a[]/r[]/p:-/n:-/slot//
ato: attributes/div#root/a[]/r[]/p:-/n:-/x// ; attributes/div#root/a[]/r[]/p:-/n:-/x//1 ; attributes/div#root/a[]/r[]/p:-/n:-/x//2 ; attributes/div#root/a[]/r[]/p:-/n:-/y/http://n// ; attributes/div#root/a[]/r[]/p:-/n:-/y/http://n//v
atf: attributes/div#i/a[]/r[]/p:-/n:-/x// ; attributes/div#i/a[]/r[]/p:-/n:-/id//
atn: attributes/div#3/a[]/r[]/p:-/n:-/k//1 ; attributes/div#3/a[]/r[]/p:-/n:-/id//root ; attributes/div#3/a[]/r[]/p:-/n:-/k//2 ; attributes/div#3/a[]/r[]/p:-/n:-/k//9
atsub: attributes/i/a[]/r[]/p:-/n:-/x// ; attributes/div#root/a[]/r[]/p:-/n:-/y//
cd: characterData/""/a[]/r[]/p:-/n:-/// ; characterData/""/a[]/r[]/p:-/n:-/// ; characterData/""/a[]/r[]/p:-/n:-/// ; characterData/""/a[]/r[]/p:-/n:-/// ; characterData/""/a[]/r[]/p:-/n:-/// ; characterData/""/a[]/r[]/p:-/n:-/// ; characterData/""/a[]/r[]/p:-/n:-/// ; characterData/""/a[]/r[]/p:-/n:-///
cdo: characterData/"xy"/a[]/r[]/p:-/n:-///abc ; characterData/"xy"/a[]/r[]/p:-/n:-///x
cdsub: characterData/"q"/a[]/r[]/p:-/n:-/// ; characterData/#comment/a[]/r[]/p:-/n:-///
cdc: characterData/#comment/a[]/r[]/p:-/n:-///
tr: childList/div#root/a[]/r[i#i]/p:-/n:-/// ; attributes/b#b/a[]/r[]/p:-/n:-/x// ; childList/i#i/a[late]/r[]/p:b#b/n:-///
tr2: childList/div#root/a[]/r[i#i]/p:-/n:-/// ; childList/i#i/a[late2]/r[]/p:b#b/n:-///
reob: childList/div#root/a[i]/r[]/p:-/n:-///
two: attributes/div#root/a[]/r[]/p:-/n:-/x//;attributes/div#root/a[]/r[]/p:-/n:-/y//
m1: 1
m2: 1
anc: attributes/i/a[]/r[]/p:-/n:-/x//;attributes/i/a[]/r[]/p:-/n:-/x//1
mix: attributes/div#root/a[]/r[]/p:-/n:-/x//;attributes/div#root/a[]/r[]/p:-/n:-/x//
mix2: attributes/div#root/a[]/r[]/p:-/n:-/x//;attributes/div#root/a[]/r[]/p:-/n:-/x//1
mo1
nest 1
thrower
after thrower
args true,true,true,1,true,function,true,[object MutationRecord]
rg: characterData/"hel"/a[]/r[]/p:-/n:-///hello  ; childList/p/a[]/r[b]/p:"hel"/n:" world"/// ; childList/p/a[]/r[" world"]/p:"hel"/n:-/// ; characterData/"il"/a[]/r[]/p:-/n:-///tail ; childList/div#root/a[hr]/r[]/p:p/n:"il"/// ; childList/p/a[]/r["hel"]/p:-/n:-/// ; childList/p/a[em]/r[]/p:-/n:-/// ; childList/em/a["hel"]/r[]/p:-/n:-/// ; childList/p/a[]/r[em]/p:-/n:-///
doc: childList/body/a[div]/r[]/p:-/n:-/// ; childList/div/a[p]/r[]/p:-/n:-/// ; childList/body/a[]/r[div]/p:-/n:-///
norm2: characterData/"abc"/a[]/r[]/p:-/n:-///a ; childList/div#root/a[]/r["b"]/p:"abc"/n:"c"/// ; characterData/"abc"/a[]/r[]/p:-/n:-///ab ; childList/div#root/a[]/r["c"]/p:"abc"/n:-///
split: characterData/"ab"/a[]/r[]/p:-/n:-///abcdef ; childList/div#root/a["cdef"]/r[]/p:"ab"/n:-///
rd: childList/div#root/a[]/r["y"]/p:-/n:-/// ; characterData/"y"/a[]/r[]/p:-/n:-/// ; childList/div#root/a["y"]/r[]/p:-/n:-/// ; characterData/"y"/a[]/r[]/p:-/n:-///
adopt: childList/div#root/a[]/r[i]/p:-/n:-///
mv: childList/div#root/a[]/r[i]/p:-/n:-///
mv2: childList/div#root/a[i]/r[]/p:-/n:-///
same: childList/div#root/a[]/r[i]/p:-/n:b/// ; childList/div#root/a[i]/r[]/p:b/n:-/// ; childList/div#root/a[]/r[i]/p:b/n:-/// ; childList/div#root/a[i]/r[]/p:-/n:b///
repl: childList/div#root/a[]/r[b]/p:i/n:-/// ; childList/div#root/a[b]/r[i]/p:-/n:-///
replf: childList/div#root/a["1","2"]/r[i]/p:-/n:b///
frag: childList/#document-fragment/a[]/r["1","2"]/p:-/n:-///
fragt: childList/div#root/a["1","2"]/r[]/p:i/n:-///
b4: childList/div#root/a["1",u]/r[]/p:-/n:p/// ; childList/div#root/a["2"]/r[]/p:p/n:-/// ; childList/div#root/a["3","4"]/r[p]/p:u/n:"2"///
cl2: attributes/i/a[]/r[]/p:-/n:-/class//a ; attributes/i/a[]/r[]/p:-/n:-/class//a b ; attributes/i/a[]/r[]/p:-/n:-/class//
p1
q1
p2
nest 1
nest 1"####,
    );
}

#[test]
fn mutation_reorder_fragment_replace_big() {
    run_async(
        r####"const d=document; const log=[];
const nm=n=>n?(n.nodeType==1?n.tagName.toLowerCase()+(n.id?'#'+n.id:''):n.nodeType==3?'"'+n.data+'"':n.nodeName):'-';
const names=l=>[...l].map(nm).join(',');
const R=r=>[r.type,nm(r.target),'a['+names(r.addedNodes)+']','r['+names(r.removedNodes)+']','p:'+nm(r.previousSibling),'n:'+nm(r.nextSibling),r.attributeName,r.attributeNamespace,r.oldValue].join('/');
const watch=(label,node,opts)=>{const mo=new MutationObserver((recs,o)=>{log.push(label+(o===mo?'':'!obs')+': '+recs.map(R).join(' ; '))});mo.observe(node,opts);return mo};
const mk=h=>{const a=d.createElement('div');a.id='root';a.innerHTML=h;return a};
const T=(n,f)=>{try{const r=f();if(r!==undefined)log.push(n+' => '+r)}catch(e){log.push(n+' !'+e.name+'|'+e.message)}};
{const a=mk('<i></i><b></b><u></u>');watch('last',a,{childList:true});a.appendChild(a.lastChild);a.appendChild(a.firstChild);}
{const a=mk('<i></i><b></b><u></u>');watch('bef',a,{childList:true});const x=a.childNodes[1];a.insertBefore(x,x.nextSibling);a.insertBefore(a.lastChild,a.lastChild.previousSibling);a.insertBefore(a.firstChild,a.firstChild);}
{const a=mk('<i></i>');const f=d.createDocumentFragment();f.append('1',d.createElement('q'));watch('rcf',f,{childList:true});watch('rcfp',a,{childList:true});a.replaceChildren(f);}
{const a=mk('<i></i><b></b>');const f=d.createDocumentFragment();f.append('1','2');watch('rpf',f,{childList:true});watch('rpfp',a,{childList:true});a.replaceChild(f,a.firstChild);}
{const a=mk('<i></i><b></b>');watch('rpf2',a,{childList:true});a.replaceChild(a.firstChild,a.firstChild);a.replaceChild(a.lastChild,a.lastChild);}
{const a=mk('<i></i><b></b>');watch('rpn',a,{childList:true});const x=a.firstChild;a.replaceChild(x,x);}
{const a=mk('');for(let i=0;i<3000;i++)a.appendChild(d.createElement('i'));const mo=new MutationObserver(r=>log.push('big '+r.length+' '+r[0].removedNodes.length));mo.observe(a,{childList:true,subtree:true,attributes:true});const kids=[...a.children];a.textContent='';kids.forEach(k=>k.setAttribute('x','1'));}
{const a=mk('');for(let i=0;i<300;i++)a.appendChild(d.createElement('i'));const mo=new MutationObserver(r=>log.push('big2 '+r.length));for(let i=0;i<5;i++)mo.observe(a,{childList:true});a.innerHTML='';a.append('x');}
{const mo=new MutationObserver(r=>log.push('tk '+r.length));const a=mk('');mo.observe(a,{attributes:true});for(let i=0;i<3000;i++)a.setAttribute('x',i);log.push('tk taken '+mo.takeRecords().length);a.setAttribute('x','z');mo.disconnect();}
setTimeout(()=>done(log.join('\n')),10);"####,
        r####"tk taken 3000
last: childList/div#root/a[]/r[u]/p:b/n:-/// ; childList/div#root/a[u]/r[]/p:b/n:-/// ; childList/div#root/a[]/r[i]/p:-/n:b/// ; childList/div#root/a[i]/r[]/p:u/n:-///
bef: childList/div#root/a[]/r[b]/p:i/n:u/// ; childList/div#root/a[b]/r[]/p:i/n:u/// ; childList/div#root/a[]/r[u]/p:b/n:-/// ; childList/div#root/a[u]/r[]/p:i/n:b/// ; childList/div#root/a[]/r[i]/p:-/n:u/// ; childList/div#root/a[i]/r[]/p:-/n:u///
rcf: childList/#document-fragment/a[]/r["1",q]/p:-/n:-///
rcfp: childList/div#root/a["1",q]/r[i]/p:-/n:-///
rpf: childList/#document-fragment/a[]/r["1","2"]/p:-/n:-///
rpfp: childList/div#root/a["1","2"]/r[i]/p:-/n:b///
rpf2: childList/div#root/a[]/r[i]/p:-/n:b/// ; childList/div#root/a[i]/r[]/p:-/n:b/// ; childList/div#root/a[]/r[b]/p:i/n:-/// ; childList/div#root/a[b]/r[]/p:i/n:-///
rpn: childList/div#root/a[]/r[i]/p:-/n:b/// ; childList/div#root/a[i]/r[]/p:-/n:b///
big 3001 3000
big2 2"####,
    );
}
