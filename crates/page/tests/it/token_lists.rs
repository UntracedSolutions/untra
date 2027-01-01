#![forbid(unsafe_code)]
//! `DOMTokenList`-атрибуты: `relList` (a, area, form, link), `sizes`, `blocking`, `controlsList`,
//! `part`, `sandbox`, присваивание (`[PutForwards=value]`), `ShadowRoot.styleSheets`.
//! Ожидаемое — по Blink (`rel_list.cc`, `blocking_attribute.cc`,
//! `html_media_element_controls_list.cc`, `dom_token_list.cc`).

use std::sync::Arc;
use untra_page::{LoadOptions, Page, Url};
use untra_profile::Profile;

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

const PAGE: &str = "<!DOCTYPE html><body><a id=a rel='noopener x'></a><map><area id=ar></map>\
    <form id=f></form><link id=l rel=stylesheet sizes='16x16 32x32' blocking=render>\
    <audio id=au></audio><video id=v controlslist='nodownload'></video><script id=s></script>\
    <style id=st></style><iframe id=i></iframe><div id=d part='x y'></div>";

#[test]
fn every_list_works_and_is_same_object() {
    let mut p = load(PAGE);
    let got = ev(
        &mut p,
        "const r = [];
         const c = [['a','relList'],['ar','relList'],['f','relList'],['l','relList'],['l','sizes'],['l','blocking'],
           ['s','blocking'],['st','blocking'],['au','controlsList'],['v','controlsList'],['d','part'],['i','sandbox']];
         for (const [id, k] of c) {
           const e = document.getElementById(id);
           const L = e[k];
           r.push(id + '.' + k + ':' + (L instanceof DOMTokenList) + (L === e[k]) + L.length);
           L.add('zz'); L.remove('zz');
         }
         r.join(' ')",
    );
    assert_eq!(
        got,
        "a.relList:truetrue2 ar.relList:truetrue0 f.relList:truetrue0 l.relList:truetrue1 l.sizes:truetrue2 \
         l.blocking:truetrue1 s.blocking:truetrue0 st.blocking:truetrue0 au.controlsList:truetrue0 \
         v.controlsList:truetrue1 d.part:truetrue2 i.sandbox:truetrue0"
    );
}

#[test]
fn link_keeps_three_independent_lists() {
    let mut p = load(PAGE);
    let got = ev(
        &mut p,
        "const l = document.getElementById('l');
         const [a, b, c] = [l.relList, l.sizes, l.blocking];
         a.add('icon'); b.add('48x48'); c.remove('render');
         [l.getAttribute('rel'), l.getAttribute('sizes'), l.getAttribute('blocking'),
          a === l.relList, b === l.sizes, c === l.blocking, a !== b && b !== c].join('|')",
    );
    assert_eq!(got, "stylesheet icon|16x16 32x32 48x48||true|true|true|true");
}

#[test]
fn assignment_puts_forwards_to_value() {
    let mut p = load(PAGE);
    let got = ev(
        &mut p,
        "const g = id => document.getElementById(id);
         g('i').sandbox = 'allow-scripts allow-forms';
         g('a').relList = 'nofollow';
         g('l').sizes = 'any';
         g('d').part = 'p q';
         g('v').controlsList = 'nofullscreen';
         g('s').blocking = 'render';
         [g('i').getAttribute('sandbox'), g('a').getAttribute('rel'), g('l').getAttribute('sizes'),
          g('d').getAttribute('part'), g('v').getAttribute('controlslist'), g('s').getAttribute('blocking'),
          g('i').sandbox.length, g('d').part.value].join('|')",
    );
    assert_eq!(got, "allow-scripts allow-forms|nofollow|any|p q|nofullscreen|render|2|p q");
}

#[test]
fn supports_matches_blink() {
    let mut p = load(PAGE);
    let got = ev(
        &mut p,
        "const g = id => document.getElementById(id);
         const t = f => { try { return f(); } catch (e) { return e.name + ':' + e.message; } };
         [g('a').relList.supports('NOOPENER'), g('a').relList.supports('stylesheet'), g('f').relList.supports('opener'),
          g('l').relList.supports('Preload'), g('l').relList.supports('noopener'),
          g('l').blocking.supports('RENDER'), g('l').blocking.supports('x'),
          g('v').controlsList.supports('NoDownload'), g('v').controlsList.supports('nopip'),
          g('i').sandbox.supports('allow-scripts'), g('i').sandbox.supports('allow-x'),
          t(() => g('l').sizes.supports('16x16')), t(() => g('d').part.supports('x'))].join('|')",
    );
    let no = "TypeError:Failed to execute 'supports' on 'DOMTokenList': DOMTokenList has no supported tokens.";
    assert_eq!(
        got,
        format!("true|false|true|true|false|true|false|true|false|true|false|{no}|{no}"),
    );
}

#[test]
fn sandbox_added_before_insertion_acts_like_attribute() {
    let mut p = load("<!DOCTYPE html><body></body>");
    let got = ev(
        &mut p,
        "const f = document.createElement('iframe');
         f.sandbox.add('allow-scripts', 'allow-same-origin');
         const g = document.createElement('iframe');
         g.setAttribute('sandbox', 'allow-scripts allow-same-origin');
         [f.getAttribute('sandbox') === g.getAttribute('sandbox'), f.sandbox.contains('allow-scripts'),
          f.sandbox.length, f.sandbox.value].join('|')",
    );
    assert_eq!(got, "true|true|2|allow-scripts allow-same-origin");
}

#[test]
fn part_list_goes_through_attribute_change_path() {
    // `::part()` в движке стилей не реализован; проверяем общий путь изменения атрибута:
    // перекаскадирование по `[part~=p]` и запись `MutationObserver`.
    // Стили считаются только с профилем (как в adopted_sheets.rs).
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile: Profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL")),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(
        "<!DOCTYPE html><style>[part~=p]{margin-top:7px}</style><div id=h></div>\
         <script>window.recs = 0; new MutationObserver(r => { window.recs += r.length; })\
         .observe(h, {attributes: true, attributeOldValue: true});</script>"
            .as_bytes(),
        opts,
    )
    .expect("загрузка");
    let got = ev(
        &mut p,
        "const before = getComputedStyle(h).marginTop;
         h.part.add('p');
         const after = getComputedStyle(h).marginTop;
         const q = new MutationObserver(() => {}); q.observe(h, {attributes: true, attributeOldValue: true});
         h.part.add('q');
         const rec = q.takeRecords();
         [before, after, h.getAttribute('part'), rec.length, rec[0].attributeName, rec[0].oldValue].join('|')",
    );
    assert_eq!(got, "0px|7px|p q|1|part|p");
}

#[test]
fn shadow_root_style_sheets_lists_only_its_tree() {
    let mut p = load(
        "<!DOCTYPE html><style>a{}</style><div id=h></div>\
         <script>const r = h.attachShadow({mode:'open'});
         r.innerHTML = '<style>b{}</style><style id=x>c{}</style>';</script>",
    );
    let got = ev(
        &mut p,
        "const l = h.shadowRoot.styleSheets;
         [l.length, l === h.shadowRoot.styleSheets, l[1].cssRules[0].selectorText, document.styleSheets.length,
          l instanceof StyleSheetList].join('|')",
    );
    assert_eq!(got, "2|true|c|1|true");
}

/// Метод прототипа, вызванный напрямую (`contains.call(a.relList, …)`), — у каждого владельца `relList`.
#[test]
fn prototype_contains_works_on_every_rel_list() {
    let mut p = load(
        "<!DOCTYPE html><a id=a rel='noopener x'></a><map><area id=ar rel='noopener x'></map>\
         <form id=f rel='noopener x'></form><svg><a id=sa rel='noopener x'></a></svg>",
    );
    let got = ev(
        &mut p,
        "const has = DOMTokenList.prototype.contains;
         ['a', 'ar', 'f', 'sa'].map(id => {
           const e = document.getElementById(id), L = e.relList;
           const r = [has.call(L, 'noopener'), has.call(L, 'y'), L === e.relList, L.supports('noreferrer')];
           L.add('y');
           r.push(has.call(L, 'y'), e.getAttribute('rel'));
           e.setAttribute('rel', 'z');
           r.push(has.call(L, 'x'), has.call(L, 'z'));
           e.relList = 'w';
           r.push(e.getAttribute('rel'));
           return id + ':' + r.join(',');
         }).join(' ')",
    );
    let want = "true,false,true,true,true,noopener x y,false,true,w";
    assert_eq!(got, format!("a:{want} ar:{want} f:{want} sa:{want}"));
}
