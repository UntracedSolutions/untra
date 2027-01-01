//! Отражённые элементы (HTML «reflect» `Element?` и `FrozenArray<Element>?`: «explicitly
//! set attr-element(s)», «attr-associated element(s)»; Blink `Element::GetElementAttribute`,
//! `GetAttrAssociatedElements`, `SetElementAttribute`, `SetElementArrayAttribute`). Явно
//! заданные элементы держатся слабо и снимаются любой записью атрибута содержимого (Blink
//! `SynchronizeContentAttributeAndElementReference`); кэш `FrozenArray` — у привязок.
#![forbid(unsafe_code)]

use crate::node::{Node, root_of};
use untra_js::{AnyGc, Gc, MemberVec, Scope, Trace, WeakMember};

/// Явно заданные элементы атрибута `name` (Blink `ExplicitlySetAttrElementsMap`, значение —
/// упорядоченное множество слабых ссылок).
#[derive(Trace)]
pub struct Explicit {
    #[no_trace]
    name: &'static str,
    list: MemberVec<Slot>,
}

/// Слабая ячейка элемента.
#[derive(Trace)]
pub struct Slot {
    e: WeakMember<Node>,
}

fn find<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &str) -> Option<(usize, Gc<'s, Explicit>)> {
    let rare = el.rare(cx)?;
    (0..rare.attr_elements.len(cx)).find_map(|i| rare.attr_elements.get(cx, i).filter(|x| x.name == name).map(|x| (i, x)))
}

/// Blink `GetExplicitlySetElementsForAttr`: явные элементы атрибута, если среди них есть
/// живой; пустое множество — как отсутствие (`None`).
fn explicit<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &str) -> Option<Gc<'s, Explicit>> {
    let (_, x) = find(cx, el, name)?;
    (0..x.list.len(cx)).any(|i| x.list.get(cx, i).and_then(|s| s.e.get(cx)).is_some()).then_some(x)
}

/// Живой `i`-й явный элемент.
fn live<'s>(cx: &mut Scope<'s, '_>, x: Gc<'s, Explicit>, i: usize) -> Option<Gc<'s, Node>> {
    x.list.get(cx, i)?.e.get(cx)
}

/// Blink `SynchronizeContentAttributeAndElementReference`: запись атрибута снимает явные
/// элементы.
pub(crate) fn attr_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &html5ever::QualName) {
    if name.ns != html5ever::ns!() {
        return;
    }
    if let Some((i, _)) = find(cx, el, &name.local)
        && let Some(rare) = el.rare(cx)
    {
        rare.attr_elements.remove(cx, i);
    }
}

/// Blink `ElementIsDescendantOfShadowIncludingAncestor`: корень `candidate` — корень `el` или
/// корень одного из теневых хозяев на пути от `el` вверх.
fn in_scope<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, candidate: Gc<'s, Node>) -> bool {
    let target = root_of(cx, candidate);
    let mut root = root_of(cx, el);
    loop {
        if Gc::ptr_eq(root, target) {
            return true;
        }
        let Some(host) = crate::shadow::host_of(cx, root) else { return false };
        root = root_of(cx, host);
    }
}

/// Blink `getElementByIdIncludingDisconnected`: первый элемент с таким `id` в дереве `el`
/// (у подключённого — то же, что `getElementById` его области).
fn by_id<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, id: &str) -> Option<Gc<'s, Node>> {
    let root = root_of(cx, el);
    crate::document::element_by_id(cx, root, id)
}

/// Blink `Element::GetElementAttribute`.
pub(crate) fn element<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &str) -> Option<Gc<'s, Node>> {
    if let Some(x) = explicit(cx, el, name) {
        let e = (0..x.list.len(cx)).find_map(|i| live(cx, x, i))?;
        return in_scope(cx, el, e).then_some(e);
    }
    let id = el.attribute(cx, name)?;
    by_id(cx, el, &id)
}

/// Blink `Element::GetAttrAssociatedElements`: `None` — ни явных элементов, ни атрибута.
/// Значения — для хука привязок.
pub(crate) fn elements<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &str) -> Option<Vec<AnyGc<'s>>> {
    if let Some(x) = explicit(cx, el, name) {
        return Some(
            (0..x.list.len(cx))
                .filter_map(|i| live(cx, x, i).filter(|&e| in_scope(cx, el, e)).map(Into::into))
                .collect(),
        );
    }
    // Написание `aria-labeledby` — если нет `aria-labelledby`.
    let mut value = el.attribute(cx, name);
    if value.is_none() && name == "aria-labelledby" {
        value = el.attribute(cx, "aria-labeledby");
    }
    let value = value?;
    // Blink: `SimplifyWhiteSpace` (WTF `IsSpaceOrNewline`: пробелы ASCII с U+000B и класс
    // направленности `WS`) и `SplitSkippingEmpty(' ')` (element.cc:1618-1620).
    let ids = value.split(crate::hints::is_space_or_newline).filter(|id| !id.is_empty());
    Some(ids.filter_map(|id| by_id(cx, el, id).map(Into::into)).collect())
}

/// Blink `SetElementAttribute`, `SetElementArrayAttribute`: `None` — снять явные элементы и
/// удалить атрибут; иначе атрибут — пустая строка, затем явные элементы (запись атрибута их
/// снимает, поэтому — после неё). Повторы — один раз, по первому (Blink `LinkedHashSet`).
pub(crate) fn set<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &'static str, value: Option<Vec<AnyGc<'s>>>) {
    let Some(value) = value else {
        if let Some((i, _)) = find(cx, el, name) {
            el.ensure_rare(cx).attr_elements.remove(cx, i);
        }
        untra_bindings::ContentAttributes::remove_content_attribute(el, cx, name);
        return;
    };
    untra_bindings::ContentAttributes::set_content_attribute(el, cx, name, String::new());
    let x = Gc::new(cx, Explicit { name, list: MemberVec::new() });
    for v in value {
        let Some(e) = v.downcast::<Node>() else {
            debug_assert!(false, "привязки отдают только элементы");
            continue;
        };
        if (0..x.list.len(cx)).any(|i| live(cx, x, i).is_some_and(|y| Gc::ptr_eq(y, e))) {
            continue;
        }
        let s = Gc::new(cx, Slot { e: WeakMember::empty() });
        s.e.set(cx, Some(e));
        x.list.push(cx, s);
    }
    let rare = el.ensure_rare(cx);
    if let Some((i, _)) = find(cx, el, name) {
        rare.attr_elements.remove(cx, i);
    }
    rare.attr_elements.push(cx, x);
}
