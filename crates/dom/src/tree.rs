//! Изменение дерева (DOM §4.2.3 «ensure pre-insertion validity», вставка,
//! замена, нормализация), клонирование, сравнение, миксины `ParentNode` и
//! `ChildNode`. Тексты ошибок — Chrome 157.

use crate::Dom;
use crate::node::{
    self, Node, NodeKind, dom_err, doc_of, first_child_where, hierarchy, is_inclusive_ancestor,
    next_in_tree, node_name, root_of, same_name,
};
use crate::mutation::{self, Kind, Nodes as MNodes, children_bag, nodes_empty};
use untra_bindings::NodeOrString;
use untra_js::{Fallible, Gc, Root, Scope};

pub(crate) type Nodes<'s> = Vec<NodeOrString<'s, Dom>>;

pub(crate) fn descendant_text<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>) -> String {
    let mut s = String::new();
    let mut cur = next_in_tree(cx, root, root);
    while let Some(n) = cur {
        if n.is_text() {
            s.push_str(&n.data(cx));
        }
        cur = next_in_tree(cx, n, root);
    }
    s
}

/// DOM «string replace all»: дети — один Text (или никого при пустой строке).
pub(crate) fn replace_all_with_text<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, text: String) {
    let node = if text.is_empty() {
        None
    } else {
        let doc = doc_of(cx, parent);
        let t = Node::new_in(cx, doc, NodeKind::Text);
        t.set_data(cx, text);
        Some(t)
    };
    replace_all(cx, parent, node);
}

/// DOM «remove» (шаги удаления узла), как Blink `ContainerNode::RemoveChild`: `blur`, затем
/// `WillRemoveChild` — запись `childList` и транзитные наблюдатели, затем выгрузка кадров
/// поддерева, затем отсоединение. Если обработчики событий увели узел от родителя, он не
/// удаляется (запись уже поставлена, как у Blink): возвращается текст `NotFoundError`.
pub(crate) fn remove_node<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>, suppress: bool) -> Option<&'static str> {
    let parent = node.parent(cx)?;
    let moved = |cx: &mut Scope<'s, '_>| !node.parent(cx).is_some_and(|p| Gc::ptr_eq(p, parent));
    crate::focus::before_remove(cx, node, false);
    if moved(cx) {
        return Some("The node to be removed is no longer a child of this node. Perhaps it was moved in a 'blur' event handler?");
    }
    if mutation::observing() {
        if !suppress {
            let (prev, next) = (node.prev_sibling(cx), node.next_sibling(cx));
            mutation::queue(cx, Kind::ChildList, parent, MNodes::None, MNodes::One(node), prev, next);
        }
        mutation::transient_for_removal(cx, parent, node);
    }
    crate::frames::disconnect(cx, node, true);
    if moved(cx) {
        return Some("The node to be removed is no longer a child of this node. Perhaps it was moved in response to a mutation?");
    }
    crate::collections::past_names_removed(cx, parent, Some(node));
    node::detach(cx, node);
    None
}

/// `NotFoundError` для текста [`remove_node`].
pub(crate) fn removal_result(why: Option<&'static str>) -> Fallible<()> {
    match why {
        Some(why) => Err(dom_err("NotFoundError", why)),
        None => Ok(()),
    }
}

/// Blink `ContainerNode::RemoveChildren` без записи: выгрузка кадров потомков, `blur` фокуса
/// среди потомков, затем все дети (и добавленные обработчиками) снимаются без скриптов.
fn remove_children<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>) {
    if parent.first_child(cx).is_none() {
        return;
    }
    crate::frames::disconnect(cx, parent, false);
    {
        // Blink: обработчики `blur`/`focusout` не создают кадры под снимаемым корнем.
        let off = crate::frames::Disabler::new();
        off.add(parent);
        crate::focus::before_remove(cx, parent, true);
    }
    crate::collections::past_names_removed(cx, parent, None);
    let one_by_one = crate::collections::removed_one_by_one();
    let obs = mutation::observing();
    crate::sheets::removing_children(cx, parent, |cx| {
        while let Some(c) = parent.first_child(cx) {
            if obs {
                mutation::transient_for_removal(cx, parent, c);
            }
            if one_by_one {
                crate::collections::past_name_removed_next(cx, c);
            }
            node::detach(cx, c);
        }
    });
}

/// Узлы записи о вставке `node` (дети фрагмента или он сам).
fn added_nodes<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> MNodes<'s> {
    if matches!(node.kind, NodeKind::Fragment) {
        MNodes::Bag(children_bag(cx, node))
    } else {
        MNodes::One(node)
    }
}

/// DOM «replace all» (`parent`, `node` без родителя или `None`): одна запись `childList`.
pub(crate) fn replace_all<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, node: Option<Gc<'s, Node>>) {
    let obs = mutation::observing();
    let removed = if obs { MNodes::Bag(children_bag(cx, parent)) } else { MNodes::None };
    remove_children(cx, parent);
    let added = match node {
        Some(n) if obs => added_nodes(cx, n),
        _ => MNodes::None,
    };
    if let Some(n) = node {
        insert_node(cx, parent, n, None, true);
    }
    if obs && !(nodes_empty(cx, added) && nodes_empty(cx, removed)) {
        mutation::queue(cx, Kind::ChildList, parent, added, removed, None, None);
    }
}

/// Запись значения CharacterData/Attr (`nodeValue`, `textContent`).
pub(crate) fn set_value<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, value: String) {
    match &n.kind {
        NodeKind::Text | NodeKind::CData | NodeKind::Comment | NodeKind::Pi { .. } => {
            crate::range::char_replace(cx, n, 0, u32::MAX, &value);
        }
        NodeKind::Attr { name } => match n.owner_element(cx) {
            Some(el) => crate::element::set_attr_value(cx, el, name.clone(), value),
            None => n.set_data(cx, value),
        },
        _ => {}
    }
}

fn is_doctype(n: &Node) -> bool {
    matches!(n.kind, NodeKind::Doctype { .. })
}

fn element_children_other<'s>(
    cx: &mut Scope<'s, '_>,
    parent: Gc<'s, Node>,
    except: Option<Gc<'s, Node>>,
) -> bool {
    let mut c = parent.first_child(cx);
    while let Some(ch) = c {
        if ch.is_element() && !except.is_some_and(|e| Gc::ptr_eq(e, ch)) {
            return true;
        }
        c = ch.next_sibling(cx);
    }
    false
}

fn doctype_following<'s>(cx: &mut Scope<'s, '_>, child: Gc<'s, Node>) -> bool {
    let mut c = child.next_sibling(cx);
    while let Some(ch) = c {
        if is_doctype(&ch) {
            return true;
        }
        c = ch.next_sibling(cx);
    }
    false
}

fn element_preceding<'s>(cx: &mut Scope<'s, '_>, child: Gc<'s, Node>) -> bool {
    let mut c = child.prev_sibling(cx);
    while let Some(ch) = c {
        if ch.is_element() {
            return true;
        }
        c = ch.prev_sibling(cx);
    }
    false
}

/// `node` — включающий предок `parent` (узел без детей — только будучи им самим).
fn contains_parent<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>, parent: Gc<'s, Node>) -> bool {
    if node.first_child(cx).is_none() && crate::shadow::root_at(cx, node).is_none() {
        Gc::ptr_eq(node, parent)
    } else {
        crate::shadow::host_including_ancestor(cx, node, parent)
    }
}

/// DOM «ensure pre-insertion validity» (`replacing` — шаги «replace»: `child` заменяется).
fn ensure_valid<'s>(
    cx: &mut Scope<'s, '_>,
    parent: Gc<'s, Node>,
    node: Gc<'s, Node>,
    child: Option<Gc<'s, Node>>,
    replacing: bool,
) -> Fallible<()> {
    if !matches!(
        parent.kind,
        NodeKind::Document { .. } | NodeKind::Fragment | NodeKind::Element { .. }
    ) {
        return Err(hierarchy("This node type does not support this method."));
    }
    if contains_parent(cx, node, parent) {
        return Err(hierarchy("The new child element contains the parent."));
    }
    if let Some(c) = child
        && !c.parent(cx).is_some_and(|p| Gc::ptr_eq(p, parent)) {
            return Err(dom_err(
                "NotFoundError",
                if replacing {
                    "The node to be replaced is not a child of this node."
                } else {
                    "The node before which the new node is to be inserted is not a child of this node."
                },
            ));
        }
    let bad_type = |cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, p: Gc<'s, Node>| {
        hierarchy(&format!(
            "Nodes of type '{}' may not be inserted inside nodes of type '{}'.",
            node_name(cx, n),
            node_name(cx, p)
        ))
    };
    let is_doc = parent.is_document();
    if matches!(node.kind, NodeKind::Document { .. } | NodeKind::Attr { .. })
        || (node.is_text() && is_doc)
        || (is_doctype(&node) && !is_doc)
    {
        return Err(bad_type(cx, node, parent));
    }
    if !is_doc {
        return Ok(());
    }
    let except = if replacing { child } else { None };
    let before_doctype = |cx: &mut Scope<'s, '_>| -> bool {
        child.is_some_and(|c| (!replacing && is_doctype(&c)) || doctype_following(cx, c))
    };
    match &node.kind {
        NodeKind::Fragment => {
            let mut elems = 0;
            let mut c = node.first_child(cx);
            while let Some(ch) = c {
                if ch.is_element() {
                    elems += 1;
                } else if ch.is_text() {
                    return Err(bad_type(cx, ch, parent));
                }
                c = ch.next_sibling(cx);
            }
            if elems > 1
                || (elems == 1
                    && (element_children_other(cx, parent, except) || before_doctype(cx)))
            {
                return Err(hierarchy("Only one element on document allowed."));
            }
        }
        NodeKind::Element { .. } => {
            if element_children_other(cx, parent, except) {
                return Err(hierarchy("Only one element on document allowed."));
            }
            if before_doctype(cx) {
                return Err(hierarchy("Can't insert an element before a doctype."));
            }
        }
        NodeKind::Doctype { .. } => {
            let mut dup = false;
            let mut c = parent.first_child(cx);
            while let Some(ch) = c {
                if is_doctype(&ch) && !except.is_some_and(|e| Gc::ptr_eq(e, ch)) {
                    dup = true;
                }
                c = ch.next_sibling(cx);
            }
            if dup {
                return Err(hierarchy("Only one doctype on document allowed."));
            }
            let bad = match child {
                Some(c) => element_preceding(cx, c),
                None => element_children_other(cx, parent, except),
            };
            if bad {
                return Err(hierarchy("Can't insert a doctype after the root element."));
            }
        }
        _ => {}
    }
    Ok(())
}

/// Проверка допустимости вставки (DOM «ensure pre-insertion validity»).
pub(crate) fn check_insert<'s>(
    cx: &mut Scope<'s, '_>,
    node: Gc<'s, Node>,
    parent: Gc<'s, Node>,
    child: Option<Gc<'s, Node>>,
) -> Fallible<()> {
    ensure_valid(cx, parent, node, child, false)
}

/// DOM «adopt»: документ-владелец узла и всех потомков (и их `Attr`).
pub(crate) fn adopt<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>, doc: Option<Gc<'s, Node>>) {
    let Some(doc) = doc else { return };
    if node.is_document() {
        return;
    }
    // Теневые деревья переносятся вместе с хозяевами (без рекурсии).
    let mut shadows: Vec<Root<Node>> = Vec::new();
    let mut top = node;
    let mut cur = Some(node);
    while let Some(n) = cur {
        if let Some(r) = crate::shadow::root_at(cx, n) {
            shadows.push(Root::new(r));
        }
        let old = Node::owner_document(n, cx);
        if !old.is_some_and(|o| Gc::ptr_eq(o, doc)) {
            n.set_owner(cx, Some(doc));
            // Blink `Node::MoveEventListenersToNewDocument`.
            if crate::events::node_has_listener(cx, n, "load", true) {
                crate::small_members::note_captured_load(cx, doc);
            }
            crate::subresources::adopted(cx, n);
            crate::rendering::adopted(cx, n);
            crate::custom_elements::adopted(cx, n, old, doc);
            if n.is_shadow_root() {
                crate::cssom_sheets::root_moved(cx, n, old, doc);
            }
            if crate::template::is_template(&n) {
                crate::template::adopt_content(cx, n, doc);
            }
            if let Some(r) = n.rare(cx) {
                let mut i = 0;
                while let Some(a) = r.attr_nodes.get(cx, i) {
                    a.set_owner(cx, Some(doc));
                    i += 1;
                }
            }
        }
        cur = next_in_tree(cx, n, top);
        if cur.is_none()
            && let Some(r) = shadows.pop()
        {
            top = r.get(cx);
            cur = Some(top);
        }
    }
}

/// DOM «insert» узла без родителя или фрагмента (проверки уже сделаны, скриптов нет):
/// фрагмент переносит детей; `suppress` — без записи `childList` (её ставит вызывающий).
pub(crate) fn insert_node<'s>(
    cx: &mut Scope<'s, '_>,
    parent: Gc<'s, Node>,
    node: Gc<'s, Node>,
    before: Option<Gc<'s, Node>>,
    suppress: bool,
) {
    let doc = doc_of(cx, parent);
    let obs = mutation::observing();
    let mut added = MNodes::One(node);
    if matches!(node.kind, NodeKind::Fragment) {
        let at = prev_of(cx, parent, before);
        let prev = if obs { prev_of(cx, parent, before) } else { None };
        if obs {
            let kids = children_bag(cx, node);
            added = MNodes::Bag(kids);
            while let Some(c) = node.first_child(cx) {
                // Фрагмент не подключён: удаление его детей скриптов не запускает.
                remove_node(cx, c, true);
            }
            // Запись на самом фрагменте не зависит от `suppress`.
            if !kids.v.is_empty(cx) {
                mutation::queue(cx, Kind::ChildList, node, MNodes::None, added, None, None);
            }
            let mut i = 0;
            while let Some(c) = kids.v.get(cx, i) {
                adopt(cx, c, doc);
                node::insert(cx, parent, c, before);
                i += 1;
            }
        } else {
            while let Some(c) = node.first_child(cx) {
                // DOM «adopt»: сначала удаление у старого родителя (в старом документе).
                node::detach(cx, c);
                adopt(cx, c, doc);
                node::insert(cx, parent, c, before);
            }
        }
        if obs && !suppress && !nodes_empty(cx, added) {
            mutation::queue(cx, Kind::ChildList, parent, added, MNodes::None, prev, before);
        }
        let first = match at {
            Some(p) => p.next_sibling(cx),
            None => parent.first_child(cx),
        };
        crate::subresources::inserted(cx, first, before);
        crate::modulepreload::inserted(cx, first, before);
        crate::script::inserted(cx, parent, first, before);
        return;
    }
    assert!(node.parent(cx).is_none(), "вставка узла с родителем — через insert_checked");
    let prev = if obs { prev_of(cx, parent, before) } else { None };
    adopt(cx, node, doc);
    node::insert(cx, parent, node, before);
    if obs && !suppress {
        mutation::queue(cx, Kind::ChildList, parent, added, MNodes::None, prev, before);
    }
    crate::subresources::inserted(cx, Some(node), before);
    crate::modulepreload::inserted(cx, Some(node), before);
    crate::script::inserted(cx, parent, Some(node), before);
}

/// DOM «insert» после «ensure pre-insertion validity» (Blink `CollectChildrenAndRemoveFromOldParent`
/// и `RecheckNodeInsertionStructuralPrereq`): узел сначала уходит от прежнего родителя —
/// `NotFoundError`, если обработчики событий удаления его увели; после скрипта (или при
/// `recheck` — скрипт уже был у вызывающего) условия проверяются заново. `Ok(false)` — вставки
/// не было (пустой фрагмент или узел получил родителя в обработчике: молча, как Blink).
pub(crate) fn insert_checked<'s>(
    cx: &mut Scope<'s, '_>,
    parent: Gc<'s, Node>,
    node: Gc<'s, Node>,
    before: Option<Gc<'s, Node>>,
    suppress: bool,
    recheck: bool,
) -> Fallible<bool> {
    let fragment = matches!(node.kind, NodeKind::Fragment);
    let mut recheck = recheck;
    if fragment {
        if node.first_child(cx).is_none() {
            return Ok(false);
        }
    } else if node.parent(cx).is_some() {
        removal_result(remove_node(cx, node, false))?;
        recheck = true;
    }
    if recheck {
        match recheck_targets(cx, parent, node, before) {
            Ok(true) => {}
            r => {
                // Blink забирает детей фрагмента до перепроверки.
                if fragment {
                    replace_all(cx, node, None);
                }
                return r;
            }
        }
    }
    insert_node(cx, parent, node, before, suppress);
    Ok(true)
}

/// Blink `RecheckNodeInsertionStructuralPrereq`: вставляемые узлы (дети фрагмента или `node`)
/// после скрипта. Узел, у которого снова есть родитель, не вставляется (`Ok(false)`); у
/// документа — его проверки структуры, иначе — не предок ли `parent`; затем `before` — всё ещё
/// ребёнок `parent`.
fn recheck_targets<'s>(
    cx: &mut Scope<'s, '_>,
    parent: Gc<'s, Node>,
    node: Gc<'s, Node>,
    before: Option<Gc<'s, Node>>,
) -> Fallible<bool> {
    let fragment = matches!(node.kind, NodeKind::Fragment);
    let mut cur = if fragment { node.first_child(cx) } else { Some(node) };
    while let Some(n) = cur {
        if !fragment && n.parent(cx).is_some() {
            return Ok(false);
        }
        if parent.is_document() {
            ensure_valid(cx, parent, n, before, false)?;
        } else if contains_parent(cx, n, parent) {
            return Err(hierarchy("The new child element contains the parent."));
        }
        cur = if fragment { n.next_sibling(cx) } else { None };
    }
    if before.is_some_and(|b| !b.parent(cx).is_some_and(|p| Gc::ptr_eq(p, parent))) {
        return Err(dom_err(
            "NotFoundError",
            "The node before which the new node is to be inserted is not a child of this node.",
        ));
    }
    Ok(true)
}

/// Предыдущий брат места вставки перед `before` (или последний ребёнок).
fn prev_of<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, before: Option<Gc<'s, Node>>) -> Option<Gc<'s, Node>> {
    match before {
        Some(b) => b.prev_sibling(cx),
        None => parent.last_child(cx),
    }
}

/// Заменяет всех детей `parent` узлом `node` (фрагмент разбора), без проверок.
pub(crate) fn replace_all_with_node<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, node: Gc<'s, Node>) {
    replace_all(cx, parent, Some(node));
}

/// DOM «pre-insert».
pub(crate) fn pre_insert<'s>(
    cx: &mut Scope<'s, '_>,
    node: Gc<'s, Node>,
    parent: Gc<'s, Node>,
    child: Option<Gc<'s, Node>>,
) -> Fallible<()> {
    ensure_valid(cx, parent, node, child, false)?;
    let reference = match child {
        Some(c) if Gc::ptr_eq(c, node) => node.next_sibling(cx),
        c => c,
    };
    insert_checked(cx, parent, node, reference, false, false).map(|_| ())
}

/// DOM «replace» (`replaceChild`), как Blink `ContainerNode::ReplaceChild`: узел уходит от
/// прежнего родителя (своя запись), `child` — от текущего родителя; оба удаления запускают
/// обработчики, поэтому вставка перепроверяется. Запись на `parent` — одна, и при исключении.
pub(crate) fn replace<'s>(
    cx: &mut Scope<'s, '_>,
    parent: Gc<'s, Node>,
    node: Gc<'s, Node>,
    child: Gc<'s, Node>,
) -> Fallible<()> {
    ensure_valid(cx, parent, node, Some(child), true)?;
    let reference = match child.next_sibling(cx) {
        Some(r) if Gc::ptr_eq(r, node) => node.next_sibling(cx),
        r => r,
    };
    let obs = mutation::observing();
    let prev = child.prev_sibling(cx);
    let mut recheck = false;
    if !matches!(node.kind, NodeKind::Fragment) && node.parent(cx).is_some() {
        removal_result(remove_node(cx, node, false))?;
        recheck = true;
    }
    // `child` мог уйти вместе с узлом (`replaceChild(c, c)`) или в обработчике.
    let mut removed = MNodes::None;
    let mut res = Ok(false);
    if let Some(cp) = child.parent(cx) {
        let here = Gc::ptr_eq(cp, parent);
        if here && obs {
            removed = MNodes::One(child);
        }
        res = removal_result(remove_node(cx, child, here)).map(|()| false);
        recheck = true;
    }
    // Вставляемые узлы — после удалений: их обработчики могли поменять детей фрагмента
    // (Blink собирает `targets` после `RemoveChild` старого узла).
    let added = if obs && res.is_ok() { added_nodes(cx, node) } else { MNodes::None };
    if res.is_ok() {
        res = insert_checked(cx, parent, node, reference, true, recheck);
    }
    if obs {
        let added = if matches!(res, Ok(true)) { added } else { MNodes::None };
        if !(nodes_empty(cx, added) && nodes_empty(cx, removed)) {
            mutation::queue(cx, Kind::ChildList, parent, added, removed, prev, reference);
        }
    }
    res.map(|_| ())
}

/// DOM «normalize».
pub(crate) fn normalize<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>) {
    let mut cur = next_in_tree(cx, root, root);
    while let Some(n) = cur {
        // «Exclusive Text node»: `CDATASection` не сливается (Blink `getNodeType() == kTextNode`).
        if !matches!(n.kind, NodeKind::Text) {
            cur = next_in_tree(cx, n, root);
            continue;
        }
        if n.data(cx).is_empty() {
            let nxt = next_in_tree(cx, n, root);
            remove_node(cx, n, false);
            cur = nxt;
            continue;
        }
        // Смежные Text-узлы вливаются по одному (как Blink: запись `characterData`
        // на каждое слияние), затем удаляются.
        let mut len = u32::try_from(n.data(cx).encode_utf16().count()).unwrap_or(u32::MAX);
        while let Some(x) = n.next_sibling(cx).filter(|x| matches!(x.kind, NodeKind::Text)) {
            let d = x.data(cx);
            crate::range::char_replace(cx, n, len, 0, &d);
            if let Some(doc) = crate::range::registry(cx, n) {
                crate::range::on_merge(cx, doc, n, x, len);
            }
            len += u32::try_from(d.encode_utf16().count()).unwrap_or(u32::MAX);
            remove_node(cx, x, false);
        }
        cur = next_in_tree(cx, n, root);
    }
}

/// DOM «clone a node» в документе узла (`deep` — «clone children flag»; Blink `Node::cloneNode`:
/// запасного реестра нет).
pub(crate) fn clone_node<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>, deep: bool) -> Gc<'s, Node> {
    let owner = Node::owner_document(node, cx);
    clone_into(cx, node, owner, deep, false)
}

/// Поверхностная копия узла (`owner` — документ копии; у документа — новый; `fallback` —
/// [`clone_into`]).
fn clone_shallow<'s>(
    cx: &mut Scope<'s, '_>,
    node: Gc<'s, Node>,
    owner: Option<Gc<'s, Node>>,
    fallback: bool,
) -> Gc<'s, Node> {
    match &node.kind {
        NodeKind::Document { ty } => {
            // Blink `Document::CloneDocumentWithoutChildren` + `CloneDataFromDocument`: тот же
            // URL, контекст исполнения и MIME; `<base>` не переносится.
            use untra_bindings::DocumentMethods;
            let n = Node::new(cx, NodeKind::Document { ty: *ty });
            let url = <Node as DocumentMethods<Dom>>::url(node, cx);
            let mime = <Node as DocumentMethods<Dom>>::content_type(node, cx);
            let win = node::execution_window(cx, node);
            let enc = node::document_encoding(cx, node);
            node::set_creator_window(cx, n, win);
            let rare = n.ensure_rare(cx);
            rare.doc_url.set(cx, Some(url));
            rare.mime.set(cx, Some(mime));
            rare.encoding.set(cx, Some(enc));
            n
        }
        NodeKind::Doctype { name } => {
            let n = Node::new_in(cx, owner, NodeKind::Doctype { name: name.clone() });
            let d = node.data(cx);
            n.set_data(cx, d);
            n
        }
        NodeKind::Element { name, .. } => {
            let attrs = node.with_attrs(cx, |a| a.clone());
            let n = Node::new_in(
                cx,
                owner,
                NodeKind::Element { name: name.clone(), parser_line: 0, unknown: false },
            );
            n.with_attrs(cx, |a| **a = attrs);
            crate::script::cloned(cx, node, n);
            crate::custom_elements::cloned(cx, node, n, fallback);
            crate::file_list::cloned(cx, node, n);
            crate::forms::cloned(cx, node, n);
            // Blink `CloneAttributesFrom`: «attribute change steps» каждого атрибута.
            crate::handlers::element_created(cx, n, None);
            n
        }
        NodeKind::Text | NodeKind::CData | NodeKind::Comment | NodeKind::Pi { .. } => {
            let kind = match &node.kind {
                NodeKind::Text => NodeKind::Text,
                NodeKind::CData => NodeKind::CData,
                NodeKind::Pi { target } => NodeKind::Pi { target: target.clone() },
                _ => NodeKind::Comment,
            };
            let n = Node::new_in(cx, owner, kind);
            let d = node.data(cx);
            n.set_data(cx, d);
            n
        }
        NodeKind::Fragment => Node::new_in(cx, owner, NodeKind::Fragment),
        NodeKind::Attr { name } => {
            let n = Node::new_in(cx, owner, NodeKind::Attr { name: name.clone() });
            let v = node::attr_value(cx, node);
            n.set_data(cx, v);
            n
        }
    }
}

/// DOM «clone a node» (Blink `Node::Clone`): копия узла (и поддерева при `deep`) сразу в документе
/// `owner`, обходом без рекурсии. `fallback` — «fallback registry»: элементам без реестра —
/// глобальный реестр документа `owner`. Теневой корень копируется после детей хозяина
/// (`Element::Clone`).
pub(crate) fn clone_into<'s>(
    cx: &mut Scope<'s, '_>,
    node: Gc<'s, Node>,
    owner: Option<Gc<'s, Node>>,
    deep: bool,
    fallback: bool,
) -> Gc<'s, Node> {
    let root = clone_shallow(cx, node, owner, fallback);
    if !deep {
        crate::forms::cloned_childless(cx, node, root);
        crate::shadow::clone_root(cx, node, root);
        return root;
    }
    crate::template::clone_content(cx, node, root);
    let child_owner = if root.is_document() { Some(root) } else { owner };
    let (mut src, mut dst) = (node, root);
    loop {
        if let Some(ch) = src.first_child(cx) {
            let cc = clone_shallow(cx, ch, child_owner, fallback);
            crate::template::clone_content(cx, ch, cc);
            node::insert(cx, dst, cc, None);
            (src, dst) = (ch, cc);
            continue;
        }
        loop {
            crate::shadow::clone_root(cx, src, dst);
            if Gc::ptr_eq(src, node) {
                if root.is_document() {
                    crate::subresources::document_cloned(cx, root);
                }
                return root;
            }
            let (Some(sp), Some(dp)) = (src.parent(cx), dst.parent(cx)) else {
                return root;
            };
            if let Some(sib) = src.next_sibling(cx) {
                let cc = clone_shallow(cx, sib, child_owner, fallback);
                crate::template::clone_content(cx, sib, cc);
                node::insert(cx, dp, cc, None);
                (src, dst) = (sib, cc);
                break;
            }
            (src, dst) = (sp, dp);
        }
    }
}

/// Равенство самих узлов без детей.
fn shallow_equal<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Node>, b: Gc<'s, Node>) -> bool {
    match (&a.kind, &b.kind) {
        (NodeKind::Document { .. }, NodeKind::Document { .. }) | (NodeKind::Fragment, NodeKind::Fragment) => true,
        (NodeKind::Doctype { name: x }, NodeKind::Doctype { name: y }) => {
            x == y && a.data(cx) == b.data(cx)
        }
        (NodeKind::Element { name: x, .. }, NodeKind::Element { name: y, .. }) => {
            x.ns == y.ns && x.prefix == y.prefix && x.local == y.local && {
                let aa = a.with_attrs(cx, |v| v.clone());
                let bb = b.with_attrs(cx, |v| v.clone());
                aa.len() == bb.len()
                    && aa.iter().all(|p| {
                        bb.iter().any(|q| same_name(&p.name, &q.name) && p.value == q.value)
                    })
            }
        }
        (NodeKind::Text, NodeKind::Text)
        | (NodeKind::CData, NodeKind::CData)
        | (NodeKind::Comment, NodeKind::Comment) => a.data(cx) == b.data(cx),
        (NodeKind::Pi { target: x }, NodeKind::Pi { target: y }) => x == y && a.data(cx) == b.data(cx),
        (NodeKind::Attr { name: x }, NodeKind::Attr { name: y }) => {
            same_name(x, y) && node::attr_value(cx, a) == node::attr_value(cx, b)
        }
        _ => false,
    }
}

/// DOM «equals» параллельным обходом двух деревьев без рекурсии.
pub(crate) fn is_equal<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Node>, b: Gc<'s, Node>) -> bool {
    let (mut x, mut y) = (a, b);
    loop {
        if !shallow_equal(cx, x, y) {
            return false;
        }
        match (x.first_child(cx), y.first_child(cx)) {
            (Some(p), Some(q)) => {
                (x, y) = (p, q);
                continue;
            }
            (None, None) => {}
            _ => return false,
        }
        loop {
            if Gc::ptr_eq(x, a) {
                return true;
            }
            match (x.next_sibling(cx), y.next_sibling(cx)) {
                (Some(p), Some(q)) => {
                    (x, y) = (p, q);
                    break;
                }
                (None, None) => {}
                _ => return false,
            }
            match (x.parent(cx), y.parent(cx)) {
                (Some(p), Some(q)) => (x, y) = (p, q),
                _ => return true,
            }
        }
    }
}

const DISCONNECTED: u16 = 1;
const PRECEDING: u16 = 2;
const FOLLOWING: u16 = 4;
const CONTAINS: u16 = 8;
const CONTAINED_BY: u16 = 16;
const IMPL_SPECIFIC: u16 = 32;

fn depth<'s>(cx: &mut Scope<'s, '_>, mut n: Gc<'s, Node>) -> usize {
    let mut d = 0;
    while let Some(p) = n.parent(cx) {
        d += 1;
        n = p;
    }
    d
}

/// `n1` перед `n2` в порядке дерева (один корень, ни один не предок другого).
fn tree_preceding<'s>(cx: &mut Scope<'s, '_>, n1: Gc<'s, Node>, n2: Gc<'s, Node>) -> bool {
    let (mut a, mut b) = (n1, n2);
    let (mut da, mut db) = (depth(cx, a), depth(cx, b));
    while da > db {
        a = a.parent(cx).expect("глубина");
        da -= 1;
    }
    while db > da {
        b = b.parent(cx).expect("глубина");
        db -= 1;
    }
    while let (Some(pa), Some(pb)) = (a.parent(cx), b.parent(cx)) {
        if Gc::ptr_eq(pa, pb) {
            break;
        }
        a = pa;
        b = pb;
    }
    // `a` и `b` — братья (или один из них — исходный предок).
    let mut s = a.next_sibling(cx);
    while let Some(x) = s {
        if Gc::ptr_eq(x, b) {
            return true;
        }
        s = x.next_sibling(cx);
    }
    false
}

/// DOM «compareDocumentPosition» (`this` — node2, `other` — node1).
pub(crate) fn compare_position<'s>(cx: &mut Scope<'s, '_>, this: Gc<'s, Node>, other: Gc<'s, Node>) -> u16 {
    if Gc::ptr_eq(this, other) {
        return 0;
    }
    let (mut n1, mut n2) = (Some(other), Some(this));
    let (mut attr1, mut attr2) = (None, None);
    if other.is_attr() {
        attr1 = Some(other);
        n1 = other.owner_element(cx);
    }
    if this.is_attr() {
        attr2 = Some(this);
        n2 = this.owner_element(cx);
    }
    if let (Some(a1), Some(a2), Some(x1), Some(x2)) = (attr1, attr2, n1, n2)
        && Gc::ptr_eq(x1, x2) {
            let names = x2.with_attrs(cx, |v| v.iter().map(|a| a.name.clone()).collect::<Vec<_>>());
            for nm in names {
                if matches!(&a1.kind, NodeKind::Attr { name } if same_name(name, &nm)) {
                    return IMPL_SPECIFIC | PRECEDING;
                }
                if matches!(&a2.kind, NodeKind::Attr { name } if same_name(name, &nm)) {
                    return IMPL_SPECIFIC | FOLLOWING;
                }
            }
        }
    let disconnected = |cx: &mut Scope<'s, '_>| {
        // Порядок несвязанных деревьев — по идентичности корней (адрес в куче):
        // согласован для всех узлов дерева и устойчив.
        let (ro, rt) = (root_of(cx, other), root_of(cx, this));
        let by_root = if Gc::ptr_cmp(ro, rt).is_gt() { FOLLOWING } else { PRECEDING };
        DISCONNECTED | IMPL_SPECIFIC | by_root
    };
    let (Some(n1), Some(n2)) = (n1, n2) else {
        return disconnected(cx);
    };
    if !Gc::ptr_eq(root_of(cx, n1), root_of(cx, n2)) {
        return disconnected(cx);
    }
    let same = Gc::ptr_eq(n1, n2);
    if (!same && is_inclusive_ancestor(cx, n1, n2) && attr1.is_none()) || (same && attr2.is_some()) {
        return CONTAINS | PRECEDING;
    }
    if (!same && is_inclusive_ancestor(cx, n2, n1) && attr2.is_none()) || (same && attr1.is_some()) {
        return CONTAINED_BY | FOLLOWING;
    }
    if tree_preceding(cx, n1, n2) { PRECEDING } else { FOLLOWING }
}

// --- миксины ParentNode / ChildNode ---

/// DOM «convert nodes into a node».
pub(crate) fn convert<'s>(
    cx: &mut Scope<'s, '_>,
    doc: Option<Gc<'s, Node>>,
    nodes: Nodes<'s>,
) -> Fallible<Gc<'s, Node>> {
    let mk = |cx: &mut Scope<'s, '_>, n: NodeOrString<'s, Dom>| match n {
        NodeOrString::Node(n) => n,
        NodeOrString::String(s) => {
            let t = Node::new_in(cx, doc, NodeKind::Text);
            t.set_data(cx, s);
            t
        }
    };
    let mut nodes = nodes;
    if nodes.len() == 1 {
        let n = nodes.pop().expect("один");
        return Ok(mk(cx, n));
    }
    let frag = Node::new_in(cx, doc, NodeKind::Fragment);
    for n in nodes {
        let n = mk(cx, n);
        pre_insert(cx, n, frag, None)?;
    }
    Ok(frag)
}

fn in_nodes<'s>(nodes: &Nodes<'s>, x: Gc<'s, Node>) -> bool {
    nodes
        .iter()
        .any(|n| matches!(n, NodeOrString::Node(g) if Gc::ptr_eq(*g, x)))
}

pub(crate) fn prepend<'s>(cx: &mut Scope<'s, '_>, this: Gc<'s, Node>, nodes: Nodes<'s>) -> Fallible<()> {
    let doc = doc_of(cx, this);
    let node = convert(cx, doc, nodes)?;
    let first = this.first_child(cx);
    pre_insert(cx, node, this, first)
}

pub(crate) fn append<'s>(cx: &mut Scope<'s, '_>, this: Gc<'s, Node>, nodes: Nodes<'s>) -> Fallible<()> {
    let doc = doc_of(cx, this);
    let node = convert(cx, doc, nodes)?;
    pre_insert(cx, node, this, None)
}

/// DOM `replaceChildren`, как Blink `ContainerNode::ReplaceChildren`: проверка, снятие детей
/// (с событиями выгрузки), затем `AppendChildren` — проверка заново и вставка с уходом узла от
/// прежнего родителя. Запись на `this` — одна, и при исключении.
pub(crate) fn replace_children<'s>(
    cx: &mut Scope<'s, '_>,
    this: Gc<'s, Node>,
    nodes: Nodes<'s>,
) -> Fallible<()> {
    let doc = doc_of(cx, this);
    let node = convert(cx, doc, nodes)?;
    ensure_valid(cx, this, node, None, false)?;
    let obs = mutation::observing();
    let removed = if obs { MNodes::Bag(children_bag(cx, this)) } else { MNodes::None };
    remove_children(cx, this);
    let mut added = MNodes::None;
    let mut res = ensure_valid(cx, this, node, None, false).map(|()| false);
    if res.is_ok() {
        if obs {
            added = added_nodes(cx, node);
        }
        res = insert_checked(cx, this, node, None, true, false);
    }
    if obs {
        let added = if matches!(res, Ok(true)) { added } else { MNodes::None };
        if !(nodes_empty(cx, added) && nodes_empty(cx, removed)) {
            mutation::queue(cx, Kind::ChildList, this, added, removed, None, None);
        }
    }
    res.map(|_| ())
}

pub(crate) fn before<'s>(cx: &mut Scope<'s, '_>, this: Gc<'s, Node>, nodes: Nodes<'s>) -> Fallible<()> {
    let Some(parent) = this.parent(cx) else {
        return Ok(());
    };
    let mut vp = this.prev_sibling(cx);
    while let Some(p) = vp.filter(|p| in_nodes(&nodes, *p)) {
        vp = p.prev_sibling(cx);
    }
    let doc = doc_of(cx, this);
    let node = convert(cx, doc, nodes)?;
    let reference = match vp {
        Some(p) => p.next_sibling(cx),
        None => parent.first_child(cx),
    };
    pre_insert(cx, node, parent, reference)
}

fn viable_next<'s>(cx: &mut Scope<'s, '_>, this: Gc<'s, Node>, nodes: &Nodes<'s>) -> Option<Gc<'s, Node>> {
    let mut vn = this.next_sibling(cx);
    while let Some(p) = vn.filter(|p| in_nodes(nodes, *p)) {
        vn = p.next_sibling(cx);
    }
    vn
}

pub(crate) fn after<'s>(cx: &mut Scope<'s, '_>, this: Gc<'s, Node>, nodes: Nodes<'s>) -> Fallible<()> {
    let Some(parent) = this.parent(cx) else {
        return Ok(());
    };
    let vn = viable_next(cx, this, &nodes);
    let doc = doc_of(cx, this);
    let node = convert(cx, doc, nodes)?;
    pre_insert(cx, node, parent, vn)
}

pub(crate) fn replace_with<'s>(
    cx: &mut Scope<'s, '_>,
    this: Gc<'s, Node>,
    nodes: Nodes<'s>,
) -> Fallible<()> {
    let Some(parent) = this.parent(cx) else {
        return Ok(());
    };
    let vn = viable_next(cx, this, &nodes);
    let doc = doc_of(cx, this);
    let node = convert(cx, doc, nodes)?;
    if this.parent(cx).is_some_and(|p| Gc::ptr_eq(p, parent)) {
        replace(cx, parent, node, this)
    } else {
        pre_insert(cx, node, parent, vn)
    }
}

/// DOM `ChildNode.remove()` (Blink `Node::remove`: `NotFoundError`, если обработчики увели узел).
pub(crate) fn remove<'s>(cx: &mut Scope<'s, '_>, this: Gc<'s, Node>) -> Fallible<()> {
    removal_result(remove_node(cx, this, false))
}

// --- элементы-дети ---

pub(crate) fn first_element_child<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    first_child_where(cx, n, Node::is_element)
}

pub(crate) fn last_element_child<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let mut c = n.last_child(cx);
    while let Some(ch) = c {
        if ch.is_element() {
            return Some(ch);
        }
        c = ch.prev_sibling(cx);
    }
    None
}

pub(crate) fn child_element_count<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> u32 {
    let mut k = 0u32;
    let mut c = n.first_child(cx);
    while let Some(ch) = c {
        if ch.is_element() {
            k = k.saturating_add(1);
        }
        c = ch.next_sibling(cx);
    }
    k
}

pub(crate) fn previous_element_sibling<'s>(
    cx: &mut Scope<'s, '_>,
    n: Gc<'s, Node>,
) -> Option<Gc<'s, Node>> {
    let mut c = n.prev_sibling(cx);
    while let Some(ch) = c {
        if ch.is_element() {
            return Some(ch);
        }
        c = ch.prev_sibling(cx);
    }
    None
}

pub(crate) fn next_element_sibling<'s>(
    cx: &mut Scope<'s, '_>,
    n: Gc<'s, Node>,
) -> Option<Gc<'s, Node>> {
    let mut c = n.next_sibling(cx);
    while let Some(ch) = c {
        if ch.is_element() {
            return Some(ch);
        }
        c = ch.next_sibling(cx);
    }
    None
}

/// Методы `ParentNode` (`Document`, `DocumentFragment`, `Element`).
macro_rules! parent_node_methods {
    () => {
        fn children<'s>(
            this: Gc<'s, Self>,
            cx: &mut Scope<'s, '_>,
        ) -> Gc<'s, crate::collections::HtmlCollection> {
            crate::collections::HtmlCollection::get(cx, this, crate::collections::CollKind::Children)
        }
        fn first_element_child<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
            crate::tree::first_element_child(cx, this)
        }
        fn last_element_child<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
            crate::tree::last_element_child(cx, this)
        }
        fn child_element_count<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
            crate::tree::child_element_count(cx, this)
        }
        fn prepend<'s>(
            this: Gc<'s, Self>,
            cx: &mut Scope<'s, '_>,
            nodes: crate::tree::Nodes<'s>,
        ) -> Fallible<()> {
            crate::tree::prepend(cx, this, nodes)
        }
        fn append<'s>(
            this: Gc<'s, Self>,
            cx: &mut Scope<'s, '_>,
            nodes: crate::tree::Nodes<'s>,
        ) -> Fallible<()> {
            crate::tree::append(cx, this, nodes)
        }
        fn replace_children<'s>(
            this: Gc<'s, Self>,
            cx: &mut Scope<'s, '_>,
            nodes: crate::tree::Nodes<'s>,
        ) -> Fallible<()> {
            crate::tree::replace_children(cx, this, nodes)
        }
    };
}

/// Методы `ChildNode` (`Element`, `CharacterData`, `DocumentType`).
macro_rules! child_node_methods {
    () => {
        fn before<'s>(
            this: Gc<'s, Self>,
            cx: &mut Scope<'s, '_>,
            nodes: crate::tree::Nodes<'s>,
        ) -> Fallible<()> {
            crate::tree::before(cx, this, nodes)
        }
        fn after<'s>(
            this: Gc<'s, Self>,
            cx: &mut Scope<'s, '_>,
            nodes: crate::tree::Nodes<'s>,
        ) -> Fallible<()> {
            crate::tree::after(cx, this, nodes)
        }
        fn replace_with<'s>(
            this: Gc<'s, Self>,
            cx: &mut Scope<'s, '_>,
            nodes: crate::tree::Nodes<'s>,
        ) -> Fallible<()> {
            crate::tree::replace_with(cx, this, nodes)
        }
        fn remove<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
            crate::tree::remove(cx, this)
        }
    };
}

/// `NonDocumentTypeChildNode` (`Element`, `CharacterData`).
macro_rules! sibling_element_methods {
    () => {
        fn previous_element_sibling<'s>(
            this: Gc<'s, Self>,
            cx: &mut Scope<'s, '_>,
        ) -> Option<Gc<'s, Node>> {
            crate::tree::previous_element_sibling(cx, this)
        }
        fn next_element_sibling<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
            crate::tree::next_element_sibling(cx, this)
        }
    };
}

pub(crate) use {child_node_methods, parent_node_methods, sibling_element_methods};
