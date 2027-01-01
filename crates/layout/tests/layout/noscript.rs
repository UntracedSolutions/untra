//! `noscript` при выполняющихся сценариях: бокса нет (Blink
//! `HTMLNoScriptElement::LayoutObjectIsNeeded`), следующие блоки поднимаются на его место.

use super::*;

#[test]
fn noscript_has_no_box() {
    let (mut t, body) = doc();
    let ns = t.el(body, "noscript", "display: block; height: 42px");
    let a = t.el(body, "div", "display: block; height: 30px");
    let l = run(&t);
    assert!(l.border_box(ns).is_none());
    assert_eq!(bx(&l, a), rect(8.0, 8.0, 784.0, 30.0));
}
