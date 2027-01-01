//! `embed` без `src` и `type` бокса не имеет (Blink `HTMLEmbedElement::LayoutObjectIsNeeded`).

use super::*;

#[test]
fn embed_without_src_and_type_has_no_box() {
    let (mut t, body) = doc();
    let e = t.el(body, "embed", "");
    let l = run(&t);
    assert!(l.border_box(e).is_none());
}

#[test]
fn embed_with_src_or_type_has_box() {
    let (mut t, body) = doc();
    let a = t.el(body, "embed", "width: 40px; height: 20px");
    t.attr(a, "src", "x");
    let b = t.el(body, "embed", "width: 40px; height: 20px");
    t.attr(b, "type", "application/x-foo");
    let l = run(&t);
    assert_eq!(bx(&l, a).size, size(40.0, 20.0));
    assert!(l.border_box(b).is_some());
}
