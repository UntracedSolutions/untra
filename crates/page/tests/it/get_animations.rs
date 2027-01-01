#![forbid(unsafe_code)]
//! `getAnimations()` документа, элемента и теневого корня без анимаций: новый пустой массив,
//! разбор `GetAnimationsOptions`, форма функции (Blink `document_animations.cc`, `element.cc`,
//! `animatable.idl`, `document_or_shadow_root.idl`).

use untra_page::{LoadOptions, Page, Url};

fn ev(src: &str) -> String {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL")),
        ..LoadOptions::DEFAULT
    };
    let html = "<!DOCTYPE html><html><body><div id=host><p>t</p></div><script>\
                const host = document.getElementById('host');\
                const shadow = host.attachShadow({mode: 'open'});\
                </script></body></html>";
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn without_animations_is_new_empty_array() {
    let got = ev("[document, host, shadow].map(o => {\
            const a = o.getAnimations(), b = o.getAnimations();\
            return [Array.isArray(a), Object.getPrototypeOf(a) === Array.prototype, a.length, a !== b].join();\
         }).join('|')");
    assert_eq!(got, "true,true,0,true|true,true,0,true|true,true,0,true");
}

#[test]
fn element_options_are_converted() {
    let got = ev("[{subtree: true}, {subtree: false}, {}, null, undefined]\
         .map(o => host.getAnimations(o).length).join()");
    assert_eq!(got, "0,0,0,0,0");
    let got = ev("(() => { let n = 0; host.getAnimations({get subtree() { n++; return true; }}); return String(n); })()");
    assert_eq!(got, "1", "subtree читается один раз");
    let got = ev("(() => { try { host.getAnimations(1); return 'нет'; } catch (e) { return e.name + ': ' + e.message; } })()");
    assert_eq!(
        got,
        "TypeError: Failed to execute 'getAnimations' on 'Element': The provided value is not of type 'GetAnimationsOptions'."
    );
}

#[test]
fn functions_live_on_prototypes() {
    let got = ev("[Document, Element, ShadowRoot].map(I => {\
            const d = Object.getOwnPropertyDescriptor(I.prototype, 'getAnimations');\
            return [d.value.name, d.value.length, d.writable, d.enumerable, d.configurable].join();\
         }).join('|')");
    let one = "getAnimations,0,true,true,true";
    assert_eq!(got, [one; 3].join("|"));
}
