//! `DOMParser`, построитель дерева XML-документа и `XMLSerializer` (DOM Parsing §3, вид Chrome 157).

use crate::Dom;
use crate::node::{self, Attr, DocType, Node, NodeKind, qname};
use crate::parser::{ParseState, ScriptHost};
use crate::xml_parse::{Event, XmlDriver, XmlError, XmlTree};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use html5ever::{LocalName, Prefix, QualName, local_name, ns};
use untra_js::Root;
use untra_bindings::{DOMParserMethods, SupportedType, XMLSerializerMethods};
use crate::Window;
use untra_js::{Fallible, Gc, Member, Scope, Trace, Wrappable, WrapperSlot};

#[derive(Trace)]
pub struct DomParser {
    wrapper: WrapperSlot,
    /// Окно конструктора (Blink `DOMParser::window_`): контекст исполнения разобранных документов.
    window: Member<Window>,
}

#[derive(Trace)]
pub struct XmlSerializer {
    wrapper: WrapperSlot,
}

impl Wrappable for DomParser {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "DOMParser"
    }
}

impl Wrappable for XmlSerializer {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "XMLSerializer"
    }
}

impl DOMParserMethods<Dom> for DomParser {
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        let p = Gc::new(cx, DomParser { wrapper: WrapperSlot::new(), window: Member::empty() });
        let w = node::current_window(cx);
        p.window.set(cx, w);
        Ok(p)
    }

    fn parse_from_string<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        str_: String,
        type_: SupportedType,
    ) -> Fallible<Gc<'s, Node>> {
        // Blink `DOMParser::parseFromString`: вид документа по типу (`DOMImplementation::
        // createDocument(type, …)`), `SetMimeType(type)`, разбор без скриптов.
        let (ty, mime) = match type_ {
            SupportedType::TextHtml => (DocType::Html, "text/html"),
            SupportedType::TextXml => (DocType::Xml, "text/xml"),
            SupportedType::ApplicationXml => (DocType::Xml, "application/xml"),
            SupportedType::ApplicationXhtmlXml => (DocType::Xhtml, "application/xhtml+xml"),
            SupportedType::ImageSvgXml => (DocType::Svg, "image/svg+xml"),
        };
        let doc = Node::new(cx, NodeKind::Document { ty });
        let creator = this.window.get(cx);
        node::set_creator_window(cx, doc, creator);
        let rare = doc.ensure_rare(cx);
        if let Some(w) = creator {
            let url: String = w.kurl(cx).as_str().to_owned();
            rare.doc_url.set(cx, Some(url));
        }
        rare.mime.set(cx, Some(mime.into()));
        // Blink `DOMParser::parseFromString`: без декларативных теневых корней.
        crate::parser::set_dsd_allow(cx, doc, false);
        if ty == DocType::Html {
            crate::parser::parse_html_inert(cx, doc, str_.as_bytes());
        } else {
            parse_xml_document(cx, doc, &str_);
        }
        node::set_ready(cx, doc, untra_bindings::DocumentReadyState::Complete);
        Ok(doc)
    }
}

/// Разбор XML-документа `text` в пустой документ `doc` по Blink `XMLDocumentParserRs`
/// для документа без кадра (скрипты не исполняются, XSLT и просмотрщика XML нет): первая
/// ошибка останавливает разбор, построенное остаётся, сверху — блок `parsererror`
/// (Blink `XMLErrors::InsertErrorMessageBlock`).
pub fn parse_xml_document<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, text: &str) {
    let root = Root::new(doc);
    let mut driver = XmlDriver::new(text, Root::new(doc));
    driver.run(&mut DomTree { cx, doc: &root, host: None, aborted: None });
}

/// Разборщик XML-документа окна (Blink `XMLDocumentParser` с `XMLParserScriptRunner`):
/// `script` пространств HTML и SVG исполняется при закрытии элемента
/// ([`ScriptHost::prepare_xml`]); внешний блокирующий приостанавливает применение
/// разобранного до [`XmlParser::execute_blocking`]. `document.write`/`open` у XML-документа
/// нет, поэтому точек вставки и вложенности скриптов нет. Ошибки — как у
/// [`parse_xml_document`].
pub struct XmlParser {
    driver: RefCell<XmlDriver<Root<Node>>>,
    host: Weak<dyn ScriptHost>,
    blocked: Cell<bool>,
    /// Разбор окончен или прерван.
    done: Cell<bool>,
}

impl XmlParser {
    /// Разборщик документа окна для всего текста `text`: готовность «loading», разбор —
    /// [`XmlParser::run`]; скрипты исполняет `host` (разборщик держит его слабо).
    pub fn new<'s>(cx: &mut Scope<'s, '_>, document: Gc<'s, Node>, text: &str, host: &Rc<dyn ScriptHost>) -> Rc<XmlParser> {
        node::set_ready(cx, document, untra_bindings::DocumentReadyState::Loading);
        crate::parser::set_doc_host(cx, document, &Rc::downgrade(host));
        Rc::new(XmlParser {
            driver: RefCell::new(XmlDriver::new(text, Root::new(document))),
            host: Rc::downgrade(host),
            blocked: Cell::new(false),
            done: Cell::new(false),
        })
    }

    /// Применяет разобранное до блокирующего скрипта (`Blocked`) или до конца (`Done`:
    /// блок ошибки, затем [`ScriptHost::parsing_finished`]). Вызов изнутри прогона —
    /// `Waiting` (продолжит внешний).
    pub fn run(&self, cx: &mut Scope<'_, '_>) -> ParseState {
        if self.done.get() {
            return ParseState::Done;
        }
        if self.blocked.get() {
            return ParseState::Blocked;
        }
        let Ok(mut driver) = self.driver.try_borrow_mut() else { return ParseState::Waiting };
        let Some(doc) = driver.root().cloned() else { return ParseState::Done };
        let host = self.host.upgrade();
        let ended = driver.run(&mut DomTree { cx, doc: &doc, host: host.clone(), aborted: Some(&self.done) });
        drop(driver);
        if self.done.get() {
            return ParseState::Done;
        }
        if !ended {
            self.blocked.set(true);
            return ParseState::Blocked;
        }
        self.done.set(true);
        if let Some(h) = host {
            h.parsing_finished(cx);
        }
        ParseState::Done
    }

    /// Blink `XMLParserScriptRunner::PendingScriptFinished`: исполняет ожидавший
    /// блокирующий скрипт (`f`) и сразу продолжает разбор (`NotifyScriptExecuted` →
    /// `ResumeParsing`, без отдельной задачи) — результат [`XmlParser::run`].
    pub fn execute_blocking<'s, 'i>(&self, cx: &mut Scope<'s, 'i>, f: impl FnOnce(&mut Scope<'s, 'i>)) -> ParseState {
        f(cx);
        self.blocked.set(false);
        self.run(cx)
    }

    /// Ждёт ли разборщик блокирующий скрипт.
    pub fn is_blocked(&self) -> bool {
        self.blocked.get()
    }

    /// Разбор прерван ([`ScriptHost::aborted`]): остаток не применяется, «the end» нет.
    pub fn abort(&self) {
        self.done.set(true);
    }
}

/// Построение дерева документа `doc` по событиям разбора; `host` — исполнитель
/// скриптов документа окна (нет — скрипты не исполняются, Blink: документ без кадра).
struct DomTree<'a, 's, 'i> {
    cx: &'a mut Scope<'s, 'i>,
    doc: &'a Root<Node>,
    host: Option<Rc<dyn ScriptHost>>,
    /// Признак прерывания разбора документа окна: скрипт мог снять кадр.
    aborted: Option<&'a Cell<bool>>,
}

impl XmlTree for DomTree<'_, '_, '_> {
    type Handle = Root<Node>;

    fn insert(&mut self, parent: &Root<Node>, ev: Event) -> Option<Root<Node>> {
        let doc = self.doc;
        untra_js::nested(self.cx, |cx| {
            let cur = parent.get(cx);
            apply(cx, doc.get(cx), cur, ev).map(Root::new)
        })
    }

    fn end(&mut self, node: &Root<Node>) -> bool {
        untra_js::nested(self.cx, |cx| {
            let el = node.get(cx);
            crate::sheets::finish_parsing(cx, el);
        });
        // Blink `EndElementNs`: без исполнителя, вне документа и не у скрипта — ничего;
        // содержимое `template` — не элемент.
        let Some(host) = &self.host else { return false };
        let blocked = untra_js::nested(self.cx, |cx| {
            let el = node.get(cx);
            if !el.qual_name().is_some_and(crate::is_script_name) || !node::root_of(cx, el).is_document() {
                return false;
            }
            crate::script::begin(cx, el) && host.clone().prepare_xml(cx, el)
        });
        blocked || self.aborted.is_some_and(Cell::get)
    }

    fn fatal(&mut self, e: &XmlError) {
        let msg = format!("error on line {} at column {}: {}", e.line, e.col, e.msg);
        let doc = self.doc;
        untra_js::nested(self.cx, |cx| {
            let doc = doc.get(cx);
            insert_error_block(cx, doc, &msg);
        });
    }
}

/// Узел события в `cur`; у открывающего тега — узел для детей.
fn apply<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, cur: Gc<'s, Node>, ev: Event) -> Option<Gc<'s, Node>> {
    let leaf = |cx: &mut Scope<'s, '_>, kind: NodeKind, data: &str| {
        let n = Node::new_in(cx, Some(doc), kind);
        n.set_data(cx, data.to_string());
        crate::parser::parser_insert(cx, cur, n, None);
    };
    match ev {
        Event::Doctype { name, public, system } => {
            let n = Node::new_in(cx, Some(doc), NodeKind::Doctype { name });
            n.set_data(cx, format!("{public}\0{system}"));
            crate::parser::parser_insert(cx, doc, n, None);
        }
        Event::Start { prefix, local, ns, ns_decls, attrs, line } => {
            // Blink `HandleNamespaceAttributes`, затем `CollectElementAttributes`.
            let mut list = Vec::with_capacity(ns_decls.len() + attrs.len());
            for (p, u) in ns_decls {
                let name = if p.is_empty() {
                    QualName::new(None, ns!(xmlns), local_name!("xmlns"))
                } else {
                    QualName::new(Some(Prefix::from("xmlns")), ns!(xmlns), LocalName::from(p))
                };
                list.push(Attr { name, value: u });
            }
            for a in attrs {
                let name = QualName::new(a.prefix.map(Prefix::from), node::ns_atom(a.ns.as_deref()), LocalName::from(a.local));
                list.push(Attr { name, value: a.value });
            }
            let name = QualName::new(prefix.map(Prefix::from), node::ns_atom(ns.as_deref()), LocalName::from(local));
            let template = name.ns == ns!(html) && name.local == local_name!("template");
            let el = Node::new_parsed_element(cx, name, list, line);
            el.set_owner(cx, Some(doc));
            crate::script::parser_created(cx, el, doc, crate::script::Created::Document);
            crate::handlers::element_created(cx, el, Some(line));
            crate::sheets::parser_created(cx, el);
            crate::parser::parser_insert(cx, cur, el, None);
            return Some(if template { crate::template::content(cx, el) } else { el });
        }
        Event::End => {}
        Event::Text(t) => leaf(cx, NodeKind::Text, &t),
        Event::CData(t) => leaf(cx, NodeKind::CData, &t),
        Event::Comment(t) => leaf(cx, NodeKind::Comment, &t),
        // Blink: данные без ведущих пробелов; цель, которую отвергает `createProcessingInstruction`,
        // молча пропускается.
        Event::Decl { encoding, standalone } => crate::small_members::set_xml_declaration(cx, doc, encoding, standalone),
        Event::Pi { target, data } => {
            if crate::xml_name::is_valid_name(&target) {
                leaf(cx, NodeKind::Pi { target }, data.trim_start());
            }
        }
    }
    None
}

/// Blink `XMLErrors::InsertErrorMessageBlock` (без XSLT).
fn insert_error_block<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, messages: &str) {
    let html = |cx: &mut Scope<'s, '_>, local: LocalName, style: Option<&str>| {
        let attrs = style.map(|s| Attr { name: node::plain_name("style"), value: s.into() }).into_iter().collect();
        let el = Node::new_element(cx, QualName::new(None, ns!(html), local), attrs);
        el.set_owner(cx, Some(doc));
        el
    };
    let text = |cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, s: &str| {
        let t = Node::new_in(cx, Some(doc), NodeKind::Text);
        t.set_data(cx, s.into());
        crate::parser::parser_insert(cx, parent, t, None);
    };
    let target = match crate::document::document_element(cx, doc) {
        None => {
            let root = html(cx, local_name!("html"), None);
            let body = html(cx, local_name!("body"), None);
            crate::parser::parser_insert(cx, root, body, None);
            crate::parser::parser_insert(cx, doc, root, None);
            body
        }
        Some(de) if de.qual_name().is_some_and(|q| q.ns == ns!(svg)) => {
            let root = html(cx, local_name!("html"), None);
            let head = html(cx, local_name!("head"), None);
            let style = html(cx, local_name!("style"), None);
            crate::parser::parser_insert(cx, head, style, None);
            text(cx, style, "html, body { height: 100% } parsererror + svg { width: 100%; height: 100% }");
            crate::parser::parser_insert(cx, root, head, None);
            let body = html(cx, local_name!("body"), None);
            crate::parser::parser_insert(cx, root, body, None);
            crate::parser::parser_remove(cx, de);
            crate::parser::parser_insert(cx, body, de, None);
            crate::parser::parser_insert(cx, doc, root, None);
            body
        }
        Some(de) => de,
    };
    let report = html(
        cx,
        LocalName::from("parsererror"),
        Some("display: block; white-space: pre; border: 2px solid #c77; padding: 0 1em 0 1em; margin: 1em; background-color: #fdd; color: black"),
    );
    let h3 = html(cx, local_name!("h3"), None);
    crate::parser::parser_insert(cx, report, h3, None);
    text(cx, h3, "This page contains the following errors:");
    let fixed = html(cx, local_name!("div"), Some("font-family:monospace;font-size:12px"));
    crate::parser::parser_insert(cx, report, fixed, None);
    text(cx, fixed, messages);
    let h3 = html(cx, local_name!("h3"), None);
    crate::parser::parser_insert(cx, report, h3, None);
    text(cx, h3, "Below is a rendering of the page up to the first error.");
    let first = target.first_child(cx);
    crate::parser::parser_insert(cx, target, report, first);
}

impl XMLSerializerMethods<Dom> for XmlSerializer {
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        Ok(Gc::new(cx, XmlSerializer { wrapper: WrapperSlot::new() }))
    }

    fn serialize_to_string<'s>(_this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, root: Gc<'s, Node>) -> String {
        let mut out = String::new();
        walk(cx, root, &mut Vec::new(), &mut out);
        out
    }
}

const VOID: &[&str] = &[
    "area", "base", "basefont", "bgsound", "br", "col", "embed", "frame", "hr", "img", "input",
    "keygen", "link", "meta", "param", "source", "track", "wbr",
];

fn esc_text(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
}

pub(crate) fn esc_attr(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' => out.push_str("&#10;"),
            '\t' => out.push_str("&#9;"),
            '\r' => out.push_str("&#13;"),
            _ => out.push(c),
        }
    }
}

/// DOM «fragment serializing algorithm» для узла XML-документа: сам узел (`include`) или
/// его дети в пространстве имён элемента по умолчанию.
pub(crate) fn serialize_fragment<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, include: bool) -> String {
    let mut out = String::new();
    if include {
        walk(cx, n, &mut Vec::new(), &mut out);
        return out;
    }
    let ns = n.qual_name().map(|q| q.ns.to_string()).unwrap_or_default();
    let mut scope = vec![(String::new(), ns)];
    let mut c = n.first_child(cx);
    while let Some(ch) = c {
        walk(cx, ch, &mut scope, &mut out);
        c = ch.next_sibling(cx);
    }
    out
}

fn lookup<'a>(scope: &'a [(String, String)], prefix: &str) -> &'a str {
    scope.iter().rev().find(|(p, _)| p == prefix).map_or("", |(_, u)| u.as_str())
}

/// Сериализация поддерева `root` обходом без рекурсии: `scope` — объявленные
/// пространства имён, `marks` — их глубина на входе в открытые элементы.
fn walk<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, scope: &mut Vec<(String, String)>, out: &mut String) {
    let mut marks: Vec<usize> = Vec::new();
    let mut n = root;
    loop {
        let mut descend = false;
        match &n.kind {
            NodeKind::Text => esc_text(&n.data(cx), out),
            // Blink `AppendCdataSection`/`AppendProcessingInstruction`: данные без экранирования.
            NodeKind::CData => {
                out.push_str("<![CDATA[");
                out.push_str(&n.data(cx));
                out.push_str("]]>");
            }
            NodeKind::Pi { target } => {
                out.push_str("<?");
                out.push_str(target);
                out.push(' ');
                out.push_str(&n.data(cx));
                out.push_str("?>");
            }
            NodeKind::Comment => {
                out.push_str("<!--");
                out.push_str(&n.data(cx));
                out.push_str("-->");
            }
            NodeKind::Doctype { name } => {
                out.push_str("<!DOCTYPE ");
                out.push_str(name);
                let d = n.data(cx);
                let (public, system) = d.split_once('\0').unwrap_or(("", ""));
                if !public.is_empty() {
                    out.push_str(&format!(" PUBLIC \"{public}\""));
                    if !system.is_empty() {
                        out.push_str(&format!(" \"{system}\""));
                    }
                } else if !system.is_empty() {
                    out.push_str(&format!(" SYSTEM \"{system}\""));
                }
                out.push('>');
            }
            NodeKind::Document { .. } | NodeKind::Fragment => descend = n.first_child(cx).is_some(),
            NodeKind::Attr { name } => {
                out.push_str(&qname(name));
                out.push_str("=\"");
                esc_attr(&node::attr_value(cx, n), out);
                out.push('"');
            }
            NodeKind::Element { name, .. } => {
                let depth = scope.len();
                let mut decls: Vec<(String, String)> = Vec::new();
                let prefix = name.prefix.as_deref().unwrap_or("");
                let uri: &str = &name.ns;
                if lookup(scope, prefix) != uri
                    && !(prefix.is_empty() && uri.is_empty() && lookup(scope, "").is_empty())
                {
                    decls.push((prefix.to_string(), uri.to_string()));
                    scope.push((prefix.to_string(), uri.to_string()));
                }
                let attrs = n.with_attrs(cx, |a| a.clone());
                let mut plain: Vec<(String, String)> = Vec::new();
                for a in &attrs {
                    let q = qname(&a.name);
                    if q == "xmlns" || q.starts_with("xmlns:") {
                        let p = q.strip_prefix("xmlns:").unwrap_or("").to_string();
                        if lookup(scope, &p) != a.value && !decls.iter().any(|(dp, _)| *dp == p) {
                            decls.push((p.clone(), a.value.clone()));
                            scope.push((p, a.value.clone()));
                        }
                        continue;
                    }
                    if let (Some(p), true) = (a.name.prefix.as_deref(), a.name.ns != ns!()) {
                        let u: &str = &a.name.ns;
                        if p != "xml" && p != "xmlns" && lookup(scope, p) != u {
                            decls.push((p.to_string(), u.to_string()));
                            scope.push((p.to_string(), u.to_string()));
                        }
                    }
                    plain.push((q, a.value.clone()));
                }
                out.push('<');
                out.push_str(&qname(name));
                for (p, u) in &decls {
                    out.push_str(if p.is_empty() { " xmlns=\"" } else { " xmlns:" });
                    if !p.is_empty() {
                        out.push_str(p);
                        out.push_str("=\"");
                    }
                    esc_attr(u, out);
                    out.push('"');
                }
                for (q, v) in &plain {
                    out.push(' ');
                    out.push_str(q);
                    out.push_str("=\"");
                    esc_attr(v, out);
                    out.push('"');
                }
                let html = name.ns == ns!(html);
                if n.first_child(cx).is_none() {
                    if html && VOID.contains(&&*name.local) {
                        out.push_str(" />");
                    } else if html {
                        out.push_str("></");
                        out.push_str(&qname(name));
                        out.push('>');
                    } else {
                        out.push_str("/>");
                    }
                    scope.truncate(depth);
                } else {
                    out.push('>');
                    marks.push(depth);
                    descend = true;
                }
            }
        }
        if descend {
            n = n.first_child(cx).expect("есть ребёнок");
            continue;
        }
        loop {
            if Gc::ptr_eq(n, root) {
                return;
            }
            if let Some(sib) = n.next_sibling(cx) {
                n = sib;
                break;
            }
            let Some(p) = n.parent(cx) else { return };
            n = p;
            if let NodeKind::Element { name, .. } = &n.kind {
                out.push_str("</");
                out.push_str(&qname(name));
                out.push('>');
                if let Some(d) = marks.pop() {
                    scope.truncate(d);
                }
            }
        }
    }
}
