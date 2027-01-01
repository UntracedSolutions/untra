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
fn input_textarea_values() {
    run(
        r####"const out=[];const t=(n,f)=>{try{out.push(n+': '+JSON.stringify(f()))}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
const i=document.createElement('input');
t('type',()=>i.type);i.setAttribute('type','FILE');t('typeF',()=>i.type);i.type='checkBox';t('type2',()=>[i.type,i.getAttribute('type')]);
i.type='bogus';t('bogus',()=>i.type);
const v=(ty,val)=>{const x=document.createElement('input');x.type=ty;x.value=val;return x.value};
t('text nl',()=>v('text','a\r\nb\nc'));
t('url',()=>v('url','  http://x \n'));
t('email',()=>v('email','  a@b.c  '));
t('num ok',()=>v('number','12.5'));t('num bad',()=>v('number','abc'));t('num e',()=>v('number','1e3'));t('num sp',()=>v('number',' 5'));t('num .5',()=>v('number','.5'));t('num 5.',()=>v('number','5.'));
t('color',()=>[v('color','#ABCDEF'),v('color','red'),v('color','')]);
t('range',()=>[v('range','500'),v('range','-5'),v('range','x'),v('range','33.3'),v('range','')]);
t('date',()=>[v('date','2020-02-30'),v('date','2020-02-28'),v('date','x')]);
t('time',()=>[v('time','12:30'),v('time','25:00'),v('time','12:30:15.5')]);
t('month',()=>[v('month','2020-05'),v('month','2020-13')]);
t('week',()=>[v('week','2020-W05'),v('week','2020-W60')]);
t('dtl',()=>[v('datetime-local','2020-02-28T12:30'),v('datetime-local','2020-02-28 12:30'),v('datetime-local','2020-02-28')]);
t('hidden',()=>{const x=document.createElement('input');x.type='hidden';const a=x.value;x.value='q';return [a,x.value,x.getAttribute('value')]});
t('checkbox val',()=>{const x=document.createElement('input');x.type='checkbox';const a=x.value;x.value='q';return [a,x.value,x.getAttribute('value')]});
t('file',()=>{const x=document.createElement('input');x.type='file';x.value='';return x.value});
t('file2',()=>{const x=document.createElement('input');x.type='file';x.value='a'});
t('dirty',()=>{const x=document.createElement('input');x.setAttribute('value','a');const a=x.value;x.value='b';x.setAttribute('value','c');return [a,x.value,x.defaultValue]});
t('defval',()=>{const x=document.createElement('input');x.defaultValue='z';return [x.value,x.getAttribute('value')]});
t('checked',()=>{const x=document.createElement('input');x.type='checkbox';x.setAttribute('checked','');const a=x.checked;x.checked=false;x.setAttribute('checked','');x.removeAttribute('checked');x.setAttribute('checked','');return [a,x.checked,x.defaultChecked]});
t('checked2',()=>{const x=document.createElement('input');x.type='checkbox';x.defaultChecked=true;const a=x.checked;x.checked=false;x.defaultChecked=false;x.defaultChecked=true;return [a,x.checked]});
t('indet',()=>{const x=document.createElement('input');x.indeterminate=true;return x.indeterminate});
t('sel init',()=>{const x=document.createElement('input');x.setAttribute('value','abc');return [x.selectionStart,x.selectionEnd,x.selectionDirection]});
t('sel set',()=>{const x=document.createElement('input');x.value='abcdef';return [x.selectionStart,x.selectionEnd,x.selectionDirection]});
t('sel set2',()=>{const x=document.createElement('input');x.value='abcdef';x.setSelectionRange(1,3,'backward');const a=[x.selectionStart,x.selectionEnd,x.selectionDirection];x.setSelectionRange(5,2);a.push(x.selectionStart,x.selectionEnd,x.selectionDirection);x.setSelectionRange(0,99);a.push(x.selectionEnd);x.selectionStart=4;a.push(x.selectionStart,x.selectionEnd);x.selectionEnd=1;a.push(x.selectionStart,x.selectionEnd);x.selectionDirection='bogus';a.push(x.selectionDirection);return a});
t('sel select',()=>{const x=document.createElement('input');x.value='abcdef';x.select();return [x.selectionStart,x.selectionEnd,x.selectionDirection]});
t('sel num',()=>{const x=document.createElement('input');x.type='number';return [x.selectionStart,x.selectionEnd,x.selectionDirection]});
t('sel num set',()=>{const x=document.createElement('input');x.type='number';x.selectionStart=1});
t('sel num set2',()=>{const x=document.createElement('input');x.type='number';x.setSelectionRange(0,1)});
t('sel num set3',()=>{const x=document.createElement('input');x.type='checkbox';x.selectionEnd=null});
t('sel num select',()=>{const x=document.createElement('input');x.type='number';x.select();return 1});
t('sel null',()=>{const x=document.createElement('input');x.value='abc';x.selectionStart=null;return [x.selectionStart,x.selectionEnd]});
t('sel after value',()=>{const x=document.createElement('input');x.value='abcdef';x.setSelectionRange(1,3);x.value='xy';return [x.selectionStart,x.selectionEnd]});
t('sel after same',()=>{const x=document.createElement('input');x.value='abcdef';x.setSelectionRange(1,3);x.value='abcdef';return [x.selectionStart,x.selectionEnd]});
t('form',()=>{const f=document.createElement('form');const x=document.createElement('input');f.appendChild(x);const y=document.createElement('input');return [x.form===f,y.form,String(x.form)]});
t('form attr',()=>{const f=document.createElement('form');f.id='ff';const x=document.createElement('input');x.setAttribute('form','ff');document.body.append(f,x);return [x.form===f]});
t('form attr2',()=>{const f=document.createElement('div');f.id='gg';const x=document.createElement('input');x.setAttribute('form','gg');document.body.append(f,x);return [x.form]});
document.body.innerHTML='';
t('textarea',()=>{const x=document.createElement('textarea');x.textContent='a\r\nb';const a=[x.value,x.defaultValue,x.textLength,x.type];x.value='q\r\nz';a.push(x.value,x.textLength,x.textContent,x.defaultValue);x.defaultValue='dd';a.push(x.value,x.textContent);return a});
t('textarea sel',()=>{const x=document.createElement('textarea');x.value='abc';return [x.selectionStart,x.selectionEnd,x.selectionDirection]});
t('textarea sel2',()=>{const x=document.createElement('textarea');x.textContent='abc';return [x.selectionStart,x.selectionEnd,x.selectionDirection]});
t('textarea sel3',()=>{const x=document.createElement('textarea');x.value='abc';x.setSelectionRange(1,2);x.selectionStart=5;return [x.selectionStart,x.selectionEnd,x.selectionDirection]});
t('textarea nl',()=>{const x=document.createElement('textarea');x.textContent='\nabc';return [x.value,x.defaultValue]});
t('textarea nl2',()=>{const x=document.createElement('textarea');x.value='\nabc';return [x.value,x.textLength]});
t('textarea nl3',()=>{const x=document.createElement('textarea');x.innerHTML='\nabc';return [x.value]});
t('textarea dirty',()=>{const x=document.createElement('textarea');x.value='q';x.textContent='zz';return [x.value]});
document.body.innerHTML='<textarea>\nabc</textarea><input value=hi>';
t('parsed',()=>[document.body.firstChild.value,document.body.firstChild.defaultValue,document.body.lastChild.value]);
t('parsed sel',()=>[document.body.lastChild.selectionStart,document.body.firstChild.selectionStart]);
out.join('\n')"####,
        r####"type: "text"
typeF: "file"
type2: ["checkbox","checkBox"]
bogus: "text"
text nl: "abc"
url: "http://x"
email: "a@b.c"
num ok: "12.5"
num bad: ""
num e: "1e3"
num sp: ""
num .5: ".5"
num 5.: ""
color: ["#abcdef","#ff0000","#000000"]
range: ["100","0","50","33","50"]
date: ["","2020-02-28",""]
time: ["12:30","","12:30:15.5"]
month: ["2020-05",""]
week: ["2020-W05",""]
dtl: ["2020-02-28T12:30","2020-02-28T12:30",""]
hidden: ["","q","q"]
checkbox val: ["on","q","q"]
file: ""
file2: !InvalidStateError|Failed to set the 'value' property on 'HTMLInputElement': This input element accepts a filename, which may only be programmatically set to the empty string.
dirty: ["a","b","c"]
defval: ["z","z"]
checked: [true,false,true]
checked2: [true,false]
indet: true
sel init: [0,0,"none"]
sel set: [6,6,"none"]
sel set2: [1,3,"backward",2,2,"none",6,4,6,1,1,"none"]
sel select: [0,6,"none"]
sel num: [null,null,null]
sel num set: !InvalidStateError|Failed to set the 'selectionStart' property on 'HTMLInputElement': The input element's type ('number') does not support selection.
sel num set2: !InvalidStateError|Failed to execute 'setSelectionRange' on 'HTMLInputElement': The input element's type ('number') does not support selection.
sel num set3: !InvalidStateError|Failed to set the 'selectionEnd' property on 'HTMLInputElement': The input element's type ('checkbox') does not support selection.
sel num select: 1
sel null: [0,3]
sel after value: [2,2]
sel after same: [1,3]
form: [true,null,"[object HTMLFormElement]"]
form attr: [true]
form attr2: [null]
textarea: ["a\nb","a\r\nb",3,"textarea","q\nz",3,"a\r\nb","a\r\nb","q\nz","dd"]
textarea sel: [3,3,"none"]
textarea sel2: [0,0,"none"]
textarea sel3: [3,3,"none"]
textarea nl: ["\nabc","\nabc"]
textarea nl2: ["\nabc",4]
textarea nl3: ["\nabc"]
textarea dirty: ["q"]
parsed: ["abc","abc","hi"]
parsed sel: [0,0]"####,
    );
}

#[test]
fn select_option_values() {
    run(
        r####"const out=[];const t=(n,f)=>{try{out.push(n+': '+JSON.stringify(f()))}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
const sel=h=>{document.body.innerHTML=h;return document.body.firstChild};
t('basic',()=>{const s=sel('<select><option>a<option value=b>B<option selected>c</select>');return [s.type,s.value,s.selectedIndex,s.length,[...s.children].map(o=>[o.value,o.text,o.label,o.index,o.selected,o.defaultSelected])]});
t('none selected',()=>{const s=sel('<select><option>a<option>b</select>');return [s.value,s.selectedIndex]});
t('disabled first',()=>{const s=sel('<select><option disabled>a<option>b</select>');return [s.value,s.selectedIndex]});
t('multiple',()=>{const s=sel('<select multiple><option>a<option>b</select>');return [s.type,s.value,s.selectedIndex]});
t('multiple sel',()=>{const s=sel('<select multiple><option>a<option selected>b<option selected>c</select>');return [s.value,s.selectedIndex]});
t('two selected single',()=>{const s=sel('<select><option selected>a<option selected>b</select>');return [s.value,s.selectedIndex,s.children[0].selected,s.children[1].selected]});
t('size',()=>{const s=sel('<select size=3><option>a<option>b</select>');return [s.value,s.selectedIndex]});
t('set value',()=>{const s=sel('<select><option>a<option value=b>B</select>');s.value='b';const a=[s.selectedIndex,s.value];s.value='zz';a.push(s.selectedIndex,s.value);return a});
t('set selectedIndex',()=>{const s=sel('<select><option>a<option>b<option>c</select>');s.selectedIndex=2;const a=[s.value];s.selectedIndex=-1;a.push(s.value,s.selectedIndex);s.selectedIndex=9;a.push(s.selectedIndex);s.selectedIndex=0;a.push(s.value);return a});
t('opt selected set',()=>{const s=sel('<select><option>a<option>b</select>');s.children[1].selected=true;const a=[s.selectedIndex,s.children[0].selected];s.children[1].selected=false;a.push(s.selectedIndex,s.children[0].selected);return a});
t('opt selected multi',()=>{const s=sel('<select multiple><option>a<option>b</select>');s.children[0].selected=true;s.children[1].selected=true;return [s.children[0].selected,s.children[1].selected,s.selectedIndex]});
t('optgroup',()=>{const s=sel('<select><optgroup label=g><option>a</option><option>b</option></optgroup><option>c</option></select>');return [s.length,s.value,[...s.querySelectorAll('option')].map(o=>o.index),s.querySelector('optgroup').disabled]});
t('opt text',()=>{const o=new Option();o.textContent='  a   b \n c ';const a=[o.text,o.value,o.label];o.label='L';a.push(o.label,o.text);o.value='V';a.push(o.value);o.text='  zz  ';a.push(o.text,o.textContent);return a});
t('opt script',()=>{const s=sel('<select><option>a<script>1</script>b</option></select>');return [s.children[0].text,s.children[0].textContent]});
t('opt form',()=>{const s=sel('<form id=f><select><option>a</select></form>');return [s.firstChild.firstChild.form&&s.id,document.querySelector('option').form&&1]});
t('opt index orphan',()=>{const o=new Option();return [o.index,o.selected,o.defaultSelected,o.form]});
t('opt orphan selected',()=>{const o=new Option();o.selected=true;return [o.selected,o.getAttribute('selected')]});
t('opt dflt',()=>{const s=sel('<select><option>a<option>b</select>');s.children[1].defaultSelected=true;return [s.selectedIndex,s.children[1].selected]});
t('add attr after',()=>{const s=sel('<select><option>a<option>b</select>');s.children[1].setAttribute('selected','');return [s.selectedIndex]});
t('insert selected',()=>{const s=sel('<select><option>a<option>b</select>');const o=new Option('n',undefined,true);s.appendChild(o);return [s.selectedIndex,s.value]});
t('insert selected multi',()=>{const s=sel('<select multiple><option selected>a<option>b</select>');const o=new Option('',undefined,true);s.appendChild(o);return [s.children[0].selected,o.selected]});
t('remove selected',()=>{const s=sel('<select><option>a<option selected>b<option>c</select>');s.children[1].remove();return [s.selectedIndex,s.value]});
t('length set',()=>{const s=sel('<select><option>a<option>b</select>');s.length=4;const a=[s.length,s.children.length,s.children[3].outerHTML];s.length=1;a.push(s.length,s.innerHTML);return a});
t('length big',()=>{const s=sel('<select></select>');s.length=100001;return s.length});
t('select form',()=>{const s=sel('<form id=f><select id=s></select></form>');return [document.getElementById('s').form.id]});
t('select value empty',()=>{const s=sel('<select></select>');return [s.value,s.selectedIndex,s.length]});
t('select in dis',()=>{const s=sel('<select><option disabled selected>a<option>b</select>');return [s.value,s.selectedIndex]});
t('select placeholder',()=>{const s=sel('<select required><option value="">p<option>b</select>');return [s.value,s.selectedIndex]});
t('Option ctor',()=>{return typeof Option});
t('opt value sp',()=>{const o=new Option('',' x ');return [o.value]});
t('optgroup dis',()=>{const s=sel('<select><optgroup disabled><option>a</option></optgroup><option>b</select>');return [s.selectedIndex,s.value]});
t('opt text unicode',()=>{const o=new Option();o.textContent=' a ';return [o.text.length]});
out.join('\n')"####,
        r####"basic: ["select-one","c",2,3,[["a","a","a",0,false,false],["b","B","B",1,false,false],["c","c","c",2,true,true]]]
none selected: ["a",0]
disabled first: ["b",1]
multiple: ["select-multiple","",-1]
multiple sel: ["b",1]
two selected single: ["b",1,false,true]
size: ["",-1]
set value: [1,"b",-1,""]
set selectedIndex: ["c","",-1,-1,"a"]
opt selected set: [1,false,0,true]
opt selected multi: [true,true,0]
optgroup: [3,"a",[0,1,2],false]
opt text: ["a b c","a b c","a b c","L","a b c","V","zz","  zz  "]
opt script: ["ab","a1b"]
opt form: ["f",1]
opt index orphan: [0,false,false,null]
opt orphan selected: [true,null]
opt dflt: [1,true]
add attr after: [1]
insert selected: [2,"n"]
insert selected multi: [true,true]
remove selected: [0,"a"]
length set: [4,4,"<option></option>",1,"<option>a</option>"]
length big: 0
select form: ["f"]
select value empty: ["",-1,0]
select in dis: ["a",0]
select placeholder: ["",0]
Option ctor: "function"
opt value sp: [" x "]
optgroup dis: [1,"b"]
opt text unicode: [3]"####,
    );
}

#[test]
fn label_button_fieldset_output() {
    run(
        r####"const out=[];const $=id=>document.getElementById(id);const t=(n,f)=>{try{out.push(n+': '+JSON.stringify(f()))}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
document.body.innerHTML='';
t('label control',()=>{document.body.innerHTML='<label id=l for=c>x</label><input id=c type=checkbox><label id=l2><span></span><input id=d></label><label id=l3 for=nope></label><label id=l4></label>';return [$('l').control&&$('l').control.id,$('l2').control&&$('l2').control.id,$('l3').control,$('l4').control,$('l').form,$('l').htmlFor]});
t('label form',()=>{document.body.innerHTML='<form id=f><label id=l for=c>x</label></form><input id=c form=f>';return [$('l').form&&$('l').form.id]});
t('label ctrl2',()=>{document.body.innerHTML='<label id=l><input type=hidden id=h><input id=c></label>';return [$('l').control&&$('l').control.id]});
t('button',()=>{const b=document.createElement('button');const a=[b.type];b.type='RESET';a.push(b.type,b.getAttribute('type'));b.type='zz';a.push(b.type);b.setAttribute('type','menu');a.push(b.type);return a});
t('button form',()=>{document.body.innerHTML='<form id=f><button id=b></button></form>';return [$('b').form&&$('b').form.id,$('b').value,$('b').name]});
t('fieldset',()=>{document.body.innerHTML='<form id=f><fieldset id=s></fieldset></form>';return [$('s').type,$('s').form&&$('s').form.id,$('s').disabled]});
t('output',()=>{const o=document.createElement('output');const a=[o.type,o.value,o.defaultValue,o.form];o.value='x';a.push(o.value,o.textContent,o.defaultValue);o.defaultValue='d';a.push(o.value,o.textContent,o.defaultValue);return a});
t('output2',()=>{const o=document.createElement('output');o.textContent='abc';const a=[o.value,o.defaultValue];o.value='x';a.push(o.defaultValue);o.defaultValue='y';a.push(o.value,o.textContent);return a});
t('output3',()=>{const o=document.createElement('output');o.defaultValue='abc';o.value='x';o.defaultValue='y';return [o.value,o.textContent]});

out.join('\n')"####,
        r####"label control: ["c","d",null,null,null,"c"]
label form: ["f"]
label ctrl2: ["c"]
button: ["submit","reset","RESET","submit","submit"]
button form: ["f","",""]
fieldset: ["fieldset","f",false]
output: ["output","","",null,"x","x","","x","x","d"]
output2: ["abc","abc","abc","x","x"]
output3: ["x","x"]"####,
    );
}

#[test]
fn click_activation() {
    run(
        r####"const out=[];const t=(n,f)=>{try{out.push(n+': '+JSON.stringify(f()))}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
document.body.innerHTML='';
const mk=(ty,attrs={})=>{const x=document.createElement('input');x.type=ty;for(const k in attrs)x.setAttribute(k,attrs[k]);return x};
const log=(x,evs=['click','input','change'])=>{const l=[];for(const e of evs)x.addEventListener(e,ev=>l.push(e+(ev.bubbles?'b':'')+(ev.composed?'c':'')+(ev.cancelable?'x':'')+':'+ev.constructor.name+':'+x.checked));return l};
t('cb detached',()=>{const x=mk('checkbox');const l=log(x);x.click();return [l,x.checked]});
t('cb attached',()=>{const x=mk('checkbox');document.body.append(x);const l=log(x);x.click();x.click();return [l,x.checked]});
t('cb indet',()=>{const x=mk('checkbox');document.body.append(x);x.indeterminate=true;x.click();return [x.checked,x.indeterminate]});
t('cb cancel',()=>{const x=mk('checkbox');document.body.append(x);x.indeterminate=true;const l=log(x);x.addEventListener('click',e=>e.preventDefault());x.click();return [l,x.checked,x.indeterminate]});
t('cb disabled',()=>{const x=mk('checkbox',{disabled:''});document.body.append(x);const l=log(x);x.click();return [l,x.checked]});
t('cb dispatch',()=>{const x=mk('checkbox');document.body.append(x);const l=log(x);x.dispatchEvent(new MouseEvent('click',{bubbles:true,cancelable:true}));return [l,x.checked]});
t('cb dispatch Event',()=>{const x=mk('checkbox');document.body.append(x);const l=log(x);x.dispatchEvent(new Event('click',{bubbles:true,cancelable:true}));return [l,x.checked]});
t('radio',()=>{const f=document.createElement('form');document.body.append(f);const a=mk('radio',{name:'g'}),b=mk('radio',{name:'g'}),c=mk('radio',{name:'h'});f.append(a,b,c);const la=log(a),lb=log(b);a.click();const r1=[a.checked,b.checked];b.click();const r2=[a.checked,b.checked];b.click();return [la,lb,r1,r2,[a.checked,b.checked]]});
t('radio cancel',()=>{const f=document.createElement('form');document.body.append(f);const a=mk('radio',{name:'g',checked:''}),b=mk('radio',{name:'g'});f.append(a,b);b.addEventListener('click',e=>e.preventDefault());b.click();return [a.checked,b.checked]});
t('radio noname',()=>{const a=mk('radio'),b=mk('radio');document.body.append(a,b);a.click();b.click();return [a.checked,b.checked]});
t('radio checked attr',()=>{document.body.innerHTML='<input type=radio name=q checked><input type=radio name=q checked>';const [a,b]=document.body.children;return [a.checked,b.checked]});
t('radio set',()=>{document.body.innerHTML='<input type=radio name=q><input type=radio name=q>';const [a,b]=document.body.children;a.checked=true;b.checked=true;return [a.checked,b.checked]});
t('radio diff forms',()=>{document.body.innerHTML='<form><input type=radio name=q></form><form><input type=radio name=q></form>';const [a,b]=document.querySelectorAll('input');a.checked=true;b.checked=true;return [a.checked,b.checked]});
t('text click',()=>{const x=mk('text');document.body.append(x);const l=log(x);x.click();return l});
t('range',()=>{const x=mk('range');return [x.value,x.min,x.max]});
t('label click',()=>{document.body.innerHTML='<label id=l for=c>x</label><input id=c type=checkbox>';const l=[];document.getElementById('c').addEventListener('click',e=>l.push('cc'+e.target.id));document.getElementById('l').click();return [l,document.getElementById('c').checked]});
t('label nested',()=>{document.body.innerHTML='<label id=l>x<input id=c type=checkbox></label>';const l=[];document.getElementById('c').addEventListener('click',e=>l.push('cc'+e.constructor.name));document.getElementById('l').click();return [l,document.getElementById('c').checked]});
out.join('\n')"####,
        r####"cb detached: [["clickbcx:PointerEvent:true"],true]
cb attached: [["clickbcx:PointerEvent:true","inputbc:Event:true","changeb:Event:true","clickbcx:PointerEvent:false","inputbc:Event:false","changeb:Event:false"],false]
cb indet: [true,false]
cb cancel: [["clickbcx:PointerEvent:true"],false,true]
cb disabled: [[],false]
cb dispatch: [["clickbx:MouseEvent:true","inputbc:Event:true","changeb:Event:true"],true]
cb dispatch Event: [["clickbx:Event:false"],false]
radio: [["clickbcx:PointerEvent:true","inputbc:Event:true","changeb:Event:true"],["clickbcx:PointerEvent:true","inputbc:Event:true","changeb:Event:true","clickbcx:PointerEvent:true"],[true,false],[false,true],[false,true]]
radio cancel: [true,false]
radio noname: [true,true]
radio checked attr: [false,true]
radio set: [false,true]
radio diff forms: [true,true]
text click: ["clickbcx:PointerEvent:false"]
range: ["50","",""]
label click: [["ccc"],true]
label nested: [["ccPointerEvent"],true]"####,
    );
}

#[test]
fn form_pseudo_classes() {
    run(
        r####"const out=[];const t=(n,f)=>{try{out.push(n+': '+JSON.stringify(f()))}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
const q=(h,sel)=>{document.body.innerHTML=h;return [...document.body.querySelectorAll('*')].filter(e=>e.matches(sel)).map(e=>e.id||e.tagName.toLowerCase())};
t('checked',()=>{document.body.innerHTML='<input id=a type=checkbox checked><input id=b type=checkbox><input id=c type=radio checked><select><option id=o1>1<option id=o2 selected>2</select><input id=t checked>';const a=document.getElementById('b');a.checked=true;document.getElementById('a').checked=false;return [...document.querySelectorAll(':checked')].map(e=>e.id)});
t('checked sel',()=>{document.body.innerHTML='<select><option id=o1>1<option id=o2>2</select><select multiple><option id=m1 selected>1<option id=m2>2</select>';return [...document.querySelectorAll(':checked')].map(e=>e.id)});
t('default',()=>q('<form><input id=a type=checkbox checked><input id=b type=checkbox><input id=c type=submit><input id=d type=submit><button id=e></button></form><select><option id=o1>1<option id=o2 selected>2</select>',':default'));
t('indet',()=>q('<input id=a type=checkbox><input id=b type=radio name=g><input id=c type=radio name=g checked><input id=d type=radio name=h><progress id=p></progress><progress id=q value=1></progress>',':indeterminate'));
t('indet2',()=>{document.body.innerHTML='<input id=a type=checkbox>';document.getElementById('a').indeterminate=true;return document.getElementById('a').matches(':indeterminate')});
t('placeholder',()=>q('<input id=a placeholder=x><input id=b placeholder=x value=v><input id=c><input id=d type=checkbox placeholder=x><textarea id=e placeholder=x></textarea><textarea id=f placeholder=x>t</textarea><input id=g type=number placeholder=1><input id=h placeholder="">',':placeholder-shown'));
t('required',()=>q('<input id=a required><input id=b><input id=c type=hidden required><input id=d type=range required><input id=e type=checkbox required><select id=f required></select><textarea id=g required></textarea><button id=h required></button><div id=i required></div><input id=j type=submit required><input id=k type=color required>',':required'));
t('optional',()=>q('<input id=a required><input id=b><input id=c type=hidden><input id=d type=range><select id=f></select><textarea id=g></textarea><button id=h></button><div id=i></div><input id=j type=submit><input id=k type=color>',':optional'));
t('rw',()=>q('<input id=a><input id=b readonly><input id=c disabled><input id=d type=checkbox><input id=e type=hidden><textarea id=f></textarea><textarea id=g readonly></textarea><div id=h></div><div id=i contenteditable></div><select id=j></select><input id=k type=range><input id=l type=color><input id=m type=date readonly><input id=n type=file>',':read-write'));
t('ro',()=>q('<input id=a><input id=b readonly><input id=c disabled><input id=d type=checkbox><textarea id=f></textarea><div id=h></div><div id=i contenteditable></div><p id=j></p>',':read-only'));
t('disabled',()=>q('<fieldset id=f disabled><input id=a><legend><input id=b></legend><div><input id=c></div><fieldset id=g><input id=d></fieldset></fieldset><fieldset id=h><legend></legend><input id=e></fieldset><button id=k disabled></button><select id=s disabled><option id=o1><optgroup id=og disabled><option id=o2></optgroup></select>',':disabled'));
t('enabled',()=>q('<fieldset id=f disabled><input id=a></fieldset><input id=b><button id=c></button><div id=d></div><a id=e href=x></a><select id=s><option id=o1><optgroup id=og disabled><option id=o2></optgroup></select><textarea id=t></textarea><fieldset id=u></fieldset><output id=v></output><object id=w></object>',':enabled'));
t('dis-legend2',()=>q('<fieldset id=f disabled><span><legend><input id=a></legend></span><legend id=l1></legend><legend><input id=b></legend></fieldset>',':disabled'));
out.join('\n')"####,
        r####"checked: ["b","c","o2"]
checked sel: ["o1","m1"]
default: ["a","c","o2"]
indet: ["d","p"]
indet2: true
placeholder: ["a","e","g","h"]
required: ["a","e","f","g"]
optional: ["b","c","d","f","g","h","j","k"]
rw: ["a","f","i"]
ro: ["b","c","d","h","j"]
disabled: ["f","a","c","g","d","k","s","o1","og","o2"]
enabled: ["b","c","s","o1","t","u"]
dis-legend2: ["f","a","b"]"####,
    );
}

#[test]
fn form_element() {
    run(
        r####"const out=[];const t=(n,f)=>{try{out.push(n+': '+JSON.stringify(f()))}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
t('action',()=>{const f=document.createElement('form');const a=[f.action===document.URL];f.setAttribute('action','');a.push(f.action===document.URL,f.getAttribute('action'));f.action='http://h/p';a.push(f.action,f.getAttribute('action'));f.setAttribute('action','  \t');a.push(f.action===document.URL);return a});
document.body.innerHTML='';
const mk=h=>{document.body.innerHTML=h;return document.body.firstChild};
t('method',()=>{const f=document.createElement('form');const a=[f.method];f.method='POST';a.push(f.method,f.getAttribute('method'));f.method='dialog';a.push(f.method);f.method='junk';a.push(f.method,f.getAttribute('method'));return a});
t('enctype',()=>{const f=document.createElement('form');const a=[f.enctype,f.encoding];f.enctype='Multipart/Form-Data';a.push(f.enctype,f.encoding);f.encoding='text/plain';a.push(f.enctype,f.getAttribute('enctype'));f.enctype='x';a.push(f.enctype);return a});
t('length',()=>{const f=mk('<form><input><input type=image><button></button><select></select><textarea></textarea><fieldset></fieldset><output></output><object></object><div><input></div><label></label><img></form>');return f.length});
t('length attr',()=>{document.body.innerHTML='<form id=f></form><input form=f><div><input form=f></div>';return document.getElementById('f').length});
t('reset',()=>{const f=mk('<form><input id=a value=x><input id=b type=checkbox checked><textarea id=t>d</textarea><select id=s><option>1<option selected>2</select><output id=o>dd</output></form>');const q=id=>document.getElementById(id);q('a').value='y';q('b').checked=false;q('t').value='z';q('s').selectedIndex=0;q('o').value='ov';const l=[];f.addEventListener('reset',e=>l.push(e.constructor.name+e.bubbles+e.cancelable));f.reset();return [l,q('a').value,q('b').checked,q('t').value,q('s').value,q('o').value]});
t('reset cancel',()=>{const f=mk('<form><input id=a value=x></form>');const a=document.getElementById('a');a.value='y';f.addEventListener('reset',e=>e.preventDefault());f.reset();return a.value});
t('reset sel',()=>{const f=mk('<form><input id=a value=x></form>');const a=document.getElementById('a');a.value='abcdef';a.setSelectionRange(1,2);f.reset();return [a.value,a.selectionStart]});
t('submit event',()=>{const f=mk('<form><button id=b name=n value=v></button><input type=submit id=i></form>');const l=[];f.addEventListener('submit',e=>{l.push(e.constructor.name+':'+e.bubbles+':'+e.cancelable+':'+(e.submitter&&e.submitter.id));e.preventDefault()});f.requestSubmit();f.requestSubmit(document.getElementById('b'));f.requestSubmit(document.getElementById('i'));return l});
t('submit() no event',()=>{const f=mk('<form onsubmit="return false"></form>');const l=[];f.addEventListener('submit',e=>l.push('s'));f.submit();return l});
t('rs bad',()=>{const f=mk('<form><button type=button id=b></button></form>');f.requestSubmit(document.getElementById('b'))});
t('rs notform',()=>{const f=mk('<form></form>');f.requestSubmit(document.createElement('button'))});
t('rs notform2',()=>{const f=mk('<form></form>');f.requestSubmit(document.body)});
t('rs other',()=>{const f=mk('<form></form><button id=b></button>');f.requestSubmit(document.getElementById('b'))});
t('rs ok',()=>{const f=mk('<form><button id=b></button></form>');f.addEventListener('submit',e=>e.preventDefault());f.requestSubmit(document.getElementById('b'));return 1});
t('rs null',()=>{const f=mk('<form></form>');f.addEventListener('submit',e=>e.preventDefault());f.requestSubmit(null);f.requestSubmit(undefined);return 1});
t('rs novalidate',()=>{const f=mk('<form><input required></form>');const l=[];f.addEventListener('submit',e=>{l.push('s');e.preventDefault()});f.requestSubmit();f.noValidate=true;f.requestSubmit();return l});
t('SubmitEvent',()=>{const e=new SubmitEvent('submit',{submitter:document.body,bubbles:true});return [e.submitter===document.body,e.bubbles,e.cancelable,new SubmitEvent('x').submitter,Object.getPrototypeOf(SubmitEvent)===Event]});
t('SubmitEvent bad',()=>new SubmitEvent('x',{submitter:{}}));
t('FormDataEvent',()=>{const fd=new FormData();const e=new FormDataEvent('formdata',{formData:fd});return [e.formData===fd,e.bubbles]});
t('FormDataEvent bad',()=>new FormDataEvent('x'));
t('FormDataEvent bad2',()=>new FormDataEvent('x',{}));
t('form named',()=>{const f=mk('<form id=f name=nm></form>');return [typeof f.elements, f.name, f.acceptCharset, f.autocomplete, f.noValidate, f.target]});
t('proto',()=>Object.getOwnPropertyNames(HTMLFormElement.prototype).sort().join());
out.join('\n')"####,
        r####"action: [true,true,"","http://h/p","http://h/p",true]
method: ["get","post","POST","dialog","get","junk"]
enctype: ["application/x-www-form-urlencoded","application/x-www-form-urlencoded","multipart/form-data","multipart/form-data","text/plain","text/plain","application/x-www-form-urlencoded"]
length: 8
length attr: 2
reset: [["Eventtruetrue"],"x",true,"d","2","dd"]
reset cancel: "y"
reset sel: ["x",1]
submit event: ["SubmitEvent:true:true:null","SubmitEvent:true:true:b","SubmitEvent:true:true:i"]
submit() no event: []
rs bad: !TypeError|Failed to execute 'requestSubmit' on 'HTMLFormElement': The specified element is not a submit button.
rs notform: !NotFoundError|Failed to execute 'requestSubmit' on 'HTMLFormElement': The specified element is not owned by this form element.
rs notform2: !TypeError|Failed to execute 'requestSubmit' on 'HTMLFormElement': The specified element is not a submit button.
rs other: !NotFoundError|Failed to execute 'requestSubmit' on 'HTMLFormElement': The specified element is not owned by this form element.
rs ok: 1
rs null: 1
rs novalidate: ["s"]
SubmitEvent: [true,true,false,null,true]
SubmitEvent bad: !TypeError|Failed to construct 'SubmitEvent': Failed to read the 'submitter' property from 'SubmitEventInit': Failed to convert value to 'HTMLElement'.
FormDataEvent: [true,false]
FormDataEvent bad: !TypeError|Failed to construct 'FormDataEvent': 2 arguments required, but only 1 present.
FormDataEvent bad2: !TypeError|Failed to construct 'FormDataEvent': Failed to read the 'formData' property from 'FormDataEventInit': Required member is undefined.
form named: ["object","nm","","on",false,""]
proto: "acceptCharset,action,autocomplete,checkValidity,constructor,elements,encoding,enctype,length,method,name,noValidate,rel,relList,reportValidity,requestSubmit,reset,submit,target""####,
    );
}

#[test]
fn form_data_from_form() {
    run(
        r####"const out=[];const t=(n,f)=>{try{out.push(n+': '+JSON.stringify(f()))}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
const ser=fd=>[...fd].map(([k,v])=>[k,typeof v==='string'?v:'File:'+v.name+':'+v.size+':'+v.type]);
document.body.innerHTML='<form id=f><input name=a value=1><textarea name=t>x\ny</textarea><input type=checkbox name=c checked><input type=file name=fl><select name=s multiple><option selected>o1<option>o2<option selected value=v3>o3</select><input type=submit name=sb value=Go><button name=bb value=B></button><input type=radio name=r value=r1><input type=radio name=r value=r2 checked><input name=dis disabled><input value=noname><input type=hidden name=h value=H><output name=o>out</output><input type=image name=im></form><input name=ext form=f value=E>';
const f=document.getElementById('f');
t('all',()=>ser(new FormData(f)));
t('submitter',()=>[...new FormData(f,f.querySelector('[type=submit]'))].map(([k,v])=>k+'='+(typeof v==='string'?v:'F')).join('&'));
t('submitter button',()=>[...new FormData(f,f.querySelector('button'))].map(([k,v])=>k+'='+(typeof v==='string'?v:'F')).join('&'));
t('submitter image',()=>[...new FormData(f,f.querySelector('[type=image]'))].map(([k,v])=>k+'='+(typeof v==='string'?v:'F')).join('&'));
t('bad submitter',()=>new FormData(f,f.querySelector('textarea')));
t('foreign submitter',()=>new FormData(document.createElement('form'),f.querySelector('[type=submit]')));
t('not form',()=>new FormData({}));
t('null form',()=>new FormData(null));
t('undefined',()=>String(new FormData(undefined)));
t('event',()=>{const ev=[];const h=e=>{ev.push(e.constructor.name+':'+e.bubbles+':'+e.cancelable+':'+e.isTrusted+':'+e.formData.get('a')+':'+(e.target===f));e.formData.append('z','1')};f.addEventListener('formdata',h);const f2=new FormData(f);f.removeEventListener('formdata',h);return [ev,f2.get('z')]});
t('empty form',()=>ser(new FormData(document.createElement('form'))));
t('selects',()=>{document.body.innerHTML='<form id=g><select name=s1><option value=a>A<option value=b selected>B</select><select name=s2><option>x</select><select name=s3></select><select name=s4 multiple><option>m</select></form>';return ser(new FormData(document.getElementById('g')))});
t('dis fieldset',()=>{document.body.innerHTML='<form id=g><fieldset disabled><input name=a value=1></fieldset><input name=b value=2></form>';return ser(new FormData(document.getElementById('g')))});
t('datalist',()=>{document.body.innerHTML='<form id=g><datalist><input name=a value=1></datalist><input name=b value=2><input type=number name=n value=x></form>';return ser(new FormData(document.getElementById('g')))});
out.join('\n')"####,
        r####"all: [["a","1"],["t","x\ny"],["c","on"],["fl","File::0:application/octet-stream"],["s","o1"],["s","v3"],["r","r2"],["h","H"],["ext","E"]]
submitter: "a=1&t=x\ny&c=on&fl=F&s=o1&s=v3&sb=Go&r=r2&h=H&ext=E"
submitter button: "a=1&t=x\ny&c=on&fl=F&s=o1&s=v3&bb=B&r=r2&h=H&ext=E"
submitter image: "a=1&t=x\ny&c=on&fl=F&s=o1&s=v3&r=r2&h=H&im.x=0&im.y=0&ext=E"
bad submitter: !TypeError|Failed to construct 'FormData': The specified element is not a submit button.
foreign submitter: !NotFoundError|Failed to construct 'FormData': The specified element is not owned by this form element.
not form: !TypeError|Failed to construct 'FormData': parameter 1 is not of type 'HTMLFormElement'.
null form: !TypeError|Failed to construct 'FormData': parameter 1 is not of type 'HTMLFormElement'.
undefined: "[object FormData]"
event: [["FormDataEvent:true:false:true:1:true"],"1"]
empty form: []
selects: [["s1","b"],["s2","x"]]
dis fieldset: [["b","2"]]
datalist: [["a","1"],["b","2"],["n",""]]"####,
    );
}

#[test]
fn options_set_beyond_limit() {
    run(
        r####"const out=[];const t=(n,i)=>{const s=document.createElement('select');s.options[i]=new Option();out.push(n+': '+s.length)};
t('5',5);t('100000',100000);t('100001',100001);out.join('\n')"####,
        "5: 6\n100000: 0\n100001: 0",
    );
}

#[test]
fn form_action_width_height_colors() {
    run(
        r####"const out=[];const t=(n,f)=>{try{out.push(n+': '+JSON.stringify(f()))}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
const b=document.createElement('button');
t('fa unset',()=>b.formAction===document.URL);
b.setAttribute('formaction',' \t');t('fa blank',()=>b.formAction===document.baseURI);
b.setAttribute('formaction','  http://[bad  ');t('fa bad',()=>b.formAction);
const f=document.createElement('form');f.setAttribute('action','  http://[bad ');t('action bad',()=>f.action);
f.setAttribute('action',' \t');t('action blank',()=>f.action===document.URL);
const i=document.createElement('input');i.setAttribute('width','7');t('text w',()=>i.width);
i.type='image';t('image w',()=>[i.width,i.height]);i.setAttribute('height',' 12px');t('image h',()=>i.height);
i.setAttribute('height','-5');t('image neg',()=>i.height);i.setAttribute('height','-0');t('image -0',()=>i.height);
i.width=5;t('set',()=>i.getAttribute('width'));i.width=4294967295;t('set big',()=>i.getAttribute('width'));
const m=document.createElement('meter');m.setAttribute('value','-0');t('meter -0',()=>Object.is(m.value,0));
m.setAttribute('min','-0');m.setAttribute('value','-0');t('min -0',()=>[Object.is(m.min,0),Object.is(m.value,0)]);
const d=document.implementation.createHTMLDocument('x');d.documentElement.replaceChild(document.createElement('frameset'),d.body);
d.fgColor='red';t('frameset',()=>[d.body.localName,d.body.getAttribute('text'),d.fgColor]);
out.join('\n')"####,
        "fa unset: true\nfa blank: true\nfa bad: \"http://[bad\"\naction bad: \"http://[bad\"\naction blank: true\ntext w: 0\nimage w: [7,0]\nimage h: 12\nimage neg: 0\nimage -0: 0\nset: \"5\"\nset big: \"0\"\nmeter -0: true\nmin -0: [true,true]\nframeset: [\"frameset\",\"red\",\"red\"]",
    );
}
