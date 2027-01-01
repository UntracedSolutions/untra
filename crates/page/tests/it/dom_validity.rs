//! Проверка ограничений, `form.elements`, `select.options`: ожидания — вывод Chrome 157
//! (`./x chrome`, профиль ru-RU, сообщения на русском); каждая строка — `имя: результат`.
//! Не покрыто: `patternMismatch` (нужны регулярные выражения JS — долг, SPEC dom).
#![forbid(unsafe_code)]

use std::sync::Arc;
use untra_page::{LoadOptions, Page};

#[test]
fn validity_elements_options() {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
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
        .map(|(g, w)| format!("  получено: {g}\n  Chrome:   {w}"))
        .collect();
    assert!(bad.is_empty() && got.len() == want.len(), "расхождения ({} из {}):\n{}", bad.len(), want.len(), bad.join("\n"));
}

#[test]
fn field_state_reads_current_values() {
    let mut p = Page::load_with(
        b"<!DOCTYPE html><body><input id=a value=x><input id=c type=checkbox checked><textarea id=t>q</textarea><select id=s><option id=o1 value=1>a<option id=o2 value=2 selected>b</select>",
        LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT },
    )
    .expect("загрузка");
    let out = p
        .evaluate("const g=i=>document.getElementById(i);g('a').value='y';g('c').checked=false;g('t').value='z';g('s').value='1';[g('a').value,g('c').checked,g('t').value,g('s').value,g('o1').selected].join()")
        .expect("сценарий");
    assert_eq!(out, "y,false,z,1,true");
    let st = |p: &mut Page, id: &str| p.field_state(id).expect("поле");
    assert_eq!(st(&mut p, "a").value.as_deref(), Some("y"));
    assert_eq!(st(&mut p, "c").checked, Some(false));
    assert_eq!(st(&mut p, "t").value.as_deref(), Some("z"));
    assert_eq!(st(&mut p, "s").value.as_deref(), Some("1"));
    assert_eq!(st(&mut p, "o1").selected, Some(true));
    assert_eq!(st(&mut p, "o2").selected, Some(false));
    assert!(p.field_state("nope").is_none());
}

const SCRIPT: &str = r####"const out=[];const t=(n,f)=>{try{out.push(n+': '+JSON.stringify(f()))}catch(e){out.push(n+': !'+e.name+'|'+e.message)}};
const O=(t,v)=>new Option(t,v);const mk=h=>{const f=document.createElement('form');f.innerHTML=h;return f.firstChild};
for(const h of ['<fieldset></fieldset>','<output></output>','<button type=button></button>','<button></button>','<input type=hidden>','<input disabled>','<input readonly required>','<textarea required></textarea>','<select required><option value=""></select>'])t('custom '+h,()=>{const e=mk(h);e.setCustomValidity('boo');return [e.willValidate,e.validationMessage,e.validity.customError,e.validity.valid,e.checkValidity()]});
t('flags',()=>{const e=mk('<input required>');const v=e.validity;return [v.valueMissing,v.typeMismatch,v.patternMismatch,v.tooLong,v.tooShort,v.rangeUnderflow,v.rangeOverflow,v.stepMismatch,v.badInput,v.customError,v.valid,e.validity===e.validity]});
t('invalid event',()=>{const e=mk('<input required>');const r=[];e.addEventListener('invalid',ev=>r.push([ev.type,ev.bubbles,ev.cancelable].join()));return [e.checkValidity(),e.reportValidity(),r]});
t('custom reset',()=>{const e=mk('<input required>');e.setCustomValidity('x');e.form.reset();const a=e.validationMessage;e.setCustomValidity('');return [a,e.validationMessage]});
t('form',()=>{const f=document.createElement('form');f.innerHTML='<input required><input name=z><select name=s><option>a<option>b</select>';document.body.append(f);const rr=[];f.elements.item(0).addEventListener('invalid',()=>rr.push('i'));const r=[f.checkValidity(),f.reportValidity(),rr.length,document.activeElement===f.elements.item(0)];f.remove();return r});
t('elements',()=>{const f=document.createElement('form');f.innerHTML='<input name=a><img><input type=image name=im><select><option>x</select><fieldset></fieldset><button></button>';const x=f.elements;const o=[x.constructor.name,x.length,x.item(1).localName,x.item(9),x===f.elements];f.append(document.createElement('textarea'));o.push(x.length);return o});
t('owner',()=>{document.body.innerHTML='<form id=f><input></form><input form=f><div><input form=f></div>';const x=document.getElementById('f').elements;const r=x.length;document.body.innerHTML='';return r});
t('options',()=>{const s=document.createElement('select');s.innerHTML='<option>a<optgroup><option>b</optgroup><option selected>c';const op=s.options;return [op.constructor.name,op.length,op.selectedIndex,op.item(1).text,op===s.options]});
t('add',()=>{const s=document.createElement('select');const op=s.options;op.add(O('c','c'));op.add(O('d'),0);const g=document.createElement('optgroup');op.add(g);op.add(O('e'),s.firstChild);return [op.length,op.item(0).text,op.item(2).text,s.childNodes.length]});
t('remove',()=>{const s=document.createElement('select');s.innerHTML='<option>a<option>b<option>c';const op=s.options;op.remove(0);op.remove(9);op.remove(-1);return [op.length,op.item(0).text]});
t('length',()=>{const s=document.createElement('select');const op=s.options;op.length=3;const a=op.length;op.length=1;return [a,op.length]});
t('selectedIndex',()=>{const s=document.createElement('select');s.innerHTML='<option>a<option>b';const op=s.options;op.selectedIndex=1;const r=[op.selectedIndex,s.value];op.selectedIndex=-1;r.push(op.selectedIndex);return r});
t('add err',()=>{const s=document.createElement('select');s.options.add(O('q'),document.body)});
const m=(h,set)=>t(h,()=>{const e=mk(h);if(set)set(e);return [e.validationMessage,e.validity.valid,e.validity.stepMismatch,e.validity.rangeUnderflow,e.validity.rangeOverflow,e.validity.typeMismatch]});
m('<input type=number step=2 min=0 value=3>');m('<input type=number step=2 min=0 max=4 value=5>');m('<input type=number min=1>',e=>e.value='0');m('<input type=number step=3 min=0 max=4>',e=>e.value='3.5');m('<input type=number step=0.1>',e=>e.value='0.3');m('<input type=number step=any>',e=>e.value='0.37');
m('<input type=email value=a@b@c>');m('<input type=email value="a@b..c">');m('<input type=email value="a b@c">');m('<input type=email value="a@b c">');m('<input type=email value=abc>');m('<input type=email value=a@>');m('<input type=email value=@b>');m('<input type=email value=a@b.c>');m('<input type=email multiple value="a@b.c, d">');
m('<input type=date min=2020-01-01 value=2019-05-05>');m('<input type=date max=2020-01-01 value=2021-05-05>');m('<input type=month min=2020-01 value=2019-05>');m('<input type=week min=2020-W02 value=2019-W05>');m('<input type=time max=10:00 value=11:00>');m('<input type=datetime-local min=2020-01-01T10:00 value=2019-01-01T10:00>');m('<input type=url value=abc>');m('<input type=url value=http://x.y>');
m('<input required>');m('<input type=checkbox required>');m('<input type=radio name=r required>');m('<input type=file required>');m('<select required><option value="">x<option>y</select>');m('<textarea required></textarea>');m('<input type=range>');
out.join('\n')"####;

const EXPECTED: &str = r####"custom <fieldset></fieldset>: [false,"",true,false,true]
custom <output></output>: [false,"",true,false,true]
custom <button type=button></button>: [false,"",true,false,true]
custom <button></button>: [true,"boo",true,false,false]
custom <input type=hidden>: [false,"",true,false,true]
custom <input disabled>: [false,"",true,false,true]
custom <input readonly required>: [false,"",true,false,true]
custom <textarea required></textarea>: [true,"boo",true,false,false]
custom <select required><option value=""></select>: [true,"boo",true,false,false]
flags: [true,false,false,false,false,false,false,false,false,false,false,true]
invalid event: [false,false,["invalid,false,true","invalid,false,true"]]
custom reset: ["x","Заполните это поле."]
form: [false,false,2,true]
elements: ["HTMLFormControlsCollection",4,"select",null,true,5]
owner: 3
options: ["HTMLOptionsCollection",3,2,"b",true]
add: [3,"e","c",4]
remove: [2,"b"]
length: [3,1]
selectedIndex: [1,"b",-1]
add err: !NotFoundError|Failed to execute 'add' on 'HTMLOptionsCollection': The node before which the new node is to be inserted is not a child of this node.
<input type=number step=2 min=0 value=3>: ["Введите допустимое значение. Ближайшие допустимые значения: 2 и 4.",false,true,false,false,false]
<input type=number step=2 min=0 max=4 value=5>: ["Значение должно быть меньше или равно 4.",false,true,false,true,false]
<input type=number min=1>: ["Значение должно быть больше или равно 1.",false,false,true,false,false]
<input type=number step=3 min=0 max=4>: ["Введите допустимое значение. Ближайшее допустимое значение: 3.",false,true,false,false,false]
<input type=number step=0.1>: ["",true,false,false,false,false]
<input type=number step=any>: ["",true,false,false,false,false]
<input type=email value=a@b@c>: ["Часть адреса после символа \"@\" не должна содержать символ \"@\".",false,false,false,false,true]
<input type=email value="a@b..c">: ["Недопустимое положение символа \".\" в адресе \"b..c\".",false,false,false,false,true]
<input type=email value="a b@c">: ["Часть адреса до символа \"@\" не должна содержать символ \" \".",false,false,false,false,true]
<input type=email value="a@b c">: ["Часть адреса после символа \"@\" не должна содержать символ \" \".",false,false,false,false,true]
<input type=email value=abc>: ["Адрес электронной почты должен содержать символ \"@\". В адресе \"abc\" отсутствует символ \"@\".",false,false,false,false,true]
<input type=email value=a@>: ["Введите часть адреса после символа \"@\". Адрес \"a@\" неполный.",false,false,false,false,true]
<input type=email value=@b>: ["Введите часть адреса до символа \"@\". Адрес \"@b\" неполный.",false,false,false,false,true]
<input type=email value=a@b.c>: ["",true,false,false,false,false]
<input type=email multiple value="a@b.c, d">: ["Адрес электронной почты должен содержать символ \"@\". В адресе \"d\" отсутствует символ \"@\".",false,false,false,false,true]
<input type=date min=2020-01-01 value=2019-05-05>: ["Минимальное значение должно быть 01.01.2020.",false,false,true,false,false]
<input type=date max=2020-01-01 value=2021-05-05>: ["Максимальное значение должно быть 01.01.2020.",false,false,false,true,false]
<input type=month min=2020-01 value=2019-05>: ["Минимальное значение должно быть январь 2020 г..",false,false,true,false,false]
<input type=week min=2020-W02 value=2019-W05>: ["Минимальное значение должно быть Неделя 02, 2020.",false,false,true,false,false]
<input type=time max=10:00 value=11:00>: ["Максимальное значение должно быть 10:00.",false,false,false,true,false]
<input type=datetime-local min=2020-01-01T10:00 value=2019-01-01T10:00>: ["Минимальное значение должно быть 01.01.2020, 10:00.",false,false,true,false,false]
<input type=url value=abc>: ["Введите URL.",false,false,false,false,true]
<input type=url value=http://x.y>: ["",true,false,false,false,false]
<input required>: ["Заполните это поле.",false,false,false,false,false]
<input type=checkbox required>: ["Чтобы продолжить, установите этот флажок.",false,false,false,false,false]
<input type=radio name=r required>: ["Выберите один из вариантов.",false,false,false,false,false]
<input type=file required>: ["Выберите файл.",false,false,false,false,false]
<select required><option value="">x<option>y</select>: ["Выберите один из пунктов списка.",false,false,false,false,false]
<textarea required></textarea>: ["Заполните это поле.",false,false,false,false,false]
<input type=range>: ["",true,false,false,false,false]"####;

/// `form.elements[i]`, `.name`, `RadioNodeList`, `select[i]`, `options[i] = …`: вывод Chrome 157.
#[test]
fn form_controls_radio_options_special_ops() {
    let mut p = Page::load_with(
        b"<!DOCTYPE html><html><body></body></html>",
        LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT },
    )
    .expect("загрузка");
    let out = p.evaluate(r####"(()=>{const d=document;d.body.innerHTML='<form id=f><input name=a id=x><input type=radio name=r value=1><input type=radio name=r value=2 checked><input type=radio name=r><select name=s><option>a<option>b</select><input type=image name=im></form>';const f=d.getElementById('f');const o=[];const e=f.elements;
o.push(e[0].name,e.a.name,e.x.id,e.r.constructor.name,e.r.length,e.r.value,e.r[1].value,e.s.tagName,e.nope,e.im,Object.getOwnPropertyNames(e).join());
e.r.value='1';o.push(f.querySelectorAll('[name=r]')[0].checked);e.r.value='on';o.push(e.r[2].checked,e.r.value);e.r.value='zz';o.push(e.r.value);
const s=e.s;o.push(s.options[1].text,s[1].text,s[5],s.options.b,s.item(0).text,s.options.namedItem('x'),'1' in s.options,Object.keys(s).join());
s[3]=new Option('z');o.push(s.length,s[2].text===''||s[2].text,s[3].text);s[0]=null;o.push(s.length);s.options[0]=new Option('q');o.push(s[0].text,s.length);s.options[0]=null;o.push(s.length);
o.push(f.elements.namedItem('r').constructor.name,f.elements.namedItem('x').tagName,f.elements.namedItem('q'),f.elements.item(1).value,f.elements.constructor.name);
return o.join('|')})()"####).expect("сценарий");
    assert_eq!(out, "a|a|x|RadioNodeList|3|2|2|SELECT|||0,1,2,3,4,x,a,r,s|true|true|on|on|b|b|||a||true|0,1|4|true|z|3|q|3|2|RadioNodeList|INPUT||1|HTMLFormControlsCollection");
}

/// stepMismatch и ближайшие значения в десятичной арифметике, тексты `email`: вывод Chrome 157.
#[test]
fn step_decimal_and_email_texts() {
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(
            untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref.json")).expect("пример профиля"),
        )),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><html><body></body></html>", opts).expect("загрузка");
    for (script, want) in [
        (r####"(()=>{const m=(a,v)=>{const i=document.createElement('input');i.type='number';for(const k in a)i.setAttribute(k,a[k]);i.value=v;return JSON.stringify(a)+v+'=>'+i.validationMessage+'/'+i.validity.stepMismatch};
return [m({min:0,step:0.1},0.35),m({min:0,step:0.1},0.7),m({min:0,step:0.1},'0.30000001'),m({min:0,step:0.1},'0.3000000001'),m({min:0,step:0.01},1.005),m({min:0,step:0.01},'1.0051'),m({min:-1,step:0.25},'0.1'),m({min:0,step:'1e-7'},'0.00000015'),m({min:0,step:0.1},'3.0000001'),m({min:0,step:0.3,max:0.5},0.35),m({min:0,step:0.3,max:1},0.95),m({min:0.1,step:0.2},'0.45'),m({min:0,step:3},1e21)].join('\n')})()"####, r####"{"min":0,"step":0.1}0.35=>Введите допустимое значение. Ближайшие допустимые значения: 0,3 и 0,4./true
{"min":0,"step":0.1}0.7=>/false
{"min":0,"step":0.1}0.30000001=>Введите допустимое значение. Ближайшие допустимые значения: 0,3 и 0,4./true
{"min":0,"step":0.1}0.3000000001=>/false
{"min":0,"step":0.01}1.005=>Введите допустимое значение. Ближайшие допустимые значения: 1 и 1,01./true
{"min":0,"step":0.01}1.0051=>Введите допустимое значение. Ближайшие допустимые значения: 1 и 1,01./true
{"min":-1,"step":0.25}0.1=>Введите допустимое значение. Ближайшие допустимые значения: 0 и 0,25./true
{"min":0,"step":"1e-7"}0.00000015=>Введите допустимое значение. Ближайшие допустимые значения: 1e-7 и 2e-7./true
{"min":0,"step":0.1}3.0000001=>Введите допустимое значение. Ближайшие допустимые значения: 3 и 3,1./true
{"min":0,"step":0.3,"max":0.5}0.35=>Введите допустимое значение. Ближайшее допустимое значение: 0,3./true
{"min":0,"step":0.3,"max":1}0.95=>Введите допустимое значение. Ближайшее допустимое значение: 0,9./true
{"min":0.1,"step":0.2}0.45=>Введите допустимое значение. Ближайшие допустимые значения: 0,3 и 0,5./true
{"min":0,"step":3}1e+21=>/false"####),
        (r####"(()=>{const m=(v,mu)=>{const i=document.createElement('input');i.type='email';if(mu)i.multiple=true;i.value=v;return JSON.stringify(v)+'=>'+i.validationMessage+'/'+i.validity.typeMismatch};
return [navigator.language,
m('a@-b.c'),m('a@b-.c'),m('a@b.-c'),m('a@b.c-'),m('a@.b'),m('a@b.'),m('a@b..c'),m('a@'+'x'.repeat(64)+'.c'),m('a@b.c/x'),m('a@ü.de/x'),m('a@b'),
m('a@b.c,,d@e.f',1),m('a@b.c,',1),m(',a@b.c',1),m('a@b.c, x@-y.z',1),m('a b@c, d@e',1)].join('\n')})()"####, r####"ru-RU
"a@-b.c"=>Введите адрес электронной почты./true
"a@b-.c"=>Введите адрес электронной почты./true
"a@b.-c"=>Введите адрес электронной почты./true
"a@b.c-"=>Введите адрес электронной почты./true
"a@.b"=>Недопустимое положение символа "." в адресе ".b"./true
"a@b."=>Недопустимое положение символа "." в адресе "b."./true
"a@b..c"=>Недопустимое положение символа "." в адресе "b..c"./true
"a@xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx.c"=>Введите адрес электронной почты./true
"a@b.c/x"=>Часть адреса после символа "@" не должна содержать символ "/"./true
"a@ü.de/x"=>Часть адреса после символа "@" не должна содержать символ "ü"./true
"a@b"=>/false
"a@b.c,,d@e.f"=>Введите адрес электронной почты./true
"a@b.c,"=>Введите адрес электронной почты./true
",a@b.c"=>Введите адрес электронной почты./true
"a@b.c, x@-y.z"=>Введите адреса электронной почты через запятую./true
"a b@c, d@e"=>Часть адреса до символа "@" не должна содержать символ " "./true"####),
        (r####"(()=>{const m=(v,mu)=>{const i=document.createElement('input');i.type='email';if(mu)i.multiple=true;i.value=v;return JSON.stringify(v)+'=>'+i.validationMessage+'/'+i.validity.typeMismatch};
return [m('a@ü.de'),m('a@münchen.de'),m('a@b.ü'),m('ü@b.c'),m('a@xn--tda.de'),m('a@b c.d'),m('a@b。c'),m('a@[1.2.3.4]'),m('a@b_c.d'),m('a@1.2'),m('a@b.c-'),m('a@-'),m('a@b,c'),m('a@b@'),m('"a"@b.c'),m('a@b.c ',0),m(' a@b.c',0)].join('\n')})()"####, r####""a@ü.de"=>Часть адреса после символа "@" не должна содержать символ "ü"./true
"a@münchen.de"=>Часть адреса после символа "@" не должна содержать символ "ü"./true
"a@b.ü"=>Часть адреса после символа "@" не должна содержать символ "ü"./true
"ü@b.c"=>Часть адреса до символа "@" не должна содержать символ "ü"./true
"a@xn--tda.de"=>/false
"a@b c.d"=>Часть адреса после символа "@" не должна содержать символ " "./true
"a@b。c"=>Часть адреса после символа "@" не должна содержать символ "。"./true
"a@[1.2.3.4]"=>Часть адреса после символа "@" не должна содержать символ "["./true
"a@b_c.d"=>Часть адреса после символа "@" не должна содержать символ "_"./true
"a@1.2"=>/false
"a@b.c-"=>Введите адрес электронной почты./true
"a@-"=>Введите адрес электронной почты./true
"a@b,c"=>Часть адреса после символа "@" не должна содержать символ ","./true
"a@b@"=>Часть адреса после символа "@" не должна содержать символ "@"./true
"\"a\"@b.c"=>Часть адреса до символа "@" не должна содержать символ """./true
"a@b.c "=>/false
" a@b.c"=>/false"####),
    ] {
        assert_eq!(p.evaluate(script).expect("сценарий"), want);
    }
}

/// Границы временных типов сравниваются по значению; обратный диапазон `time`: вывод Chrome 157.
#[test]
fn temporal_ranges_by_value() {
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(
            untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref.json")).expect("пример профиля"),
        )),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><html><body></body></html>", opts).expect("загрузка");
    assert_eq!(p.evaluate(r####"(()=>{const m=(ty,a,v)=>{const i=document.createElement('input');i.type=ty;for(const k in a)i.setAttribute(k,a[k]);i.value=v;const f=i.validity;return ty+JSON.stringify(a)+v+'=>'+i.validationMessage+'/'+[f.rangeUnderflow,f.rangeOverflow].join()};
return [m('date',{min:'10000-01-01'},'2020-01-01'),m('date',{max:'2020-01-01'},'12345-01-01'),m('date',{min:'2020-02-30'},'2000-01-01'),m('time',{min:'10:00:30'},'10:00'),m('time',{max:'10:00'},'10:00:00'),m('time',{max:'10:00'},'10:00:00.5'),m('time',{min:'22:00',max:'06:00'},'12:00'),m('week',{min:'2020-W02'},'2019-W52'),m('week',{max:'2020-W53'},'2021-W01'),m('month',{min:'10000-01'},'2020-01'),m('datetime-local',{min:'2020-01-01T10:00'},'2020-01-01T09:59:30'),m('datetime-local',{max:'2020-01-01T10:00:00.5'},'2020-01-01T10:00')].join('\n')})()"####).expect("сценарий"), r####"date{"min":"10000-01-01"}2020-01-01=>Минимальное значение должно быть 01.01.10000./true,false
date{"max":"2020-01-01"}12345-01-01=>Максимальное значение должно быть 01.01.2020./false,true
date{"min":"2020-02-30"}2000-01-01=>/false,false
time{"min":"10:00:30"}10:00=>Минимальное значение должно быть 10:00:30./true,false
time{"max":"10:00"}10:00:00=>/false,false
time{"max":"10:00"}10:00:00.5=>Максимальное значение должно быть 10:00./false,true
time{"min":"22:00","max":"06:00"}12:00=>Укажите значение времени от 22:00 до 06:00./true,true
week{"min":"2020-W02"}2019-W52=>Минимальное значение должно быть Неделя 02, 2020./true,false
week{"max":"2020-W53"}2021-W01=>Максимальное значение должно быть Неделя 53, 2020./false,true
month{"min":"10000-01"}2020-01=>Минимальное значение должно быть январь 10000 г../true,false
datetime-local{"min":"2020-01-01T10:00"}2020-01-01T09:59:30=>Минимальное значение должно быть 01.01.2020, 10:00./true,false
datetime-local{"max":"2020-01-01T10:00:00.5"}2020-01-01T10:00=>/false,false"####);
}

/// `reportValidity` фокусирует первый фокусируемый недопустимый элемент: вывод Chrome 157.
#[test]
fn report_validity_focuses_first_focusable() {
    let mut p = Page::load_with(b"<!DOCTYPE html><html><body></body></html>", LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT })
        .expect("загрузка");
    assert_eq!(p.evaluate(r####"(()=>{document.body.innerHTML='<form id=f><input id=a required hidden><input id=b required><input id=c required></form>';const f=document.getElementById('f');const r=f.reportValidity();return r+'|'+document.activeElement.id})()"####).expect("сценарий"), "false|b");
}

/// Шаг, основание и значение с порядком за пределами `f64`/`Decimal` из атрибутов (без паники
/// на переполнении порядка): вывод Chrome 157.
#[test]
fn step_extreme_exponents() {
    let mut p = Page::load_with(b"<!DOCTYPE html><html><body></body></html>", LoadOptions::DEFAULT).expect("загрузка");
    let out = p
        .evaluate(r#"(()=>{const m=(a,v)=>{const i=document.createElement("input");i.type="number";for(const k in a)i.setAttribute(k,a[k]);i.value=v;return JSON.stringify(a)+v+"=>"+i.validity.stepMismatch+"/"+i.validity.valid};return [m({step:"1e2147483647"},"0.5"),m({step:"1e-400"},"0.5"),m({step:"1e400"},"2"),m({min:"-1e2147483647"},"0.5"),m({step:"2"},"1e-400"),m({step:"1e-2147483648"},"0.5"),m({step:"1e308",min:"1e-300"},"1e-300")].join("|")})()"#)
        .expect("сценарий");
    assert_eq!(
        out,
        r#"{"step":"1e2147483647"}0.5=>true/false|{"step":"1e-400"}0.5=>false/true|{"step":"1e400"}2=>false/true|{"min":"-1e2147483647"}0.5=>true/false|{"step":"2"}1e-400=>false/true|{"step":"1e-2147483648"}0.5=>true/false|{"step":"1e308","min":"1e-300"}1e-300=>false/true"#
    );
}
