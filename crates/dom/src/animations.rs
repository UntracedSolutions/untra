//! `getAnimations()` документа, теневого корня и элемента (Web Animations; Blink
//! `DocumentAnimations::getAnimations`, `Element::GetAnimationsInternal`).

use crate::node::Node;
use untra_js::{AnyGc, Gc, Scope};

/// Анимации (текущие или действующие), цель которых — в дереве узла `root` (теневые деревья
/// ниже не входят): сам `root`, а с `subtree` — и его потомки. У документа и теневого корня
/// `subtree` — всегда. Объекты — интерфейса `Animation`, в порядке `Animation::CompareAnimations`.
///
/// Источник — Web Animations и CSS Animations (`animation/`); CSS Transitions движок не исполняет, у
/// переходов вида (`view_transition.rs`) есть только длительность (долг в `SPEC.md`).
pub(crate) fn animations<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, subtree: bool) -> Vec<AnyGc<'s>> {
    crate::animation::of_tree(cx, root, subtree)
}
