//! `HTMLElement.dataset` (DOMStringMap) и фабрики `Image`, `Option`, `Audio` (ADR 031);
//! ожидания — по HTML Standard и Blink.
#![forbid(unsafe_code)]

use untra_page::{LoadOptions, Page};

fn run(script: &str) -> String {
    let opts = LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(
        b"<!DOCTYPE html><html><head><title>t</title></head><body><div id=d data-foo-bar=1 data-x=2 data-UP=3></div></body></html>",
        opts,
    )
    .expect("загрузка");
    p.evaluate(script).expect("сценарий")
}

const PRELUDE: &str = "const out=[];const t=(n,f)=>{try{out.push(n+': '+JSON.stringify(f()))}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};";

fn check(body: &str, want: &[&str]) {
    let got = run(&format!("{PRELUDE}{body};out.join('\\n')"));
    let got: Vec<&str> = got.lines().collect();
    assert_eq!(got, want);
}

#[test]
fn dataset_read_write_delete() {
    check(
        r####"const d=document.getElementById('d');const m=d.dataset;
t('same',()=>m===d.dataset);
t('class',()=>[m.constructor.name,Object.prototype.toString.call(m)]);
t('get',()=>[m.fooBar,m.x,m.up,m.UP,m['foo-bar'],m.nope]);
t('keys',()=>Object.keys(m));
t('in',()=>['fooBar' in m,'foo-bar' in m,'nope' in m]);
t('set',()=>{m.helloWorld=5;m.A='b';return [d.getAttribute('data-hello-world'),d.getAttribute('data--a'),m.helloWorld]});
t('set bad',()=>{m['a-b']=1});
t('set bad2',()=>{m['a b']=1});
t('delete',()=>{const r=delete m.fooBar;return [r,d.hasAttribute('data-foo-bar'),delete m.nope]});
t('live',()=>{d.setAttribute('data-z-y','q');return m.zY});
t('define',()=>{Object.defineProperty(m,'k',{value:'v',configurable:true,enumerable:true,writable:true});return d.getAttribute('data-k')})"####,
        &[
            "same: true",
            "class: [\"DOMStringMap\",\"[object DOMStringMap]\"]",
            "get: [\"1\",\"2\",\"3\",null,null,null]",
            "keys: [\"fooBar\",\"x\",\"up\"]",
            "in: [true,false,false]",
            "set: [\"5\",\"b\",\"5\"]",
            "set bad: !SyntaxError|Failed to set a named property 'a-b' on 'DOMStringMap': 'a-b' is not a valid property name.",
            "set bad2: !InvalidCharacterError|Failed to set a named property 'a b' on 'DOMStringMap': 'data-a b' is not a valid attribute name.",
            "delete: [true,false,true]",
            "live: \"q\"",
            "define: \"v\"",
        ],
    );
}

#[test]
fn factories() {
    check(
        r####"t('image',()=>{const i=new Image(3,4);return [i.localName,i.getAttribute('width'),i.getAttribute('height'),i.ownerDocument===document,Image.name,Image.length,Image.prototype===HTMLImageElement.prototype]});
t('image0',()=>{const i=new Image();return [i.hasAttribute('width'),i.hasAttribute('height')]});
t('audio',()=>{const a=new Audio('x.mp3');return [a.localName,a.getAttribute('src'),a.getAttribute('preload'),a.ownerDocument===document,Audio.length]});
t('audio0',()=>{const a=new Audio();return [a.hasAttribute('src'),a.getAttribute('preload')]});
t('option',()=>{const o=new Option('t','v',true,false);return [o.localName,o.text,o.value,o.defaultSelected,o.selected,o.getAttribute('selected'),o.ownerDocument===document,Option.length]});
t('option1',()=>{const o=new Option('  a ');return [o.text,o.value,o.hasAttribute('value'),o.childNodes.length,o.selected]});
t('option sel',()=>{const o=new Option('a','b',false,true);return [o.selected,o.defaultSelected]});
t('call',()=>Option('a'))"####,
        &[
            "image: [\"img\",\"3\",\"4\",true,\"Image\",0,true]",
            "image0: [false,false]",
            "audio: [\"audio\",\"x.mp3\",\"auto\",true,0]",
            "audio0: [false,\"auto\"]",
            "option: [\"option\",\"t\",\"v\",true,true,\"\",true,0]",
            "option1: [\"a\",\"a\",false,1,false]",
            "option sel: [true,false]",
            "call: !TypeError|Failed to construct 'Option': Please use the 'new' operator, this DOM object constructor cannot be called as a function.",
        ],
    );
}

#[test]
fn select_selectedness() {
    check(
        r####"const mk=h=>{const s=document.createElement('select');s.innerHTML=h;return s};
const N=(v)=>new Option('n','',false,v);
t('insert wins',()=>{const s=mk('<option>a<option selected>b');s.appendChild(N(true));const r=[s.selectedIndex];s.children[2].remove();r.push(s.selectedIndex,s.children[1].selected);return r});
t('insert before',()=>{const s=mk('<option>a<option selected>b');s.insertBefore(N(true),s.firstChild);return [s.selectedIndex,s.children[2].selected]});
t('remove last',()=>{const s=mk('<option selected>a<option selected>b');const r=[s.selectedIndex];s.children[1].remove();r.push(s.selectedIndex);return r});
t('reset',()=>{const s=mk('<option>a');s.selectedIndex=-1;const r=[s.selectedIndex];s.appendChild(new Option('b'));r.push(s.selectedIndex);return r});
t('multi',()=>{const s=mk('<option selected>a');s.setAttribute('multiple','');s.appendChild(N(true));return [s.children[0].selected,s.children[1].selected]})"####,
        &[
            "insert wins: [2,0,false]",
            "insert before: [0,false]",
            "remove last: [1,0]",
            "reset: [-1,0]",
            "multi: [true,true]",
        ],
    );
}
