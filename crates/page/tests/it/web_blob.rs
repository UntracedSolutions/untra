//! Blob, File, FormData (File API, XHR §5): форма, брак получателя, структурное клонирование.
//! Ожидания — значения Chrome 157, снятые `./x chrome` тем же выражением.
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load() -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("http://127.0.0.1:1/").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 100, max_time: Duration::from_secs(5) });
    p
}

/// Строка JS в кавычках.
fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c if (c as u32) < 0x20 || (c as u32) == 0x7f => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Исход выражения: значение строкой или `Имя: сообщение` исключения.
fn outcome(p: &mut Page, expr: &str) -> String {
    let src = format!(
        "(() => {{ try {{ return String((0, eval)({})); }} catch (e) {{ return e.name + ': ' + e.message; }} }})()",
        quote(expr)
    );
    p.evaluate(&src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

const CASES: &[(&str, &str)] = &[
    ("new Blob().size", "0"),
    ("JSON.stringify(new Blob().type)", "\"\""),
    ("Object.prototype.toString.call(new Blob())", "[object Blob]"),
    ("Object.prototype.toString.call(File.prototype)", "[object File]"),
    ("Object.getOwnPropertyNames(Blob.prototype).join()", "size,type,arrayBuffer,slice,stream,text,bytes,textStream,constructor"),
    ("Object.getOwnPropertyNames(File.prototype).join()", "name,lastModified,lastModifiedDate,webkitRelativePath,constructor"),
    ("Object.getPrototypeOf(File) === Blob", "true"),
    ("Blob.length + ',' + File.length", "0,2"),
    ("Blob.prototype.text.length + ',' + Blob.prototype.slice.length + ',' + Blob.prototype.arrayBuffer.length", "0,0,0"),
    ("Blob.prototype.size", "TypeError: Illegal invocation"),
    ("Object.getOwnPropertyDescriptor(Blob.prototype,'size').get.call({})", "TypeError: Illegal invocation"),
    ("Object.getOwnPropertyDescriptor(File.prototype,'name').get.call(new Blob())", "TypeError: Illegal invocation"),
    ("Object.getOwnPropertyDescriptor(Blob.prototype,'type').get.call(new Blob())", ""),
    ("Blob.prototype.text.call({}) instanceof Promise", "true"),
    ("(p=Blob.prototype.text.call({}),p.catch(()=>{}),'ok')", "ok"),
    ("new Blob().text() instanceof Promise", "true"),
    ("Object.prototype.toString.call(new Blob().arrayBuffer())", "[object Promise]"),
    ("File.prototype.constructor === File", "true"),
    ("(()=>{try{File()}catch(e){return e.name+': '+e.message}})()", "TypeError: Failed to construct 'File': Please use the 'new' operator, this DOM object constructor cannot be called as a function."),
    ("(()=>{try{Blob()}catch(e){return e.name+': '+e.message}})()", "TypeError: Failed to construct 'Blob': Please use the 'new' operator, this DOM object constructor cannot be called as a function."),
    ("(()=>{try{new File()}catch(e){return e.name+': '+e.message}})()", "TypeError: Failed to construct 'File': 2 arguments required, but only 0 present."),
    ("typeof FormData + typeof FileReader", "functionfunction"),
    ("Object.getOwnPropertyNames(FormData.prototype).join()", "append,delete,get,getAll,has,set,entries,forEach,keys,values,constructor"),
    ("FormData.length", "0"),
    ("(history.replaceState(new Blob(),''),b=history.state,[b instanceof Blob,b.size,JSON.stringify(b.type)].join())", "true,0,\"\""),
    ("(history.replaceState(new Blob(),''),history.state===history.state)", "true"),
    ("(()=>{try{history.replaceState({f:new Blob()},'');return history.state.f instanceof Blob}catch(e){return e.name+': '+e.message}})()", "true"),
    ("(f=new FormData(),f.append('a','1'),f.append('b','2'),[f.has('a'),f.has('z')].join())", "true,false"),
    ("(f=new FormData(),f.append('a','1'),f.append('a','3'),f.delete('a'),f.has('a'))", "false"),
    ("(f=new FormData(),f.set('x','1'),f.set('x','2'),f.delete('x'),f.has('x'))", "false"),
    ("(f=new FormData(),f.append('a\\uD800','1'),f.has('a\\uFFFD'))", "true"),
    ("(f=new FormData(),f.append(1,2),f.has('1'))", "true"),
    ("(f=new FormData(),f.append('a'))", "TypeError: Failed to execute 'append' on 'FormData': 2 arguments required, but only 1 present."),
    ("(f=new FormData(),f.append())", "TypeError: Failed to execute 'append' on 'FormData': 2 arguments required, but only 0 present."),
    ("(f=new FormData(),f.has())", "TypeError: Failed to execute 'has' on 'FormData': 1 argument required, but only 0 present."),
    ("(f=new FormData(),f.delete())", "TypeError: Failed to execute 'delete' on 'FormData': 1 argument required, but only 0 present."),
    ("(f=new FormData(),f.set('a'))", "TypeError: Failed to execute 'set' on 'FormData': 2 arguments required, but only 1 present."),
    ("(f=new FormData(),f.append('a',{}),f.has('a'))", "true"),
    ("(f=new FormData(),f.append('a',null),f.has('a'))", "true"),
    ("FormData.prototype.has.call({}, 'a')", "TypeError: Illegal invocation"),
    ("FormData.prototype.append.call({}, 'a', 'b')", "TypeError: Illegal invocation"),
];

#[test]
fn matches_chrome() {
    let mut p = load();
    let bad: Vec<String> = CASES
        .iter()
        .filter_map(|(expr, want)| {
            let got = outcome(&mut p, expr);
            (got != *want).then(|| format!("{expr}\n  получено: {got}\n  ожидалось: {want}"))
        })
        .collect();
    assert!(bad.is_empty(), "расхождения:\n{}", bad.join("\n"));
}

/// Конструкторы `Blob` (части: строки, буферы, `Blob`; `BlobPropertyBag`): по Chrome 157.
const CONSTRUCT: &[(&str, &str)] = &[
    (r#"new Blob(['a','b']).size"#, r#"2"#),
    (r#"new Blob(['é']).size"#, r#"2"#),
    (r#"new Blob(['\uD800']).size"#, r#"3"#),
    (r#"new Blob([new Uint8Array([1,2,3]).buffer, new Uint16Array([1]), new DataView(new ArrayBuffer(2))]).size"#, r#"7"#),
    (r#"new Blob([new Blob(['ab']), 'c']).size"#, r#"3"#),
    (r#"new Blob('abc')"#, r#"TypeError: Failed to construct 'Blob': The provided value cannot be converted to a sequence."#),
    (r#"new Blob([1, null, undefined, {}]).size"#, r#"29"#),
    (r#"new Blob(null)"#, r#"TypeError: Failed to construct 'Blob': The provided value cannot be converted to a sequence."#),
    (r#"new Blob(undefined, {type:'Text/HTML'}).type"#, r#"text/html"#),
    (r#"JSON.stringify(new Blob([], {type:'aé'}).type)"#, r#""""#),
    (r#"new Blob([], {endings:'bad'})"#, r#"TypeError: Failed to construct 'Blob': Failed to read the 'endings' property from 'BlobPropertyBag': The provided value 'bad' is not a valid enum value of type EndingType."#),
    (r#"new Blob(['a\r\nb\rc\n'], {endings:'transparent'}).size"#, r#"7"#),
    (r#"new Blob([], 5)"#, r#"TypeError: Failed to construct 'Blob': The provided value is not of type 'BlobPropertyBag'."#),
    (r#"new Blob({[Symbol.iterator]: function*(){yield 'ab'; yield new Uint8Array(2)}}).size"#, r#"4"#),
    (r#"new Blob([new WebAssembly.Memory({initial:1,maximum:1,shared:true}).buffer]).size"#, r#"TypeError: Failed to construct 'Blob': Failed to convert value to 'ArrayBuffer'."#),
    (r#"new Blob([new Uint8Array(new WebAssembly.Memory({initial:1,maximum:1,shared:true}).buffer, 0, 2)]).size"#, r#"TypeError: Failed to construct 'Blob': The provided ArrayBufferView value must not be shared."#),
    (r#"new Blob([new ArrayBuffer(2,{maxByteLength:4})]).size"#, r#"TypeError: Failed to construct 'Blob': The provided ArrayBuffer value must not be resizable."#),
    (r#"new Blob([new Uint8Array(new ArrayBuffer(2,{maxByteLength:4}))]).size"#, r#"TypeError: Failed to construct 'Blob': The provided ArrayBufferView value must not be resizable."#),
    (r#"(log=[], new Blob([{toString(){log.push(1);return 'a'}}], {get type(){log.push(2);return ''}, get endings(){log.push(3);return 'transparent'}}), log.join())"#, r#"1,3,2"#),
    (r#"new Blob([new URL('http://a/')]).size"#, r#"9"#),
    (r#"new Blob([Symbol()])"#, r#"TypeError: Failed to construct 'Blob': Cannot convert a Symbol value to a string"#),
    (r#"new Blob([], {type: Symbol()})"#, r#"TypeError: Failed to construct 'Blob': Failed to read the 'type' property from 'BlobPropertyBag': Cannot convert a Symbol value to a string"#),
    (r#"new Blob([], null).size"#, r#"0"#),
    (r#"new Blob([new Uint8Array([1,2,3]).subarray(1)]).size"#, r#"2"#),
    (r#"new Blob([], {type:'a/b;C=D'}).type"#, r#"a/b;c=d"#),
    (r#"new Blob([], {endings:'native', type: 'x'}).type"#, r#"x"#),
    (r#"new Blob([new File(['xy'],'n')]).size"#, r#"2"#),
    (r#"new Blob(['a','b']).toString()"#, r#"[object Blob]"#),
    (r#"new Blob([1n]).size"#, r#"1"#),
    (r#"new Blob({length: 1, 0: 'a'})"#, r#"TypeError: Failed to construct 'Blob': The object must have a callable @@iterator property."#),
    (r#"new Blob([], undefined).size"#, r#"0"#),
    (r#"Blob.prototype.constructor.length"#, r#"0"#),
    (r#"new Blob(['abc'], 'x')"#, r#"TypeError: Failed to construct 'Blob': The provided value is not of type 'BlobPropertyBag'."#),
    (r#"(b=new ArrayBuffer(4), b.transfer(), new Blob([b]).size)"#, r#"0"#),
];

/// `File` (конструктор, `lastModified`, `lastModifiedDate`) и `slice`: по Chrome 157.
const FILES_AND_SLICES: &[(&str, &str)] = &[
    (r#"(f=new File(['ab'], 'n', {type:'X', lastModified: 5}), [f.lastModified, f.type, f.size, f.name].join())"#, r#"5,x,2,n"#),
    (r#"new File([], 'n', {lastModified: -1}).lastModified"#, r#"-1"#),
    (r#"new File([], 'n', {lastModified: 1.7}).lastModified"#, r#"1"#),
    (r#"new File([], 'n', {lastModified: 2**64}).lastModified"#, r#"0"#),
    (r#"new File([], 'n', {lastModified: 2**63}).lastModified"#, r#"-9223372036854776000"#),
    (r#"new File([], 'n', {lastModified: -(2**63)}).lastModified"#, r#"-9223372036854776000"#),
    (r#"new File([], 'n', {lastModified: 2**53+2}).lastModified"#, r#"9007199254740994"#),
    (r#"(f=new File([], 'n', {lastModified: 5}), f.lastModifiedDate.getTime())"#, r#"5"#),
    (r#"String(new File([],'n',{lastModified: 2**62}).lastModifiedDate)"#, r#"Invalid Date"#),
    (r#"new File([],'n',{lastModified: -5}).lastModifiedDate.getTime()"#, r#"-5"#),
    (r#"new File([],'n',{lastModified: 8.64e15}).lastModifiedDate.getTime()"#, r#"8640000000000000"#),
    (r#"new File([],'n',{lastModified: 8.64e15+1}).lastModifiedDate.getTime()"#, r#"NaN"#),
    (r#"JSON.stringify(new File([],'\uD800').name)"#, r#""�""#),
    (r#"new File('a','n')"#, r#"TypeError: Failed to construct 'File': The provided value cannot be converted to a sequence."#),
    (r#"new File([], 'n', {endings:'native'}).size"#, r#"0"#),
    (r#"(f=new File([], 'n'), Object.getPrototypeOf(f.lastModifiedDate)===Date.prototype)"#, r#"true"#),
    (r#"new File([],'n',5)"#, r#"TypeError: Failed to construct 'File': The provided value is not of type 'FilePropertyBag'."#),
    (r#"new File([],Symbol())"#, r#"TypeError: Failed to construct 'File': Cannot convert a Symbol value to a string"#),
    (r#"(log=[],new File([{toString(){log.push(1);return ''}}],{toString(){log.push(2);return 'n'}},{get lastModified(){log.push(3);return 0}}),log.join())"#, r#"1,2,3"#),
    (r#"new File([], 'n').webkitRelativePath === ''"#, r#"true"#),
    (r#"new File([], undefined).name"#, r#"undefined"#),
    (r#"new File([], null).name"#, r#"null"#),
    (r#"new File([], 'n', {lastModified: NaN}).lastModified"#, r#"0"#),
    (r#"new File([], 'n', {lastModified: Infinity}).lastModified"#, r#"0"#),
    (r#"new File([], 'n', {lastModified: '7'}).lastModified"#, r#"7"#),
    (r#"new File([], 'n', {lastModified: undefined}).lastModified > 0"#, r#"true"#),
    (r#"Object.getOwnPropertyDescriptor(File.prototype,'lastModifiedDate').get.call(new Blob())"#, r#"TypeError: Illegal invocation"#),
    (r#"Object.getOwnPropertyDescriptor(File.prototype,'lastModifiedDate').get.call({})"#, r#"TypeError: Illegal invocation"#),
    (r#"new Blob(['abcdef']).slice(1,3).size"#, r#"2"#),
    (r#"new Blob(['abcdef']).slice(-2).size"#, r#"2"#),
    (r#"new Blob(['abcdef']).slice(4,2).size"#, r#"0"#),
    (r#"new Blob(['abcdef']).slice(1,3,'Text/Plain').type"#, r#"text/plain"#),
    (r#"JSON.stringify(new Blob(['abcdef'],{type:'a/b'}).slice().type)"#, r#""""#),
    (r#"new Blob(['abcdef']).slice(1.5, 2**70).size"#, r#"4"#),
    (r#"new Blob(['abcdef']).slice(2.5).size"#, r#"4"#),
    (r#"new Blob(['abcdef']).slice(NaN).size"#, r#"6"#),
    (r#"new Blob(['abcdef']).slice(0, -Infinity).size"#, r#"0"#),
    (r#"new Blob(['abcdef']).slice(-Infinity).size"#, r#"6"#),
    (r#"new File(['abc'],'n').slice() instanceof File"#, r#"false"#),
    (r#"Blob.prototype.slice.call({})"#, r#"TypeError: Illegal invocation"#),
    (r#"new Blob(['abcdef']).slice(undefined, 3).size"#, r#"3"#),
    (r#"new Blob(['abcdef']).slice(1, undefined).size"#, r#"5"#),
    (r#"JSON.stringify(new Blob(['abcdef']).slice(0,1,'é').type)"#, r#""""#),
    (r#"new Blob(['abcdef']).slice(1,2,null).type"#, r#"null"#),
    (r#"new Blob(['abcdef']).slice(0, 2**63).size"#, r#"6"#),
    (r#"new Blob(['abcdef']).slice(-(2**64)).size"#, r#"6"#),
    (r#"new Blob(['abcdef']).slice({valueOf(){throw new Error('v')}})"#, r#"Error: v"#),
    (r#"new Blob(['abcdef']).slice(0, 4).slice(1, 10).size"#, r#"3"#),
    (r#"new File([], 'n').lastModifiedDate === undefined"#, r#"false"#),
    (r#"(f=new File(['a'],'n',{type:'T'}), s=f.slice(), [s instanceof File, s.type, s.size, Object.prototype.toString.call(s)].join())"#, r#"false,,1,[object Blob]"#),
    (r#"Object.getOwnPropertyNames(File.prototype).join()"#, r#"name,lastModified,lastModifiedDate,webkitRelativePath,constructor"#),
    (r#"new File([new Blob(['ab']), 'c'], 'n').size"#, r#"3"#),
    (r#"new Blob(['abc']).slice(1, 2, undefined).type === ''"#, r#"true"#),
];

// Текущее время `File` — часы хоста, у страницы — виртуальные: с `Date.now()` не сравнивается.

fn check(cases: &[(&str, &str)]) {
    let mut p = load();
    let bad: Vec<String> = cases
        .iter()
        .filter_map(|(expr, want)| {
            let got = outcome(&mut p, expr);
            (got != *want).then(|| format!("{expr}\n  получено: {got}\n  ожидалось: {want}"))
        })
        .collect();
    assert!(bad.is_empty(), "расхождения:\n{}", bad.join("\n"));
}

#[test]
fn constructors_match_chrome() {
    check(CONSTRUCT);
}

#[test]
fn files_and_slices_match_chrome() {
    check(FILES_AND_SLICES);
}

const WINDOWS: &str = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
const LINUX: &str = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");

fn load_profile(json: &str) -> Page {
    let profile = untra_profile::load(json).expect("пример профиля");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    settle(&mut p);
    p
}

fn settle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(5) });
}

/// Выражение, дающее строку `size:байты` для каждого набора частей с `endings: 'native'`, затем —
/// с `'transparent'` и без `endings`, `File` и части не из строк.
const ENDINGS: &str = r"(async () => {
    const hex = async b => b.size + ':' + Array.from(new Uint8Array(await b.arrayBuffer()), x => x.toString(16).padStart(2, '0')).join('');
    const native = parts => hex(new Blob(parts, {endings: 'native'}));
    return (await Promise.all([
        native(['a\nb']), native(['a\rb']), native(['a\r\nb']), native(['\r\r\n\n\r']),
        native(['a\r', '\nb']),
        native([new Uint8Array([10, 13]), new Blob(['\n'])]),
        hex(new File(['a\nb'], 'f', {endings: 'native'})),
        hex(new Blob(['a\rb\n'], {endings: 'transparent'})),
        hex(new Blob(['a\rb\n'])),
    ])).join(' ');
})()";

/// Blink `NormalizeLineEndingsToNative` (`platform/wtf/text/line_ending.cc:210`), по строковой
/// части отдельно (`platform/blob/blob_data.cc:163`): на Windows CRLF, CR и LF — в CRLF.
const CRLF: &str = "4:610d0a62 4:610d0a62 4:610d0a62 8:0d0a0d0a0d0a0d0a 6:610d0a0d0a62 3:0a0d0a 4:610d0a62 4:610d620a 4:610d620a";
/// Там же, вне Windows: в LF.
const LF: &str = "3:610a62 3:610a62 3:610a62 4:0a0a0a0a 4:610a0a62 3:0a0d0a 3:610a62 4:610d620a 4:610d620a";

fn endings(p: &mut Page) -> String {
    p.evaluate(&format!("globalThis.out = 'нет итога'; {ENDINGS}.then(v => out = v, e => out = String(e)); 'ok'"))
        .expect("выражение");
    settle(p);
    p.evaluate("String(out)").expect("итог")
}

/// То же в выделенном воркере страницы.
fn worker_endings(p: &mut Page) -> String {
    let body = format!("{ENDINGS}.then(v => postMessage(v), e => postMessage(String(e)));");
    p.evaluate(&format!(
        "globalThis.out = 'нет итога';
         const w = new Worker(URL.createObjectURL(new Blob([{}])));
         w.onmessage = e => out = e.data; w.onerror = e => out = 'onerror: ' + e.message; 'ok'",
        quote(&body)
    ))
    .expect("воркер");
    for _ in 0..500 {
        settle(p);
        let out = p.evaluate("String(out)").expect("итог");
        if out != "нет итога" {
            return out;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    "нет итога".into()
}

#[test]
fn native_endings_follow_profile_os() {
    // Страницы друг за другом на одном потоке: от прежней ОС не остаётся.
    for (profile, want) in [(WINDOWS, CRLF), (LINUX, LF), (WINDOWS, CRLF)] {
        assert_eq!(endings(&mut load_profile(profile)), want);
    }
}

#[test]
fn native_endings_in_worker_follow_profile_os() {
    assert_eq!(worker_endings(&mut load_profile(WINDOWS)), CRLF);
    assert_eq!(worker_endings(&mut load_profile(LINUX)), LF);
}

/// Без профиля — ОС платформы по умолчанию (на Mac — Windows, ADR 148).
#[test]
fn native_endings_without_profile() {
    let want = if cfg!(any(windows, target_os = "macos")) { CRLF } else { LF };
    assert_eq!(endings(&mut load()), want);
}
