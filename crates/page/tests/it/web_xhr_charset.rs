#![forbid(unsafe_code)]
//! Кодировка текста ответа XHR: `charset` из `Content-Type` (Blink `FinalResponseCharset`),
//! без него — UTF-8, `json` — всегда UTF-8.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Url};

struct Loader;

impl ResourceLoader for Loader {
    fn start(&self, request: Request, reply: Reply) {
        let name = match request.url.path() {
            "/cp1251-lower" => "content-type",
            "/cp1251-upper" => "CONTENT-TYPE",
            _ => "Content-Type",
        };
        let (ct, body): (&str, Vec<u8>) = match request.url.path() {
            "/cp1251" | "/cp1251-lower" | "/cp1251-upper" => ("text/plain; charset=windows-1251", vec![0xCF, 0xF0, 0xE8, 0xE2, 0xE5, 0xF2]),
            "/sjis" => ("text/plain;charset=\"Shift_JIS\"", vec![0x82, 0xB1, 0x82, 0xF1]),
            "/none" => ("text/plain", vec![0xCF, 0xF0, b'a']),
            "/utf8" => ("text/plain", "Привет".as_bytes().to_vec()),
            "/unknown" => ("text/plain; charset=nonsense", "é".as_bytes().to_vec()),
            "/json" => ("application/json; charset=windows-1251", "{\"a\":\"é\"}".as_bytes().to_vec()),
            "/bom8" => ("text/plain; charset=windows-1251", vec![0xEF, 0xBB, 0xBF, 0xC3, 0xA9]),
            "/u16le" => ("text/plain", vec![0xFF, 0xFE, b'a', 0, b'b', 0]),
            "/u16be" => ("text/plain", vec![0xFE, 0xFF, 0, b'a', 0, b'b']),
            "/quoted" => ("text/plain; x=\"a;b\"; charset=\"windows-1251\"", vec![0xCF]),
            "/single" => ("text/plain; charset='windows-1251'", vec![0xC3, 0xA9]),
            "/jsonbom" => ("application/json", vec![0xEF, 0xBB, 0xBF, b'1']),
            "/repl-kr" => ("text/plain; charset=iso-2022-kr", b"abc".to_vec()),
            "/repl-hz" => ("text/plain; charset=HZ-GB-2312", b"~{abc~}".to_vec()),
            "/repl-empty" => ("text/plain; charset=iso-2022-cn", Vec::new()),
            "/repl-bom" => ("text/plain; charset=iso-2022-kr", vec![0xEF, 0xBB, 0xBF, b'a']),
            "/multi-keep" => ("text/plain; charset=windows-1251\ntext/plain", vec![0xCF, 0xF0]),
            "/multi-reset" => ("text/plain; charset=windows-1251\ntext/html", vec![0xC3, 0xA9]),
            "/multi-late" => ("text/plain\ntext/html; charset=windows-1251", vec![0xCF, 0xF0]),
            _ => ("text/plain", Vec::new()),
        };
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            status_text: "OK".into(),
            headers: ct
                .split('\n')
                .map(|v| (name.to_string(), v.to_string()))
                .chain([("Content-Length".to_string(), body.len().to_string())])
                .collect(),
            body,
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        }));
    }
}

fn get(path: &str, response_type: &str, read: &str) -> String {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/p.html").unwrap()),
        loader: Some(Arc::new(Loader)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    let run = |p: &mut Page| p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
    run(&mut p);
    p.evaluate(&format!(
        "globalThis.r = 'pending'; const x = new XMLHttpRequest(); x.open('GET', '{path}'); x.responseType = '{response_type}'; \
         x.onload = () => {{ globalThis.r = JSON.stringify({read}); }}; x.send(); 0"
    ))
    .expect("запрос");
    run(&mut p);
    p.evaluate("globalThis.r").expect("итог")
}

/// Имя заголовка ответа — в любом регистре: `charset` и тип из него берутся одинаково.
#[test]
fn response_content_type_name_in_any_case() {
    for path in ["/cp1251-lower", "/cp1251-upper"] {
        assert_eq!(get(path, "", "x.responseText"), "\"Привет\"", "{path}");
        assert_eq!(get(path, "blob", "x.response.type"), "\"text/plain\"", "{path}");
    }
}

#[test]
fn charset_from_content_type() {
    assert_eq!(get("/cp1251", "", "x.responseText"), "\"Привет\"");
    assert_eq!(get("/sjis", "text", "x.responseText"), "\"こん\"");
}

#[test]
fn without_or_unknown_charset_is_utf8() {
    assert_eq!(get("/none", "", "x.responseText"), "\"\u{fffd}\u{fffd}a\"");
    assert_eq!(get("/utf8", "", "x.responseText"), "\"Привет\"");
    assert_eq!(get("/unknown", "", "x.responseText"), "\"é\"");
}

#[test]
fn json_is_always_utf8() {
    assert_eq!(get("/json", "json", "x.response"), "{\"a\":\"é\"}");
}

#[test]
fn bom_overrides_charset() {
    assert_eq!(get("/bom8", "", "x.responseText"), "\"é\"");
    assert_eq!(get("/u16le", "", "x.responseText"), "\"ab\"");
    assert_eq!(get("/u16be", "", "x.responseText"), "\"ab\"");
    assert_eq!(get("/jsonbom", "json", "x.response"), "1");
}

#[test]
fn charset_parameter_syntax_follows_chromium() {
    // `;` внутри кавычек не делит параметры; двойные кавычки снимаются.
    assert_eq!(get("/quoted", "", "x.responseText"), "\"П\"");
    // Одинарные кавычки Chromium не снимает: метка неизвестна, остаётся UTF-8.
    assert_eq!(get("/single", "", "x.responseText"), "\"é\"");
}

#[test]
fn replacement_labels_decode_to_single_fffd() {
    assert_eq!(get("/repl-kr", "", "x.responseText"), "\"\u{fffd}\"");
    assert_eq!(get("/repl-hz", "", "x.responseText"), "\"\u{fffd}\"");
    assert_eq!(get("/repl-empty", "", "x.responseText"), "\"\"");
    assert_eq!(get("/repl-bom", "", "x.responseText"), "\"a\"");
}

#[test]
fn repeated_content_type_follows_chromium_combined_parse() {
    // Та же сущность без charset сохраняет прежнюю метку.
    assert_eq!(get("/multi-keep", "", "x.responseText"), "\"Пр\"");
    // Смена сущности после charset сбрасывает метку: UTF-8.
    assert_eq!(get("/multi-reset", "", "x.responseText"), "\"é\"");
    // charset у более позднего значения применяется.
    assert_eq!(get("/multi-late", "", "x.responseText"), "\"Пр\"");
}
