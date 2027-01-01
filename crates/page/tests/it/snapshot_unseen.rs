//! Живые факты снимка для основного содержимого (`untra-readable`): `" unseen"` с причиной,
//! `" size"`, `" fixed"`, `role`. Политика видимости — в `untra-dom`, здесь — вся цепочка.

use untra_page::{LoadOptions, Page, SnapNode};
use untra_readable::{FIXED, SIZE, UNSEEN};

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = std::sync::Arc::new(untra_profile::load(text).expect("профиль"));
    let opts = LoadOptions { profile: Some(profile), ..LoadOptions::DEFAULT };
    Page::load_with(html.as_bytes(), opts).expect("загрузка")
}

fn attrs<'a>(nodes: &'a [SnapNode], id: &str) -> Option<&'a [(String, String)]> {
    nodes.iter().find_map(|n| match n {
        SnapNode::Element { attrs, children, .. } => {
            if attrs.iter().any(|(k, v)| k == "id" && v == id) { Some(attrs.as_slice()) } else { attrs_in(children, id) }
        }
        SnapNode::Text(_) => None,
    })
}

fn attrs_in<'a>(nodes: &'a [SnapNode], id: &str) -> Option<&'a [(String, String)]> {
    attrs(nodes, id)
}

fn get(a: &[(String, String)], k: &str) -> Option<String> {
    a.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())
}

fn snap(html: &str) -> impl Fn(&str, &str) -> Option<String> {
    let s = load(html).snapshot();
    move |id, k| get(attrs(&s.nodes, id).unwrap_or_else(|| panic!("нет {id}")), k)
}

#[test]
fn seen_content_is_not_marked() {
    let at = snap(
        "<!DOCTYPE html><body><main id=m><p id=p>text</p><div id=big style='position:absolute;left:10px;top:10px;width:100px;height:50px'>x</div>\
         <div id=sc style='overflow:hidden;width:200px;height:100px'>y</div><div id=op style='opacity:.5'>z</div></main>",
    );
    for id in ["m", "p", "big", "sc", "op"] {
        assert_eq!(at(id, UNSEEN), None, "{id}");
        assert_eq!(at(id, FIXED), None, "{id}");
        assert_eq!(at(id, SIZE), None, "{id}");
    }
}

#[test]
fn every_reason_is_reported() {
    let at = snap(
        "<!DOCTYPE html><body style='margin:0'>\
         <div id=op style='opacity:0'>a</div>\
         <div id=ft style='font-size:0'>b</div>\
         <span id=sr style='position:absolute;width:1px;height:1px;overflow:hidden'>c</span>\
         <div id=cl style='overflow:hidden;width:300px;height:0'>d</div>\
         <div id=off style='position:absolute;left:-9999px;top:0;width:100px;height:20px'>e</div>\
         <div id=up style='position:fixed;left:0;top:-500px;width:100px;height:20px'>f</div>\
         <div id=xo style='overflow:hidden;width:300px;height:50px'>g</div>",
    );
    assert_eq!(at("op", UNSEEN).as_deref(), Some("opacity"));
    assert_eq!(at("ft", UNSEEN).as_deref(), Some("text"));
    assert_eq!(at("sr", UNSEEN).as_deref(), Some("clip"));
    assert_eq!(at("cl", UNSEEN).as_deref(), Some("clip"));
    assert_eq!(at("off", UNSEEN).as_deref(), Some("offscreen"));
    assert_eq!(at("up", UNSEEN).as_deref(), Some("offscreen"));
    assert_eq!(at("xo", UNSEEN), None, "обрезка при нормальной рамке — не sr-only");
}

/// `overflow` у `body` отсекает окно, а не сам `body`: при содержимом вне потока его высота 0.
#[test]
fn viewport_overflow_is_not_a_clip() {
    let at = snap(
        "<!DOCTYPE html><html id=h><body id=b style='margin:0;overflow-x:hidden'>\
         <div id=app style='position:absolute;left:0;top:0;width:300px;height:200px'>x</div>",
    );
    for id in ["h", "b", "app"] {
        assert_eq!(at(id, UNSEEN), None, "{id}");
    }
    let at = snap(
        "<!DOCTYPE html><html style='overflow:hidden'><body id=b style='margin:0;overflow:hidden;height:0'>x",
    );
    assert_eq!(at("b", UNSEEN).as_deref(), Some("clip"), "overflow задал html — body отсекает сам");
}

#[test]
fn size_fixed_and_role_are_carried() {
    let at = snap(
        "<!DOCTYPE html><body><nav id=n role=navigation>n</nav>\
         <img id=i style='display:block;width:40px;height:30px'>\
         <iframe id=f style='border:0;width:120px;height:60px'></iframe>\
         <div id=fx style='position:fixed;bottom:0;width:10px;height:10px'>b</div>\
         <div id=st style='position:sticky;top:0'>s</div><dialog id=d open>o</dialog>",
    );
    assert_eq!(at("n", "role").as_deref(), Some("navigation"));
    assert_eq!(at("i", SIZE).as_deref(), Some("40x30"));
    assert_eq!(at("f", SIZE).as_deref(), Some("120x60"));
    assert!(at("fx", FIXED).is_some() && at("st", FIXED).is_some());
    assert!(at("d", "open").is_some());
    assert_eq!(at("fx", UNSEEN), None);
}

#[test]
fn plain_document_needs_no_layout() {
    let mut p = load("<!DOCTYPE html><body><main><p id=a>one</p><div style='opacity:0'>two</div><span style='font-size:0'>t</span><a href=/x>l</a></main>");
    let before = untra_dom::layout_count_for_testing();
    let s = p.snapshot();
    assert_eq!(untra_dom::layout_count_for_testing(), before, "статические причины не раскладывают документ");
    assert!(attrs(&s.nodes, "a").is_some());
}
