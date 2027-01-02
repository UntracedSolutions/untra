//! `Document`, `DocumentFragment`, `DocumentType`, `CharacterData`, `Text`,
//! `Comment`: создание и поиск узлов, данные символьных узлов.

use crate::collections::{CollKind, DocKind, DomImplementation, HtmlCollection};
use crate::element::{class_tokens, valid_attr_name, valid_element_name, validate_extract};
use crate::events;
use crate::node::{
    self, Node, NodeKind, current_window, dom_err, first_child_where, hierarchy, next_in_tree,
    window_of, ABOUT_BLANK,
};
use crate::{Dom, Location, tree};
use html5ever::{LocalName, QualName, ns};
use untra_bindings::{
    BooleanOrImportNodeOptions, CharacterDataMethods, CommentMethods, DocumentFragmentMethods, DocumentMethods,
    DocumentReadyState, DocumentTypeMethods, HTMLElementMethods,
    CDATASectionMethods, TextMethods,
    VisibilityState,
};
use untra_js::{AnyGc, Error, Fallible, Gc, JsObject, Scope};

fn is_ascii_ws(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' ')
}

/// Причина `SecurityError` у `document.cookie` (Blink `Document::cookie`): песочница без
/// `allow-same-origin`, непрозрачное происхождение; `None` — доступ есть.
fn cookie_denied(cx: &Scope<'_, '_>, w: &crate::Window, url: &untra_url::Url) -> Option<&'static str> {
    if w.opaque(cx).is_some() {
        return Some("The document is sandboxed and lacks the 'allow-same-origin' flag.");
    }
    if crate::address::url_origin(url) != "null" {
        return None;
    }
    Some(if url.protocol() == "data" { "Cookies are disabled inside 'data:' URLs." } else { "Access is denied for this document." })
}

pub(crate) fn html_qual(local: &str) -> QualName {
    QualName::new(None, ns!(html), LocalName::from(local))
}

pub(crate) fn document_element<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    first_child_where(cx, doc, Node::is_element)
}

fn title_element<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let mut cur = next_in_tree(cx, doc, doc);
    while let Some(n) = cur {
        if n.is_html_element("title") {
            return Some(n);
        }
        cur = next_in_tree(cx, n, doc);
    }
    None
}

/// Элемент с `id == value` среди потомков `root` (порядок дерева).
pub(crate) fn element_by_id<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, id: &str) -> Option<Gc<'s, Node>> {
    if id.is_empty() {
        return None;
    }
    // Область дерева (документ, теневой корень) — по карте, прочие корни — обходом.
    if root.is_document() || root.is_shadow_root() {
        return crate::id_map::find(cx, root, id);
    }
    crate::id_map::walk(cx, root, id)
}

/// Цель `:target` документа (Blink `Document::CssTarget`).
pub(crate) fn css_target<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    doc.rare(cx)?.css_target.get(cx)
}

/// Фрагмент URL документа окна после разбора и при переходе по фрагменту или истории в
/// документе (Blink `FrameLoader::ProcessFragment` → `ElementFragmentAnchor::TryCreate`):
/// цель `:target` — элемент «indicated part» фрагмента или никакой. Без фрагмента и без
/// прежней цели (не SVG) — ничего. Найден узел и `should_scroll` — якорь прокрутки документа
/// (`ElementFragmentAnchor`, [`crate::style::install_anchor`]): окно прокрутится к нему при
/// раскладке.
///
/// `same_document` — переход внутри документа: найденный якорь заказывает кадр, где его исполнит раскладка
/// (Blink `LocalFrameView::ProcessUrlFragment`).
pub(crate) fn process_fragment<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, crate::Window>, should_scroll: bool, same_document: bool) {
    let doc = w.document(cx);
    let url = w.kurl(cx);
    let svg = doc.doc_type() == node::DocType::Svg;
    if !url.has_fragment_identifier() && css_target(cx, doc).is_none() && !svg {
        return;
    }
    let raw = url.fragment_identifier().unwrap_or("");
    // Директивы фрагмента (`:~:`) не входят в имя.
    let fragment = raw.find(":~:").map_or(raw, |i| &raw[..i]);
    let anchor = find_anchor(cx, doc, fragment, svg);
    let target = anchor.filter(|n| n.is_element());
    // Цель — вход `:target` вычисленных стилей (Blink `Document::SetCSSTarget` →
    // `PseudoStateChanged` прежней и новой цели, document.cc:6398-6408: грязный стиль заказывает
    // обновление жизненного цикла; якорь прокручивает после раскладки —
    // `ApplyScrollRestorationLogic` → `InvokeFragmentAnchor`, document.cc:3071): указатель
    // известен — кадр (`:hover` и события границ под ним). Та же цель стилей не меняет.
    let rare = doc.ensure_rare(cx);
    let old = rare.css_target.get(cx);
    rare.css_target.set(cx, target);
    let same = match (old, target) {
        (Some(a), Some(b)) => Gc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    };
    if !same {
        for el in old.into_iter().chain(target) {
            let dirt = node::StyleDirt::State(&[untra_style::DomState::Target]);
            let edit = node::bump_dirty(cx, node::TreeBump::Other, el, dirt);
            crate::rendering::pseudo_class_changed(cx, el, &[untra_style::DomState::Target], edit);
        }
    }
    // Blink: у SVG-документа якоря нет вне главного кадра и без цели (`TryCreate`).
    let svg_skip = svg && (target.is_none() || w.parent_window(cx).is_some());
    if should_scroll && anchor.is_some() && !svg_skip {
        crate::style::install_anchor(cx, w, target.is_some());
    }
    if same_document && anchor.is_some() && !svg_skip {
        crate::rendering::order(cx, doc);
    }
}

/// HTML «the indicated part of the document» (Blink `TreeScope::FindAnchor`): имя как есть
/// (кроме SVG), затем раскодированное UTF-8; пустой фрагмент или `top` — сам документ.
pub(crate) fn find_anchor<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, fragment: &str, svg: bool) -> Option<Gc<'s, Node>> {
    if !svg && let Some(a) = find_anchor_with_name(cx, doc, fragment) {
        return Some(a);
    }
    let name = percent_decode_utf8(fragment);
    if let Some(a) = find_anchor_with_name(cx, doc, &name) {
        return Some(a);
    }
    (fragment.is_empty() || name.eq_ignore_ascii_case("top")).then_some(doc)
}

/// Blink `TreeScope::FindAnchorWithName`: элемент по `id`, иначе первый HTML `a` с `name`
/// (в режиме причуд — и без учёта регистра ASCII).
fn find_anchor_with_name<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, name: &str) -> Option<Gc<'s, Node>> {
    if name.is_empty() {
        return None;
    }
    if let Some(e) = element_by_id(cx, doc, name) {
        return Some(e);
    }
    let quirks = doc.quirks(cx) == node::Quirks::Full;
    let mut cur = next_in_tree(cx, doc, doc);
    while let Some(n) = cur {
        if n.is_html_element("a")
            && let Some(v) = n.attribute(cx, "name")
            && (v == name || (quirks && v.eq_ignore_ascii_case(name)))
        {
            return Some(n);
        }
        cur = next_in_tree(cx, n, doc);
    }
    None
}

/// Раскодирование `%XX` с UTF-8 (Chromium `DecodeUrlMode::kUtf8`: ошибочные
/// последовательности — U+FFFD; `%` без двух шестнадцатеричных цифр остаётся).
fn percent_decode_utf8(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%'
            && let (Some(h), Some(l)) = (b.get(i + 1).and_then(|&c| hex(c)), b.get(i + 2).and_then(|&c| hex(c)))
        {
            out.push((h * 16 + l) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Документ текущего окна (для конструкторов `Text`, `Comment`, `DocumentFragment`).
pub(crate) fn current_document<'s>(cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
    let w = current_window(cx)?;
    Some(w.document(cx))
}

/// Blink `Document::ConvertLocalName`: в нижний регистр — только в HTML-документе.
fn attr_local_name(ty: node::DocType, name: &str) -> String {
    if ty == node::DocType::Html { name.to_ascii_lowercase() } else { name.to_string() }
}

impl Node {
    /// Blink `Document::createAttributeNS`: «validate and extract» в режиме атрибута
    /// (те же ошибки, что у `createElementNS`/`setAttributeNS`), `Attr` без владельца
    /// с пустым значением.
    pub(crate) fn create_attribute_ns<'s>(
        this: Gc<'s, Node>,
        cx: &mut Scope<'s, '_>,
        namespace_uri: Option<&str>,
        qualified_name: &str,
    ) -> Fallible<Gc<'s, Node>> {
        match validate_extract(namespace_uri, qualified_name, true) {
            Ok((ns, prefix, local)) => {
                let name = QualName::new(prefix, ns, local);
                Ok(Node::new_in(cx, Some(this), NodeKind::Attr { name }))
            }
            Err(e) => {
                let (n, m) = e.message(qualified_name, namespace_uri);
                Err(dom_err(n, m))
            }
        }
    }
}

/// Blink `Document::BodyAttributeValue`: атрибут элемента `body` (или `frameset`) документа.
fn body_attr<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, name: &str) -> String {
    let body = <Node as DocumentMethods<Dom>>::body(doc, cx);
    body.and_then(|b| b.attribute(cx, name)).unwrap_or_default()
}

/// Blink `Document::SetBodyAttribute`: в любой `body()` (в том числе `frameset`); то же значение не пишется.
fn set_body_attr<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, name: &str, value: String) {
    let Some(b) = <Node as DocumentMethods<Dom>>::body(doc, cx) else { return };
    if b.attribute(cx, name).as_deref() == Some(value.as_str()) {
        return;
    }
    crate::element::set_attr_value(cx, b, node::plain_name(name), value);
}

/// DOM «flatten element creation options»: значение `is` (строка-вариант — без него).
fn element_is(o: untra_bindings::ElementCreationOptionsOrString<'_, Dom>) -> Option<String> {
    match o {
        untra_bindings::ElementCreationOptionsOrString::ElementCreationOptions(d) => d.is,
        untra_bindings::ElementCreationOptionsOrString::String(_) => None,
    }
}

impl DocumentMethods<Dom> for Node {
    node::node_event_handlers!();
    crate::view_transition::view_transition_methods!(crate::view_transition::active_for_document);
    tree::parent_node_methods!();
    crate::selectors::query_selector_methods!();
    crate::storage_access::storage_access_methods!();

    /// Blink `Document::parseHTMLInternal`: новый HTML-документ окна-создателя (URL `about:blank`,
    /// MIME `text/html`), разбор без скриптов, декларативные теневые корни разрешены.
    fn static_parse_html_unsafe<'s>(cx: &mut Scope<'s, '_>, html: String) -> Fallible<Gc<'s, Node>> {
        let doc = Node::new(cx, NodeKind::Document { ty: node::DocType::Html });
        let creator = current_window(cx);
        node::set_creator_window(cx, doc, creator);
        doc.ensure_rare(cx).mime.set(cx, Some("text/html".into()));
        crate::parser::set_dsd_allow(cx, doc, true);
        crate::parser::parse_html_inert(cx, doc, html.as_bytes());
        node::set_ready(cx, doc, untra_bindings::DocumentReadyState::Complete);
        Ok(doc)
    }

    crate::cssom_sheets::adopted_methods!();

    fn style_sheets<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::cssom_sheets::StyleSheetList> {
        crate::cssom_sheets::style_sheets(cx, this)
    }

    fn body<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        let html = document_element(cx, this).filter(|e| e.is_html_element("html"))?;
        first_child_where(cx, html, |n| {
            n.is_html_element("body") || n.is_html_element("frameset")
        })
    }

    fn set_body<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        value: Option<Gc<'s, Node>>,
    ) -> Fallible<()> {
        let Some(new) = value else {
            return Err(hierarchy(
                "The 1st argument provided is either null, or an invalid HTMLElement object.",
            ));
        };
        if !(new.is_html_element("body") || new.is_html_element("frameset")) {
            return Err(hierarchy(&format!(
                "The new body element is of type '{}'. It must be either a 'BODY' or 'FRAMESET' element.",
                node::node_name(cx, new)
            )));
        }
        let old = Self::body(this, cx);
        if let Some(old) = old {
            if Gc::ptr_eq(old, new) {
                return Ok(());
            }
            let parent = old.parent(cx).expect("у body есть родитель");
            return tree::replace(cx, parent, new, old);
        }
        let Some(root) = document_element(cx, this) else {
            return Err(hierarchy("No document element exists."));
        };
        tree::pre_insert(cx, new, root, None)
    }

    fn create_element<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        local_name: String,
    ) -> Fallible<Gc<'s, Node>> {
        if !valid_element_name(&local_name) {
            return Err(dom_err(
                "InvalidCharacterError",
                format!("The tag name provided ('{local_name}') is not a valid name."),
            ));
        }
        // DOM «createElement»: HTML-документ — имя в нижнем регистре; XML — как есть,
        // пространство HTML — только у `application/xhtml+xml`.
        let name = match this.doc_type() {
            node::DocType::Html => html_qual(&local_name.to_ascii_lowercase()),
            node::DocType::Xhtml => html_qual(&local_name),
            _ => node::plain_name(&local_name),
        };
        Ok(crate::custom_elements::create_element(cx, this, name, None))
    }

    fn create_element_2<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        local_name: String,
        options: untra_bindings::ElementCreationOptionsOrString<'s, Dom>,
    ) -> Fallible<Gc<'s, Node>> {
        if !valid_element_name(&local_name) {
            return Err(dom_err(
                "InvalidCharacterError",
                format!("The tag name provided ('{local_name}') is not a valid name."),
            ));
        }
        let name = match this.doc_type() {
            node::DocType::Html => html_qual(&local_name.to_ascii_lowercase()),
            node::DocType::Xhtml => html_qual(&local_name),
            _ => node::plain_name(&local_name),
        };
        let is = element_is(options);
        Ok(crate::custom_elements::create_element(cx, this, name, is))
    }

    fn create_element_ns<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        namespace_uri: Option<String>,
        qualified_name: String,
    ) -> Fallible<Gc<'s, Node>> {
        match validate_extract(namespace_uri.as_deref(), &qualified_name, false) {
            Ok((ns, prefix, local)) => {
                let name = QualName::new(prefix, ns, local);
                Ok(crate::custom_elements::create_element(cx, this, name, None))
            }
            Err(e) => {
                let (n, m) = e.message(&qualified_name, namespace_uri.as_deref());
                Err(dom_err(n, m))
            }
        }
    }

    fn create_element_ns_2<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        namespace_uri: Option<String>,
        qualified_name: String,
        options: untra_bindings::ElementCreationOptionsOrString<'s, Dom>,
    ) -> Fallible<Gc<'s, Node>> {
        match validate_extract(namespace_uri.as_deref(), &qualified_name, false) {
            Ok((ns, prefix, local)) => {
                let name = QualName::new(prefix, ns, local);
                let is = element_is(options);
                Ok(crate::custom_elements::create_element(cx, this, name, is))
            }
            Err(e) => {
                let (n, m) = e.message(&qualified_name, namespace_uri.as_deref());
                Err(dom_err(n, m))
            }
        }
    }

    fn create_text_node<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        data: String,
    ) -> Gc<'s, Node> {
        let n = Node::new_text(cx, data);
        n.set_owner(cx, Some(this));
        n
    }

    fn create_comment<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        data: String,
    ) -> Gc<'s, Node> {
        let n = Node::new_in(cx, Some(this), NodeKind::Comment);
        n.set_data(cx, data);
        n
    }

    /// Blink `Document::Create`: пустой документ (интерфейс `Document`, `about:blank`,
    /// без окна; `contentType` — `application/xml`).
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        let doc = Node::new(cx, NodeKind::Document { ty: node::DocType::Plain });
        let creator = node::current_window(cx);
        node::set_creator_window(cx, doc, creator);
        Ok(doc)
    }

    /// Blink `Document::createCDATASection`.
    fn create_cdata_section<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        data: String,
    ) -> Fallible<Gc<'s, Node>> {
        if this.doc_type() == node::DocType::Html {
            return Err(dom_err("NotSupportedError", "This operation is not supported for HTML documents."));
        }
        if data.contains("]]>") {
            return Err(dom_err(
                "InvalidCharacterError",
                "String cannot contain ']]>' since that is the end delimiter of a CData section.",
            ));
        }
        let n = Node::new_in(cx, Some(this), NodeKind::CData);
        n.set_data(cx, data);
        Ok(n)
    }

    /// Blink `Document::createProcessingInstruction` (и в HTML-документе).
    fn create_processing_instruction<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        target: String,
        data: String,
    ) -> Fallible<Gc<'s, Node>> {
        if !crate::xml_name::is_valid_name(&target) {
            return Err(dom_err(
                "InvalidCharacterError",
                format!("The target provided ('{target}') is not a valid name."),
            ));
        }
        if data.contains("?>") {
            return Err(dom_err("InvalidCharacterError", format!("The data provided ('{data}') contains '?>'.")));
        }
        let n = Node::new_in(cx, Some(this), NodeKind::Pi { target });
        n.set_data(cx, data);
        Ok(n)
    }

    /// Blink `XPathEvaluator::createNSResolver`: сам узел.
    fn create_ns_resolver<'s>(
        _this: Gc<'s, Self>,
        _cx: &mut Scope<'s, '_>,
        node_resolver: Gc<'s, Node>,
    ) -> Gc<'s, Node> {
        node_resolver
    }

    /// Blink `DocumentXPathEvaluator::createExpression`.
    fn create_expression<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        expression: String,
        resolver: Option<JsObject<'s>>,
    ) -> Fallible<Gc<'s, crate::xpath::XPathExpression>> {
        crate::xpath::create_expression(cx, &expression, resolver)
    }

    /// Blink `DocumentXPathEvaluator::evaluate`.
    fn evaluate<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        expression: String,
        context_node: Gc<'s, Node>,
        resolver: Option<JsObject<'s>>,
        type_: u16,
        _in_result: Option<JsObject<'s>>,
    ) -> Fallible<Gc<'s, crate::xpath::XPathResult>> {
        crate::xpath::document_evaluate(cx, &expression, context_node, resolver, type_)
    }

    fn create_document_fragment<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        Node::new_in(cx, Some(this), NodeKind::Fragment)
    }

    fn create_attribute<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        local_name: String,
    ) -> Fallible<Gc<'s, Node>> {
        if !valid_attr_name(&local_name) {
            return Err(dom_err(
                "InvalidCharacterError",
                format!("The localName provided ('{local_name}') contains an invalid character."),
            ));
        }
        let name = node::plain_name(&attr_local_name(this.doc_type(), &local_name));
        Ok(Node::new_in(cx, Some(this), NodeKind::Attr { name }))
    }

    fn create_attribute_ns<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        namespace_uri: Option<String>,
        qualified_name: String,
    ) -> Fallible<Gc<'s, Node>> {
        Node::create_attribute_ns(this, cx, namespace_uri.as_deref(), &qualified_name)
    }

    fn get_element_by_id<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        element_id: String,
    ) -> Option<Gc<'s, Node>> {
        element_by_id(cx, this, &element_id)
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

    fn document_element<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        document_element(cx, this)
    }

    /// HTML «head»: первый `head` среди детей корневого `html`.
    fn head<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        let html = document_element(cx, this).filter(|e| e.is_html_element("html"))?;
        first_child_where(cx, html, |n| n.is_html_element("head"))
    }

    fn scripts<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, HtmlCollection> {
        HtmlCollection::get(cx, this, CollKind::Doc(DocKind::Scripts))
    }
    fn forms<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, HtmlCollection> {
        HtmlCollection::get(cx, this, CollKind::Doc(DocKind::Forms))
    }
    fn images<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, HtmlCollection> {
        HtmlCollection::get(cx, this, CollKind::Doc(DocKind::Images))
    }
    fn links<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, HtmlCollection> {
        HtmlCollection::get(cx, this, CollKind::Doc(DocKind::Links))
    }
    fn anchors<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, HtmlCollection> {
        HtmlCollection::get(cx, this, CollKind::Doc(DocKind::Anchors))
    }
    fn embeds<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, HtmlCollection> {
        HtmlCollection::get(cx, this, CollKind::Doc(DocKind::Embeds))
    }
    /// HTML: `plugins` — тот же список, что `embeds`.
    fn plugins<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, HtmlCollection> {
        HtmlCollection::get(cx, this, CollKind::Doc(DocKind::Embeds))
    }

    fn get_elements_by_name<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        element_name: String,
    ) -> Gc<'s, crate::collections::NodeList> {
        crate::collections::NodeList::by_name(cx, this, element_name)
    }

    /// Окно документа с браузинг-контекстом; у документа без него (`DOMParser`) — `null`.
    fn default_view<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, crate::Window>> {
        window_of(cx, this)
    }

    /// `FontFaceSource.fonts` (Blink `FontFaceSetDocument::From`).
    fn fonts<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::FontFaceSet> {
        match window_of(cx, this) {
            Some(w) => crate::font_face_set::of_window(cx, Some(w)),
            None => {
                let creator = node::execution_window(cx, this);
                crate::font_face_set::of_creator(cx, creator)
            }
        }
    }

    /// DOM «encoding»: кодировка, с которой загружен документ окна; у документа без окна —
    /// снятая (клон, ушедший навигацией документ; [`node::document_encoding`]), иначе UTF-8.
    fn character_set<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        match window_of(cx, this).and_then(|w| w.load_info().map(|i| i.0)) {
            Some(c) => c,
            None => node::document_encoding(cx, this).name().into(),
        }
    }
    fn charset<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        <Node as DocumentMethods<Dom>>::character_set(this, cx)
    }
    fn input_encoding<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        <Node as DocumentMethods<Dom>>::character_set(this, cx)
    }

    /// DOM «compatMode»: режим причуд — по doctype (его определил разборщик).
    fn compat_mode<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        match this.quirks(cx) {
            node::Quirks::Full => "BackCompat",
            _ => "CSS1Compat",
        }
        .into()
    }

    /// DOM «content type»: тип ответа документа окна, иначе по виду документа.
    fn content_type<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        match window_of(cx, this).and_then(|w| w.load_info().map(|i| i.1)) {
            Some(t) => t,
            None => match this.rare(cx).and_then(|r| r.mime.with(cx, |m| m.clone())) {
                Some(t) => t,
                None => this.doc_type().content_type().into(),
            },
        }
    }

    /// HTML «cookie» (ADR 029): геттер — хранилище окна по [`crate::Window::cookie_url`]; без окна, без
    /// хранилища и у не-http(s) — пусто; непрозрачное происхождение — `SecurityError`.
    fn cookie<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<String> {
        let Some(w) = window_of(cx, this) else { return Ok(String::new()) };
        let url = w.cookie_url(cx);
        if let Some(why) = cookie_denied(cx, &w, &url) {
            return Err(dom_err("SecurityError", format!("Failed to read the 'cookie' property from 'Document': {why}")));
        }
        Ok(match (w.cookie_store(), crate::address::to_boundary(&url)) {
            (Some(s), Some(u)) => s.cookies_for_document(&u),
            _ => String::new(),
        })
    }

    fn set_cookie<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        let Some(w) = window_of(cx, this) else { return Ok(()) };
        let url = w.cookie_url(cx);
        if let Some(why) = cookie_denied(cx, &w, &url) {
            return Err(dom_err("SecurityError", format!("Failed to set the 'cookie' property on 'Document': {why}")));
        }
        if let (Some(s), Some(u)) = (w.cookie_store(), crate::address::to_boundary(&url)) {
            s.set_from_document(&u, &value);
        }
        Ok(())
    }

    /// Страница на переднем плане (как у headed-эталона), документ без браузинг-контекста — скрыт.
    /// Скрыт и документ снимаемого кадра с `visibilitychange` выгрузки (Blink
    /// `kUnloadVisibilityChangeInProgress`).
    fn hidden<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        let w = window_of(cx, this);
        !crate::frames::page_visible(cx, w)
    }

    fn visibility_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> VisibilityState {
        let w = window_of(cx, this);
        let hidden = !crate::frames::page_visible(cx, w);
        if hidden { VisibilityState::Hidden } else { VisibilityState::Visible }
    }

    fn prerendering<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        // `Document::prerendering` = `IsPrerendering()`: пререндера у Untra нет.
        false
    }

    fn was_discarded<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        // `Document::wasDiscarded`: страницу не выгружал и не восстанавливал браузер.
        false
    }

    fn webkit_hidden<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        <Self as DocumentMethods<Dom>>::hidden(this, cx)
    }

    fn webkit_visibility_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        match <Self as DocumentMethods<Dom>>::visibility_state(this, cx) {
            VisibilityState::Hidden => "hidden",
            _ => "visible",
        }
        .into()
    }

    fn design_mode<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        crate::small_members::design_mode_name(cx, this)
    }

    fn set_design_mode<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        crate::small_members::set_design_mode(cx, this, &value);
    }

    fn fullscreen_enabled<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        crate::small_members::fullscreen_enabled(cx, this)
    }

    fn webkit_fullscreen_enabled<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        crate::small_members::fullscreen_enabled(cx, this)
    }

    // Полноэкранного режима нет: `Fullscreen::FullscreenElementForBindingFrom` — `nullptr`,
    // `fullscreen` — `false`; захвата указателя и картинки в картинке — тоже.
    fn fullscreen<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        false
    }

    fn webkit_is_full_screen<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        false
    }

    fn fullscreen_element<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        None
    }

    fn webkit_fullscreen_element<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        None
    }

    fn webkit_current_full_screen_element<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        None
    }

    fn pointer_lock_element<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        None
    }

    fn picture_in_picture_element<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        None
    }

    fn xml_encoding<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<String> {
        crate::small_members::xml_encoding(cx, this)
    }

    fn xml_version<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<String> {
        crate::small_members::xml_version(cx, this)
    }

    fn set_xml_version<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Option<String>) -> Fallible<()> {
        crate::small_members::set_xml_version(cx, this, value)
    }

    fn xml_standalone<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        crate::small_members::xml_standalone(cx, this)
    }

    fn set_xml_standalone<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: bool) -> Fallible<()> {
        crate::small_members::set_xml_standalone(cx, this, value);
        Ok(())
    }

    /// HTML «active element»: фокуса нет — `body` (или `null`, если его нет).
    fn active_element<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        crate::shadow::adjusted_focus(cx, this).or_else(|| <Node as DocumentMethods<Dom>>::body(this, cx))
    }

    /// `document.open()` (HTML «document open steps»).
    fn open<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        _type: String,
        _replace: String,
    ) -> Fallible<Option<Gc<'s, Node>>> {
        crate::parser::open(cx, this).map(Some)
    }

    /// `document.open(url, name, features)` (Blink `Document::open` с окном, `document.cc:4301`):
    /// `window.open` окна документа; в атрибуте-обработчике имя `open` — тоже оно (область `document`).
    fn open_2<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        url: String,
        name: String,
        features: String,
    ) -> Fallible<Option<Gc<'s, crate::Window>>> {
        let Some(w) = window_of(cx, this) else {
            return Err(dom_err("InvalidAccessError", "The document has no window associated."));
        };
        <crate::Window as untra_bindings::WindowMethods<Dom>>::open(w, cx, url, name, features)
    }

    /// `document.close()`.
    fn close<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Result<(), Error> {
        crate::parser::close(cx, this)
    }

    /// `document.write(...text)` (HTML «document write steps»).
    fn write<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, text: Vec<String>) -> Result<(), Error> {
        crate::parser::write(cx, this, text.concat())
    }

    /// `document.writeln(...text)`: как `write` с переводом строки в конце.
    fn writeln<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, text: Vec<String>) -> Result<(), Error> {
        let mut s = text.concat();
        s.push('\n');
        crate::parser::write(cx, this, s)
    }

    /// HTML «currentScript»: исполняемый сейчас классический скрипт документа (ставит страница).
    fn current_script<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
    ) -> Option<untra_bindings::HTMLScriptElementOrSVGScriptElement<'s, Dom>> {
        let el = this.rare(cx)?.current_script.get(cx)?;
        // Blink `HTMLScriptElement::AsV8HTMLOrSVGScriptElement`: элемент в тени — `null`.
        if crate::node::root_of(cx, el).is_shadow_root() {
            return None;
        }
        Some(if el.is_html_element("script") {
            untra_bindings::HTMLScriptElementOrSVGScriptElement::HTMLScriptElement(el)
        } else {
            untra_bindings::HTMLScriptElementOrSVGScriptElement::SVGScriptElement(el)
        })
    }

    /// HTML «has focus»: страница на переднем плане и в фокусе (как у headed-эталона Chrome 157),
    /// кадр в фокусе — кадр документа или его потомок; документ без браузинг-контекста — `false`.
    fn has_focus<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        crate::focus::is_document_focused(cx, this)
    }

    /// `dir` корневого `html`.
    fn dir<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        match document_element(cx, this).filter(|e| e.is_html_element("html")) {
            Some(e) => <Node as HTMLElementMethods<Dom>>::dir(e, cx),
            None => String::new(),
        }
    }

    fn set_dir<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        if let Some(e) = document_element(cx, this).filter(|e| e.is_html_element("html")) {
            <Node as HTMLElementMethods<Dom>>::set_dir(e, cx, value);
        }
    }

    fn fg_color<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        body_attr(cx, this, "text")
    }

    fn set_fg_color<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        set_body_attr(cx, this, "text", value);
    }

    fn link_color<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        body_attr(cx, this, "link")
    }

    fn set_link_color<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        set_body_attr(cx, this, "link", value);
    }

    fn vlink_color<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        body_attr(cx, this, "vlink")
    }

    fn set_vlink_color<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        set_body_attr(cx, this, "vlink", value);
    }

    fn alink_color<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        body_attr(cx, this, "alink")
    }

    fn set_alink_color<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        set_body_attr(cx, this, "alink", value);
    }

    fn bg_color<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        body_attr(cx, this, "bgcolor")
    }

    fn set_bg_color<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        set_body_attr(cx, this, "bgcolor", value);
    }

    /// HTML «domain» (Blink `Document::domain` — `SecurityOrigin::Domain()`, `Window::domain`): у
    /// документа без окна и у не-хостовых схем — пусто.
    fn domain<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        // Документ `DOMParser`: происхождение контекста исполнения (окна-создателя).
        let Some(w) = window_of(cx, this).or_else(|| node::execution_window(cx, this)) else {
            return String::new();
        };
        w.domain(cx)
    }

    /// Blink `Document::setDomain` (Chrome 157): проверки и тексты ошибок Blink, затем — без
    /// действия: агентский кластер по умолчанию с ключом по происхождению (`Origin-Agent-Cluster`
    /// не разбирается, `crossOriginIsolated` ложно), Blink пишет только предупреждение консоли.
    /// Схем, запрещающих ослабление (`chrome:`), в срезе нет.
    fn set_domain<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        let security = |m: String| Err(dom_err("SecurityError", m));
        let Some(w) = window_of(cx, this) else {
            return security("A browsing context is required to set a domain.".into());
        };
        if crate::frames::sandbox_of(cx, w).document_domain {
            return security("Assignment is forbidden for sandboxed iframes.".into());
        }
        // Blink `SecurityOrigin::CanonicalizeHost(raw_domain, protocol)`: у `file` —
        // `url::CanonicalizeFileHost`, у прочих схем (неособых и пустой непрозрачного
        // происхождения тоже) — `CanonicalizeSpecialHost`, не разбор непрозрачного хоста. Режимы
        // `kFileURL` и `kSpecialURL` у `DoHost` расходятся только отказом на пробел вне `file`
        // (`url::IsDisallowingSpaceCharacterInURLHostParsing`, у Chrome 157 выключено) — у всех
        // схем канонизация особого хоста.
        let Some(new_domain) = canonicalize_special_host(&value) else {
            return security(format!("'{value}' could not be parsed properly."));
        };
        if new_domain.is_empty() {
            return security(format!("'{new_domain}' is an empty domain."));
        }
        let host = if w.opaque(cx).is_some() { String::new() } else { w.origin_url(cx).host().to_owned() };
        let suffixes = w.cookie_store().cloned();
        let registrable = |h: &str| suffixes.as_ref().and_then(|s| s.registrable_domain(h)).map(|d| d.to_ascii_lowercase());
        match domain_match(&new_domain, &host, registrable) {
            DomainMatch::No => {
                let cur = <Node as DocumentMethods<Dom>>::domain(this, cx);
                security(format!("'{new_domain}' is not a suffix of '{cur}'."))
            }
            DomainMatch::PublicSuffix => security(format!("'{new_domain}' is a top-level domain.")),
            DomainMatch::Yes => Ok(()),
        }
    }

    fn doctype<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        first_child_where(cx, this, |n| matches!(n.kind, NodeKind::Doctype { .. }))
    }

    fn implementation<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, DomImplementation> {
        DomImplementation::get(cx, this)
    }

    fn feature_policy<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::FeaturePolicy> {
        crate::FeaturePolicy::get(cx, this)
    }

    /// DOM §4.9 «createEvent»: имя интерфейса без учёта регистра (таблица DOM
    /// https://dom.spec.whatwg.org/#dom-document-createevent). Имена таблицы
    /// с интерфейсами вне среза (`DragEvent`, `StorageEvent`,
    /// `BeforeUnloadEvent`, `DeviceMotionEvent`, `DeviceOrientationEvent`, `TransitionEvent`) —
    /// `NotSupportedError`, как неизвестное имя (у Chrome создаются: долг).
    fn create_event<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        interface: String,
    ) -> Fallible<Gc<'s, crate::Event>> {
        use crate::EventKind;
        let kind = match interface.to_ascii_lowercase().as_str() {
            "event" | "events" | "htmlevents" | "svgevents" => EventKind::Event,
            "customevent" => EventKind::Custom,
            "hashchangeevent" => EventKind::HashChange,
            "uievent" | "uievents" => EventKind::Ui,
            "mouseevent" | "mouseevents" => EventKind::Mouse,
            "keyboardevent" | "keyboardevents" => EventKind::Keyboard,
            "focusevent" => EventKind::Focus,
            "compositionevent" => EventKind::Composition,
            "textevent" => EventKind::Text,
            "messageevent" => EventKind::Message,
            // Blink `Document::createEvent`: контекст — realm вызова, не документ.
            "touchevent" if crate::node::current_window(cx).is_some_and(|w| w.touch_detection()) => EventKind::Touch,
            _ => {
                return Err(dom_err(
                    "NotSupportedError",
                    format!("The provided event type ('{interface}') is invalid."),
                ));
            }
        };
        Ok(crate::Event::new_uninitialized(cx, kind))
    }

    fn create_range<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::Range> {
        crate::range::create_range(cx, this)
    }

    fn scrolling_element<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        crate::node_geometry::scrolling_element(cx, this)
    }

    fn element_from_point<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64, y: f64) -> Option<Gc<'s, Node>> {
        crate::node_geometry::element_from_point(cx, this, x, y)
    }

    fn elements_from_point<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64, y: f64) -> Vec<AnyGc<'s>> {
        crate::node_geometry::elements_from_point(cx, this, x, y)
    }

    fn get_animations<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<AnyGc<'s>> {
        crate::animations::animations(cx, this, true)
    }

    /// Blink `Document::Timeline`.
    fn timeline<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::DocumentTimeline> {
        crate::animation::timeline::default_timeline(cx, this)
    }

    /// Blink `TreeScope::GetSelection`: выделение документа; без браузинг-контекста — `null`.
    fn get_selection<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, crate::Selection>> {
        crate::selection::of_document(cx, this)
    }

    fn create_tree_walker<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        root: Gc<'s, Node>,
        what_to_show: u32,
        filter: Option<JsObject<'s>>,
    ) -> Gc<'s, crate::TreeWalker> {
        crate::TreeWalker::create(cx, root, what_to_show, filter)
    }

    fn create_node_iterator<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        root: Gc<'s, Node>,
        what_to_show: u32,
        filter: Option<JsObject<'s>>,
    ) -> Gc<'s, crate::NodeIterator> {
        crate::NodeIterator::create(cx, root, what_to_show, filter)
    }

    /// DOM «importNode» (Blink `Document::importNode`): копия узла создаётся сразу в этом документе,
    /// элементам без реестра — реестр документа.
    fn import_node<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        node: Gc<'s, Node>,
        options: BooleanOrImportNodeOptions<'s, Dom>,
    ) -> Fallible<Gc<'s, Node>> {
        let window = node::window_of(cx, this);
        let deep = match options {
            BooleanOrImportNodeOptions::Boolean(b) => b,
            BooleanOrImportNodeOptions::ImportNodeOptions(o) => {
                // Скоупов нет (ADR 100): любой переданный реестр — глобальный своего окна.
                if let Some(r) = o.custom_element_registry
                    && !window.and_then(|w| w.custom_elements.get(cx)).is_some_and(|own| Gc::ptr_eq(own, r))
                {
                    return Err(dom_err(
                        "NotSupportedError",
                        "The registry provided is a global registry from another document.",
                    ));
                }
                !o.self_only
            }
        };
        if node.is_document() {
            return Err(dom_err(
                "NotSupportedError",
                "The node provided is a document, which may not be imported.",
            ));
        }
        if node.is_shadow_root() {
            return Err(dom_err("NotSupportedError", "The node provided is a shadow root, which may not be imported."));
        }
        Ok(tree::clone_into(cx, node, Some(this), deep, window.is_some()))
    }

    /// DOM «adopt»: узел переходит в этот документ.
    fn adopt_node<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        node: Gc<'s, Node>,
    ) -> Fallible<Gc<'s, Node>> {
        if node.is_document() {
            return Err(dom_err(
                "NotSupportedError",
                "The node provided is of type '#document', which may not be adopted.",
            ));
        }
        if node.is_shadow_root() {
            return Err(dom_err("HierarchyRequestError", "The node provided is a shadow root, which may not be adopted."));
        }
        if let Some(el) = node.owner_element(cx)
            && let NodeKind::Attr { name } = &node.kind
                && let Some(i) = crate::element::find_by_ns(cx, el, Some(&name.ns), &name.local) {
                    crate::element::remove_attr_at(cx, el, i);
                }
        // Blink `Document::adoptNode`: `RemoveChild` бросает, если обработчики увели узел.
        tree::removal_result(tree::remove_node(cx, node, false))?;
        tree::adopt(cx, node, Some(this));
        Ok(node)
    }

    fn ready_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> DocumentReadyState {
        this.ready(cx)
    }

    /// DOM «document's URL».
    fn url<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        match window_of(cx, this) {
            Some(w) => w.kurl(cx).as_str().to_owned(),
            None => node::document_own_url(cx, this).unwrap_or_else(|| ABOUT_BLANK.into()),
        }
    }

    fn document_uri<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        <Node as DocumentMethods<Dom>>::url(this, cx)
    }

    /// `Location` окна документа; у документа без окна — `null`.
    fn location<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Location>> {
        window_of(cx, this).map(|w| crate::Window::location(w, cx))
    }

    /// Реферер загрузки документа — у окна; у документа без окна — пусто.
    fn referrer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        window_of(cx, this).and_then(|w| w.referrer(cx)).unwrap_or_default()
    }

    fn title<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        let Some(t) = title_element(cx, this) else {
            return String::new();
        };
        let raw = node::child_text_content(cx, t);
        raw.split(is_ascii_ws)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn set_title<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        let Some(root) = document_element(cx, this) else {
            return;
        };
        let title = match title_element(cx, this) {
            Some(t) => t,
            None => {
                let head = first_child_where(cx, root, |n| n.is_html_element("head"));
                let Some(head) = head.filter(|_| root.is_html_element("html")) else {
                    return;
                };
                let t = Node::new_element(cx, html_qual("title"), Vec::new());
                t.set_owner(cx, Some(this));
                node::insert(cx, head, t, None);
                t
            }
        };
        tree::replace_all_with_text(cx, title, value);
    }
}


impl DocumentFragmentMethods<Dom> for Node {
    tree::parent_node_methods!();
    crate::selectors::query_selector_methods!();

    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        let doc = current_document(cx);
        Ok(Node::new_in(cx, doc, NodeKind::Fragment))
    }

    fn get_element_by_id<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        element_id: String,
    ) -> Option<Gc<'s, Node>> {
        element_by_id(cx, this, &element_id)
    }
}

impl DocumentTypeMethods<Dom> for Node {
    tree::child_node_methods!();

    fn name<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        match &this.kind {
            NodeKind::Doctype { name } => name.clone(),
            _ => String::new(),
        }
    }

    fn public_id<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.data(cx).split('\0').next().unwrap_or("").to_string()
    }

    fn system_id<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.data(cx).split('\0').nth(1).unwrap_or("").to_string()
    }
}

// --- CharacterData ---

fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn from_utf16(v: &[u16]) -> String {
    String::from_utf16_lossy(v)
}

fn index_err(offset: u32, len: usize) -> untra_js::Error {
    dom_err(
        "IndexSizeError",
        format!("The offset {offset} is greater than the node's length ({len})."),
    )
}

/// DOM «replace data»: смещения в кодовых единицах UTF-16.
fn replace_data<'s>(
    cx: &mut Scope<'s, '_>,
    this: Gc<'s, Node>,
    offset: u32,
    count: u32,
    data: &str,
) -> Fallible<()> {
    let len = this.data(cx).encode_utf16().count();
    if offset as usize > len {
        return Err(index_err(offset, len));
    }
    crate::range::char_replace(cx, this, offset, count, data);
    Ok(())
}

/// DOM «split a Text node».
pub(crate) fn split_text<'s>(cx: &mut Scope<'s, '_>, this: Gc<'s, Node>, offset: u32) -> Fallible<Gc<'s, Node>> {
    let cur = utf16(&this.data(cx));
    if offset as usize > cur.len() {
        return Err(dom_err(
            "IndexSizeError",
            format!("The offset {offset} is larger than the Text node's length."),
        ));
    }
    let tail = from_utf16(&cur[offset as usize..]);
    let doc = node::doc_of(cx, this);
    // Blink `Text::CloneWithData`: у `CDATASection` — `CDATASection`.
    let kind = if matches!(this.kind, NodeKind::CData) { NodeKind::CData } else { NodeKind::Text };
    let n = Node::new_in(cx, doc, kind);
    n.set_data(cx, tail);
    // Как Blink: запись об усечении данных идёт до записи о вставке нового узла.
    let full = this.data(cx);
    crate::mutation::data_changed(cx, this, full);
    if let Some(p) = this.parent(cx) {
        let next = this.next_sibling(cx);
        tree::insert_node(cx, p, n, next, false);
        if let Some(d) = crate::range::registry(cx, this) {
            crate::range::on_split(cx, d, this, n, offset, p);
        }
    }
    crate::range::char_replace_with(cx, this, offset, u32::MAX, "", false);
    Ok(n)
}

impl CharacterDataMethods<Dom> for Node {
    tree::child_node_methods!();
    tree::sibling_element_methods!();

    fn data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        Node::data(&this, cx)
    }

    fn set_data_<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        crate::range::char_replace(cx, this, 0, u32::MAX, &value);
    }

    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        u32::try_from(this.data(cx).encode_utf16().count()).unwrap_or(u32::MAX)
    }

    fn substring_data<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        offset: u32,
        count: u32,
    ) -> Fallible<String> {
        let cur = utf16(&this.data(cx));
        let len = cur.len();
        if offset as usize > len {
            return Err(index_err(offset, len));
        }
        let start = offset as usize;
        let end = start.saturating_add(count as usize).min(len);
        Ok(from_utf16(&cur[start..end]))
    }

    fn append_data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, data: String) {
        crate::range::char_replace(cx, this, u32::MAX, 0, &data);
    }

    fn insert_data<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        offset: u32,
        data: String,
    ) -> Fallible<()> {
        replace_data(cx, this, offset, 0, &data)
    }

    fn delete_data<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        offset: u32,
        count: u32,
    ) -> Fallible<()> {
        replace_data(cx, this, offset, count, "")
    }

    fn replace_data<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        offset: u32,
        count: u32,
        data: String,
    ) -> Fallible<()> {
        replace_data(cx, this, offset, count, &data)
    }
}

impl TextMethods<Dom> for Node {
    fn assigned_slot<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        crate::slots::open_assigned_slot(cx, this)
    }

    fn constructor<'s>(cx: &mut Scope<'s, '_>, data: String) -> Fallible<Gc<'s, Self>> {
        let doc = current_document(cx);
        let n = Node::new_in(cx, doc, NodeKind::Text);
        n.set_data(cx, data);
        Ok(n)
    }

    fn split_text<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        offset: u32,
    ) -> Fallible<Gc<'s, Node>> {
        split_text(cx, this, offset)
    }

    fn whole_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        let mut first = this;
        while let Some(p) = first.prev_sibling(cx).filter(|p| p.is_text()) {
            first = p;
        }
        let mut s = String::new();
        let mut cur = Some(first);
        while let Some(t) = cur.filter(|t| t.is_text()) {
            s.push_str(&t.data(cx));
            cur = t.next_sibling(cx);
        }
        s
    }
}

impl CDATASectionMethods<Dom> for Node {}

impl CommentMethods<Dom> for Node {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, data: String) -> Fallible<Gc<'s, Self>> {
        let doc = current_document(cx);
        let n = Node::new_in(cx, doc, NodeKind::Comment);
        n.set_data(cx, data);
        Ok(n)
    }
}

/// Blink `SecurityOrigin::CanonicalizeSpecialHost`: хост как у особой схемы (строчный, IDN в
/// punycode, IPv4 и IPv6 канонически) или `None` — не разобрался. Канонизация — разбором URL
/// `http://<хост>/` в `untra-url`; знаки, которые там отделили бы хост (путь, запрос, фрагмент,
/// пользователь, порт) или были бы срезаны до разбора (C0 и пробел по краям, табуляция и перевод
/// строки), в хосте запрещены и у Chromium — сразу отказ.
fn canonicalize_special_host(value: &str) -> Option<String> {
    if value.is_empty() {
        return Some(String::new());
    }
    let ipv6 = value.starts_with('[') && value.ends_with(']');
    let delimiter = |c: char| matches!(c, '/' | '\\' | '?' | '#' | '@' | '\t' | '\n' | '\r') || (c == ':' && !ipv6);
    let edge = |c: Option<char>| c.is_some_and(|c| c <= ' ');
    if value.chars().any(delimiter) || edge(value.chars().next()) || edge(value.chars().next_back()) {
        return None;
    }
    let url = untra_url::Url::parse(&format!("http://{value}/"));
    url.is_valid().then(|| url.host().to_owned())
}

/// Исход Blink `OriginAccessEntry::MatchesOrigin` (`kAllowSubdomains`).
#[derive(Debug, PartialEq, Eq)]
enum DomainMatch {
    No,
    PublicSuffix,
    Yes,
}

/// Blink `OriginAccessEntry(new_origin, kAllowSubdomains).MatchesOrigin(origin)`: `domain` — тот
/// же хост `host` происхождения или его надомен (у IP — только тот же); затем общий суффикс
/// (`PermissiveGetHostRegistry` с частными реестрами): `domain` сам суффикс или короче суффикса
/// `host`. `registrable` — регистрируемый домен по реестру сети (`None` — публичный суффикс или
/// безточечное имя).
fn domain_match(domain: &str, host: &str, registrable: impl Fn(&str) -> Option<String>) -> DomainMatch {
    if domain == host {
        return DomainMatch::Yes;
    }
    let is_ip = |h: &str| h.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(h).parse::<std::net::IpAddr>().is_ok();
    if is_ip(domain) || !is_subdomain_of(host, domain) {
        return DomainMatch::No;
    }
    if registrable(domain).is_none() {
        return DomainMatch::PublicSuffix;
    }
    // Суффикс хоста — его регистрируемый домен без первой метки.
    let host_suffix = (!is_ip(host)).then(|| registrable(host)).flatten().and_then(|d| d.split_once('.').map(|(_, s)| s.to_owned()));
    if host_suffix.is_some_and(|s| is_subdomain_of(&s, domain)) {
        return DomainMatch::PublicSuffix;
    }
    DomainMatch::Yes
}

/// Blink `IsSubdomainOfHost`: `sub` длиннее `host` и кончается на `.host`.
fn is_subdomain_of(sub: &str, host: &str) -> bool {
    sub.len() > host.len() && sub.ends_with(host) && sub.as_bytes()[sub.len() - host.len() - 1] == b'.'
}

#[cfg(test)]
mod tests {
    use super::{DomainMatch, attr_local_name, canonicalize_special_host, domain_match, percent_decode_utf8};
    use crate::node::DocType;

    #[test]
    fn create_attribute_case() {
        assert_eq!(attr_local_name(DocType::Html, "aBc"), "abc");
        for ty in [DocType::Xhtml, DocType::Svg, DocType::Xml, DocType::Plain] {
            assert_eq!(attr_local_name(ty, "aBc"), "aBc", "{ty:?}");
        }
        // Только ASCII, как `LowerASCII`.
        assert_eq!(attr_local_name(DocType::Html, "\u{C0}A"), "\u{C0}a");
    }

    /// Имя фрагмента: `%XX` раскодируется в UTF-8, ошибочные байты — U+FFFD, неполное
    /// `%` остаётся (Chromium `DecodeUrlMode::kUtf8`).
    #[test]
    fn fragment_decode() {
        assert_eq!(percent_decode_utf8("a%20b"), "a b");
        assert_eq!(percent_decode_utf8("%D1%8F"), "\u{44F}");
        assert_eq!(percent_decode_utf8("%FFx"), "\u{FFFD}x");
        assert_eq!(percent_decode_utf8("%2"), "%2");
        assert_eq!(percent_decode_utf8("%zz%"), "%zz%");
    }

    /// Канонизация хоста `document.domain` (Chromium `CanonicalizeSpecialHost`).
    #[test]
    fn domain_canonicalize() {
        assert_eq!(canonicalize_special_host("").as_deref(), Some(""));
        assert_eq!(canonicalize_special_host("ExAmple.COM").as_deref(), Some("example.com"));
        assert_eq!(canonicalize_special_host("a.com.").as_deref(), Some("a.com."));
        assert_eq!(canonicalize_special_host("0x7f.1").as_deref(), Some("127.0.0.1"));
        assert_eq!(canonicalize_special_host("[::1]").as_deref(), Some("[::1]"));
        // Пробел внутри — экранируется (`IsDisallowingSpaceCharacterInURLHostParsing` у 157 выключен).
        assert_eq!(canonicalize_special_host("a b").as_deref(), Some("a%20b"));
        for bad in ["a.com:80", "a/b", "u@a.com", "a.com?", "a#b", " a.com", "a.com\t", "a\nb", "[::1]:80", "%2F"] {
            assert_eq!(canonicalize_special_host(bad), None, "{bad:?}");
        }
    }

    /// `OriginAccessEntry::MatchesOrigin` для `document.domain`: надомен, IP, общий суффикс.
    #[test]
    fn domain_suffix_match() {
        // Реестр: последние две метки у `co.uk`, иначе последняя (неизвестная — тоже).
        let reg = |h: &str| -> Option<String> {
            let labels: Vec<&str> = h.split('.').collect();
            let n = if h.ends_with("co.uk") { 3 } else { 2 };
            (labels.len() >= n).then(|| labels[labels.len() - n..].join("."))
        };
        assert_eq!(domain_match("a.com", "a.com", reg), DomainMatch::Yes);
        assert_eq!(domain_match("a.com", "www.a.com", reg), DomainMatch::Yes);
        assert_eq!(domain_match("b.a.com", "x.b.a.com", reg), DomainMatch::Yes);
        assert_eq!(domain_match("com", "www.a.com", reg), DomainMatch::PublicSuffix);
        assert_eq!(domain_match("co.uk", "www.a.co.uk", reg), DomainMatch::PublicSuffix);
        assert_eq!(domain_match("uk", "www.a.co.uk", reg), DomainMatch::PublicSuffix);
        assert_eq!(domain_match("b.com", "www.a.com", reg), DomainMatch::No);
        assert_eq!(domain_match("wa.com", "www.a.com", reg), DomainMatch::No);
        assert_eq!(domain_match("www.a.com", "a.com", reg), DomainMatch::No);
        assert_eq!(domain_match("127.0.0.1", "127.0.0.1", reg), DomainMatch::Yes);
        assert_eq!(domain_match("localhost", "localhost", reg), DomainMatch::Yes);
        assert_eq!(domain_match("a.com", "", reg), DomainMatch::No);
    }
}
