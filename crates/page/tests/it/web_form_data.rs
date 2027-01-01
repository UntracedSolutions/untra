//! `FormData` (XHR §5): записи-строки и записи-файлы (`Blob` → `File` с именем `blob`),
//! перегрузки `append`/`set`, `get`/`getAll`, итераторы, тексты ошибок, клонирование.
//! Ожидания — значения Chrome 157, снятые `./x chrome` тем же выражением.
#![forbid(unsafe_code)]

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

/// Ожидания — Chrome 157 (`./x chrome`, то же выражение).
const CASES: &[(&str, &str)] = &[
    (r#"(f=new FormData(),f.append('a','1'),f.get('a'))"#, r#"1"#),
    (r#"(f=new FormData(),f.get('z'))"#, r#"null"#),
    (r#"(f=new FormData(),f.append('a','1'),f.append('a','2'),JSON.stringify(f.getAll('a')))"#, r#"["1","2"]"#),
    (r#"(f=new FormData(),f.getAll('a').length)"#, r#"0"#),
    (r#"(f=new FormData(),f.append('a',new Blob(['x'],{type:'T/X'})),v=f.get('a'),[v instanceof File, v.name, v.size, v.type, v===f.get('a')].join())"#, r#"true,blob,1,t/x,true"#),
    (r#"(f=new FormData(),file=new File([],'n'),f.append('a',file),f.get('a')===file)"#, r#"true"#),
    (r#"(f=new FormData(),file=new File(['q'],'n',{lastModified:3}),f.append('a',file,'m'),v=f.get('a'),[v.name, v===file, v.lastModified, v.size, v===f.get('a')].join())"#, r#"m,false,3,1,true"#),
    (r#"(f=new FormData(),f.append('a','b','c'))"#, r#"TypeError: Failed to execute 'append' on 'FormData': parameter 2 is not of type 'Blob'."#),
    (r#"(f=new FormData(),f.append('a',new Blob(),5),f.get('a').name)"#, r#"5"#),
    (r#"(f=new FormData(),f.append('a',new Blob(),undefined),f.get('a').name)"#, r#"blob"#),
    (r#"(f=new FormData(),f.append('a',new Blob(),null),f.get('a').name)"#, r#"null"#),
    (r#"(f=new FormData(),f.append('a',{}),f.get('a'))"#, r#"[object Object]"#),
    (r#"(f=new FormData(),f.append('a',null),f.get('a'))"#, r#"null"#),
    (r#"(f=new FormData(),f.set('a',new Blob(['zz'])),f.get('a').size)"#, r#"2"#),
    (r#"(f=new FormData(),f.set('a','b','c'))"#, r#"TypeError: Failed to execute 'set' on 'FormData': parameter 2 is not of type 'Blob'."#),
    (r#"(f=new FormData(),f.append('a','1'),f.append('b',new Blob()),f.append('a','2'),[...f].map(([k,v])=>k+'='+(typeof v==='string'?v:v.name)).join())"#, r#"a=1,b=blob,a=2"#),
    (r#"(f=new FormData(),f.append('a','1'),f.append('b','2'),[...f.keys()].join()+'|'+[...f.values()].join())"#, r#"a,b|1,2"#),
    (r#"(f=new FormData(),f.append('a','1'),r=[],f.forEach((v,k,o)=>r.push(k,v,o===f)),r.join())"#, r#"a,1,true"#),
    (r#"(f=new FormData(),f.get())"#, r#"TypeError: Failed to execute 'get' on 'FormData': 1 argument required, but only 0 present."#),
    (r#"(f=new FormData(),f.getAll())"#, r#"TypeError: Failed to execute 'getAll' on 'FormData': 1 argument required, but only 0 present."#),
    (r#"FormData.prototype.append.length+','+FormData.prototype.set.length+','+FormData.prototype.get.length"#, r#"2,2,1"#),
    (r#"FormData.prototype.get.call({},'a')"#, r#"TypeError: Illegal invocation"#),
    (r#"(f=new FormData(),f.append('a',new Blob(),'x','y'),f.get('a').name)"#, r#"x"#),
    (r#"(f=new FormData(),f.append('a','b',undefined))"#, r#"TypeError: Failed to execute 'append' on 'FormData': parameter 2 is not of type 'Blob'."#),
    (r#"(f=new FormData(),f.append('a',undefined),f.get('a'))"#, r#"undefined"#),
    (r#"(f=new FormData(),f.append('a',new File([],'n'),'\uD800'),JSON.stringify(f.get('a').name))"#, r#""�""#),
    (r#"(f=new FormData(),f.append('a',new Blob(),{toString(){return 'q'}}),f.get('a').name)"#, r#"q"#),
    (r#"(f=new FormData(),f.append('\uD800',new Blob()),JSON.stringify([...f.keys()][0]))"#, r#""�""#),
    (r#"(f=new FormData(),f.append('a',new Blob()),Object.prototype.toString.call(f.entries()))"#, r#"[object FormData Iterator]"#),
    (r#"(f=new FormData(),f.append('a','1'),it=f.entries(),f.append('b','2'),[...it].length)"#, r#"2"#),
    (r#"(f=new FormData(),f.append('a',new Blob(['x'])),f.getAll('a')[0]===f.getAll('a')[0])"#, r#"true"#),
    (r#"(f=new FormData(),f.append('a',new Blob(['x'])),[...f][0][1]===f.get('a'))"#, r#"true"#),
    (r#"(f=new FormData(),f.append('a',new Blob(['x'],{type:'Q'})),f.get('a').type)"#, r#"q"#),
    (r#"(f=new FormData(),fl=new File(['x'],'n',{type:'q/r'}),f.append('a',fl,'m'),f.get('a').type)"#, r#"q/r"#),
    (r#"(f=new FormData(),f.append('a','1'),f.append('a','2'),f.set('a',new Blob()),f.getAll('a').length)"#, r#"1"#),
    (r#"(history.replaceState(new FormData(),''))"#, r#"DataCloneError: Failed to execute 'replaceState' on 'History': FormData object could not be cloned."#),
    (r#"(f=new FormData(),f.append('a',new Blob(),'x'),Object.getPrototypeOf(f.get('a'))===File.prototype)"#, r#"true"#),
    (r#"(f=new FormData(),f.append('a',new Blob()),f.append('a','s'),f.getAll('a').map(x=>typeof x).join())"#, r#"object,string"#),
    (r#"(f=new FormData(),f.append('a',new Blob(),Symbol()))"#, r#"TypeError: Failed to execute 'append' on 'FormData': Cannot convert a Symbol value to a string"#),
    (r#"(f=new FormData(),f.append(Symbol(),new Blob()))"#, r#"TypeError: Failed to execute 'append' on 'FormData': Cannot convert a Symbol value to a string"#),
    (r#"(f=new FormData(),f.append('a',Symbol()))"#, r#"TypeError: Failed to execute 'append' on 'FormData': Cannot convert a Symbol value to a string"#),
    (r#"(f=new FormData(),f.append('a',new Blob()),f.append('b','x'),f.delete('a'),[...f.keys()].join())"#, r#"b"#),
    (r#"(f=new FormData(),f.append('a','1'),f.append('b','2'),f.append('a','3'),f.set('a','4'),JSON.stringify([...f]))"#, r#"[["a","4"],["b","2"]]"#),
    (r#"(f=new FormData(),f.append('a','1'),f.append('b',new File([],'q')),it=f.values(),it.next(),f.delete('a'),JSON.stringify(it.next()))"#, r#"{"done":true}"#),
    (r#"(f=new FormData(),fl=new File(['x'],'n'),f.set('a',fl),f.get('a')===fl)"#, r#"true"#),
    (r#"FormData.prototype.getAll.call(new Blob(),'a')"#, r#"TypeError: Illegal invocation"#),
    (r#"(f=new FormData(),f.getAll('a')!==f.getAll('a'))"#, r#"true"#),
    (r#"(f=new FormData(),f.append('a',new File(['xy'],'n')),f.get('a') instanceof Blob)"#, r#"true"#),
];

#[test]
fn form_data_matches_chrome() {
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
