//! HTML `template`: «template contents» — отдельный `DocumentFragment`, его документ —
//! «associated inert template document» документа элемента (один на документ, без окна,
//! его собственный — он сам). Разборщик кладёт детей `template` туда же
//! (`TreeSink::get_template_contents`); сериализация, `innerHTML`, клонирование и
//! «adopting steps» — по HTML. Сверено с Chrome 157 (`./x chrome`).

use crate::node::{DocType, Node, NodeKind};
use untra_js::{Gc, Scope};

/// Элемент — HTML `template`.
pub(crate) fn is_template(n: &Node) -> bool {
    n.is_html_element("template")
}

/// HTML «appropriate template contents owner document» для документа `doc`.
pub(crate) fn inert_document<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Gc<'s, Node> {
    let rare = doc.ensure_rare(cx);
    if let Some(d) = rare.template_doc.get(cx) {
        return d;
    }
    let ty = if doc.doc_type() == DocType::Html { DocType::Html } else { DocType::Plain };
    let inert = Node::new(cx, NodeKind::Document { ty });
    // Blink `Document::EnsureTemplateDocument`: контекст исполнения — документа-хозяина.
    let window = crate::node::execution_window(cx, doc);
    crate::node::set_creator_window(cx, inert, window);
    inert.ensure_rare(cx).template_doc.set(cx, Some(inert));
    rare.template_doc.set(cx, Some(inert));
    inert
}

/// «Template contents», если уже созданы.
pub(crate) fn content_if<'s>(cx: &mut Scope<'s, '_>, tpl: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    tpl.rare(cx)?.template_content.get(cx)
}

/// «Template contents» элемента (создаются первым обращением, HTML: при создании
/// элемента — ненаблюдаемо).
pub(crate) fn content<'s>(cx: &mut Scope<'s, '_>, tpl: Gc<'s, Node>) -> Gc<'s, Node> {
    if let Some(c) = content_if(cx, tpl) {
        return c;
    }
    let doc = Node::owner_document(tpl, cx).unwrap_or_else(|| Node::new(cx, NodeKind::Document { ty: DocType::Html }));
    let inert = inert_document(cx, doc);
    let frag = Node::new_in(cx, Some(inert), NodeKind::Fragment);
    tpl.ensure_rare(cx).template_content.set(cx, Some(frag));
    frag
}

/// HTML «cloning steps» `template` (с детьми): копии детей содержимого — в содержимое копии.
pub(crate) fn clone_content<'s>(cx: &mut Scope<'s, '_>, src: Gc<'s, Node>, copy: Gc<'s, Node>) {
    let Some(from) = content_if(cx, src) else { return };
    let mut c = from.first_child(cx);
    if c.is_none() {
        return;
    }
    let to = content(cx, copy);
    let owner = Node::owner_document(to, cx);
    while let Some(ch) = c {
        let cc = crate::tree::clone_into(cx, ch, owner, true, false);
        crate::node::insert(cx, to, cc, None);
        c = ch.next_sibling(cx);
    }
}

/// HTML «adopting steps» `template`: содержимое — в инертный документ нового документа.
pub(crate) fn adopt_content<'s>(cx: &mut Scope<'s, '_>, tpl: Gc<'s, Node>, doc: Gc<'s, Node>) {
    if let Some(c) = content_if(cx, tpl) {
        let inert = inert_document(cx, doc);
        crate::tree::adopt(cx, c, Some(inert));
    }
}
