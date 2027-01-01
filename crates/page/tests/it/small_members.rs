#![forbid(unsafe_code)]
//! Мелкие члены, которые вызывают живые страницы: флаги `Document`, `contentEditable`,
//! `isContentEditable`, `iframe.sandbox`, `navigator.scheduling`.
//! Ожидаемое — по исходникам Blink (`document.cc`, `html_element.cc`,
//! `html_iframe_element_sandbox.cc`, `scheduling.cc`) и значениям Chrome.

use std::sync::Arc;
use untra_page::{LoadOptions, Page, Url};

fn load(html: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL")),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(html.as_bytes(), opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn document_flags_have_chrome_values() {
    let mut p = load("<!DOCTYPE html><html><body></body></html>");
    let got = ev(
        &mut p,
        "[document.prerendering, document.wasDiscarded, document.webkitHidden === document.hidden, \
         document.webkitVisibilityState === document.visibilityState, document.fullscreen, document.webkitIsFullScreen, \
         document.fullscreenElement, \
         document.pointerLockElement, document.pictureInPictureElement, document.fullscreenEnabled, \
         document.webkitFullscreenEnabled, document.xmlEncoding, document.xmlVersion, document.xmlStandalone, \
         typeof document.onprerenderingchange, document.onprerenderingchange].join('|')",
    );
    assert_eq!(got, "false|false|true|true|false|false||||true|true|||false|object|");
}

#[test]
fn fullscreen_elements_are_null() {
    let mut p = load("<!DOCTYPE html><html><body></body></html>");
    let got = ev(
        &mut p,
        "['fullscreenElement','webkitFullscreenElement','webkitCurrentFullScreenElement']\
          .map(n => n + ':' + (document[n] === null)).join(' ')",
    );
    assert_eq!(got, "fullscreenElement:true webkitFullscreenElement:true webkitCurrentFullScreenElement:true");
}

#[test]
fn document_flag_descriptors_are_prototype_accessors() {
    let mut p = load("<!DOCTYPE html>");
    let got = ev(
        &mut p,
        "['prerendering','wasDiscarded','webkitHidden','webkitVisibilityState','fullscreenEnabled','fullscreenElement',\
          'pointerLockElement','xmlEncoding','xmlVersion','xmlStandalone','designMode'].map(n => {\
            const d = Object.getOwnPropertyDescriptor(Document.prototype, n);\
            return n + ':' + typeof d.get + ':' + typeof d.set + ':' + d.enumerable + ':' + d.configurable + ':' + \
                   Object.prototype.hasOwnProperty.call(document, n);\
         }).join(' ')",
    );
    let ro = |n: &str| format!("{n}:function:undefined:true:true:false");
    let rw = |n: &str| format!("{n}:function:function:true:true:false");
    let want = [
        ro("prerendering"),
        ro("wasDiscarded"),
        ro("webkitHidden"),
        ro("webkitVisibilityState"),
        // `[LegacyLenientSetter]`: сеттер есть, но ничего не делает.
        "fullscreenEnabled:function:function:true:true:false".to_string(),
        "fullscreenElement:function:function:true:true:false".to_string(),
        ro("pointerLockElement"),
        ro("xmlEncoding"),
        rw("xmlVersion"),
        rw("xmlStandalone"),
        rw("designMode"),
    ]
    .join(" ");
    assert_eq!(got, want);
}

#[test]
fn design_mode_parses_like_blink_and_makes_nodes_editable() {
    let mut p = load("<!DOCTYPE html><html><body><div id=a>x<span id=b contenteditable=false>y</span></div></body></html>");
    let got = ev(
        &mut p,
        "const r = [document.designMode, document.getElementById('a').isContentEditable];\
         document.designMode = 'ON'; r.push(document.designMode, document.getElementById('a').isContentEditable, \
            document.getElementById('b').isContentEditable);\
         document.designMode = 'maybe'; r.push(document.designMode);\
         document.designMode = 'Off'; r.push(document.designMode, document.getElementById('a').isContentEditable);\
         r.join('|')",
    );
    assert_eq!(got, "off|false|on|true|true|on|off|false");
}

#[test]
fn xml_document_declaration() {
    let mut p = load("<!DOCTYPE html>");
    let got = ev(
        &mut p,
        "const x = new DOMParser().parseFromString('<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><a/>', 'application/xml');\
         const y = new DOMParser().parseFromString('<a/>', 'application/xml');\
         const r = [x.xmlEncoding, x.xmlVersion, x.xmlStandalone, y.xmlEncoding, y.xmlVersion, y.xmlStandalone];\
         y.xmlStandalone = true; r.push(y.xmlStandalone);\
         try { y.xmlVersion = '1.1'; } catch (e) { r.push(e.name + ': ' + e.message); }\
         try { document.xmlVersion = '2.0'; } catch (e) { r.push(e.name); }\
         document.xmlVersion = '1.0'; r.push(document.xmlVersion);\
         r.join('|')",
    );
    assert_eq!(
        got,
        "UTF-8|1.0|true||1.0|false|true|NotSupportedError: Failed to set the 'xmlVersion' property on 'Document': This document does not support the XML version '1.1'.|NotSupportedError|1.0"
    );
}

#[test]
fn content_editable_getter_and_setter() {
    let mut p = load(
        "<!DOCTYPE html><div id=a></div><div id=b contenteditable></div><div id=c contenteditable=TRUE></div>\
         <div id=d contenteditable=False></div><div id=e contenteditable=plaintext-only></div>\
         <div id=f contenteditable=garbage></div>",
    );
    let got = ev(
        &mut p,
        "['a','b','c','d','e','f'].map(i => document.getElementById(i).contentEditable).join(',')",
    );
    assert_eq!(got, "inherit,true,true,false,plaintext-only,inherit");
    let got = ev(
        &mut p,
        "const a = document.getElementById('a'); const r = [];\
         a.contentEditable = 'TRUE'; r.push(a.getAttribute('contenteditable'));\
         a.contentEditable = 'False'; r.push(a.getAttribute('contenteditable'));\
         a.contentEditable = 'Plaintext-Only'; r.push(a.getAttribute('contenteditable'));\
         a.contentEditable = 'inherit'; r.push(a.getAttribute('contenteditable'), a.hasAttribute('contenteditable'));\
         try { a.contentEditable = ''; } catch (e) { r.push(e.name + ': ' + e.message); }\
         r.join('|')",
    );
    assert_eq!(
        got,
        "true|false|plaintext-only||false|SyntaxError: Failed to set the 'contentEditable' property on 'HTMLElement': \
         The value provided ('') is not one of 'true', 'false', 'plaintext-only', or 'inherit'."
    );
}

#[test]
fn is_content_editable_follows_ancestors() {
    let mut p = load(
        "<!DOCTYPE html><body><div id=a contenteditable><p id=b>x<span id=c contenteditable=false>y<i id=d>z</i></span></p></div>\
         <div id=e contenteditable=plaintext-only><b id=f></b></div><div id=g><b id=h></b></div>",
    );
    let got = ev(
        &mut p,
        "['a','b','c','d','e','f','g','h'].map(i => document.getElementById(i).isContentEditable).join(',')",
    );
    assert_eq!(got, "true,true,false,false,true,true,false,false");
    let got = ev(&mut p, "const d = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'isContentEditable'); [typeof d.get, d.set, d.enumerable, d.configurable].join()");
    assert_eq!(got, "function,,true,true");
    // Нет в HTMLElement.prototype у документа и у не-HTML элементов.
    assert_eq!(ev(&mut p, "typeof document.isContentEditable + typeof document.createElementNS('http://www.w3.org/2000/svg','svg').isContentEditable"), "undefinedundefined");
}

#[test]
fn iframe_sandbox_is_a_token_list() {
    let mut p = load("<!DOCTYPE html><iframe id=f sandbox='allow-scripts allow-forms'></iframe>");
    let got = ev(
        &mut p,
        "const f = document.getElementById('f'); const s = f.sandbox;\
         const r = [s === f.sandbox, Object.prototype.toString.call(s), s.length, s.value, s.supports('ALLOW-POPUPS'), \
                    s.supports('allow-top-navigation-to-custom-protocols'), s.supports('nope')];\
         s.add('allow-same-origin'); r.push(f.getAttribute('sandbox'));\
         f.sandbox = 'allow-modals'; r.push(f.getAttribute('sandbox'));\
         const d = Object.getOwnPropertyDescriptor(HTMLIFrameElement.prototype, 'sandbox'); r.push(typeof d.get, typeof d.set);\
         r.join('|')",
    );
    assert_eq!(
        got,
        "true|[object DOMTokenList]|2|allow-scripts allow-forms|true|false|false|allow-scripts allow-forms allow-same-origin|allow-modals|function|function"
    );
}

#[test]
fn navigator_scheduling_reports_no_pending_input() {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL")),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка");
    let got = ev(
        &mut p,
        "const s = navigator.scheduling; const d = Object.getOwnPropertyDescriptor(Navigator.prototype, 'scheduling');\
         [Object.prototype.toString.call(s), s === navigator.scheduling, s.isInputPending(), s.isInputPending({ includeContinuous: true }), \
          typeof d.get, d.set, d.enumerable, d.configurable, s.isInputPending.length].join('|')",
    );
    assert_eq!(got, "[object Scheduling]|true|false|false|function||true|true|0");
}
