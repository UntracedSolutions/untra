//! TextEncoder и TextDecoder (Encoding Standard §8).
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

const CASES: &[(&str, &str)] = &[
    ("new TextDecoder().encoding", "utf-8"),
    ("new TextDecoder('utf-16').encoding", "utf-16le"),
    ("new TextDecoder('latin1').encoding", "windows-1252"),
    ("new TextDecoder('ISO-8859-8-I').encoding", "iso-8859-8-i"),
    ("new TextDecoder('x-user-defined').encoding", "x-user-defined"),
    ("new TextDecoder('gb2312').encoding", "gbk"),
    ("new TextDecoder('ascii').encoding", "windows-1252"),
    ("new TextDecoder('UTF8').encoding", "utf-8"),
    ("new TextDecoder(' utf-8 ').encoding", "utf-8"),
    ("new TextDecoder('\\tUTF-8\\n').encoding", "utf-8"),
    ("new TextDecoder('iso-8859-8').encoding", "iso-8859-8"),
    ("new TextDecoder('csisolatin1').encoding", "windows-1252"),
    ("new TextDecoder('shift_jis').encoding", "shift_jis"),
    ("new TextDecoder('euc-kr').encoding", "euc-kr"),
    ("new TextDecoder('macintosh').encoding", "macintosh"),
    ("new TextDecoder('utf-16be').encoding", "utf-16be"),
    ("new TextDecoder('unicode-1-1-utf-8').encoding", "utf-8"),
    ("new TextDecoder('big5').encoding", "big5"),
    ("new TextDecoder('gb18030').encoding", "gb18030"),
    ("new TextDecoder('windows-874').encoding", "windows-874"),
    ("new TextDecoder('koi8-u').encoding", "koi8-u"),
    ("new TextDecoder('x-mac-cyrillic').encoding", "x-mac-cyrillic"),
    ("new TextDecoder('iso-2022-jp').encoding", "iso-2022-jp"),
    ("new TextDecoder('euc-jp').encoding", "euc-jp"),
    ("new TextDecoder('xx')", "RangeError: Failed to construct 'TextDecoder': The encoding label provided ('xx') is invalid."),
    ("new TextDecoder('')", "RangeError: Failed to construct 'TextDecoder': The encoding label provided ('') is invalid."),
    ("new TextDecoder('replacement')", "RangeError: Failed to construct 'TextDecoder': The encoding label provided ('replacement') is invalid."),
    ("new TextDecoder('hz-gb-2312')", "RangeError: Failed to construct 'TextDecoder': The encoding label provided ('hz-gb-2312') is invalid."),
    ("new TextDecoder('iso-2022-kr')", "RangeError: Failed to construct 'TextDecoder': The encoding label provided ('iso-2022-kr') is invalid."),
    ("new TextDecoder('utf-7')", "RangeError: Failed to construct 'TextDecoder': The encoding label provided ('utf-7') is invalid."),
    ("new TextDecoder(undefined).encoding", "utf-8"),
    ("new TextDecoder(null)", "RangeError: Failed to construct 'TextDecoder': The encoding label provided ('null') is invalid."),
    ("new TextDecoder('utf-8', 5).fatal", "TypeError: Failed to construct 'TextDecoder': The provided value is not of type 'TextDecoderOptions'."),
    ("new TextDecoder('utf-8', null).fatal", "false"),
    ("new TextDecoder('utf-8', {fatal:1, ignoreBOM:'x'}).fatal", "true"),
    ("new TextDecoder('utf-8', {fatal:1, ignoreBOM:'x'}).ignoreBOM", "true"),
    ("new TextDecoder('utf-8', undefined).ignoreBOM", "false"),
    ("new TextDecoder().decode()", ""),
    ("new TextDecoder().decode(undefined)", ""),
    ("new TextDecoder().decode(null)", "TypeError: Failed to execute 'decode' on 'TextDecoder': parameter 1 is not of type 'ArrayBuffer'."),
    ("new TextDecoder().decode('abc')", "TypeError: Failed to execute 'decode' on 'TextDecoder': parameter 1 is not of type 'ArrayBuffer'."),
    ("new TextDecoder().decode(new Uint8Array([104,105]))", "hi"),
    ("new TextDecoder().decode(new Uint8Array([0xEF,0xBB,0xBF,104]).buffer)", "h"),
    ("new TextDecoder().decode(new Uint8Array([0xEF,0xBB,0xBF,104]))", "h"),
    ("JSON.stringify(new TextDecoder('utf-8',{ignoreBOM:true}).decode(new Uint8Array([0xEF,0xBB,0xBF,104])))", "\"﻿h\""),
    ("JSON.stringify(new TextDecoder().decode(new Uint8Array([0xff,0x41,0xc3])))", "\"�A�\""),
    ("JSON.stringify(new TextDecoder().decode(new Uint8Array([0xf0,0x9f,0x98,0x80])))", "\"😀\""),
    ("JSON.stringify(new TextDecoder().decode(new Uint8Array([0xed,0xa0,0x80])))", "\"���\""),
    ("JSON.stringify(new TextDecoder().decode(new Uint8Array([0xe2,0x82])))", "\"�\""),
    ("new TextDecoder('utf-8',{fatal:true}).decode(new Uint8Array([0xff]))", "TypeError: Failed to execute 'decode' on 'TextDecoder': The encoded data was not valid."),
    ("new TextDecoder('utf-8',{fatal:true}).decode(new Uint8Array([0xe2,0x82]))", "TypeError: Failed to execute 'decode' on 'TextDecoder': The encoded data was not valid."),
    ("(d=new TextDecoder('utf-8',{fatal:true}),[()=>d.decode(new Uint8Array([0xe2]),{stream:true}),()=>d.decode(new Uint8Array([0x82,0xac]),{stream:true}),()=>d.decode()].map(f=>f()).map(x=>JSON.stringify(x)).join())", "\"\",\"€\",\"\""),
    ("(d=new TextDecoder(),[d.decode(new Uint8Array([0xe2,0x82]),{stream:true}),d.decode(new Uint8Array([0xac]),{stream:true}),d.decode(new Uint8Array([0xe2])),d.decode(new Uint8Array([0x41]))].map(x=>JSON.stringify(x)).join())", "\"\",\"€\",\"�\",\"A\""),
    ("(d=new TextDecoder(),[d.decode(new Uint8Array([0xe2,0x82]),{stream:true}),d.decode()].map(x=>JSON.stringify(x)).join())", "\"\",\"�\""),
    ("(d=new TextDecoder(),[d.decode(new Uint8Array([0xEF,0xBB]),{stream:true}),d.decode(new Uint8Array([0xBF,0x41]),{stream:true}),d.decode(new Uint8Array([0xEF,0xBB,0xBF,0x42]))].map(x=>JSON.stringify(x)).join())", "\"\",\"A\",\"﻿B\""),
    ("(d=new TextDecoder('utf-8',{fatal:true}),r=[],(()=>{try{d.decode(new Uint8Array([0xff]),{stream:true})}catch(e){r.push(e.message)}})(),r.push(JSON.stringify(d.decode(new Uint8Array([0x42]),{stream:true}))),r.join())", "Failed to execute 'decode' on 'TextDecoder': The encoded data was not valid.,\"B\""),
    ("JSON.stringify(new TextDecoder('utf-16').decode(new Uint8Array([0xff,0xfe,0x41,0x00,0x3d,0xd8])))", "\"A�\""),
    ("JSON.stringify(new TextDecoder('utf-16be').decode(new Uint8Array([0xfe,0xff,0x00,0x41])))", "\"A\""),
    ("JSON.stringify(new TextDecoder('utf-16le',{ignoreBOM:true}).decode(new Uint8Array([0xff,0xfe,0x41,0x00])))", "\"﻿A\""),
    ("JSON.stringify(new TextDecoder('windows-1252').decode(new Uint8Array([0x80,0x81,0xe9,0x9f])))", "\"€éŸ\""),
    ("JSON.stringify(new TextDecoder('iso-8859-2').decode(new Uint8Array([0xa1,0xe9])))", "\"Ąé\""),
    ("JSON.stringify(new TextDecoder('shift_jis').decode(new Uint8Array([0x82,0xa0,0x41,0x82])))", "\"あA�\""),
    ("JSON.stringify(new TextDecoder('gbk').decode(new Uint8Array([0xc4,0xe3,0xba,0xc3])))", "\"你好\""),
    ("JSON.stringify(new TextDecoder('euc-kr').decode(new Uint8Array([0xb0,0xa1])))", "\"가\""),
    ("JSON.stringify(new TextDecoder('big5').decode(new Uint8Array([0xa4,0x40])))", "\"一\""),
    ("JSON.stringify(new TextDecoder('big5').decode(new Uint8Array([0x81,0x40,0xa4,0x20,0xa4,0x80,0xff,0x41,0xa4])))", "\"\u{fffd}@\u{fffd} \u{fffd}\u{fffd}A\u{fffd}\""),
    ("JSON.stringify(new TextDecoder('x-user-defined').decode(new Uint8Array([0x41,0x80,0xff])))", "\"A\""),
    ("JSON.stringify(new TextDecoder('utf-8').decode(new Uint8Array([0,1,2])))", "\"\\u0000\\u0001\\u0002\""),
    ("new TextDecoder().decode(new Uint16Array([0x6968]))", "hi"),
    ("new TextDecoder().decode(new Uint8Array([65,66,67,68]).subarray(1,3))", "BC"),
    ("new TextDecoder().decode(new DataView(new Uint8Array([65,66,67]).buffer,1))", "BC"),
    ("new TextDecoder().decode(new ArrayBuffer(2)).length", "2"),
    ("new TextDecoder().decode(new Uint8Array(new SharedArrayBuffer(2)))", "ReferenceError: SharedArrayBuffer is not defined"),
    ("new TextDecoder().decode({})", "TypeError: Failed to execute 'decode' on 'TextDecoder': parameter 1 is not of type 'ArrayBuffer'."),
    ("new TextDecoder().decode(1)", "TypeError: Failed to execute 'decode' on 'TextDecoder': parameter 1 is not of type 'ArrayBuffer'."),
    ("new TextDecoder().decode([65])", "TypeError: Failed to execute 'decode' on 'TextDecoder': parameter 1 is not of type 'ArrayBuffer'."),
    ("new TextDecoder().decode(new Uint8Array([65]), 5)", "TypeError: Failed to execute 'decode' on 'TextDecoder': The provided value is not of type 'TextDecodeOptions'."),
    ("new TextDecoder().decode(new Uint8Array([65]), {stream:'yes'})", "A"),
    ("Object.prototype.toString.call(new TextDecoder())", "[object TextDecoder]"),
    ("Object.getOwnPropertyNames(TextDecoder.prototype).join()", "encoding,fatal,ignoreBOM,decode,constructor"),
    ("TextDecoder.length + ',' + TextDecoder.prototype.decode.length", "0,0"),
    ("(d=new TextDecoder(),d.encoding='x',d.encoding)", "utf-8"),
    ("Object.getOwnPropertyDescriptor(TextDecoder.prototype,'fatal').get.call({})", "TypeError: Illegal invocation"),
    ("new TextEncoder().encoding", "utf-8"),
    ("Object.prototype.toString.call(new TextEncoder())", "[object TextEncoder]"),
    ("Object.getOwnPropertyNames(TextEncoder.prototype).join()", "encoding,encode,encodeInto,constructor"),
    ("TextEncoder.length + ',' + TextEncoder.prototype.encodeInto.length", "0,2"),
    ("(r={},u=new Uint8Array(10),x=new TextEncoder().encodeInto('héllo',u),JSON.stringify(x)+Array.from(u).join())", "{\"read\":5,\"written\":6}104,195,169,108,108,111,0,0,0,0"),
    ("(u=new Uint8Array(3),x=new TextEncoder().encodeInto('héllo',u),JSON.stringify(x)+Array.from(u).join())", "{\"read\":2,\"written\":3}104,195,169"),
    ("(u=new Uint8Array(2),x=new TextEncoder().encodeInto('é€',u),JSON.stringify(x)+Array.from(u).join())", "{\"read\":1,\"written\":2}195,169"),
    ("(u=new Uint8Array(5),x=new TextEncoder().encodeInto('a\\u{1F600}',u),JSON.stringify(x)+Array.from(u).join())", "{\"read\":3,\"written\":5}97,240,159,152,128"),
    ("(u=new Uint8Array(4),x=new TextEncoder().encodeInto('a\\u{1F600}b',u),JSON.stringify(x)+Array.from(u).join())", "{\"read\":1,\"written\":1}97,0,0,0"),
    ("(u=new Uint8Array(4),x=new TextEncoder().encodeInto('a\\uD800b',u),JSON.stringify(x)+Array.from(u).join())", "{\"read\":2,\"written\":4}97,239,191,189"),
    ("(u=new Uint8Array(0),x=new TextEncoder().encodeInto('abc',u),JSON.stringify(x))", "{\"read\":0,\"written\":0}"),
    ("(u=new Uint8Array(5),x=new TextEncoder().encodeInto('',u),JSON.stringify(x))", "{\"read\":0,\"written\":0}"),
    ("(u=new Uint8Array(new ArrayBuffer(8),2,4),x=new TextEncoder().encodeInto('abcdef',u),JSON.stringify(x)+Array.from(new Uint8Array(u.buffer)).join())", "{\"read\":4,\"written\":4}0,0,97,98,99,100,0,0"),
    ("Object.getPrototypeOf(new TextEncoder().encodeInto('a',new Uint8Array(1))) === Object.prototype", "true"),
    ("Object.keys(new TextEncoder().encodeInto('a',new Uint8Array(1))).join()", "read,written"),
    ("new TextEncoder().encodeInto('a')", "TypeError: Failed to execute 'encodeInto' on 'TextEncoder': 2 arguments required, but only 1 present."),
    ("new TextEncoder().encodeInto('a', new Uint16Array(2))", "TypeError: Failed to execute 'encodeInto' on 'TextEncoder': parameter 2 is not of type 'Uint8Array'."),
    ("new TextEncoder().encodeInto('a', new ArrayBuffer(2))", "TypeError: Failed to execute 'encodeInto' on 'TextEncoder': parameter 2 is not of type 'Uint8Array'."),
    ("new TextEncoder().encodeInto('a', [1])", "TypeError: Failed to execute 'encodeInto' on 'TextEncoder': parameter 2 is not of type 'Uint8Array'."),
    ("new TextEncoder().encodeInto('a', new Uint8ClampedArray(2))", "TypeError: Failed to execute 'encodeInto' on 'TextEncoder': parameter 2 is not of type 'Uint8Array'."),
    ("new TextEncoder().encodeInto()", "TypeError: Failed to execute 'encodeInto' on 'TextEncoder': 2 arguments required, but only 0 present."),
    ("(u=new Uint8Array(4),x=new TextEncoder().encodeInto(12345,u),JSON.stringify(x)+Array.from(u).join())", "{\"read\":4,\"written\":4}49,50,51,52"),
    ("(u=new Uint8Array(4),x=new TextEncoder().encodeInto(null,u),JSON.stringify(x)+Array.from(u).join())", "{\"read\":4,\"written\":4}110,117,108,108"),
    ("(r=new TextEncoder().encodeInto('a',new Uint8Array(1)),typeof r.read+typeof r.written)", "numbernumber"),
    ("TextEncoder()", "TypeError: Failed to construct 'TextEncoder': Please use the 'new' operator, this DOM object constructor cannot be called as a function."),
    ("TextDecoder()", "TypeError: Failed to construct 'TextDecoder': Please use the 'new' operator, this DOM object constructor cannot be called as a function."),
    ("Headers()", "TypeError: Failed to construct 'Headers': Please use the 'new' operator, this DOM object constructor cannot be called as a function."),
    ("URL()", "TypeError: Failed to construct 'URL': Please use the 'new' operator, this DOM object constructor cannot be called as a function."),
    ("URLSearchParams()", "TypeError: Failed to construct 'URLSearchParams': Please use the 'new' operator, this DOM object constructor cannot be called as a function."),
    ("new TextEncoder().encodeInto.call({}, 'a', new Uint8Array(1))", "TypeError: Illegal invocation"),
    ("new TextEncoder().encode('é').join()", "195,169"),
    ("new TextEncoder().encode().length", "0"),
    ("new TextEncoder().encode(undefined).length", "0"),
    ("new TextEncoder().encode(null).join()", "110,117,108,108"),
    ("new TextEncoder().encode('\\uD800').join()", "239,191,189"),
    ("new TextEncoder().encode('😀').join()", "240,159,152,128"),
    ("Object.getPrototypeOf(new TextEncoder().encode('a'))===Uint8Array.prototype", "true"),
    ("new TextEncoder().encode('ab').buffer.byteLength", "2"),
    ("(a=new TextEncoder().encode('a'),b=new TextEncoder().encode('a'),a!==b&&a.buffer!==b.buffer)", "true"),
    ("new TextEncoder().encode({toString(){return 'xy'}}).length", "2"),
    ("TextEncoder.prototype.encode.call({})", "TypeError: Illegal invocation"),
    ("TextEncoder.prototype.encode.length", "0"),
    ("new TextDecoder().decode(new TextEncoder().encode('привет'))", "привет"),
    ("new TextDecoder().decode(new DataView(new ArrayBuffer(1))).length", "1"),
    ("new TextDecoder().decode(new ArrayBuffer(2,{maxByteLength:4}))", "TypeError: Failed to execute 'decode' on 'TextDecoder': The provided ArrayBuffer value must not be resizable"),
    ("new TextDecoder().decode(new Uint8Array(new ArrayBuffer(2,{maxByteLength:4})))", "TypeError: Failed to execute 'decode' on 'TextDecoder': The provided ArrayBuffer value must not be resizable"),
    ("new TextDecoder().decode(new Uint8Array(new WebAssembly.Memory({shared:true,initial:1,maximum:1}).buffer,0,1))", "TypeError: Failed to execute 'decode' on 'TextDecoder': The provided ArrayBufferView value must not be shared."),
    ("new TextDecoder().decode(new WebAssembly.Memory({shared:true,initial:1,maximum:1}).buffer)", "TypeError: Failed to execute 'decode' on 'TextDecoder': parameter 1 is not of type 'ArrayBuffer'."),
    ("new TextEncoder().encodeInto('a',new Uint8Array(new ArrayBuffer(2,{maxByteLength:4})))", "TypeError: Failed to execute 'encodeInto' on 'TextEncoder': The provided Uint8Array value must not be resizable."),
    ("new TextDecoder().decode(Symbol())", "TypeError: Failed to execute 'decode' on 'TextDecoder': parameter 1 is not of type 'ArrayBuffer'."),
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
