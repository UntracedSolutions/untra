//! HTML «named access on the Window object» и индексы окна (Blink
//! `WindowProperties::AnonymousNamedGetter`, `LocalDOMWindow::AnonymousIndexedGetter`).

use crate::collections::{CollKind, HtmlCollection, window_named_matches};
use crate::frames::content_window;
use crate::node::{DocType, Node, next_in_tree, window_of};
use crate::window::Window;
use crate::Dom;
use std::cell::Cell;
use untra_bindings::DomTypes;
use untra_js::{Gc, JsObject, Scope};

thread_local! {
    /// Узлы, пройденные [`named`] ([`named_walk_count_for_testing`]).
    static WALKED: Cell<u64> = const { Cell::new(0) };
}

/// Узлы документа, пройденные на потоке поиском именованных свойств окна.
pub fn named_walk_count_for_testing() -> u64 {
    WALKED.get()
}

/// `window[index]`: дочерний кадр номер `index` (Blink `FrameTree::ScopedChild(index)` —
/// порядок создания кадров, без кадров в теневых деревьях); у снятого окна кадров нет.
pub(crate) fn indexed<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, index: u32) -> Option<Gc<'s, Window>> {
    if w.is_closed(cx) {
        return None;
    }
    w.scoped_child(cx, index as usize)
}

/// Blink `FrameTree::ScopedChild(name)`: первый по порядку создания дочерний кадр с именем
/// навигируемого `name`, если он виден по имени: того же происхождения, что окно, или его имя
/// совпадает с атрибутом `name` элемента-владельца (HTML «document-tree child navigable
/// target name property set», шаг 5). Невидимый закрывает кадры с тем же именем дальше.
fn named_child<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, name: &str) -> Option<Gc<'s, Window>> {
    if name.is_empty() {
        return None;
    }
    let mut i = 0;
    let child = loop {
        let c = w.scoped_child(cx, i)?;
        if <Window as untra_bindings::WindowMethods<Dom>>::name(c, cx) == name {
            break c;
        }
        i += 1;
    };
    let owner_name = child
        .frames_state(cx)
        .and_then(|f| f.frame_element.get(cx))
        .and_then(|el| el.attribute(cx, "name"));
    (w.same_origin(cx, &child) || owner_name.as_deref() == Some(name)).then_some(child)
}

/// Документ окна, именованные элементы которого видны вызывающему: окно не снято, вызывающий
/// имеет к нему доступ (Blink `BindingSecurity::ShouldAllowAccessTo`: перехватчик открыт и для
/// чужого происхождения), документ — HTML (Blink `HTMLDocument`).
fn named_items_document<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Option<Gc<'s, Node>> {
    let accessing = untra_js::current_global(cx);
    if !Dom::allow_access(cx, accessing, w.into()) {
        return None;
    }
    let doc = w.document(cx);
    (window_of(cx, doc).is_some() && doc.doc_type() == DocType::Html).then_some(doc)
}

/// Именованный геттер `WindowProperties`: окно дочернего кадра; иначе один элемент
/// документа с этим `id` или `name` ([`CollKind::WindowNamed`]) — он сам, несколько — живая
/// `HTMLCollection` документа. Обёртка элемента — в realm окна (Blink `ToScriptState(window)`).
pub(crate) fn named<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, name: &str) -> Option<JsObject<'s>> {
    if w.is_closed(cx) {
        return None;
    }
    if let Some(c) = named_child(cx, w, name) {
        return Some(untra_js::to_js(cx, c));
    }
    if name.is_empty() {
        return None;
    }
    let doc = named_items_document(cx, w)?;
    // Совпадений не больше суммы: каждое — по `id` или по `name`; лишнее в ней — `iframe` и
    // элементы, у которых совпали оба.
    let [ids, names] = crate::id_map::name_counts(cx, doc, name);
    let at_most = ids + names;
    let mut first = None;
    let mut many = false;
    if names == 0 && ids <= 1 {
        if ids == 1 {
            first = crate::id_map::find(cx, doc, name);
        }
    } else {
        let mut steps = 0;
        let mut cur = next_in_tree(cx, doc, doc);
        while let Some(n) = cur {
            steps += 1;
            if window_named_matches(cx, n, name) {
                if first.is_some() {
                    many = true;
                    break;
                }
                first = Some(n);
                if at_most == 1 {
                    break;
                }
            }
            cur = next_in_tree(cx, n, doc);
        }
        WALKED.set(WALKED.get() + steps);
    }
    let first = first?;
    let realm = untra_js::to_js(cx, w);
    if many {
        let c = HtmlCollection::get(cx, doc, CollKind::WindowNamed(name.to_string()));
        return Some(untra_js::to_js_in(cx, c, realm));
    }
    Some(untra_js::to_js_in(cx, first, realm))
}

/// Имена, для которых [`named`] даёт значение, в порядке дерева по элементу, давшему имя
/// (HTML «supported property names» окна, без повторов): имя кадра у элемента-владельца, затем
/// `name` у `img`, `form`, `embed`, `object`, затем `id`.
pub(crate) fn names<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Vec<String> {
    if w.is_closed(cx) {
        return Vec::new();
    }
    let doc = w.document(cx);
    let items = named_items_document(cx, w).is_some();
    let mut out: Vec<String> = Vec::new();
    let push = |out: &mut Vec<String>, s: String| {
        if !s.is_empty() && !out.contains(&s) {
            out.push(s);
        }
    };
    let mut cur = next_in_tree(cx, doc, doc);
    while let Some(n) = cur {
        if let Some(c) = content_window(cx, n).filter(|c| c.parent_window(cx).is_some_and(|p| Gc::ptr_eq(p, w))) {
            let fname = <Window as untra_bindings::WindowMethods<Dom>>::name(c, cx);
            if named_child(cx, w, &fname).is_some_and(|f| Gc::ptr_eq(f, c)) {
                push(&mut out, fname);
            }
        }
        if items && n.is_element() {
            if ["img", "form", "embed", "object"].iter().any(|l| n.is_html_element(l))
                && let Some(v) = n.attribute(cx, "name")
            {
                push(&mut out, v);
            }
            if let Some(v) = n.attribute(cx, "id") {
                push(&mut out, v);
            }
        }
        cur = next_in_tree(cx, n, doc);
    }
    out
}
