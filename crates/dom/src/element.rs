//! `Element` и `Attr`: атрибуты, классы, коллекции, сериализация и разбор
//! HTML (`innerHTML`, `outerHTML`, `insertAdjacentHTML`).

use crate::Dom;
use crate::collections::{CollKind, DomTokenList, HtmlCollection, NamedNodeMap};
use crate::node::{
    self, Attr, DocType, Node, NodeKind, dom_err, doc_of, node_name, ns_atom, plain_name,
    qname, same_name,
};
use html5ever::serialize::{Serialize, SerializeOpts, Serializer, TraversalScope, serialize};
use html5ever::{LocalName, Namespace, Prefix, QualName, local_name, ns};
use std::cell::RefCell;
use std::io;
use untra_bindings::{AttrMethods, ElementMethods, GetHTMLOptions};
use crate::events;
use untra_js::{AnyGc, Error, Fallible, Gc, JsObject, Scope};

/// Токены атрибута `class` (DOM «ordered set parser»).
pub(crate) fn class_tokens(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in s.split(['\t', '\n', '\x0c', '\r', ' ']).filter(|t| !t.is_empty()) {
        if !out.iter().any(|x| x == t) {
            out.push(t.to_string());
        }
    }
    out
}

fn is_ascii_ws(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' ')
}

/// Первый недопустимый знак имени элемента (DOM «valid element local name», Chrome 157):
/// первый — ASCII-буква, `:`, `_` или U+0080 и выше; после буквы — всё, кроме пробела ASCII,
/// NUL, `/`, `>`; после остальных — `[A-Za-z0-9-.:_]` и U+0080 и выше.
fn element_name_char_error(s: &str) -> Option<char> {
    let first = s.chars().next()?;
    if !(first.is_ascii_alphabetic() || first == ':' || first == '_' || (first as u32) >= 0x80) {
        return Some(first);
    }
    if first.is_ascii_alphabetic() {
        return s.chars().find(|&c| is_ascii_ws(c) || c == '\0' || c == '/' || c == '>');
    }
    // Первый знак не буква: остальные — `[A-Za-z0-9-.:_]` или U+0080 и выше.
    s.chars()
        .skip(1)
        .find(|&c| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | ':' | '_') || (c as u32) >= 0x80))
}

/// Первый недопустимый знак имени атрибута («valid attribute local name»): не пробел
/// ASCII, не NUL, `/`, `=`, `>`.
fn attr_name_char_error(s: &str) -> Option<char> {
    s.chars().find(|&c| is_ascii_ws(c) || c == '\0' || c == '/' || c == '=' || c == '>')
}

/// «Valid element local name» (`createElement`).
pub(crate) fn valid_element_name(s: &str) -> bool {
    !s.is_empty() && element_name_char_error(s).is_none()
}

/// «Valid attribute local name» (`setAttribute`, `createAttribute`, `toggleAttribute`).
pub(crate) fn valid_attr_name(s: &str) -> bool {
    !s.is_empty() && attr_name_char_error(s).is_none()
}

/// Ошибка «validate and extract».
pub(crate) enum ExtractError {
    Empty,
    InvalidChar(char),
    EmptyPrefix,
    EmptyLocal,
    Namespace,
}

impl ExtractError {
    /// Текст Chrome 157 для `createElementNS`/`setAttributeNS` (`q` — имя, `ns` — пространство).
    pub(crate) fn message(&self, q: &str, ns: Option<&str>) -> (&'static str, String) {
        match self {
            ExtractError::Empty => {
                ("InvalidCharacterError", "The qualified name provided is empty.".into())
            }
            ExtractError::InvalidChar(c) => (
                "InvalidCharacterError",
                format!("The qualified name provided ('{q}') contains the invalid character '{c}'."),
            ),
            ExtractError::EmptyPrefix => (
                "InvalidCharacterError",
                format!("The qualified name provided ('{q}') has an empty namespace prefix."),
            ),
            ExtractError::EmptyLocal => (
                "InvalidCharacterError",
                format!("The qualified name provided ('{q}') has an empty local name."),
            ),
            ExtractError::Namespace => (
                "NamespaceError",
                format!(
                    "The namespace URI provided ('{}') is not valid for the qualified name provided ('{q}').",
                    ns.unwrap_or_default()
                ),
            ),
        }
    }
}

/// DOM «validate and extract»: (пространство, префикс, локальное имя).
pub(crate) fn validate_extract(
    namespace: Option<&str>,
    q: &str,
    attribute: bool,
) -> Result<(Namespace, Option<Prefix>, LocalName), ExtractError> {
    if q.is_empty() {
        return Err(ExtractError::Empty);
    }
    // Blink `ParseQualifiedNameInternal`: префикс — до первого `:` («valid namespace prefix»);
    // `SplitQualifiedNameOnFirstColon` в Chrome 157 выключен — локальное имя до второго `:`.
    let (prefix, local) = match q.split_once(':') {
        Some((p, rest)) => {
            if p.is_empty() {
                return Err(ExtractError::EmptyPrefix);
            }
            if let Some(c) = p.chars().find(|&c| is_ascii_ws(c) || c == '\0' || c == '/' || c == '>') {
                return Err(ExtractError::InvalidChar(c));
            }
            (Some(p), rest.split(':').next().unwrap_or_default())
        }
        None => (None, q),
    };
    if local.is_empty() {
        return Err(ExtractError::EmptyLocal);
    }
    let bad = if attribute { attr_name_char_error(local) } else { element_name_char_error(local) };
    if let Some(c) = bad {
        return Err(ExtractError::InvalidChar(c));
    }
    let namespace = namespace.filter(|n| !n.is_empty());
    // Blink `HasValidNamespaceForElements`/`…ForAttributes`.
    let xmlns_name = prefix == Some("xmlns") || (prefix.is_none() && local == "xmlns");
    let bad = (prefix.is_some() && namespace.is_none())
        || (prefix == Some("xml") && namespace != Some("http://www.w3.org/XML/1998/namespace"))
        || (xmlns_name != (namespace == Some("http://www.w3.org/2000/xmlns/")));
    if bad {
        return Err(ExtractError::Namespace);
    }
    Ok((ns_atom(namespace), prefix.map(Prefix::from), LocalName::from(local)))
}

/// Blink `ShouldIgnoreAttributeCase`: HTML-элемент в HTML-документе.
pub(crate) fn ignores_attr_case<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    el.qual_name().is_some_and(|n| n.ns == ns!(html))
        && Node::owner_document(el, cx).is_none_or(|d| d.doc_type() == DocType::Html)
}

/// Имя атрибута для `getAttribute` и других: у HTML-элемента в HTML-документе — в нижнем регистре.
fn lower_for<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &str) -> String {
    if ignores_attr_case(cx, el) { name.to_ascii_lowercase() } else { name.to_string() }
}

/// Атрибут по имени `name` (Blink `AttributeCollection::FindHinted`): атрибут без префикса —
/// по локальному имени, сравнение с именем после `lower_for`; с префиксом — по `prefix:local`
/// с исходным регистром `name`.
pub(crate) fn find_attr<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &str) -> Option<usize> {
    let hint = lower_for(cx, el, name);
    el.with_attrs(cx, |a| {
        a.iter()
            .position(|x| x.name.prefix.is_none() && *x.name.local == *hint)
            .or_else(|| a.iter().position(|x| x.name.prefix.is_some() && qname(&x.name) == name))
    })
}

/// Номер атрибута по пространству и локальному имени.
pub(crate) fn find_by_ns<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    namespace: Option<&str>,
    local: &str,
) -> Option<usize> {
    let ns = ns_atom(namespace);
    el.with_attrs(cx, |a| a.iter().position(|x| x.name.ns == ns && &*x.name.local == local))
}

/// DOM «set an attribute value» / «change an attribute».
pub(crate) fn set_attr_value<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: QualName, value: String) {
    let old = el.with_attrs(cx, |a| match a.iter_mut().find(|x| same_name(&x.name, &name)) {
        Some(x) => Some(std::mem::replace(&mut x.value, value.clone())),
        None => {
            a.push(Attr { name: name.clone(), value });
            None
        }
    });
    crate::mutation::attr_changed(cx, el, &name, old);
}

/// Узел `Attr` атрибута `name` элемента (создаётся при первом обращении).
pub(crate) fn attr_node_for<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &QualName) -> Gc<'s, Node> {
    let rare = el.ensure_rare(cx);
    let mut i = 0;
    while let Some(a) = rare.attr_nodes.get(cx, i) {
        if matches!(&a.kind, NodeKind::Attr { name: n } if same_name(n, name)) {
            return a;
        }
        i += 1;
    }
    let doc = doc_of(cx, el);
    let a = Node::new_in(cx, doc, NodeKind::Attr { name: name.clone() });
    a.set_owner_element(cx, Some(el));
    rare.attr_nodes.push(cx, a);
    a
}

/// Убирает атрибут с номером `i`; существующий узел `Attr` получает его значение.
fn detach_attr<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    i: usize,
    create: bool,
    record: bool,
) -> Option<Gc<'s, Node>> {
    let removed = el.with_attrs(cx, |a| a.remove(i));
    if record {
        crate::mutation::attr_changed(cx, el, &removed.name, Some(removed.value.clone()));
    }
    let existing = match el.rare(cx) {
        Some(r) => {
            let mut k = 0;
            let mut found = None;
            while let Some(a) = r.attr_nodes.get(cx, k) {
                if matches!(&a.kind, NodeKind::Attr { name: n } if same_name(n, &removed.name)) {
                    found = Some((k, a));
                    break;
                }
                k += 1;
            }
            if let Some((k, _)) = found {
                r.attr_nodes.remove(cx, k);
            }
            found.map(|(_, a)| a)
        }
        None => None,
    };
    let node = match existing {
        Some(n) => n,
        None if create => {
            let doc = doc_of(cx, el);
            Node::new_in(cx, doc, NodeKind::Attr { name: removed.name.clone() })
        }
        None => return None,
    };
    node.set_data(cx, removed.value);
    node.set_owner_element(cx, None);
    Some(node)
}

/// Убирает атрибут `i` с записью `MutationObserver` (без создания узла `Attr`).
pub(crate) fn remove_attr_quiet<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, i: usize) {
    detach_attr(cx, el, i, false, true);
}

/// Убирает атрибут и отдаёт его узел `Attr` (создаёт при необходимости).
pub(crate) fn remove_attr_at<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, i: usize) -> Gc<'s, Node> {
    detach_attr(cx, el, i, true, true).expect("узел создан")
}

/// DOM «set an attribute» (`setAttributeNode`).
pub(crate) fn set_attribute_node<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    attr: Gc<'s, Node>,
) -> Fallible<Option<Gc<'s, Node>>> {
    if let Some(o) = attr.owner_element(cx) {
        if Gc::ptr_eq(o, el) {
            return Ok(Some(attr));
        }
        return Err(dom_err(
            "InUseAttributeError",
            "The node provided is an attribute node that is already an attribute of another Element; attribute nodes must be explicitly cloned.",
        ));
    }
    let NodeKind::Attr { name } = &attr.kind else {
        return Ok(None);
    };
    let value = attr.data(cx);
    let old = find_by_ns(cx, el, Some(&name.ns), &name.local);
    let old_node = match old {
        Some(i) => {
            let node = detach_attr(cx, el, i, true, false).expect("узел создан");
            let old_value = node.data(cx);
            el.with_attrs(cx, |a| a.insert(i, Attr { name: name.clone(), value }));
            crate::mutation::attr_changed(cx, el, name, Some(old_value));
            Some(node)
        }
        None => {
            el.with_attrs(cx, |a| a.push(Attr { name: name.clone(), value }));
            crate::mutation::attr_changed(cx, el, name, None);
            None
        }
    };
    attr.set_owner_element(cx, Some(el));
    let doc = doc_of(cx, el);
    attr.set_owner(cx, doc);
    el.ensure_rare(cx).attr_nodes.push(cx, attr);
    Ok(old_node)
}

fn invalid_attr_name(name: &str) -> Error {
    dom_err("InvalidCharacterError", format!("'{name}' is not a valid attribute name."))
}

// --- сериализация и разбор ---

struct Ser<'a, 's, 'i> {
    cx: RefCell<&'a mut Scope<'s, 'i>>,
    node: Gc<'s, Node>,
    /// Теневые корни, которые пишутся (`getHTML`); `None` — никакие (`innerHTML`, `outerHTML`).
    shadows: Option<Shadows>,
}

/// Теневые корни в разметке (Blink `ShadowRootInclusion`).
pub(crate) struct Shadows {
    /// `serializableShadowRoots`: любой корень с признаком `serializable`.
    serializable: bool,
    /// `shadowRoots`: перечисленные корни (любые).
    roots: Vec<untra_js::Root<Node>>,
    /// Blink `kIncludeAllShadowRootsForInspector`: любой корень (CDP `DOM.getOuterHTML`).
    all: bool,
}

fn template_name() -> QualName {
    QualName::new(None, ns!(html), local_name!("template"))
}

impl<'s> Ser<'_, 's, '_> {
    /// Теневой корень `el`, который пишется шаблоном (Blink `MarkupAccumulator::GetShadowTree`).
    fn shadow(&self, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
        let s = self.shadows.as_ref()?;
        let cx = &mut **self.cx.borrow_mut();
        let r = crate::shadow::root_at(cx, el)?;
        let listed = s.roots.iter().any(|x| Gc::ptr_eq(x.get(cx), r));
        (s.all || listed || (s.serializable && r.shadow & crate::shadow::SERIALIZABLE != 0)).then_some(r)
    }

    /// Открывающий тег шаблона корня `r`: атрибуты в порядке Blink `GetShadowTree`.
    fn shadow_start<S: Serializer>(&self, ser: &mut S, r: Gc<'s, Node>) -> io::Result<()> {
        use crate::shadow::{CLONABLE, DELEGATES_FOCUS, MANUAL, SERIALIZABLE};
        let target = crate::shadow::reference_target(&mut self.cx.borrow_mut(), r);
        let mode = if r.is_closed_root() { "closed" } else { "open" };
        let attrs = [
            ("shadowrootmode", mode, true),
            ("shadowrootdelegatesfocus", "", r.shadow & DELEGATES_FOCUS != 0),
            ("shadowrootserializable", "", r.shadow & SERIALIZABLE != 0),
            ("shadowrootslotassignment", "manual", r.shadow & MANUAL != 0),
            ("shadowrootclonable", "", r.shadow & CLONABLE != 0),
            ("shadowrootreferencetarget", target.as_deref().unwrap_or(""), target.is_some()),
        ];
        let attrs: Vec<(QualName, &str)> = attrs
            .iter()
            .filter(|a| a.2)
            .map(|&(n, v, _)| (QualName::new(None, ns!(), LocalName::from(n)), v))
            .collect();
        ser.start_elem(template_name(), attrs.iter().map(|(n, v)| (n, *v)))
    }

    /// Первый ребёнок `n` при входе (у `template` — его содержимого; тогда пара — в `frames`).
    fn enter(&self, n: Gc<'s, Node>, frames: &mut Vec<Frame>) -> Option<Gc<'s, Node>> {
        let k = self.kids(n)?;
        let f = k.first_child(&mut self.cx.borrow_mut())?;
        if !Gc::ptr_eq(k, n) {
            frames.push((untra_js::Root::new(n), untra_js::Root::new(k)));
        }
        Some(f)
    }

    /// Узел, чьи дети сериализуются у `n` (HTML: у `template` — его содержимое).
    fn kids(&self, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
        if crate::template::is_template(&n) {
            return crate::template::content_if(&mut self.cx.borrow_mut(), n);
        }
        Some(n)
    }

    fn children<S: Serializer>(&self, ser: &mut S, n: Gc<'s, Node>) -> io::Result<()> {
        // Blink `SerializeNodesWithNamespaces` (`ChildrenOnly`): теневой корень самого узла — тоже.
        if let Some(r) = self.shadow(n) {
            self.shadow_start(ser, r)?;
            let mut c = r.first_child(&mut self.cx.borrow_mut());
            while let Some(ch) = c {
                self.walk(ser, ch)?;
                c = ch.next_sibling(&mut self.cx.borrow_mut());
            }
            ser.end_elem(template_name())?;
        }
        let Some(n) = self.kids(n) else { return Ok(()) };
        let mut c = n.first_child(&mut self.cx.borrow_mut());
        while let Some(ch) = c {
            self.walk(ser, ch)?;
            c = ch.next_sibling(&mut self.cx.borrow_mut());
        }
        Ok(())
    }

    /// Обход поддерева `root` без рекурсии (глубина дерева и вложенность теней не ограничены
    /// стеком).
    fn walk<S: Serializer>(&self, ser: &mut S, root: Gc<'s, Node>) -> io::Result<()> {
        let mut n = root;
        let mut frames: Vec<Frame> = Vec::new();
        loop {
            // Вход в узел.
            let mut descend = false;
            match &n.kind {
                NodeKind::Element { name, .. } => {
                    let mut attrs = n.with_attrs(&mut self.cx.borrow_mut(), |a| a.clone());
                    // Blink `MarkupAccumulator`: значение `is` без атрибута `is` —
                    // атрибут первым (HTML «fragment serialisation», шаг 3.2).
                    let is_attr = QualName::new(None, ns!(), LocalName::from("is"));
                    if !attrs.iter().any(|a| a.name == is_attr)
                        && let Some(is) = crate::custom_elements::is_value(&mut self.cx.borrow_mut(), n)
                    {
                        attrs.insert(0, Attr { name: is_attr, value: is });
                    }
                    ser.start_elem(name.clone(), attrs.iter().map(|a| (&a.name, a.value.as_str())))?;
                    // Теневой корень — шаблоном перед светлыми детьми (Blink `SerializeNodesWithNamespaces`).
                    if let Some(r) = self.shadow(n) {
                        self.shadow_start(ser, r)?;
                        if let Some(f) = r.first_child(&mut self.cx.borrow_mut()) {
                            frames.push((untra_js::Root::new(n), untra_js::Root::new(r)));
                            n = f;
                            continue;
                        }
                        ser.end_elem(template_name())?;
                    }
                    if let Some(f) = self.enter(n, &mut frames) {
                        n = f;
                        continue;
                    }
                    ser.end_elem(name.clone())?;
                }
                // Blink `MarkupFormatter`: `CDATASection` в HTML — как текст.
                NodeKind::Text | NodeKind::CData => {
                    let d = n.data(&mut self.cx.borrow_mut());
                    ser.write_text(&d)?;
                }
                NodeKind::Comment => {
                    let d = n.data(&mut self.cx.borrow_mut());
                    ser.write_comment(&d)?;
                }
                // Blink `AppendProcessingInstruction`: `<?target data?>` и в HTML
                // (html5ever закрывает одним `>`, поэтому `?` — в конце данных).
                NodeKind::Pi { target } => {
                    let d = n.data(&mut self.cx.borrow_mut());
                    ser.write_processing_instruction(target, &format!("{d}?"))?;
                }
                NodeKind::Doctype { name } => ser.write_doctype(name)?,
                NodeKind::Document { .. } | NodeKind::Fragment => {
                    descend = n.first_child(&mut self.cx.borrow_mut()).is_some();
                }
                NodeKind::Attr { .. } => {}
            }
            if descend {
                n = n.first_child(&mut self.cx.borrow_mut()).expect("есть ребёнок");
                continue;
            }
            // Выход: к следующему брату, закрывая предков.
            loop {
                if Gc::ptr_eq(n, root) {
                    return Ok(());
                }
                if let Some(s) = n.next_sibling(&mut self.cx.borrow_mut()) {
                    n = s;
                    break;
                }
                let Some(mut p) = n.parent(&mut self.cx.borrow_mut()) else {
                    return Ok(());
                };
                let top = frames.last().and_then(|(el, c)| {
                    let cx = &mut **self.cx.borrow_mut();
                    Gc::ptr_eq(p, c.get(cx)).then(|| el.get(cx))
                });
                if let Some(el) = top {
                    frames.pop();
                    // Конец теневого корня: шаблон закрыт, дальше — светлые дети хозяина.
                    if p.is_shadow_root() {
                        ser.end_elem(template_name())?;
                        if let Some(f) = self.enter(el, &mut frames) {
                            n = f;
                            break;
                        }
                    }
                    p = el;
                }
                n = p;
                if let NodeKind::Element { name, .. } = &n.kind {
                    ser.end_elem(name.clone())?;
                }
            }
        }
    }
}

/// Вошли в содержимое `template` или теневой корень: (элемент, фрагмент или корень); `Root` — не
/// `Gc` в контейнере (ADR 001).
type Frame = (untra_js::Root<Node>, untra_js::Root<Node>);

impl Serialize for Ser<'_, '_, '_> {
    fn serialize<S: Serializer>(&self, ser: &mut S, scope: TraversalScope) -> io::Result<()> {
        match scope {
            TraversalScope::IncludeNode => self.walk(ser, self.node),
            TraversalScope::ChildrenOnly(_) => self.children(ser, self.node),
        }
    }
}

/// HTML «serialize»: `include` — сам узел, иначе только дети.
pub(crate) fn serialize_html<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, include: bool) -> String {
    serialize_with(cx, n, include, None)
}

/// Blink `ContainerNode::getHTML`: дети `n` и теневые корни по `options`.
pub(crate) fn get_html<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, options: &GetHTMLOptions<'s>) -> String {
    let shadows = Shadows {
        serializable: options.serializable_shadow_roots,
        roots: options.shadow_roots.iter().filter_map(|r| r.downcast::<Node>()).map(untra_js::Root::new).collect(),
        all: false,
    };
    serialize_with(cx, n, false, Some(shadows))
}

/// Blink `CreateMarkup(node, kIncludeNode, kNone, shadow_roots)` для CDP `DOM.getOuterHTML`: сам узел
/// (документ — его дети), `all_shadows` — все теневые корни шаблонами
/// (`kIncludeAllShadowRootsForInspector`), иначе ни одного. Узел XML-документа и сам XML-документ —
/// XML-сериализация (`MarkupAccumulator` по типу документа узла).
pub(crate) fn inspector_markup<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, all_shadows: bool) -> String {
    if n.is_document() && n.doc_type() != DocType::Html {
        return crate::xml::serialize_fragment(cx, n, true);
    }
    let shadows = all_shadows.then(|| Shadows { serializable: false, roots: Vec::new(), all: true });
    serialize_with(cx, n, true, shadows)
}

fn serialize_with<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, include: bool, shadows: Option<Shadows>) -> String {
    // DOM «fragment serializing algorithm»: узел XML-документа — XML-сериализация.
    if Node::owner_document(n, cx).is_some_and(|d| d.doc_type() != DocType::Html) {
        return crate::xml::serialize_fragment(cx, n, include);
    }
    let scope = if include {
        TraversalScope::IncludeNode
    } else {
        TraversalScope::ChildrenOnly(n.qual_name().cloned())
    };
    let mut out = Vec::new();
    let s = Ser { cx: RefCell::new(cx), node: n, shadows };
    let opts = SerializeOpts { traversal_scope: scope, ..SerializeOpts::default() };
    if serialize(&mut out, &s, opts).is_err() {
        return String::new();
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn modification_err(msg: &str) -> Error {
    dom_err("NoModificationAllowedError", msg)
}

const DOC_PARENT: &str = "This element's parent is a Document, which may not be modified.";

/// Фрагмент из разбора `html` в контексте `ctx` (`ctx` — элемент; у не-элемента — `body`);
/// `shadows` — с декларативными теневыми корнями (`setHTMLUnsafe`).
pub(crate) fn fragment_in<'s>(
    cx: &mut Scope<'s, '_>,
    ctx: Gc<'s, Node>,
    html: &str,
    created: crate::script::Created,
    shadows: bool,
) -> Gc<'s, Node> {
    let name = match ctx.qual_name() {
        Some(n) => n.clone(),
        None => QualName::new(None, ns!(html), local_name!("body")),
    };
    let doc = doc_of(cx, ctx);
    // Blink `ParseFragment`: разрешение запоминает документ контекста (у `template` — его
    // инертный документ); `document.open` его потом наследует.
    if let Some(d) = doc {
        let d = if crate::template::is_template(&ctx) { crate::template::inert_document(cx, d) } else { d };
        crate::parser::set_dsd_allow(cx, d, shadows);
    }
    crate::parser::parse_fragment(cx, name, doc, html, created, shadows)
}

/// Blink `Element::SetInnerHTMLInternal`: `shadows` — `setHTMLUnsafe`.
fn set_inner_html<'s>(cx: &mut Scope<'s, '_>, this: Gc<'s, Node>, value: &str, shadows: bool) {
    let frag = fragment_in(cx, this, value, crate::script::Created::Fragment, shadows);
    // HTML «innerHTML» setter: у `template` — его содержимое.
    let target = if crate::template::is_template(&this) { crate::template::content(cx, this) } else { this };
    if !Gc::ptr_eq(target, this) {
        let doc = Node::owner_document(target, cx);
        crate::tree::adopt(cx, frag, doc);
    }
    crate::tree::replace_all_with_node(cx, target, frag);
}

/// Родитель и опорный узел вставки.
type Place<'s> = (Gc<'s, Node>, Option<Gc<'s, Node>>);

/// Позиция вставки `insertAdjacent*`: родитель и опорный узел (`None` — у элемента без родителя).
fn adjacent_place<'s>(
    cx: &mut Scope<'s, '_>,
    this: Gc<'s, Node>,
    position: &str,
) -> Fallible<Option<Place<'s>>> {
    Ok(match position.to_ascii_lowercase().as_str() {
        "beforebegin" => this.parent(cx).map(|p| (p, Some(this))),
        "afterend" => this.parent(cx).map(|p| (p, this.next_sibling(cx))),
        "afterbegin" => Some((this, this.first_child(cx))),
        "beforeend" => Some((this, None)),
        _ => {
            return Err(dom_err(
                "SyntaxError",
                format!(
                    "The value provided ('{position}') is not one of 'beforeBegin', 'afterBegin', 'beforeEnd', or 'afterEnd'."
                ),
            ));
        }
    })
}

fn insert_adjacent_html<'s>(
    cx: &mut Scope<'s, '_>,
    this: Gc<'s, Node>,
    position: &str,
    text: &str,
) -> Fallible<()> {
    let place = adjacent_place(cx, this, position)?;
    let Some((parent, reference)) = place else {
        return Err(modification_err("The element has no parent."));
    };
    if parent.is_document() {
        return Err(modification_err(DOC_PARENT));
    }
    let frag = fragment_in(cx, parent, text, crate::script::Created::Fragment, false);
    crate::tree::pre_insert(cx, frag, parent, reference)
}

mod svg_shape;

impl ElementMethods<Dom> for Node {
    fn part<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, DomTokenList> {
        DomTokenList::part(cx, this)
    }

    crate::view_transition::view_transition_methods!(crate::view_transition::active_for_element);
    fn get_animations<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        options: untra_bindings::GetAnimationsOptions,
    ) -> Vec<untra_js::AnyGc<'s>> {
        crate::animations::animations(cx, this, options.subtree)
    }
    /// CSS Typed OM `computedStyleMap()` (`typed_om/map.rs`).
    fn computed_style_map<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::typed_om::StylePropertyMap> {
        crate::cssom::CssStyleDeclaration::computed_style_map(cx, this)
    }
    fn animate<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        keyframes: Option<JsObject<'s>>,
        options: Option<untra_bindings::KeyframeAnimationOptionsOrUnrestrictedDouble<'s, Dom>>,
    ) -> Fallible<Option<Gc<'s, crate::Animation>>> {
        crate::animation::animate(cx, this, keyframes, options)
    }
    /// CSSOM View §6.1 (Blink `Element::getBoundingClientRect`): после раскладки по требованию;
    /// без бокса — нули.
    fn get_bounding_client_rect<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::DomRect> {
        if let Some(r) = svg_shape::client_rect(cx, this) {
            return crate::DomRect::new(cx, true, r.unwrap_or([0.0; 4]));
        }
        let r = crate::style::element_layout(cx, this, |l, _, s, i| l.bounding_client_rect(s, i)).unwrap_or_default();
        crate::DomRect::new(cx, true, crate::geometry::rect_values(r))
    }
    /// CSSOM View §6.1 (Blink `Element::getClientRects`): без бокса — пустой список.
    fn get_client_rects<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::DomRectList> {
        if let Some(r) = svg_shape::client_rect(cx, this) {
            return crate::DomRectList::new(cx, r.as_slice());
        }
        let rects = crate::style::element_layout(cx, this, |l, _, s, i| l.client_rects(s, i)).unwrap_or_default();
        let v: Vec<[f64; 4]> = rects.into_iter().map(crate::geometry::rect_values).collect();
        crate::DomRectList::new(cx, &v)
    }
    fn set_pointer_capture<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, pointer_id: i32) -> Fallible<()> {
        crate::pointer::set_pointer_capture(cx, this, pointer_id)
    }

    fn release_pointer_capture<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, pointer_id: i32) -> Fallible<()> {
        crate::pointer::release_pointer_capture(cx, this, pointer_id)
    }

    fn has_pointer_capture<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, pointer_id: i32) -> bool {
        crate::pointer::has_pointer_capture(cx, this, pointer_id)
    }

    /// CSSOM View `checkVisibility` (Blink `Element::checkVisibility`): нет бокса — `false`;
    /// `checkVisibilityCSS`/`visibilityProperty` — вычисленная `visibility` не `visible`;
    /// `checkOpacity`/`opacityProperty` — у себя или предка `opacity: 0`. Ветки
    /// `content-visibility` пусты: свойство стилями не поддержано (замки отображения не бывают).
    fn check_visibility<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        options: untra_bindings::CheckVisibilityOptions,
    ) -> bool {
        if crate::style::element_layout(cx, this, |l, _, _, i| l.border_box(i)).flatten().is_none() {
            return false;
        }
        let Some(own) = crate::style::computed_style(cx, this) else {
            return false;
        };
        if (options.check_visibility_css || options.visibility_property)
            && own.value("visibility").as_deref() != Some("visible")
        {
            return false;
        }
        if options.check_opacity || options.opacity_property {
            let mut el = Some(this);
            while let Some(e) = el {
                if crate::style::computed_style(cx, e).is_some_and(|s| s.style().opacity() == 0.0) {
                    return false;
                }
                el = e.parent(cx).filter(|p| p.is_element());
            }
        }
        true
    }
    /// Blink `Element::clientTop`: `ClientTop().Round()`.
    fn client_top<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        crate::style::element_layout(cx, this, |l, _, _, i| l.client_position(i).top.round()).unwrap_or(0)
    }
    /// Blink `Element::clientLeft`: `ClientLeft().Round()`.
    fn client_left<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        crate::style::element_layout(cx, this, |l, _, _, i| l.client_position(i).left.round()).unwrap_or(0)
    }
    /// Blink `Element::clientWidth`: у элемента прокрутки окна — окно без полос прокрутки, иначе
    /// поле отступа; округление.
    fn client_width<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        crate::style::element_layout(cx, this, |l, t, _, i| l.client_size(t, i).width.round()).unwrap_or(0)
    }
    /// Blink `Element::clientHeight`.
    fn client_height<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        crate::style::element_layout(cx, this, |l, t, _, i| l.client_size(t, i).height.round()).unwrap_or(0)
    }
    /// Blink `Element::scrollWidth` (целые px из раскладки).
    fn scroll_width<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        crate::style::element_layout(cx, this, |l, t, _, i| l.scroll_size(t, i).width.round()).unwrap_or(0)
    }
    /// Blink `Element::scrollHeight`.
    fn scroll_height<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        crate::style::element_layout(cx, this, |l, t, _, i| l.scroll_size(t, i).height.round()).unwrap_or(0)
    }
    /// Blink `Element::scrollTop`: у элемента прокрутки окна — `scrollY`, у контейнера
    /// прокрутки — его смещение, иначе 0.
    fn scroll_top<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        crate::style::element_layout(cx, this, |l, t, s, i| f64::from(l.scroll_offset(t, s, i).y)).unwrap_or(0.0)
    }
    /// Blink `Element::setScrollTop`.
    fn set_scroll_top<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) {
        crate::node_geometry::set_element_scroll(cx, this, None, Some(value));
    }
    /// Blink `Element::scrollLeft`.
    fn scroll_left<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        crate::style::element_layout(cx, this, |l, t, s, i| f64::from(l.scroll_offset(t, s, i).x)).unwrap_or(0.0)
    }
    /// Blink `Element::setScrollLeft`.
    fn set_scroll_left<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) {
        crate::node_geometry::set_element_scroll(cx, this, Some(value), None);
    }
    /// Blink `Element::scrollIntoView`.
    fn scroll_into_view<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        arg: untra_bindings::BooleanOrScrollIntoViewOptions,
    ) -> Fallible<untra_js::JsPromise<'s>> {
        crate::node_geometry::scroll_into_view(cx, this, arg)
    }
    /// Blink `Element::scrollIntoViewIfNeeded`.
    fn scroll_into_view_if_needed<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, center_if_needed: Option<bool>) {
        crate::node_geometry::scroll_into_view_if_needed_js(cx, this, center_if_needed.unwrap_or(true));
    }
    /// `scroll(options)` — `[ImplementedAs=scrollTo]`.
    fn scroll<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        options: untra_bindings::ScrollToOptions,
    ) -> Fallible<untra_js::JsPromise<'s>> {
        <Self as ElementMethods<Dom>>::scroll_to(this, cx, options)
    }
    /// `scroll(x, y)` — `[ImplementedAs=scrollTo]`.
    fn scroll_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64, y: f64) -> Fallible<untra_js::JsPromise<'s>> {
        <Self as ElementMethods<Dom>>::scroll_to_2(this, cx, x, y)
    }
    /// Blink `Element::scrollTo(options)`: незаданная ось сохраняет смещение.
    fn scroll_to<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        options: untra_bindings::ScrollToOptions,
    ) -> Fallible<untra_js::JsPromise<'s>> {
        crate::node_geometry::set_element_scroll(cx, this, options.left, options.top);
        crate::node_geometry::scroll_promise(cx)
    }
    /// Blink `Element::scrollTo(x, y)` — `{left: x, top: y}`.
    fn scroll_to_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64, y: f64) -> Fallible<untra_js::JsPromise<'s>> {
        crate::node_geometry::set_element_scroll(cx, this, Some(x), Some(y));
        crate::node_geometry::scroll_promise(cx)
    }
    /// Blink `Element::scrollBy(options)`.
    fn scroll_by<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        options: untra_bindings::ScrollToOptions,
    ) -> Fallible<untra_js::JsPromise<'s>> {
        crate::node_geometry::scroll_element_by_delta(cx, this, options.left, options.top);
        crate::node_geometry::scroll_promise(cx)
    }
    /// Blink `Element::scrollBy(x, y)` — `{left: x, top: y}`.
    fn scroll_by_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64, y: f64) -> Fallible<untra_js::JsPromise<'s>> {
        crate::node_geometry::scroll_element_by_delta(cx, this, Some(x), Some(y));
        crate::node_geometry::scroll_promise(cx)
    }
    node::node_event_handlers!();
    crate::tree::parent_node_methods!();
    crate::selectors::query_selector_methods!();
    crate::tree::child_node_methods!();
    crate::tree::sibling_element_methods!();

    fn matches<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, selectors: String) -> Fallible<bool> {
        crate::selectors::matches(cx, this, &selectors).map_err(|()| crate::selectors::syntax_error(&selectors))
    }

    fn webkit_matches_selector<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, selectors: String) -> Fallible<bool> {
        crate::selectors::matches(cx, this, &selectors).map_err(|()| crate::selectors::syntax_error(&selectors))
    }

    fn closest<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, selectors: String) -> Fallible<Option<Gc<'s, Node>>> {
        crate::selectors::closest(cx, this, &selectors).map_err(|()| crate::selectors::syntax_error(&selectors))
    }

    fn tag_name<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        node_name(cx, this)
    }

    fn local_name<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.qual_name().map(|n| n.local.to_string()).unwrap_or_default()
    }

    fn namespace_uri<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<String> {
        this.qual_name().filter(|n| n.ns != ns!()).map(|n| n.ns.to_string())
    }

    fn prefix<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<String> {
        this.qual_name().and_then(|n| n.prefix.as_ref().map(|p| p.to_string()))
    }

    fn class_list<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, DomTokenList> {
        DomTokenList::get(cx, this)
    }

    fn attributes<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, NamedNodeMap> {
        NamedNodeMap::get(cx, this)
    }

    fn get_attribute<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Option<String> {
        let i = find_attr(cx, this, &name)?;
        this.with_attrs(cx, |a| Some(a[i].value.clone()))
    }

    fn get_attribute_ns<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        namespace_uri: Option<String>,
        local_name: String,
    ) -> Option<String> {
        let i = find_by_ns(cx, this, namespace_uri.as_deref(), &local_name)?;
        this.with_attrs(cx, |a| Some(a[i].value.clone()))
    }

    fn set_attribute<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        name: String,
        value: String,
    ) -> Fallible<()> {
        if !valid_attr_name(&name) {
            return Err(invalid_attr_name(&name));
        }
        let n = lower_for(cx, this, &name);
        match find_attr(cx, this, &name) {
            Some(i) => {
                let (nm, old) = this.with_attrs(cx, |a| {
                    let old = std::mem::replace(&mut a[i].value, value);
                    (a[i].name.clone(), old)
                });
                crate::mutation::attr_changed(cx, this, &nm, Some(old));
            }
            None => {
                let nm = plain_name(&n);
                this.with_attrs(cx, |a| a.push(Attr { name: nm.clone(), value }));
                crate::mutation::attr_changed(cx, this, &nm, None);
            }
        }
        Ok(())
    }

    fn set_attribute_ns<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        namespace_uri: Option<String>,
        name: String,
        value: String,
    ) -> Fallible<()> {
        match validate_extract(namespace_uri.as_deref(), &name, true) {
            Ok((ns, prefix, local)) => {
                set_attr_value(cx, this, QualName::new(prefix, ns, local), value);
                Ok(())
            }
            Err(ExtractError::Namespace) => Err(dom_err(
                "NamespaceError",
                format!(
                    "'{}' is an invalid namespace for attributes.",
                    namespace_uri.unwrap_or_default()
                ),
            )),
            Err(e) => {
                let (n, m) = e.message(&name, namespace_uri.as_deref());
                Err(dom_err(n, m))
            }
        }
    }

    fn remove_attribute<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) {
        if let Some(i) = find_attr(cx, this, &name) {
            detach_attr(cx, this, i, false, true);
        }
    }

    fn remove_attribute_ns<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        namespace_uri: Option<String>,
        local_name: String,
    ) {
        if let Some(i) = find_by_ns(cx, this, namespace_uri.as_deref(), &local_name) {
            detach_attr(cx, this, i, false, true);
        }
    }

    fn has_attribute<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> bool {
        find_attr(cx, this, &name).is_some()
    }

    fn has_attribute_ns<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        namespace_uri: Option<String>,
        local_name: String,
    ) -> bool {
        find_by_ns(cx, this, namespace_uri.as_deref(), &local_name).is_some()
    }

    fn toggle_attribute<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        qualified_name: String,
        force: Option<bool>,
    ) -> Fallible<bool> {
        if !valid_attr_name(&qualified_name) {
            return Err(invalid_attr_name(&qualified_name));
        }
        let n = lower_for(cx, this, &qualified_name);
        match find_attr(cx, this, &n) {
            None if force == Some(false) => Ok(false),
            None => {
                let nm = plain_name(&n);
                this.with_attrs(cx, |a| a.push(Attr { name: nm.clone(), value: String::new() }));
                crate::mutation::attr_changed(cx, this, &nm, None);
                Ok(true)
            }
            Some(_) if force == Some(true) => Ok(true),
            Some(i) => {
                detach_attr(cx, this, i, false, true);
                Ok(false)
            }
        }
    }

    fn has_attributes<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.with_attrs(cx, |a| !a.is_empty())
    }

    fn get_attribute_names<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        this.with_attrs(cx, |a| a.iter().map(|x| qname(&x.name)).collect())
    }

    fn get_attribute_node<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        name: String,
    ) -> Option<Gc<'s, Node>> {
        let i = find_attr(cx, this, &name)?;
        let q = this.with_attrs(cx, |a| a[i].name.clone());
        Some(attr_node_for(cx, this, &q))
    }

    fn get_attribute_node_ns<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        namespace_uri: Option<String>,
        local_name: String,
    ) -> Option<Gc<'s, Node>> {
        let i = find_by_ns(cx, this, namespace_uri.as_deref(), &local_name)?;
        let q = this.with_attrs(cx, |a| a[i].name.clone());
        Some(attr_node_for(cx, this, &q))
    }

    fn set_attribute_node<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        attr: Gc<'s, Node>,
    ) -> Fallible<Option<Gc<'s, Node>>> {
        set_attribute_node(cx, this, attr)
    }

    fn set_attribute_node_ns<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        attr: Gc<'s, Node>,
    ) -> Fallible<Option<Gc<'s, Node>>> {
        set_attribute_node(cx, this, attr)
    }

    fn remove_attribute_node<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        attr: Gc<'s, Node>,
    ) -> Fallible<Gc<'s, Node>> {
        if !attr.owner_element(cx).is_some_and(|o| Gc::ptr_eq(o, this)) {
            return Err(dom_err("NotFoundError", "The node provided is owned by another element."));
        }
        let NodeKind::Attr { name } = &attr.kind else {
            return Ok(attr);
        };
        match find_by_ns(cx, this, Some(&name.ns), &name.local) {
            Some(i) => Ok(remove_attr_at(cx, this, i)),
            None => Ok(attr),
        }
    }

    fn get_elements_by_tag_name<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        local_name: String,
    ) -> Gc<'s, HtmlCollection> {
        HtmlCollection::get(cx, this, CollKind::TagName(local_name))
    }

    fn get_elements_by_tag_name_ns<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        namespace_uri: Option<String>,
        local_name: String,
    ) -> Gc<'s, HtmlCollection> {
        HtmlCollection::get(cx, this, CollKind::TagNameNs { ns: namespace_uri, local: local_name })
    }

    fn get_elements_by_class_name<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        class_names: String,
    ) -> Gc<'s, HtmlCollection> {
        HtmlCollection::get(cx, this, CollKind::ClassName(class_tokens(&class_names)))
    }

    fn inner_html<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        serialize_html(cx, this, false)
    }

    fn set_inner_html<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        set_inner_html(cx, this, &value, false);
        Ok(())
    }

    /// Blink `ContainerNode::getHTML`.
    fn get_html<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, options: GetHTMLOptions<'s>) -> Fallible<String> {
        Ok(get_html(cx, this, &options))
    }

    /// Blink `Element::setHTMLUnsafe`: как `innerHTML`, но с декларативными теневыми корнями.
    fn set_html_unsafe<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, html: String) -> Fallible<()> {
        set_inner_html(cx, this, &html, true);
        Ok(())
    }

    fn attach_shadow<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        init: untra_bindings::ShadowRootInit<'s, Dom>,
    ) -> Fallible<Gc<'s, Node>> {
        crate::shadow::attach_shadow(cx, this, &init)
    }

    fn assigned_slot<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        crate::slots::open_assigned_slot(cx, this)
    }

    fn shadow_root<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        crate::shadow::open_root(cx, this)
    }

    fn outer_html<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        serialize_html(cx, this, true)
    }

    fn set_outer_html<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        let Some(parent) = this.parent(cx) else {
            return Ok(());
        };
        if parent.is_document() {
            return Err(modification_err(DOC_PARENT));
        }
        let frag = fragment_in(cx, parent, &value, crate::script::Created::Fragment, false);
        crate::tree::replace(cx, parent, frag, this)
    }

    fn insert_adjacent_element<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        where_: String,
        element: Gc<'s, Node>,
    ) -> Fallible<Option<Gc<'s, Node>>> {
        // Один тип реализации на все узлы: `Element` отличаем по виду.
        if !element.is_element() {
            return Err(Error::Type("parameter 2 is not of type 'Element'.".into()));
        }
        let Some((parent, reference)) = adjacent_place(cx, this, &where_)? else {
            return Ok(None);
        };
        crate::tree::pre_insert(cx, element, parent, reference)?;
        Ok(Some(element))
    }

    fn insert_adjacent_text<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        where_: String,
        data: String,
    ) -> Fallible<()> {
        let Some((parent, reference)) = adjacent_place(cx, this, &where_)? else {
            return Ok(());
        };
        let doc = doc_of(cx, this);
        let t = Node::new_in(cx, doc, NodeKind::Text);
        t.set_data(cx, data);
        crate::tree::pre_insert(cx, t, parent, reference)
    }

    fn insert_adjacent_html<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        position: String,
        text: String,
    ) -> Fallible<()> {
        insert_adjacent_html(cx, this, &position, &text)
    }
}

impl AttrMethods<Dom> for Node {
    fn namespace_uri<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<String> {
        match &this.kind {
            NodeKind::Attr { name } if name.ns != ns!() => Some(name.ns.to_string()),
            _ => None,
        }
    }

    fn prefix<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<String> {
        match &this.kind {
            NodeKind::Attr { name } => name.prefix.as_ref().map(|p| p.to_string()),
            _ => None,
        }
    }

    fn local_name<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        match &this.kind {
            NodeKind::Attr { name } => name.local.to_string(),
            _ => String::new(),
        }
    }

    fn name<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        node_name(cx, this)
    }

    fn value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        node::attr_value(cx, this)
    }

    fn set_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        crate::tree::set_value(cx, this, value);
        Ok(())
    }

    fn owner_element<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        Node::owner_element(&this, cx)
    }

    fn specified<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        true
    }
}

/// Хук отражённых атрибутов (ADR 026): атрибуты без пространства имён по локальному
/// имени; запись и удаление идут теми же путями, что `setAttribute`/`removeAttribute`
/// (записи `MutationObserver`).
impl untra_bindings::ContentAttributes for Node {
    fn content_attribute<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<String> {
        this.attribute(cx, name)
    }

    fn set_content_attribute<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: String) {
        set_attr_value(cx, this, plain_name(name), value);
    }

    fn remove_content_attribute<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) {
        if let Some(i) = find_by_ns(cx, this, None, name) {
            detach_attr(cx, this, i, false, true);
        }
    }

    /// HTML «encoding-parsing-and-serializing a URL» относительно документа узла.
    fn resolve_url<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, url: &str) -> Option<String> {
        crate::node::encoding_parse_url(cx, this, url).ok().map(|u| u.as_str().to_owned())
    }

    fn element_attribute<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<AnyGc<'s>> {
        crate::attr_elements::element(cx, this, name).map(Into::into)
    }

    fn set_element_attribute<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<AnyGc<'s>>) {
        crate::attr_elements::set(cx, this, name, value.map(|v| vec![v]));
    }

    fn element_array_attribute<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        name: &'static str,
    ) -> Option<Vec<AnyGc<'s>>> {
        crate::attr_elements::elements(cx, this, name)
    }

    fn set_element_array_attribute<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        name: &'static str,
        value: Option<Vec<AnyGc<'s>>>,
    ) {
        crate::attr_elements::set(cx, this, name, value);
    }
}

#[cfg(test)]
mod tests {
    use super::validate_extract;

    /// Режим атрибута (`createAttributeNS`, `setAttributeNS`): Blink `kParsingAttribute`
    /// и `HasValidNamespaceForAttributes`.
    #[test]
    fn validate_extract_attribute() {
        const XMLNS: &str = "http://www.w3.org/2000/xmlns/";
        let ok = |ns: Option<&str>, q: &str| {
            validate_extract(ns, q, true).map(|(n, p, l)| (n.to_string(), p.map(|p| p.to_string()), l.to_string())).ok()
        };
        let err = |ns: Option<&str>, q: &str| validate_extract(ns, q, true).err().map(|e| e.message(q, ns));
        assert_eq!(ok(Some("urn:a"), "p:a"), Some(("urn:a".into(), Some("p".into()), "a".into())));
        assert_eq!(ok(None, "1a"), Some((String::new(), None, "1a".into())));
        assert_eq!(ok(Some(XMLNS), "xmlns"), Some((XMLNS.into(), None, "xmlns".into())));
        assert_eq!(ok(Some(XMLNS), "xmlns:q"), Some((XMLNS.into(), Some("xmlns".into()), "q".into())));
        assert_eq!(err(None, "a=b").map(|e| e.1), Some("The qualified name provided ('a=b') contains the invalid character '='.".into()));
        assert_eq!(err(Some(""), "p:a").map(|e| e.0), Some("NamespaceError"));
        assert_eq!(err(Some("urn:a"), "xmlns").map(|e| e.0), Some("NamespaceError"));
        assert_eq!(err(Some(XMLNS), "a").map(|e| e.0), Some("NamespaceError"));
        assert_eq!(err(Some("urn:a"), "xml:a").map(|e| e.0), Some("NamespaceError"));
        assert_eq!(err(None, "").map(|e| e.0), Some("InvalidCharacterError"));
    }
}
