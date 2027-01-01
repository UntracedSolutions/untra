//! Обходы и сведения для инспектора (CDP `DOM`, `CSS`; Blink `InspectorDOMAgent`,
//! `InspectorCSSAgent`): видят закрытые теневые корни и документы кадров любого происхождения, код
//! страницы не исполняют и обёрток в мире страницы не создают.

use crate::Dom;
use crate::collections::NodeList;
use crate::node::{self, DocType, Node, NodeKind, Quirks};
use html5ever::ns;
use untra_bindings::{DocumentMethods, NodeListMethods, NodeMethods};
use untra_js::{Gc, Scope};

/// Blink `kMaxTextSize` (inspector_dom_agent.cc:131): длиннее — обрезка и «…».
const MAX_TEXT_SIZE: usize = 10000;

/// Сведения о документе (Blink `BuildObjectForNode`, ветка `Document`).
pub struct DocumentFacts {
    /// `documentURL`.
    pub url: String,
    /// `baseURL`.
    pub base_url: String,
    /// `xmlVersion`: у HTML-документа пусто (`HTMLDocument` → `ClearXMLVersion`).
    pub xml_version: String,
    /// `compatibilityMode`: `QuirksMode`, `LimitedQuirksMode`, `NoQuirksMode`.
    pub compatibility_mode: &'static str,
}

/// Поля узла CDP `DOM.Node` без связей и номеров (Blink `InspectorDOMAgent::BuildObjectForNode`).
pub struct Facts {
    pub node_type: u16,
    pub node_name: String,
    /// `localName` элемента, у прочих — пусто.
    pub local_name: String,
    /// `nodeValue` текста, комментария, CDATA и инструкции обработки (длиннее 10000 единиц UTF-16 —
    /// обрезка и «…»), у прочих — пусто.
    pub node_value: String,
    pub is_svg: bool,
    /// Атрибуты элемента подряд: имя, значение; `None` — не элемент.
    pub attributes: Option<Vec<String>>,
    /// `xmlVersion` элемента: версия XML его документа, если не пуста.
    pub element_xml_version: Option<String>,
    pub document: Option<DocumentFacts>,
    /// `publicId`, `systemId` узла типа документа.
    pub doctype: Option<(String, String)>,
    /// `shadowRootType` теневого корня: `open`, `closed`.
    pub shadow_root_type: Option<&'static str>,
}

/// `xmlVersion` документа (Blink `Document::xmlVersion`): XML — «1.0», HTML — пусто.
fn xml_version(doc: &Node) -> String {
    if doc.doc_type() == DocType::Html { String::new() } else { "1.0".into() }
}

fn clip_text(s: String) -> String {
    let mut units = 0usize;
    for (i, c) in s.char_indices() {
        units += c.len_utf16();
        if units > MAX_TEXT_SIZE {
            let mut out = s[..i].to_string();
            out.push('\u{2026}');
            return out;
        }
    }
    s
}

/// Поля узла `n` (Blink `BuildObjectForNode` без связей).
pub fn facts<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Facts {
    let node_value = match n.kind() {
        NodeKind::Text | NodeKind::CData | NodeKind::Comment | NodeKind::Pi { .. } => clip_text(n.data(cx)),
        _ => String::new(),
    };
    let (local_name, is_svg) = match (n.kind(), n.qual_name()) {
        (NodeKind::Element { .. }, Some(q)) => (q.local.to_string(), q.ns == ns!(svg)),
        _ => (String::new(), false),
    };
    let attributes = n
        .is_element()
        .then(|| n.with_attrs(cx, |a| a.iter().flat_map(|x| [node::qname(&x.name), x.value.clone()]).collect()));
    let element_xml_version = if n.is_element() {
        Node::owner_document(n, cx).map(|d| xml_version(&d)).filter(|v| !v.is_empty())
    } else {
        None
    };
    let document = n.is_document().then(|| DocumentFacts {
        url: <Node as DocumentMethods<Dom>>::url(n, cx),
        base_url: <Node as NodeMethods<Dom>>::base_uri(n, cx),
        xml_version: xml_version(&n),
        compatibility_mode: match n.quirks(cx) {
            Quirks::Full => "QuirksMode",
            Quirks::Limited => "LimitedQuirksMode",
            Quirks::No => "NoQuirksMode",
        },
    });
    let doctype = matches!(n.kind(), NodeKind::Doctype { .. }).then(|| {
        let d = n.data(cx);
        let mut it = d.split('\0');
        (it.next().unwrap_or("").to_string(), it.next().unwrap_or("").to_string())
    });
    let shadow_root_type = n.is_shadow_root().then(|| if n.is_closed_root() { "closed" } else { "open" });
    Facts {
        node_type: node::node_type(&n),
        node_name: node::node_name(cx, n),
        local_name,
        node_value,
        is_svg,
        attributes,
        element_xml_version,
        document,
        doctype,
        shadow_root_type,
    }
}

/// Blink `Node::IsContainerNode`: элемент, документ, фрагмент (и теневой корень).
pub fn is_container(n: &Node) -> bool {
    matches!(n.kind(), NodeKind::Element { .. } | NodeKind::Document { .. } | NodeKind::Fragment)
}

/// Текстовый узел из одних пробелов (Blink `ShouldSkipNode`: `LengthWithStrippedWhiteSpace() == 0`,
/// пробел — `IsSpaceOrNewline`: U+0020, U+0009–U+000D).
pub fn is_whitespace_text<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    matches!(n.kind(), NodeKind::Text) && n.data(cx).chars().all(|c| c == ' ' || ('\u{9}'..='\u{d}').contains(&c))
}

/// Теневой корень элемента любого режима.
pub fn shadow_root<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if !el.is_element() {
        return None;
    }
    crate::shadow::root_at(cx, el)
}

/// Содержимое `template` (Blink `HTMLTemplateElement::content`; создаётся обращением — ненаблюдаемо).
pub fn template_content<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    el.is_html_element("template").then(|| crate::template::content(cx, el))
}

/// Документ кадра элемента-владельца (`iframe`, `frame`, `object`, `embed`) без проверки происхождения.
pub fn content_document<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if !el.is_element() {
        return None;
    }
    crate::frames::content_document(cx, el)
}

/// Точка `p` окна документа владельца кадра `owner` — в окне его кадра, с преобразованиями. `None` —
/// вне блока содержимого (рамка, отступ), бокса нет или преобразование необратимо.
pub fn frame_point<'s>(cx: &mut Scope<'s, '_>, owner: Gc<'s, Node>, p: (f64, f64)) -> Option<(f64, f64)> {
    crate::frame_geometry::inside(cx, owner, p)
}

/// Blink `InspectorDOMAgent::InnerParentNode`: у документа — элемент-владелец его кадра, у теневого
/// корня — хозяин, иначе родитель.
pub fn parent<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if n.is_document() {
        let w = node::window_of(cx, n)?;
        return w.frames_state(cx).and_then(|f| f.frame_element.get(cx));
    }
    if n.is_shadow_root() {
        return crate::shadow::host_of(cx, n);
    }
    n.parent(cx)
}

/// Назначенный слот узла, в том числе в закрытом корне (Blink `AssignedSlotWithoutRecalc`).
pub fn assigned_slot<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    crate::slots::assigned_slot(cx, n)
}

/// Узел в теневом дереве (Blink `Node::IsInShadowTree`).
pub fn in_shadow_tree<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    node::root_of(cx, n).is_shadow_root()
}

/// Первый назначенный слоту узел (Blink `HTMLSlotElement::AssignedNodes`, по порядку).
pub fn first_assigned<'s>(cx: &mut Scope<'s, '_>, slot: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    crate::slots::first_assigned(cx, slot)
}

/// Следующий за `n` назначенный слоту `slot` узел.
pub fn next_assigned<'s>(cx: &mut Scope<'s, '_>, slot: Gc<'s, Node>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    crate::slots::next_assigned(cx, slot, n)
}

/// `querySelector`/`querySelectorAll` от контейнера `root`: `each` — для каждого найденного в
/// порядке документа; `all` — все совпадения, иначе не больше одного. `false` — недопустимый
/// селектор.
pub fn query<'s, 'p>(
    cx: &mut Scope<'s, 'p>,
    root: Gc<'s, Node>,
    selectors: &str,
    all: bool,
    mut each: impl FnMut(&mut Scope<'s, 'p>, Gc<'s, Node>),
) -> bool {
    match crate::selectors::query(cx, root, selectors, all) {
        Err(()) => return false,
        Ok(crate::selectors::Found::First(n)) => {
            if let Some(n) = n {
                each(cx, n);
            }
        }
        Ok(crate::selectors::Found::All(list)) => {
            let len = <NodeList as NodeListMethods<Dom>>::length(list, cx);
            for i in 0..len {
                if let Some(n) = <NodeList as NodeListMethods<Dom>>::item(list, cx, i) {
                    each(cx, n);
                }
            }
        }
    }
    true
}

/// CDP `DOM.getOuterHTML` (Blink `CreateMarkup` с `kIncludeNode`, без разрешения URL):
/// `include_shadow_dom` — все теневые корни декларативными шаблонами.
pub fn outer_html<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, include_shadow_dom: bool) -> String {
    crate::element::inspector_markup(cx, n, include_shadow_dom)
}

/// Ошибка CDP `CSS.getComputedStyleForNode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComputedError {
    /// Узел — документ (у него нет документа-владельца).
    NoOwnerDocument,
    /// Не элемент и нет родительского элемента в плоском дереве.
    NoElement,
}

impl ComputedError {
    /// Текст ошибки Chrome.
    pub fn message(self) -> &'static str {
        match self {
            Self::NoOwnerDocument => "Node does not have an owner document",
            Self::NoElement => "Node is not an element and does not have a parent element",
        }
    }
}

/// CDP `CSS.getComputedStyleForNode` (Blink `InspectorCSSAgent::getComputedStyleForNode`): у
/// не-элемента — родительский элемент плоского дерева (у фрагмента — нет). Пары «имя — значение»;
/// элемент без вычисленного стиля (вне окна с профилем) — пустой список.
pub fn computed_style<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Result<Vec<(String, String)>, ComputedError> {
    if n.is_document() || Node::owner_document(n, cx).is_none() {
        return Err(ComputedError::NoOwnerDocument);
    }
    let el = if n.is_element() {
        Some(n)
    } else if matches!(n.kind(), NodeKind::Fragment) {
        None
    } else {
        crate::flat_tree::parent(cx, n).filter(|p| p.is_element())
    };
    let el = el.ok_or(ComputedError::NoElement)?;
    Ok(crate::cssom::inspector_computed(cx, el).unwrap_or_default())
}
