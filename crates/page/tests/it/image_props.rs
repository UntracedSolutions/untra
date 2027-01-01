#![forbid(unsafe_code)]
//! Свойства `HTMLImageElement` (html_image_element.cc): `complete`, `naturalWidth`/`naturalHeight`,
//! `currentSrc`, `width`/`height` (блок содержимого или, без бокса, атрибут и собственный размер),
//! `x`/`y`, `decode()` (`EncodingError` при ошибке и пустом источнике).

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome};

const SVG: &str = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='40' height='30'/%3E";
const SVG_NS: &str = "data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'%20width='40'%20height='30'/%3E";
const PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
const BAD: &str = "data:image/png;base64,AAAA";

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn doc(body: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    let html = format!("<!DOCTYPE html><style>body {{ margin: 0 }}</style><body>{body}");
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p.evaluate("0").expect("контрольная точка");
    idle(&mut p);
    p
}

fn eval(p: &mut Page, js: &str) -> String {
    p.evaluate(js).expect("скрипт")
}

#[test]
fn natural_size_complete_current_src() {
    let mut p = doc(&format!("<img id=a src=\"{SVG}\"><img id=b src={PNG}><img id=c src={BAD}><img id=d>"));
    assert_eq!(eval(&mut p, "[a,b,c,d].map(i => [i.complete, i.naturalWidth, i.naturalHeight].join()).join(';')"), "true,40,30;true,1,1;true,0,0;true,0,0");
    assert_eq!(eval(&mut p, "a.currentSrc === a.src && b.currentSrc === b.src"), "true");
    // Ошибка декодирования — тоже разрешённый URL (сырая строка — только при CSP); нет источника — пусто.
    assert_eq!(eval(&mut p, "c.currentSrc === c.src && d.currentSrc === ''"), "true");
}

#[test]
fn current_src_relative_failed_load_is_resolved() {
    let mut p = doc("<base href='http://127.0.0.1:1/dir/'><img id=a src='missing.png'>");
    assert_eq!(eval(&mut p, "a.complete + ',' + a.naturalWidth"), "true,0");
    assert_eq!(eval(&mut p, "a.currentSrc"), "http://127.0.0.1:1/dir/missing.png");
}

#[test]
fn srcset_density_natural_and_boxless_width() {
    let mut p = doc(&format!(
        "<img id=a srcset=\"{SVG_NS} 2x\"><img id=b style='display:none' srcset=\"{SVG_NS} 2x\"><img id=c style='display:none' width=7 srcset=\"{SVG_NS} 2x\">"
    ));
    // Плотность 2: естественный размер делится на неё.
    assert_eq!(eval(&mut p, "[a.naturalWidth, a.naturalHeight].join()"), "20,15");
    assert_eq!(eval(&mut p, "[b.naturalWidth, b.naturalHeight].join()"), "20,15");
    // Без бокса: атрибут, иначе собственный размер изображения при плотности 1 (Blink `HTMLImageElement::width`).
    assert_eq!(eval(&mut p, "[b.width, b.height, c.width].join()"), "40,30,7");
}

#[test]
fn complete_false_while_update_pending() {
    let mut p = doc("");
    assert_eq!(eval(&mut p, &format!("let i = new Image(); i.src = '{PNG}'; i.complete + ',' + i.naturalWidth")), "false,0");
    idle(&mut p);
    assert_eq!(eval(&mut p, "i.complete + ',' + i.naturalWidth"), "true,1");
    // Пустой источник — complete сразу.
    assert_eq!(eval(&mut p, "let e = new Image(); e.src = ''; e.complete"), "true");
}

#[test]
fn width_height_use_content_box() {
    let mut p = doc(&format!(
        "<img id=a src=\"{SVG_NS}\" style='padding:3px;border:2px solid'>\
         <img id=b src=\"{SVG_NS}\" style='box-sizing:border-box;width:100px;height:50px;padding:10px'>\
         <img id=n src=\"{SVG_NS}\" width=7 style='display:none'><img id=m src=\"{SVG_NS}\" style='display:none'>"
    ));
    assert_eq!(eval(&mut p, "[a,b].map(i => i.width + 'x' + i.height).join()"), "40x30,80x30");
    // Без бокса: атрибут, иначе собственный размер.
    assert_eq!(eval(&mut p, "[n.width, n.height, m.width, m.height].join()"), "7,30,40,30");
    assert_eq!(eval(&mut p, "a.width = 12; a.setAttribute('height', ' 9'); a.getAttribute('width') + a.height"), "129");
}

#[test]
fn x_y_are_document_offsets() {
    let mut p = doc(&format!(
        "<div style='height:20px'></div><img id=a src=\"{SVG_NS}\" style='margin:7px 0 0 9px'><img id=h src=\"{SVG_NS}\" style='display:none'>"
    ));
    assert_eq!(eval(&mut p, "[a.x, a.y, h.x, h.y].join()"), "9,27,0,0");
}

#[test]
fn decode_resolves_and_rejects() {
    let mut p = doc(&format!("<img id=a src=\"{SVG_NS}\"><img id=b src={BAD}><img id=c>"));
    eval(
        &mut p,
        "globalThis.r = {}; for (const i of [a, b, c]) i.decode().then(() => r[i.id] = 'ok', e => r[i.id] = e.name); 0",
    );
    idle(&mut p);
    assert_eq!(eval(&mut p, "[r.a, r.b, r.c].join()"), "ok,EncodingError,EncodingError");
}

#[test]
fn decode_waits_for_load_and_follows_latest_source() {
    let mut p = doc("");
    eval(
        &mut p,
        &format!("globalThis.r = []; let i = new Image(); i.src = '{PNG}'; i.decode().then(() => r.push('ok'), e => r.push(e.name)); 0"),
    );
    idle(&mut p);
    assert_eq!(eval(&mut p, "r.join()"), "ok");
    // Запрос ждёт загрузки последнего источника; тот не декодируется — `EncodingError`.
    eval(
        &mut p,
        &format!("let j = new Image(); j.src = '{PNG}'; j.decode().then(() => r.push('ok2'), e => r.push(e.name)); j.src = '{BAD}'; 0"),
    );
    idle(&mut p);
    assert_eq!(eval(&mut p, "r.join()"), "ok,EncodingError");
}
