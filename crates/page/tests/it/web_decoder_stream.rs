//! `TextDecoder.decode(…, {stream: true})`: пустой кусок посреди многобайтной
//! последовательности и состояние после ошибки `fatal` в режиме потока.
//! Ожидания — Chrome 157 (подтесты WPT `encoding/textdecoder-mistakes.any.js`
//! `stream: big5|shift_jis|euc-kr`, `fatal stream: iso-2022-jp`; остальное — по
//! состояниям декодеров Blink: `text_codec_utf8.cc`, `text_codec_utf16.cc`, `text_codec_cjk.cc`).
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

/// Куски `a`, пустой, `b` с `stream`, затем сброс; коды символов результата.
fn split(enc: &str, a: &str, b: &str) -> String {
    format!(
        "(d=new TextDecoder('{enc}'),[d.decode(Uint8Array.of({a}),{{stream:true}}),d.decode(Uint8Array.of(),{{stream:true}}),\
         d.decode(Uint8Array.of({b}),{{stream:true}}),d.decode()].join('').split('').map(c=>c.charCodeAt(0).toString(16)).join())"
    )
}

/// Вызовы `decode` подряд (`[байты, stream]`), имена ошибок или коды символов через `|`.
fn calls(enc: &str, fatal: bool, steps: &[(&str, bool)]) -> String {
    let body: Vec<String> = steps
        .iter()
        .map(|(b, s)| format!("f(Uint8Array.of({b}),{{stream:{s}}})"))
        .collect();
    format!(
        "(d=new TextDecoder('{enc}',{{fatal:{fatal}}}),f=(b,o)=>{{try{{return d.decode(b,o).split('').map(c=>c.charCodeAt(0).toString(16)).join()}}\
         catch(e){{return e.name}}}},[{}].join('|'))",
        body.join(",")
    )
}

/// `fatal` ISO-2022-JP: смена режима, ошибка в режиме потока, затем `0x7e`/`0x42` без потока.
fn iso_fatal(escape: &str, after: &str) -> String {
    format!(
        "(d=new TextDecoder('iso-2022-jp',{{fatal:true}}),r=[],(()=>{{try{{d.decode(Uint8Array.of(0x1b,0x28,{escape},0xff),{{stream:true}})}}\
         catch(e){{r.push(e.name)}}}})(),r.push(d.decode(Uint8Array.of({after})).charCodeAt(0).toString(16)),r.push(d.decode(Uint8Array.of({after}))),r.join())"
    )
}

#[test]
fn stream_state_matches_chrome() {
    let mut p = load();
    // Символ EUC-JP из свежего декодера — эталон для состояния после ошибки.
    let mut one = |bytes: &str| {
        p.evaluate(&format!("new TextDecoder('euc-jp').decode(Uint8Array.of({bytes})).charCodeAt(0).toString(16)"))
            .expect("эталон EUC-JP")
    };
    let cases = [
        (split("big5", "0xfe", "0x40"), "9442".to_string()),
        (split("shift_jis", "0x81", "0x87"), "221e".to_string()),
        (split("euc-kr", "0x81", "0x41"), "ac02".to_string()),
        (split("gbk", "0x81", "0x82"), "4e97".to_string()),
        // Ошибка с `stream` оставляет режим Roman/Katakana; вызов без потока его сбрасывает.
        (iso_fatal("0x4a", "0x7e"), "TypeError,203e,~".to_string()),
        (iso_fatal("0x49", "0x42"), "TypeError,ff82,B".to_string()),
        // UTF-8: ошибка с `stream` не оставляет недочитанного.
        (
            "(d=new TextDecoder('utf-8',{fatal:true}),r=[],(()=>{try{d.decode(Uint8Array.of(0xfd,0xef),{stream:true})}catch(e){r.push(e.name)}})(),r.push(JSON.stringify(d.decode())),r.join())"
                .to_string(),
            "TypeError,\"\"".to_string(),
        ),
        // UTF-16 читает кусок целиком и при `fatal`; ошибка с `stream` не сбрасывает
        // декодер, но и состояния после `A` нет: сброс даёт пустую строку.
        (calls("utf-16le", true, &[("0x00,0xd8,0x41,0x00", true), ("", false)]), "TypeError|".to_string()),
        // Ведущий байт, затем ведущий суррогат ждут следующего куска; сброс — U+FFFD.
        (calls("utf-16le", false, &[("0x3d", true), ("0xd8", true), ("", false)]), "||fffd".to_string()),
        // UTF-8: недочитанная последовательность после ошибки с `stream` остаётся
        // и даёт ошибку снова, пока вызов без `stream` не сбросит декодер.
        (
            calls("utf-8", true, &[("0xe2", true), ("0x41", true), ("0x42", false), ("0x43", false)]),
            "|TypeError|TypeError|43".to_string(),
        ),
        // ISO-2022-JP: конец потока в состоянии Escape — U+FFFD и байт после ESC.
        (calls("iso-2022-jp", false, &[("0x1b,0x28", true), ("", false)]), "|fffd,28".to_string()),
        // EUC-JP: ошибка с `stream` оставляет флаг JIS0212 и возвращённый ASCII-байт,
        // сброс снимает флаг.
        (
            calls("euc-jp", true, &[("0x8f,0xa2,0x20", true), ("", true), ("0xb0,0xa1", false), ("0xb0,0xa1", false)]),
            format!("TypeError|20|{}|{}", one("0x8f,0xb0,0xa1"), one("0xb0,0xa1")),
        ),
        // Big5, указатели 1133 и 1166: таблица Blink держит одну `UChar32`, пара ICU
        // склеена `U16_GET_SUPPLEMENTARY`, ошибки нет и при `fatal`. Chrome 157:
        // `93,df04,b3,df0c`; одиночный суррогат строка Rust несёт как U+FFFD (долг SPEC).
        (calls("big5", true, &[("0x88,0x62,0x88,0xa5", false)]), "93,fffd,b3,fffd".to_string()),
    ];
    let mut bad = Vec::new();
    for (expr, want) in &cases {
        let got = p.evaluate(&format!("String({expr})")).unwrap_or_else(|e| format!("ошибка: {e}"));
        if &got != want {
            bad.push(format!("{expr}\n  ждали {want}\n  получили {got}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
