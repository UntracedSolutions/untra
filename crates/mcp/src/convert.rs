//! Содержимое ответа: декодирование и HTML → markdown/text (разбор — html5ever).

use std::borrow::Cow;
#[cfg(test)]
use std::cell::Cell;
use std::cell::RefCell;

use encoding_rs::Encoding;
use html5ever::interface::{ElemName, ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::StrTendril;
use html5ever::tendril::TendrilSink;
use html5ever::{Attribute, LocalName, Namespace, ParseOpts, QualName, parse_document};
use url::Url;

use crate::aria::{DISPLAY_ATTR, INVISIBLE_ATTR, NAME_ATTR, holds};
use crate::session::{REF_ATTR, SnapNode};
use crate::snapref::{MARK, seal};

/// Формат текста, который просит клиент.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Format {
    Markdown,
    Text,
    Html,
}

impl Format {
    pub fn parse(s: &str) -> Option<Format> {
        match s {
            "markdown" => Some(Format::Markdown),
            "text" => Some(Format::Text),
            "html" => Some(Format::Html),
            _ => None,
        }
    }
}

// ---------- кодировка ----------

fn charset_param(content_type: &str) -> Option<&str> {
    let lower = content_type.to_ascii_lowercase();
    let i = lower.find("charset")?;
    let rest = content_type[i + 7..].trim_start().strip_prefix('=')?;
    let rest = rest.trim_start().trim_start_matches(['"', '\'']);
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.')))
        .unwrap_or(rest.len());
    Some(&rest[..end])
}

/// `<meta charset>` и `<meta http-equiv content="...charset=">` в начале документа.
fn meta_charset(body: &[u8]) -> Option<&'static Encoding> {
    let head: String = body
        .iter()
        .take(4096)
        .map(|&b| if b.is_ascii() { b as char } else { ' ' })
        .collect();
    let head = head.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = head[from..].find("charset") {
        let at = from + i + 7;
        from = at;
        let Some(rest) = head[at..].trim_start().strip_prefix('=') else {
            continue;
        };
        let rest = rest.trim_start().trim_start_matches(['"', '\'']);
        let end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.')))
            .unwrap_or(rest.len());
        if let Some(enc) = Encoding::for_label(&rest.as_bytes()[..end]) {
            // Спецификация HTML: UTF-16 в meta означает UTF-8.
            return Some(
                if enc == encoding_rs::UTF_16LE || enc == encoding_rs::UTF_16BE {
                    encoding_rs::UTF_8
                } else {
                    enc
                },
            );
        }
    }
    None
}

/// Декодирует тело: BOM, затем заголовок, затем `<meta>` (если `html`), затем
/// UTF-8, если байты ему соответствуют, иначе windows-1252.
pub fn decode(body: &[u8], content_type: Option<&str>, html: bool) -> String {
    if let Some((enc, _)) = Encoding::for_bom(body) {
        return enc.decode_with_bom_removal(body).0.into_owned();
    }
    let enc = content_type
        .and_then(charset_param)
        .and_then(|l| Encoding::for_label(l.as_bytes()))
        .or_else(|| if html { meta_charset(body) } else { None });
    match enc {
        Some(e) => e.decode_without_bom_handling(body).0.into_owned(),
        None => match std::str::from_utf8(body) {
            Ok(s) => s.to_string(),
            Err(_) => encoding_rs::WINDOWS_1252
                .decode_without_bom_handling(body)
                .0
                .into_owned(),
        },
    }
}

pub(crate) fn media_type(ct: &str) -> String {
    ct.split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

pub(crate) fn is_text_type(mt: &str) -> bool {
    mt.starts_with("text/")
        || mt == "application/json"
        || mt == "application/xml"
        || mt == "application/javascript"
        || mt.ends_with("+json")
        || mt.ends_with("+xml")
}

pub(crate) fn looks_like_html(b: &[u8]) -> bool {
    let head = String::from_utf8_lossy(&b[..b.len().min(512)]).to_ascii_lowercase();
    let t = head.trim_start();
    t.starts_with("<!doctype html") || t.starts_with("<html")
}

/// Что печатает `untra fetch --dump`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DumpFormat {
    Html,
    Text,
    Markdown,
    Links,
}

impl DumpFormat {
    pub fn parse(s: &str) -> Option<DumpFormat> {
        match s {
            "html" => Some(DumpFormat::Html),
            "text" => Some(DumpFormat::Text),
            "markdown" => Some(DumpFormat::Markdown),
            "links" => Some(DumpFormat::Links),
            _ => None,
        }
    }
}

/// Содержимое ответа в выбранном виде (та же классификация и разбор, что у инструмента `fetch`).
/// HTML: `html` — декодированное тело, `text`/`markdown` — `convert`, `links` — `links`.
/// Текстовый не-HTML: декодированное тело; у `links` — пусто. Бинарный — ошибка.
pub fn dump(body: &[u8], content_type: &str, url: &Url, format: DumpFormat) -> Result<String, String> {
    let mt = media_type(content_type);
    if mt == "text/html" || mt == "application/xhtml+xml" || (mt.is_empty() && looks_like_html(body)) {
        let html = decode(body, Some(content_type), true);
        return Ok(match format {
            DumpFormat::Html => html,
            DumpFormat::Text => convert(&html, url, Format::Text).text,
            DumpFormat::Markdown => convert(&html, url, Format::Markdown).text,
            DumpFormat::Links => links(&html, url).into_iter().map(|(u, t)| format!("{u}\t{t}")).collect::<Vec<_>>().join("\n"),
        });
    }
    if is_text_type(&mt) || (mt.is_empty() && std::str::from_utf8(body).is_ok()) {
        return Ok(if format == DumpFormat::Links { String::new() } else { decode(body, Some(content_type), false) });
    }
    Err(format!("body is not text ({})", if mt.is_empty() { "no Content-Type" } else { &mt }))
}

/// Абсолютные URL `a[href]` в порядке документа (база — `<base href>` или `url`) и текст ссылки с
/// схлопнутыми пробелами: без пустых, `#фрагмент`, `javascript:` и `data:` — как в `convert`
/// (markdown); повторы сохраняются.
pub fn links(html: &str, url: &Url) -> Vec<(String, String)> {
    let dom = parse(html);
    collect_links(&dom, &document_base(&dom, url))
}

/// Адрес ссылки `a[href]`, если она идёт в [`links`].
fn link_url(kind: &Kind, base: &Url) -> Option<Url> {
    let Kind::Element { name, attrs } = kind else { return None };
    let h = attr(attrs, "href").filter(|_| &*name.local == "a")?.trim();
    if h.is_empty() || h.starts_with('#') {
        return None;
    }
    base.join(h).ok().filter(|u| !matches!(u.scheme(), "javascript" | "data"))
}

/// Один проход: текст открытых ссылок копится в общей строке (пробелы схлопнуты), ссылка берёт из
/// неё свой кусок — вложенные ссылки не обходят содержимое заново.
fn collect_links(dom: &[Node], base: &Url) -> Vec<(String, String)> {
    struct Open {
        id: usize,
        at: usize,
        gap: bool,
        /// Номер ссылки в ответе и начало её текста.
        link: Option<(usize, usize)>,
    }
    fn add(text: &mut String, s: &str) {
        for c in s.chars() {
            if !c.is_whitespace() {
                text.push(c);
            } else if !text.ends_with(' ') {
                text.push(' ');
            }
        }
    }
    let (mut out, mut text, mut links) = (Vec::new(), String::new(), 0);
    let mut open = vec![Open { id: 0, at: 0, gap: false, link: None }];
    while let Some(top) = open.last_mut() {
        if let Some(&c) = dom[top.id].children.get(top.at) {
            top.at += 1;
            let kind = &dom[c].kind;
            if let Kind::Text(t) = kind {
                if links > 0 {
                    add(&mut text, t);
                }
                continue;
            }
            // Inline tags do not split a word; line breaks and blocks do.
            let gap = matches!(kind, Kind::Element { name, .. } if &*name.local == "br" || BLOCKS.contains(&&*name.local));
            let link = link_url(kind, base).map(|u| {
                out.push((u.to_string(), String::new()));
                links += 1;
                (out.len() - 1, text.len())
            });
            if gap && links > 0 {
                add(&mut text, " ");
            }
            open.push(Open { id: c, at: 0, gap, link });
            continue;
        }
        if top.gap && links > 0 {
            add(&mut text, " ");
        }
        if let Some((i, start)) = top.link {
            out[i].1 = text[start..].trim().to_string();
            links -= 1;
            if links == 0 {
                text.clear();
            }
        }
        open.pop();
    }
    out
}

fn is_html_el(n: &Node, tag: &str) -> bool {
    matches!(&n.kind, Kind::Element { name, .. }
        if &*name.local == tag && &*name.ns == "http://www.w3.org/1999/xhtml")
}

/// База ссылок документа: первый `<base href>` относительно `url`, иначе `url`.
fn document_base(dom: &[Node], url: &Url) -> Url {
    dom.iter()
        .filter(|n| is_html_el(n, "base"))
        .find_map(|n| match &n.kind {
            Kind::Element { attrs, .. } => attr(attrs, "href").and_then(|h| url.join(h.trim()).ok()),
            _ => None,
        })
        .unwrap_or_else(|| url.clone())
}

// ---------- дерево ----------

enum Kind {
    Document,
    Element {
        name: QualName,
        attrs: Vec<Attribute>,
    },
    Text(String),
    Other,
}

struct Node {
    kind: Kind,
    parent: Option<usize>,
    children: Vec<usize>,
}

#[derive(Debug)]
struct OwnedName(QualName);

impl ElemName for OwnedName {
    fn ns(&self) -> &Namespace {
        &self.0.ns
    }
    fn local_name(&self) -> &LocalName {
        &self.0.local
    }
}

struct Sink {
    nodes: RefCell<Vec<Node>>,
}

impl Sink {
    fn add(&self, kind: Kind) -> usize {
        let mut n = self.nodes.borrow_mut();
        n.push(Node {
            kind,
            parent: None,
            children: Vec::new(),
        });
        n.len() - 1
    }

    fn detach(&self, id: usize) {
        let mut n = self.nodes.borrow_mut();
        if let Some(p) = n[id].parent.take() {
            n[p].children.retain(|&c| c != id);
        }
    }

    fn insert(&self, parent: usize, child: NodeOrText<usize>, before: Option<usize>) {
        let mut n = self.nodes.borrow_mut();
        let pos = match before {
            Some(b) => n[parent].children.iter().position(|&c| c == b),
            None => None,
        };
        let prev = match pos {
            Some(0) => None,
            Some(i) => Some(n[parent].children[i - 1]),
            None => n[parent].children.last().copied(),
        };
        match child {
            NodeOrText::AppendText(t) => {
                if let Some(p) = prev
                    && let Kind::Text(s) = &mut n[p].kind
                {
                    s.push_str(&t);
                    return;
                }
                n.push(Node {
                    kind: Kind::Text(t.to_string()),
                    parent: Some(parent),
                    children: Vec::new(),
                });
                let id = n.len() - 1;
                match pos {
                    Some(i) => n[parent].children.insert(i, id),
                    None => n[parent].children.push(id),
                }
            }
            NodeOrText::AppendNode(id) => {
                if let Some(old) = n[id].parent.take() {
                    n[old].children.retain(|&c| c != id);
                }
                n[id].parent = Some(parent);
                let pos = before.and_then(|b| n[parent].children.iter().position(|&c| c == b));
                match pos {
                    Some(i) => n[parent].children.insert(i, id),
                    None => n[parent].children.push(id),
                }
            }
        }
    }
}

impl TreeSink for Sink {
    type Handle = usize;
    type Output = Vec<Node>;
    type ElemName<'b>
        = OwnedName
    where
        Self: 'b;

    fn finish(self) -> Vec<Node> {
        self.nodes.into_inner()
    }
    fn parse_error(&self, _msg: Cow<'static, str>) {}
    fn get_document(&self) -> usize {
        0
    }
    fn elem_name<'b>(&'b self, target: &'b usize) -> OwnedName {
        match &self.nodes.borrow()[*target].kind {
            Kind::Element { name, .. } => OwnedName(name.clone()),
            _ => OwnedName(QualName::new(
                None,
                Namespace::from(""),
                LocalName::from(""),
            )),
        }
    }
    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, _: ElementFlags) -> usize {
        self.add(Kind::Element { name, attrs })
    }
    fn create_comment(&self, _text: StrTendril) -> usize {
        self.add(Kind::Other)
    }
    fn create_pi(&self, _target: StrTendril, _data: StrTendril) -> usize {
        self.add(Kind::Other)
    }
    fn append(&self, parent: &usize, child: NodeOrText<usize>) {
        self.insert(*parent, child, None);
    }
    fn append_based_on_parent_node(&self, element: &usize, prev: &usize, child: NodeOrText<usize>) {
        if self.nodes.borrow()[*element].parent.is_some() {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev, child);
        }
    }
    fn append_doctype_to_document(&self, _: StrTendril, _: StrTendril, _: StrTendril) {}
    fn get_template_contents(&self, target: &usize) -> usize {
        *target
    }
    fn same_node(&self, x: &usize, y: &usize) -> bool {
        x == y
    }
    fn set_quirks_mode(&self, _mode: QuirksMode) {}
    fn append_before_sibling(&self, sibling: &usize, new: NodeOrText<usize>) {
        let parent = self.nodes.borrow()[*sibling].parent;
        if let Some(p) = parent {
            self.insert(p, new, Some(*sibling));
        }
    }
    fn add_attrs_if_missing(&self, target: &usize, add: Vec<Attribute>) {
        if let Kind::Element { attrs, .. } = &mut self.nodes.borrow_mut()[*target].kind {
            for a in add {
                if !attrs.iter().any(|x| x.name == a.name) {
                    attrs.push(a);
                }
            }
        }
    }
    fn remove_from_parent(&self, target: &usize) {
        self.detach(*target);
    }
    fn reparent_children(&self, from: &usize, to: &usize) {
        let kids = std::mem::take(&mut self.nodes.borrow_mut()[*from].children);
        for k in kids {
            self.insert(*to, NodeOrText::AppendNode(k), None);
        }
    }
}

fn parse(html: &str) -> Vec<Node> {
    let sink = Sink {
        nodes: RefCell::new(Vec::new()),
    };
    sink.add(Kind::Document);
    parse_document(sink, ParseOpts::default()).one(html)
}

// ---------- обход ----------

/// Элементы, содержимое которых не показывается.
const SKIP: &[&str] = &["head", "script", "style", "noscript", "svg", "template"];
/// Значения `type` у `input` (HTML), кроме `hidden`.
const INPUT_TYPES: &[&str] = &[
    "button", "checkbox", "color", "date", "datetime-local", "email", "file", "image", "month", "number", "password", "radio", "range", "reset", "search",
    "submit", "tel", "text", "time", "url", "week",
];
/// Блоки, отделяемые переводом строки.
const BLOCKS: &[&str] = &[
    "address",
    "article",
    "aside",
    "details",
    "dialog",
    "div",
    "dl",
    "dt",
    "dd",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "header",
    "hgroup",
    "legend",
    "main",
    "nav",
    "section",
    "summary",
    "center",
];

fn attr<'a>(attrs: &'a [Attribute], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|a| &*a.name.local == name)
        .map(|a| &*a.value)
}

fn hidden(attrs: &[Attribute]) -> bool {
    attr(attrs, "hidden").is_some()
        || attr(attrs, "aria-hidden").is_some_and(|v| v.trim().eq_ignore_ascii_case("true"))
}

/// Вычисленный `display` страницы, при котором элемент начинает новую строку.
fn block_display(d: &str) -> bool {
    !(d.starts_with("inline") || d.starts_with("ruby") || matches!(d, "contents" | "none" | "table-cell"))
}

/// Элемент — блок: по вычисленному `display`, без него (нет стиля или `inline`) — по тегу.
fn is_block(tag: &str, attrs: &[Attribute]) -> bool {
    match attr(attrs, DISPLAY_ATTR) {
        Some(d) => block_display(d),
        None => BLOCKS.contains(&tag) || matches!(tag, "p" | "li" | "ul" | "ol" | "pre" | "blockquote" | "table" | "tr"),
    }
}

/// Ограда строки кода длиннее любой серии обратных кавычек внутри (CommonMark, code spans).
fn fence(run: usize) -> (String, String) {
    if run == 0 {
        return ("`".to_string(), "`".to_string());
    }
    let f = "`".repeat(run + 1);
    (format!("{f} "), format!(" {f}"))
}

fn code_span(s: &str) -> String {
    let (open, close) = fence(Sum::of(s).run);
    format!("{open}{s}{close}")
}

fn has_word(s: &str) -> bool {
    s.chars().any(char::is_alphanumeric)
}

/// Промежуток вокруг строчного по тегу элемента.
#[derive(Clone, Copy, PartialEq)]
enum Gap {
    None,
    Space,
    Line,
}

/// Дальше этого столбца `colspan` и `rowspan` не отслеживаются (ячейки идут подряд), а короткие
/// строки не дополняются: предел работы на враждебной таблице.
const SPAN_COLS: usize = 256;

/// Строка таблицы: ячейки с номером столбца.
type Row = Vec<(usize, String)>;

/// Что надо знать о строке, не перечитывая её.
#[derive(Clone, Copy, Default)]
struct Sum {
    len: usize,
    /// Серии обратных кавычек: в начале, в конце, самая длинная.
    head: usize,
    tail: usize,
    run: usize,
    words: bool,
    /// Начинается с `[`.
    bracket: bool,
    /// Сколько в ней номеров элементов.
    refs: usize,
}

impl Sum {
    fn of(s: &str) -> Sum {
        Sum {
            len: s.len(),
            head: s.len() - s.trim_start_matches('`').len(),
            tail: s.len() - s.trim_end_matches('`').len(),
            run: s.split(|c| c != '`').map(str::len).max().unwrap_or(0),
            words: has_word(s),
            bracket: s.starts_with('['),
            refs: s.matches(MARK).count(),
        }
    }

    /// Сведения о строке из двух частей.
    fn join(self, next: Sum) -> Sum {
        Sum {
            len: self.len + next.len,
            head: if self.head == self.len { self.len + next.head } else { self.head },
            tail: if next.tail == next.len { self.tail + next.len } else { next.tail },
            run: self.run.max(next.run).max(self.tail + next.head),
            words: self.words || next.words,
            bracket: if self.len == 0 { next.bracket } else { self.bracket },
            refs: self.refs + next.refs,
        }
    }
}

/// Готовая строка со вставками — такими же строками (место в `text`, номер в [`Walk::ropes`]).
/// Вложенные ссылки, код, индексы не переписывают содержимое на каждом уровне.
struct Rope {
    text: String,
    subs: Vec<(usize, usize)>,
    sum: Sum,
}

impl Rope {
    /// Пробелы своего текста — по одному; вставки уже такие.
    fn collapse(&mut self) {
        fn add(out: &mut String, space: &mut bool, s: &str) {
            for c in s.chars() {
                if c.is_whitespace() {
                    *space = true;
                    continue;
                }
                if std::mem::take(space) {
                    out.push(' ');
                }
                out.push(c);
            }
        }
        let (mut out, mut space, mut at) = (String::with_capacity(self.text.len()), false, 0);
        for (place, _) in &mut self.subs {
            add(&mut out, &mut space, &self.text[at..*place]);
            if std::mem::take(&mut space) {
                out.push(' ');
            }
            at = std::mem::replace(place, out.len());
        }
        add(&mut out, &mut space, &self.text[at..]);
        self.sum.len -= self.text.len() - out.len();
        self.text = out;
    }
}

/// Строка целиком, со всеми вставками.
fn whole(ropes: &[Rope], id: usize) -> String {
    let mut out = String::with_capacity(ropes[id].sum.len);
    let mut open = vec![(id, 0, 0)];
    while let Some((id, at, next)) = open.pop() {
        let r = &ropes[id];
        let Some(&(place, sub)) = r.subs.get(next) else {
            out.push_str(&r.text[at..]);
            continue;
        };
        out.push_str(&r.text[at..place]);
        open.push((id, place, next + 1));
        open.push((sub, 0, 0));
    }
    out
}

/// Строка для вывода: собранная из содержимого или имя элемента.
#[derive(Clone, Copy)]
enum Piece<'a> {
    Rope(usize),
    Name(&'a str),
}

impl<'a> Piece<'a> {
    fn sum(self, ropes: &[Rope]) -> Sum {
        match self {
            Piece::Rope(id) => ropes[id].sum,
            Piece::Name(s) => Sum::of(s),
        }
    }

    /// Содержимое элемента, а если слов в нём нет — его имя.
    fn or_name(self, attrs: &'a [Attribute], ropes: &[Rope]) -> Piece<'a> {
        match attr(attrs, NAME_ATTR) {
            Some(name) if !self.sum(ropes).words => Piece::Name(name),
            _ => self,
        }
    }
}

/// Отложенная работа обхода. Глубину разметки задаёт сайт, поэтому очередь — в куче, а не в
/// стеке вызовов: рекурсии по дереву в этом файле быть не должно.
#[derive(Default)]
struct Walk<'a> {
    steps: Vec<Step<'a>>,
    ropes: Vec<Rope>,
}

enum Step<'a> {
    /// Дети узла, начиная с `at`.
    Kids { id: usize, at: usize, skip_text: bool },
    Gap(Gap),
    /// Конец элемента: его дети выведены.
    End(End, &'a [Attribute]),
    /// Содержимое собрано одной строкой: прежнее состояние вывода и что с ней делать.
    Span(Box<(R<'a>, Use<'a>)>),
    /// Оставшиеся строки таблицы для раскладки.
    Rows(std::vec::IntoIter<usize>),
    Cell(usize),
}

enum End {
    Paragraph,
    List { nested: bool },
    Item,
    Quote,
    /// Сколько номеров было выведено до содержимого.
    Block { refs: usize },
    Inline,
    Row,
}

/// Куда идёт содержимое, собранное одной строкой.
enum Use<'a> {
    Heading(&'a str, &'a [Attribute]),
    Code(&'a [Attribute]),
    /// `sup`, `sub`.
    Shifted(&'a str, &'a [Attribute]),
    Reading,
    Link(&'a [Attribute]),
    Button(&'a [Attribute]),
    Option(Box<Select<'a>>),
    Caption(usize, &'a [Attribute], Vec<Vec<usize>>),
    Cell(Box<Grid>),
}

/// `select`, варианты которого собираются.
struct Select<'a> {
    attrs: &'a [Attribute],
    options: Vec<usize>,
    /// Готовые варианты: (подпись, значение, выбран).
    done: Vec<(String, String, bool)>,
}

/// Таблица данных, ячейки которой собираются.
struct Grid {
    caption: String,
    /// Ячейки по порядку: строка в `rows`, столбец, узел.
    cells: Vec<(usize, usize, usize)>,
    at: usize,
    /// Узел `tr` и готовые ячейки.
    rows: Vec<(usize, Row)>,
}

/// Поле описания элемента формы.
fn field(s: &mut String, k: &str, v: Option<&str>) {
    if let Some(v) = v {
        s.push_str(&format!(" {k}=\"{}\"", v.split_whitespace().collect::<Vec<_>>().join(" ").replace('"', "'")));
    }
}

fn flags(s: &mut String, attrs: &[Attribute]) {
    for f in ["checked", "disabled", "readonly", "required", "invalid", "multiple"] {
        if attr(attrs, f).is_some() {
            s.push(' ');
            s.push_str(f);
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Сколько раз [`R::node`] заходил в узлы.
    static VISITS: Cell<usize> = const { Cell::new(0) };
}

struct R<'a> {
    dom: &'a [Node],
    base: &'a Url,
    md: bool,
    /// Элементы форм (`input`, `textarea`, `select`, `button`) — строками `[input …]`.
    forms: bool,
    buf: String,
    /// Вставки в `buf`, как в [`Rope::subs`]; бывают только в `flat`.
    subs: Vec<(usize, usize)>,
    space: bool,
    line_start: bool,
    prefix: Vec<String>,
    bullet: Option<String>,
    lists: Vec<Option<u32>>,
    /// Всё одной строкой (ячейка, заголовок, ссылка): переводы строк — пробелы.
    flat: bool,
    /// В `flat`: перед следующим текстом — `<br>` (строки кода, строки вложенной таблицы).
    br: bool,
    /// По узлу снимка: есть ли в его выводе слова ([`R::words`]).
    words: &'a [bool],
    /// Сколько номеров элементов в `buf`.
    refs: usize,
}

impl<'a> R<'a> {
    fn new(dom: &'a [Node], base: &'a Url, md: bool, forms: bool, words: &'a [bool]) -> R<'a> {
        R {
            words,
            dom,
            base,
            md,
            forms,
            buf: String::new(),
            subs: Vec::new(),
            space: false,
            line_start: true,
            prefix: Vec::new(),
            bullet: None,
            lists: Vec::new(),
            flat: false,
            br: false,
            refs: 0,
        }
    }

    fn start_line(&mut self) {
        if self.flat {
            if self.br && self.md && !(self.subs.is_empty() && self.buf.trim().is_empty()) {
                self.buf.push_str("<br>");
            } else if self.br || self.space {
                self.buf.push(' ');
            }
            (self.br, self.space) = (false, false);
            if let Some(b) = self.bullet.take() {
                self.buf.push_str(&b);
            }
            return;
        }
        if self.line_start {
            let mut p = self.prefix.concat();
            if let Some(b) = self.bullet.take() {
                let keep: usize = self.prefix[..self.prefix.len().saturating_sub(1)]
                    .iter()
                    .map(String::len)
                    .sum();
                p.truncate(keep);
                p.push_str(&b);
            }
            self.buf.push_str(&p);
            self.line_start = false;
        }
    }

    fn start_word(&mut self) {
        self.start_line();
        if self.space {
            self.buf.push(' ');
            self.space = false;
        }
    }

    fn text(&mut self, s: &str) {
        for c in s.chars() {
            if c.is_whitespace() {
                if !self.line_start {
                    self.space = true;
                }
            } else {
                self.start_word();
                self.buf.push(c);
                self.refs += usize::from(c == MARK);
            }
        }
    }

    fn newline(&mut self) {
        if self.flat {
            self.space = true;
            return;
        }
        if !self.line_start {
            self.buf.push('\n');
            self.line_start = true;
        }
        self.space = false;
    }

    fn blank(&mut self) {
        self.newline();
        if self.flat || self.buf.is_empty() || self.bullet.is_some() || self.buf.ends_with("\n\n") {
            return;
        }
        self.buf.push('\n');
    }

    fn raw_lines(&mut self, s: &str) {
        for line in s.lines() {
            self.start_line();
            self.buf.push_str(line);
            self.refs += line.matches(MARK).count();
            self.line_start = false;
            self.newline();
        }
    }

    fn attrs(&self, id: usize) -> &'a [Attribute] {
        match &self.dom[id].kind {
            Kind::Element { attrs, .. } => attrs,
            _ => &[],
        }
    }

    fn invisible(&self, id: usize) -> bool {
        matches!(&self.dom[id].kind, Kind::Element { attrs, .. } if attr(attrs, INVISIBLE_ATTR).is_some())
    }

    /// Выводит всё, что под узлом.
    fn run(&mut self, id: usize) {
        let mut w = Walk::default();
        self.children(id, &mut w);
        while let Some(step) = w.steps.pop() {
            match step {
                Step::Kids { id, at, skip_text } => {
                    let kids = &self.dom[id].children;
                    let Some(&c) = kids.get(at) else { continue };
                    if at + 1 < kids.len() {
                        w.steps.push(Step::Kids { id, at: at + 1, skip_text });
                    }
                    if !(skip_text && matches!(self.dom[c].kind, Kind::Text(_))) {
                        self.node(c, &mut w);
                    }
                }
                Step::Gap(gap) => self.put_gap(gap),
                Step::End(end, attrs) => self.end(end, attrs),
                Step::Span(outer) => {
                    let (outer, to) = *outer;
                    let (lead, s, trail) = std::mem::replace(self, outer).into_rope(&mut w.ropes);
                    self.place(to, lead, s, trail, &mut w);
                    if !self.flat {
                        // Вставки нужны только строкам, которые ещё собираются.
                        w.ropes.clear();
                    }
                }
                Step::Rows(mut rows) => {
                    let Some(tr) = rows.next() else {
                        self.blank();
                        continue;
                    };
                    w.steps.push(Step::Rows(rows));
                    w.steps.push(Step::End(End::Row, self.attrs(tr)));
                    w.steps.extend(self.kids(tr, &["td", "th"]).into_iter().rev().map(Step::Cell));
                }
                Step::Cell(c) => {
                    self.soft_space();
                    w.steps.push(Step::End(End::Inline, self.attrs(c)));
                    self.children(c, &mut w);
                }
            }
        }
    }

    /// Дети узла; у невидимого по `visibility` — без его текста (видимые потомки остаются).
    fn children(&self, id: usize, w: &mut Walk<'a>) {
        w.steps.push(Step::Kids { id, at: 0, skip_text: self.invisible(id) });
    }

    /// Собирает содержимое узла одной строкой, она придёт в [`R::place`]. До тех пор `self` —
    /// вывод этой строки, поэтому вызов — последнее дело элемента.
    fn span(&mut self, id: usize, to: Use<'a>, w: &mut Walk<'a>) {
        let mut inner = R::new(self.dom, self.base, self.md, self.forms, self.words);
        inner.flat = true;
        inner.line_start = false;
        let outer = std::mem::replace(self, inner);
        w.steps.push(Step::Span(Box::new((outer, to))));
        self.children(id, w);
    }

    /// Собранная строка без пробелов по краям и были ли они там.
    fn into_rope(mut self, ropes: &mut Vec<Rope>) -> (bool, Piece<'a>, bool) {
        let first = self.subs.first().map_or(self.buf.len(), |s| s.0);
        let last = self.subs.last().map_or(0, |s| s.0);
        let lead = first > 0 && self.buf.starts_with(' ');
        let start = first - self.buf[..first].trim_start().len();
        let end = (last + self.buf[last..].trim_end().len()).max(start);
        let (mut sum, mut at) = (Sum::default(), start);
        for (place, sub) in &mut self.subs {
            sum = sum.join(Sum::of(&self.buf[at..*place])).join(ropes[*sub].sum);
            at = *place;
            *place -= start;
        }
        sum = sum.join(Sum::of(&self.buf[at..end]));
        self.buf.truncate(end);
        self.buf.drain(..start);
        ropes.push(Rope { text: self.buf, subs: self.subs, sum });
        (lead, Piece::Rope(ropes.len() - 1), self.space || self.br)
    }

    /// То же, что [`R::text`] всей строки.
    fn put(&mut self, s: Piece, ropes: &mut [Rope]) {
        match s {
            Piece::Name(s) => self.text(s),
            Piece::Rope(id) if self.flat => {
                let r = &mut ropes[id];
                if r.sum.len > 0 {
                    r.collapse();
                    self.start_word();
                    self.subs.push((self.buf.len(), id));
                    self.refs += r.sum.refs;
                }
            }
            Piece::Rope(id) => self.text(&whole(ropes, id)),
        }
    }

    fn soft_space(&mut self) {
        if !self.line_start {
            self.space = true;
        }
    }

    /// Выводит содержимое элемента, собранное одной строкой.
    fn place(&mut self, to: Use<'a>, lead: bool, s: Piece<'a>, trail: bool, w: &mut Walk<'a>) {
        let ropes = &mut w.ropes;
        match to {
            Use::Heading(tag, attrs) => {
                let s = s.or_name(attrs, ropes);
                if s.sum(ropes).len == 0 && attr(attrs, REF_ATTR).is_none() {
                    return;
                }
                self.blank();
                if self.md {
                    let n = usize::from(tag.as_bytes()[1] - b'0');
                    self.text(&"#".repeat(n));
                    self.buf.push(' ');
                }
                self.put(s, ropes);
                self.role_ref(attrs);
                self.blank();
            }
            Use::Code(attrs) => {
                let s = s.or_name(attrs, ropes);
                let sum = s.sum(ropes);
                if sum.len == 0 {
                    return;
                }
                let (open, close) = if self.md { fence(sum.run) } else { Default::default() };
                self.piece(lead, (&open, s, &close), trail, ropes);
                self.role_ref(attrs);
            }
            Use::Shifted(tag, attrs) => {
                let s = s.or_name(attrs, ropes);
                let sum = s.sum(ropes);
                if sum.len == 0 {
                    return;
                }
                let (open, close) = if self.md && !sum.bracket { (format!("<{tag}>"), format!("</{tag}>")) } else { Default::default() };
                self.piece(lead, (&open, s, &close), trail, ropes);
                self.role_ref(attrs);
            }
            Use::Reading => {
                if s.sum(ropes).len > 0 {
                    self.piece(false, ("(", s, ")"), false, ropes);
                }
            }
            Use::Link(attrs) => {
                let mut s = s;
                let sum = s.sum(ropes);
                // Имя вместо содержимого: у значка слов нет, а подпись бывает полнее текста.
                if let (Some(name), Piece::Rope(id)) = (attr(attrs, NAME_ATTR), s)
                    && (!sum.words || (name.len() > sum.len && holds(name, &whole(ropes, id))))
                {
                    s = Piece::Name(name);
                }
                let link = attr(attrs, "href")
                    .filter(|h| self.md && !h.trim_start().starts_with('#') && s.sum(ropes).len > 0)
                    .and_then(|h| self.resolve(h));
                let (open, close) = link.map_or_else(Default::default, |u| ("[", format!("]({u})")));
                self.piece(lead, (open, s, &close), trail && attr(attrs, REF_ATTR).is_none(), ropes);
                self.role_ref(attrs);
                if trail && attr(attrs, REF_ATTR).is_some() {
                    self.soft_space();
                }
            }
            Use::Button(attrs) => self.button(attrs, s, ropes),
            Use::Option(mut select) => {
                if let (Piece::Rope(id), Some(&option)) = (s, select.options.get(select.done.len())) {
                    let (text, attrs) = (whole(ropes, id), self.attrs(option));
                    let label = attr(attrs, "label").map_or_else(|| text.clone(), str::to_string);
                    let value = attr(attrs, "value").map_or(text, str::to_string);
                    select.done.push((label, value, attr(attrs, "selected").is_some()));
                }
                self.next_option(select, w);
            }
            Use::Caption(id, attrs, groups) => self.table_rows(id, attrs, groups, Some(s), w),
            Use::Cell(mut grid) => {
                if let (Piece::Rope(id), Some(&(row, col, cell))) = (s, grid.cells.get(grid.at)) {
                    let mut s = whole(ropes, id);
                    if let Some(r) = self.own_ref(self.attrs(cell)) {
                        s = format!("{s} [{r}]").trim_start().to_string();
                    }
                    if !s.is_empty() {
                        grid.rows[row].1.push((col, if self.md { s.replace('|', "\\|") } else { s }));
                    }
                }
                grid.at += 1;
                self.next_cell(grid, w);
            }
        }
    }

    /// Строчный кусок в обрамлении с пробелами, что были по краям содержимого элемента.
    fn piece(&mut self, lead: bool, (open, s, close): (&str, Piece, &str), trail: bool, ropes: &mut [Rope]) {
        if lead {
            self.soft_space();
        }
        self.text(open);
        self.put(s, ropes);
        self.text(close);
        if trail {
            self.soft_space();
        }
    }

    /// Конец элемента, дети которого выведены.
    fn end(&mut self, end: End, attrs: &[Attribute]) {
        match end {
            End::Paragraph => {
                self.role_ref(attrs);
                self.blank();
            }
            End::List { nested } => {
                self.lists.pop();
                if nested { self.newline() } else { self.blank() }
            }
            End::Item => {
                self.role_ref(attrs);
                self.bullet = None;
                self.prefix.pop();
                self.newline();
            }
            End::Quote => {
                self.role_ref(attrs);
                self.prefix.pop();
                self.blank();
            }
            End::Block { refs } => {
                if self.refs > refs {
                    // Номер карточки — отдельной строкой: рядом с последней кнопкой он читался бы как её.
                    self.newline();
                }
                self.role_ref(attrs);
                self.newline();
            }
            End::Inline => self.role_ref(attrs),
            End::Row => {
                self.role_ref(attrs);
                self.newline();
                self.br = self.flat;
            }
        }
    }

    /// Текст `pre` построчно: блочные потомки — на своих строках; пробельный текст между
    /// элементами `flex`/`grid` не отрисовывается (CSS Flexbox §4, Grid §6).
    fn raw_text(&self, id: usize, out: &mut String) {
        let line = |out: &mut String| {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
        };
        struct Open {
            id: usize,
            at: usize,
            skip_text: bool,
            items: bool,
            block: bool,
        }
        let enter = |id: usize, block: bool| Open { id, at: 0, skip_text: self.invisible(id), items: self.flex_or_grid(id), block };
        let mut open = vec![enter(id, false)];
        while let Some(top) = open.last_mut() {
            let Some(&c) = self.dom[top.id].children.get(top.at) else {
                if top.block {
                    line(out);
                }
                open.pop();
                continue;
            };
            top.at += 1;
            match &self.dom[c].kind {
                Kind::Text(t) if !top.skip_text && !(top.items && t.trim().is_empty()) => out.push_str(t),
                Kind::Element { name, attrs } => {
                    if &*name.local == "br" {
                        out.push('\n');
                    } else if !SKIP.contains(&&*name.local) && !hidden(attrs) {
                        let block = is_block(&name.local, attrs);
                        if block {
                            line(out);
                        }
                        open.push(enter(c, block));
                    }
                }
                _ => {}
            }
        }
    }

    fn flex_or_grid(&self, id: usize) -> bool {
        matches!(&self.dom[id].kind, Kind::Element { attrs, .. }
            if matches!(attr(attrs, DISPLAY_ATTR), Some("flex" | "grid" | "inline-flex" | "inline-grid")))
    }

    /// Чем отделить от соседей элемент, который сам строку не начинает: поле формы — пробелом,
    /// блочный по стилю — новой строкой, элемент `flex`/`grid` и ячейка — пробелом.
    fn gap(&self, id: usize, tag: &str, attrs: &[Attribute]) -> Gap {
        if self.forms && matches!(tag, "input" | "textarea" | "select" | "button") {
            return Gap::Space;
        }
        match attr(attrs, DISPLAY_ATTR) {
            Some("table-cell") => Gap::Space,
            Some(d) if tag != "br" && block_display(d) => {
                if self.dom[id].parent.is_some_and(|p| self.flex_or_grid(p)) {
                    Gap::Space
                } else {
                    Gap::Line
                }
            }
            _ => Gap::None,
        }
    }

    fn put_gap(&mut self, gap: Gap) {
        match gap {
            Gap::None => {}
            Gap::Space => self.soft_space(),
            Gap::Line => self.newline(),
        }
    }

    fn resolve(&self, href: &str) -> Option<String> {
        let u = self.base.join(href.trim()).ok()?;
        if matches!(u.scheme(), "javascript" | "data") {
            return None;
        }
        let u = u.as_str().replace('(', "%28").replace(')', "%29");
        if !self.forms {
            return Some(u);
        }
        Some(crate::snapref::address(&crate::snapref::page_url(&u)))
    }

    /// Для каждого узла снимка — есть ли слова в том, что он выводит (номера `[ref=N]` не в счёт).
    /// Один проход: узлы снимка записаны родитель раньше детей ([`build`]).
    fn words(&self) -> Vec<bool> {
        let mut out = vec![false; self.dom.len()];
        for (id, n) in self.dom.iter().enumerate().rev() {
            let shown = |skip_text: bool| n.children.iter().any(|&c| out[c] && !(skip_text && matches!(self.dom[c].kind, Kind::Text(_))));
            out[id] = match &n.kind {
                Kind::Text(t) => has_word(t),
                Kind::Document => shown(false),
                Kind::Other => false,
                Kind::Element { attrs, .. } if hidden(attrs) => false,
                Kind::Element { name, attrs } => {
                    let (tag, invisible) = (&*name.local, attr(attrs, INVISIBLE_ATTR).is_some());
                    // Там, где [`R::tag`] имени не печатает, оно не в счёт.
                    let prints = !matches!(tag, "table" | "pre" | "blockquote" | "ul" | "ol" | "hr" | "br" | "rt");
                    let named = || prints && attr(attrs, NAME_ATTR).is_some_and(has_word);
                    match tag {
                        "svg" => !invisible && attr(attrs, REF_ATTR).is_some() && named(),
                        "rp" => false,
                        t if SKIP.contains(&t) => false,
                        _ if invisible => shown(true),
                        "input" => !attr(attrs, "type").is_some_and(|t| t.trim().eq_ignore_ascii_case("hidden")),
                        "textarea" | "select" | "button" => true,
                        "img" => self.image(attrs).map_or_else(named, |(alt, _)| has_word(&alt)),
                        _ => named() || shown(false),
                    }
                }
            };
        }
        out
    }

    /// Подпись и адрес картинки, если markdown её выводит.
    fn image(&self, attrs: &[Attribute]) -> Option<(String, String)> {
        let alt = attr(attrs, "alt").filter(|a| !a.trim().is_empty()).or(attr(attrs, "title"))?;
        let alt = alt.split_whitespace().collect::<Vec<_>>().join(" ");
        (self.md && !alt.is_empty()).then_some(())?;
        Some((alt, self.resolve(attr(attrs, "src")?)?))
    }

    fn node(&mut self, id: usize, w: &mut Walk<'a>) {
        #[cfg(test)]
        VISITS.with(|v| v.set(v.get() + 1));
        match &self.dom[id].kind {
            Kind::Text(t) => self.text(t),
            Kind::Element { name, attrs } => self.element(id, &name.local, attrs, w),
            Kind::Document => self.children(id, w),
            Kind::Other => {}
        }
    }

    fn element(&mut self, id: usize, tag: &'a str, attrs: &'a [Attribute], w: &mut Walk<'a>) {
        if tag == "svg" && self.forms && !hidden(attrs) && attr(attrs, REF_ATTR).is_some() && attr(attrs, INVISIBLE_ATTR).is_none() {
            // По рисунку щёлкают: вместо него — имя и номер.
            self.text(attr(attrs, NAME_ATTR).unwrap_or(""));
            self.role_ref(attrs);
            return;
        }
        if SKIP.contains(&tag) || hidden(attrs) {
            return;
        }
        if attr(attrs, INVISIBLE_ATTR).is_some() {
            self.children(id, w);
            return;
        }
        let gap = self.gap(id, tag, attrs);
        self.put_gap(gap);
        w.steps.push(Step::Gap(gap));
        if !(self.forms && self.control(id, tag, attrs, w)) {
            self.tag(id, tag, attrs, w);
        }
    }

    fn tag(&mut self, id: usize, tag: &'a str, attrs: &'a [Attribute], w: &mut Walk<'a>) {
        match tag {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => self.span(id, Use::Heading(tag, attrs), w),
            "p" => {
                self.blank();
                self.role_name(id, attrs);
                w.steps.push(Step::End(End::Paragraph, attrs));
                self.children(id, w);
            }
            "ul" | "ol" => {
                let nested = !self.lists.is_empty();
                if nested {
                    self.newline()
                } else {
                    self.blank()
                }
                let start = (tag == "ol").then(|| {
                    attr(attrs, "start")
                        .and_then(|v| v.trim().parse().ok())
                        .unwrap_or(1)
                });
                self.lists.push(start);
                w.steps.push(Step::End(End::List { nested }, attrs));
                self.children(id, w);
            }
            "li" => {
                self.newline();
                let b = match self.lists.last_mut() {
                    Some(Some(n)) => {
                        let s = format!("{n}. ");
                        *n += 1;
                        s
                    }
                    _ => "- ".to_string(),
                };
                self.prefix.push(" ".repeat(b.len()));
                self.bullet = Some(b);
                self.role_name(id, attrs);
                w.steps.push(Step::End(End::Item, attrs));
                self.children(id, w);
            }
            "blockquote" => {
                self.blank();
                if self.flat && self.md {
                    self.bullet = Some("> ".to_string());
                }
                self.prefix
                    .push(if self.md { "> " } else { "  " }.to_string());
                w.steps.push(Step::End(End::Quote, attrs));
                self.children(id, w);
            }
            "pre" => {
                let mut s = String::new();
                self.raw_text(id, &mut s);
                let s = s.trim_end_matches('\n');
                if s.trim().is_empty() {
                    return;
                }
                if self.flat {
                    // В одной строке (ячейка) ограды нет: каждая строка — своя вставка кода.
                    if self.md {
                        let lines: Vec<String> = s.lines().map(|l| if l.trim().is_empty() { String::new() } else { code_span(l) }).collect();
                        self.br = true;
                        self.start_line();
                        self.buf.push_str(lines.join("<br>").trim_start_matches("<br>"));
                        self.br = true;
                    } else {
                        self.newline();
                        self.text(s);
                        self.newline();
                    }
                    return;
                }
                self.blank();
                if self.md {
                    self.raw_lines("```");
                }
                self.raw_lines(s);
                if self.md {
                    self.raw_lines("```");
                }
                self.blank();
            }
            "code" | "kbd" | "samp" => self.span(id, Use::Code(attrs), w),
            // Показатель и индекс: `10<sup>5</sup>`, иначе число читается как 105. Сноска `[1]` и
            // ссылка отделены своими скобками.
            "sup" | "sub" => self.span(id, Use::Shifted(tag, attrs), w),
            // Чтение ruby — в скобках; скобки разметки (`rp`) заменены своими.
            "rp" => {}
            "rt" => self.span(id, Use::Reading, w),
            "a" => self.span(id, Use::Link(attrs), w),
            "img" => {
                if let Some((alt, src)) = self.image(attrs) {
                    self.text(&format!("![{alt}]({src})"));
                } else {
                    self.role_name(id, attrs);
                }
                self.role_ref(attrs);
            }
            "br" => self.newline(),
            "hr" => {
                self.blank();
                if self.md {
                    self.text("---");
                    self.blank();
                }
            }
            "table" => {
                let groups = self.row_groups(id);
                match self.kids(id, &["caption"]).first() {
                    Some(&c) => self.span(c, Use::Caption(id, attrs, groups), w),
                    None => self.table_rows(id, attrs, groups, None, w),
                }
            }
            // Без страницы внутри `iframe` только запасная разметка, она не отрисовывается.
            "iframe" if !self.forms => {}
            t if t == "iframe" || BLOCKS.contains(&t) => {
                self.newline();
                self.role_name(id, attrs);
                w.steps.push(Step::End(End::Block { refs: self.refs }, attrs));
                self.children(id, w);
            }
            _ => {
                self.role_name(id, attrs);
                w.steps.push(Step::End(End::Inline, attrs));
                self.children(id, w);
            }
        }
    }

    /// Имя элемента с интерактивной ролью, которого нет в его содержимом (`div role=button` со значком).
    /// У поля содержимое — значение, поэтому его имя стоит всегда: `Страна: Франция`.
    fn role_name(&mut self, id: usize, attrs: &[Attribute]) {
        let Some(name) = attr(attrs, NAME_ATTR) else { return };
        // Не `inline`: содержимое обойдут ещё раз, и на вложенных именах работа росла бы как 2^глубина.
        let word = self.words.get(id).is_some_and(|_| self.dom[id].children.iter().any(|&c| self.words[c]));
        let field = attr(attrs, "role").is_some_and(|r| {
            matches!(r.trim().to_ascii_lowercase().as_str(), "textbox" | "searchbox" | "combobox" | "listbox" | "slider" | "spinbutton")
        });
        if !word {
            self.text(name);
            self.soft_space();
        } else if field && !holds(&self.value(id), name) {
            self.text(&format!("{name}:"));
            self.soft_space();
        }
    }

    /// Текст содержимого поля (`div role=textbox`) одной строкой, без разметки и имён.
    fn value(&self, id: usize) -> String {
        let mut s = String::new();
        self.raw_text(id, &mut s);
        s.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// Номер элемента для вывода.
    fn own_ref(&self, attrs: &[Attribute]) -> Option<String> {
        attr(attrs, REF_ATTR).map(crate::snapref::number)
    }

    /// Номер элемента с интерактивной ролью ARIA (`div role=button`): после его содержимого.
    fn role_ref(&mut self, attrs: &[Attribute]) {
        if let Some(r) = self.own_ref(attrs) {
            self.text(&format!(" [{r}]"));
        }
    }

    /// Элемент формы: `[input type=text name=q value="v"]`; `false` — не элемент формы.
    fn control(&mut self, id: usize, tag: &str, attrs: &'a [Attribute], w: &mut Walk<'a>) -> bool {
        let mut s = format!("[{tag}");
        let num = |s: &mut String| {
            if let Some(r) = self.own_ref(attrs) {
                s.push_str(&format!(" {r}"));
            }
        };
        match tag {
            "input" => {
                let ty = attr(attrs, "type").unwrap_or("text").trim().to_ascii_lowercase();
                if ty == "hidden" {
                    return true;
                }
                // Незнакомый `type` — текстовое поле (HTML, «missing/invalid value default»).
                s.push_str(&format!(" type={}", if INPUT_TYPES.contains(&ty.as_str()) { &ty } else { "text" }));
                field(&mut s, "label", attr(attrs, NAME_ATTR));
                field(&mut s, "name", attr(attrs, "name"));
                // Значение пароля модели не нужно.
                let value = attr(attrs, "value").filter(|_| ty != "password");
                field(&mut s, "value", value);
                field(&mut s, "placeholder", attr(attrs, "placeholder"));
                flags(&mut s, attrs);
                num(&mut s);
                s.push(']');
            }
            "textarea" => {
                let mut v = String::new();
                match attr(attrs, "value") {
                    Some(cur) => v.push_str(cur),
                    None => self.raw_text(id, &mut v),
                }
                field(&mut s, "label", attr(attrs, NAME_ATTR));
                field(&mut s, "name", attr(attrs, "name"));
                field(&mut s, "placeholder", attr(attrs, "placeholder"));
                flags(&mut s, attrs);
                if !v.trim().is_empty() {
                    field(&mut s, "value", Some(&v));
                }
                num(&mut s);
                s.push(']');
            }
            "select" => {
                self.next_option(Box::new(Select { attrs, options: self.options(id), done: Vec::new() }), w);
                return true;
            }
            "button" => {
                match attr(attrs, NAME_ATTR) {
                    Some(name) => self.button(attrs, Piece::Name(name), &mut w.ropes),
                    None => self.span(id, Use::Button(attrs), w),
                }
                return true;
            }
            _ => return false,
        }
        self.text(&s);
        true
    }

    fn button(&mut self, attrs: &[Attribute], label: Piece, ropes: &mut [Rope]) {
        let mut s = "[button".to_string();
        field(&mut s, "type", Some(attr(attrs, "type").unwrap_or("submit")));
        field(&mut s, "name", attr(attrs, "name"));
        flags(&mut s, attrs);
        if let Some(r) = self.own_ref(attrs) {
            s.push_str(&format!(" {r}"));
        }
        s.push(']');
        if label.sum(ropes).len > 0 {
            s.push(' ');
        }
        self.piece(false, (&s, label, ""), false, ropes);
    }

    /// Собирает следующий вариант `select`; после последнего — выводит элемент.
    fn next_option(&mut self, select: Box<Select<'a>>, w: &mut Walk<'a>) {
        if let Some(&c) = select.options.get(select.done.len()) {
            return self.span(c, Use::Option(select), w);
        }
        let (attrs, options) = (select.attrs, &select.done);
        let mut s = "[select".to_string();
        field(&mut s, "label", attr(attrs, NAME_ATTR));
        field(&mut s, "name", attr(attrs, "name"));
        flags(&mut s, attrs);
        let chosen: Vec<&str> = options.iter().filter(|o| o.2).map(|o| o.1.as_str()).collect();
        let chosen = if chosen.is_empty() { options.first().map(|o| o.1.as_str()).into_iter().collect() } else { chosen };
        field(&mut s, "value", Some(&chosen.join(", ")));
        let all: Vec<&str> = options.iter().map(|o| o.0.as_str()).collect();
        field(&mut s, "options", Some(&all.join(" | ")));
        if let Some(r) = self.own_ref(attrs) {
            s.push_str(&format!(" {r}"));
        }
        s.push(']');
        self.text(&s);
    }

    /// Варианты `select` по порядку, вместе с вложенными в `optgroup`.
    fn options(&self, id: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let mut todo = vec![id];
        while let Some(n) = todo.pop() {
            match &self.dom[n].kind {
                Kind::Element { name, .. } if n != id && &*name.local == "option" => out.push(n),
                Kind::Element { name, .. } if n == id || &*name.local == "optgroup" => todo.extend(self.dom[n].children.iter().rev()),
                _ => {}
            }
        }
        out
    }

    /// Видимые строки таблицы группами (`thead`, `tbody`, строки прямо в `table`), без вложенных таблиц.
    fn row_groups(&self, id: usize) -> Vec<Vec<usize>> {
        let mut out = vec![Vec::new()];
        for &c in &self.dom[id].children {
            let Kind::Element { name, attrs } = &self.dom[c].kind else {
                continue;
            };
            if hidden(attrs) {
                continue;
            }
            match &*name.local {
                "thead" | "tbody" | "tfoot" => {
                    out.push(self.kids(c, &["tr"]));
                    out.push(Vec::new());
                }
                "tr" => out.last_mut().expect("group").push(c),
                _ => {}
            }
        }
        out.retain(|g| !g.is_empty());
        out
    }

    /// Нескрытые дети-элементы с тегом из `tags`.
    fn kids(&self, id: usize, tags: &[&str]) -> Vec<usize> {
        self.dom[id]
            .children
            .iter()
            .copied()
            .filter(|&c| matches!(&self.dom[c].kind, Kind::Element { name, attrs } if tags.contains(&&*name.local) && !hidden(attrs)))
            .collect()
    }

    fn has_table(&self, id: usize) -> bool {
        let mut todo = vec![id];
        while let Some(n) = todo.pop() {
            for &c in &self.dom[n].children {
                if let Kind::Element { name, attrs } = &self.dom[c].kind
                    && !hidden(attrs)
                {
                    if &*name.local == "table" {
                        return true;
                    }
                    todo.push(c);
                }
            }
        }
        false
    }

    /// Таблица для раскладки, а не для данных. Признаки данных — из Blink
    /// `AXNodeObject::IsDataTable` (роль, `caption`, `thead`, `tfoot`, `col`, `th`); рамок и фона
    /// в снимке нет, вместо них — вложенная таблица или единственные строка либо столбец.
    fn layout_table(&self, id: usize, attrs: &[Attribute], groups: &[Vec<usize>]) -> bool {
        if let Some(r) = attr(attrs, "role").map(str::trim).filter(|r| !r.is_empty()) {
            return r.eq_ignore_ascii_case("presentation") || r.eq_ignore_ascii_case("none");
        }
        if !self.kids(id, &["caption", "thead", "tfoot", "colgroup", "col"]).is_empty() {
            return false;
        }
        let rows: Vec<Vec<usize>> = groups.iter().flatten().map(|&r| self.kids(r, &["td", "th"])).collect();
        if rows.iter().flatten().any(|&c| is_html_el(&self.dom[c], "th")) {
            return false;
        }
        // `AXObjectCacheImpl::kDataTableHeuristicMinRows`.
        if rows.len() >= 20 {
            return false;
        }
        rows.len() == 1 || rows.iter().all(|r| r.len() <= 1) || rows.iter().flatten().any(|&c| self.has_table(c))
    }

    /// Места ячеек группы: ячейка — в своём столбце с учётом `colspan` и `rowspan` (HTML «forming a
    /// table»); текст — в первом столбце и первой строке ячейки, остальные её места пусты.
    fn grid(&self, group: &[usize], grid: &mut Grid) {
        let span = |attrs: &[Attribute], name: &str| attr(attrs, name).and_then(|v| v.trim().parse::<usize>().ok());
        // Занятые сверху столбцы: начало, конец, сколько ещё строк; по возрастанию начала.
        let mut taken: Vec<(usize, usize, usize)> = Vec::new();
        for (i, &tr) in group.iter().enumerate() {
            let (mut col, mut next, mut new) = (0, 0, Vec::new());
            for c in self.kids(tr, &["td", "th"]) {
                let Kind::Element { attrs, .. } = &self.dom[c].kind else {
                    continue;
                };
                while let Some(t) = taken.get(next).filter(|t| t.0 <= col) {
                    col = col.max(t.1);
                    next += 1;
                }
                let end = (col + span(attrs, "colspan").unwrap_or(1).min(SPAN_COLS)).min(SPAN_COLS).max(col + 1);
                let rows = match span(attrs, "rowspan").unwrap_or(1) {
                    0 => group.len() - i,
                    n => n,
                };
                if rows > 1 && col < SPAN_COLS {
                    new.push((col, end, rows));
                }
                grid.cells.push((grid.rows.len(), col, c));
                col = end;
            }
            grid.rows.push((tr, Row::new()));
            taken.extend(new);
            for t in &mut taken {
                t.2 -= 1;
            }
            taken.retain(|t| t.2 > 0);
            taken.sort_unstable();
        }
    }

    /// Собирает следующую ячейку таблицы данных; после последней — выводит таблицу.
    fn next_cell(&mut self, grid: Box<Grid>, w: &mut Walk<'a>) {
        match grid.cells.get(grid.at) {
            Some(&(_, _, c)) => self.span(c, Use::Cell(grid), w),
            None => self.data_table(*grid),
        }
    }

    fn table_rows(&mut self, id: usize, attrs: &[Attribute], groups: Vec<Vec<usize>>, caption: Option<Piece>, w: &mut Walk<'a>) {
        let caption = caption.filter(|c| c.sum(&w.ropes).len > 0);
        if self.flat || self.layout_table(id, attrs, &groups) {
            self.blank();
            self.br = self.flat;
            if let Some(c) = caption {
                self.put(c, &mut w.ropes);
                self.newline();
                self.br = self.flat;
            }
            w.steps.push(Step::Rows(groups.concat().into_iter()));
            return;
        }
        let caption = match caption {
            Some(Piece::Rope(id)) => whole(&w.ropes, id),
            _ => String::new(),
        };
        let mut grid = Grid { caption, cells: Vec::new(), at: 0, rows: Vec::new() };
        for g in &groups {
            self.grid(g, &mut grid);
        }
        self.next_cell(Box::new(grid), w);
    }

    fn data_table(&mut self, Grid { caption, rows, .. }: Grid) {
        let rows: Vec<Row> = rows
            .into_iter()
            .filter_map(|(tr, mut row)| {
                // Номер строки таблицы — в конце её последней непустой ячейки.
                let last = row.last_mut()?;
                if let Some(r) = self.own_ref(self.attrs(tr)) {
                    last.1.push_str(&format!(" [{r}]"));
                }
                Some(row)
            })
            .collect();
        // Столбцы, пустые во всех строках (`colspan` шире таблицы), в конце не выводятся.
        let Some(width) = rows.iter().filter_map(|r| r.last()).map(|c| c.0 + 1).max() else {
            return;
        };
        self.blank();
        if !caption.is_empty() {
            self.text(&caption);
            self.newline();
        }
        for (i, row) in rows.into_iter().enumerate() {
            let own = row.last().map_or(0, |c| c.0 + 1);
            let mut cells = vec![String::new(); width.min(SPAN_COLS).max(own)];
            for (col, s) in row {
                cells[col] = s;
            }
            if self.md {
                self.raw_lines(&format!("| {} |", cells.join(" | ")));
                if i == 0 {
                    self.raw_lines(&format!("|{}", " --- |".repeat(cells.len())));
                }
            } else {
                self.raw_lines(&cells.join(" | "));
            }
        }
        self.blank();
    }
}

/// Результат разбора страницы.
pub struct Converted {
    pub title: Option<String>,
    pub text: String,
}

/// HTML → markdown или text; ссылки — абсолютные относительно `url` (с учётом `<base>`).
pub fn convert(html: &str, url: &Url, format: Format) -> Converted {
    convert_dom(&parse(html), url, format, false)
}

/// Снимок живой страницы → markdown или text (SPEC «Снимок»): элементы форм —
/// строками `[input …]`; ссылки — относительно `url` (с учётом `<base>`).
pub fn snapshot(tree: Vec<SnapNode>, url: &Url, format: Format) -> Converted {
    let c = raw_snapshot(tree, url, format);
    Converted { text: seal(&c.text), ..c }
}

/// [`snapshot`] без [`seal`]: текст страницы как есть, для сравнения.
pub(crate) fn raw_snapshot(mut tree: Vec<SnapNode>, url: &Url, format: Format) -> Converted {
    crate::aria::annotate(&mut tree);
    let mut dom = vec![Node {
        kind: Kind::Document,
        parent: None,
        children: Vec::new(),
    }];
    build(&mut dom, tree);
    convert_dom(&dom, url, format, true)
}

fn build(dom: &mut Vec<Node>, nodes: Vec<SnapNode>) {
    let clean = |s: String| if s.contains(crate::snapref::reserved) { crate::snapref::clean(&s) } else { s };
    let mut open = vec![(0, nodes.into_iter())];
    while let Some((parent, rest)) = open.last_mut() {
        let parent = *parent;
        let Some(n) = rest.next() else {
            open.pop();
            continue;
        };
        let (kind, children) = match n {
            SnapNode::Text(t) => (Kind::Text(clean(t)), Vec::new()),
            SnapNode::Element { tag, attrs, children } => (
                Kind::Element {
                    name: QualName::new(None, Namespace::from("http://www.w3.org/1999/xhtml"), LocalName::from(tag.as_str())),
                    attrs: attrs
                        .into_iter()
                        .map(|(k, v)| Attribute {
                            name: QualName::new(None, Namespace::from(""), LocalName::from(k.as_str())),
                            value: StrTendril::from(clean(v)),
                        })
                        .collect(),
                },
                children,
            ),
        };
        let id = dom.len();
        dom.push(Node {
            kind,
            parent: Some(parent),
            children: Vec::new(),
        });
        dom[parent].children.push(id);
        open.push((id, children.into_iter()));
    }
}

fn convert_dom(dom: &[Node], url: &Url, format: Format, forms: bool) -> Converted {
    let is = is_html_el;
    let title = dom
        .iter()
        .position(|n| is(n, "title"))
        .map(|i| {
            let mut s = String::new();
            for &c in &dom[i].children {
                if let Kind::Text(t) = &dom[c].kind {
                    s.push_str(t);
                }
            }
            s.split_whitespace().collect::<Vec<_>>().join(" ")
        })
        .filter(|t| !t.is_empty());
    let base = document_base(dom, url);
    let md = format == Format::Markdown;
    // Имена элементов ([`NAME_ATTR`]) бывают только в снимке.
    let words = if forms { R::new(dom, &base, md, forms, &[]).words() } else { Vec::new() };
    let mut r = R::new(dom, &base, md, forms, &words);
    r.run(0);
    Converted {
        title,
        text: r.buf.trim().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn md(html: &str) -> Converted {
        convert(
            html,
            &Url::parse("https://e.test/a/b").unwrap(),
            Format::Markdown,
        )
    }

    #[test]
    fn structure() {
        let c = md(
            "<title> Hi  there </title><body><h1>T</h1><p>a <b>b</b>\n c <a href='/x(1)'>l</a></p>\
            <ul><li>one<ul><li>deep</li></ul></li><li>two</li></ul><ol start=3><li>x</li></ol>\
            <pre>a\n  b</pre><img src=i.png alt='pic'><img src=j.png alt=''><hr></body>",
        );
        assert_eq!(c.title.as_deref(), Some("Hi there"));
        assert_eq!(
            c.text,
            "# T\n\na b c [l](https://e.test/x%281%29)\n\n- one\n  - deep\n- two\n\n3. x\n\n```\na\n  b\n```\n\n![pic](https://e.test/a/i.png)\n\n---"
        );
    }

    #[test]
    fn hidden_and_scripts() {
        let c = md(
            "<p>a</p><script>x()</script><style>p{}</style><noscript>n</noscript><svg><title>s</title>t</svg>\
            <template>tpl</template><div hidden>h</div><div aria-hidden=true>h2</div><p>b</p>",
        );
        assert_eq!(c.text, "a\n\nb");
    }

    #[test]
    fn base_and_table() {
        let c = md(
            "<base href='https://cdn.test/dir/'><table><tr><th>A</th><th>B</th></tr><tr><td>1|2</td><td><a href=z>z</a></td></tr></table>",
        );
        assert_eq!(
            c.text,
            "| A | B |\n| --- | --- |\n| 1\\|2 | [z](https://cdn.test/dir/z) |"
        );
    }

    #[test]
    fn sup_and_sub_keep_the_number() {
        let c = md("<p>10<sup>5</sup> and H<sub>2</sub>O, x<sup> 2 </sup>y, word<sup><a href=/n>[1]</a></sup></p>");
        assert_eq!(c.text, "10<sup>5</sup> and H<sub>2</sub>O, x <sup>2</sup> y, word[[1]](https://e.test/n)");
    }

    #[test]
    fn ruby_reading_is_in_brackets() {
        assert_eq!(md("<ruby>\u{79c1}<rt>\u{308f}</rt></ruby>").text, "\u{79c1}(\u{308f})");
        assert_eq!(md("<ruby>\u{79c1}<rp>(</rp><rt>\u{308f}</rt><rp>)</rp></ruby>").text, "\u{79c1}(\u{308f})");
    }

    #[test]
    fn spans_keep_cells_in_their_columns() {
        let c = md(
            "<table><tr><th rowspan=2>City<th colspan=2>Population<th>Area<tr><th>2010<th>2020<th>km2\
            <tr><td rowspan=2>Rome<td>10<td>20<td>5<tr><td>11<td>21<td>6</table>",
        );
        assert_eq!(
            c.text,
            "| City | Population |  | Area |\n| --- | --- | --- | --- |\n|  | 2010 | 2020 | km2 |\n| Rome | 10 | 20 | 5 |\n|  | 11 | 21 | 6 |"
        );
        // `rowspan=0` — до конца группы, но не дальше неё; лишний `colspan` столбцов не добавляет.
        let c = md(
            "<table><tbody><tr><th rowspan=0>a<th>b<tr><td>c</tbody><tbody><tr><td>d<td>e<tr><td colspan=1000>f</tbody></table>",
        );
        assert_eq!(c.text, "| a | b |\n| --- | --- |\n|  | c |\n| d | e |\n| f |  |");
    }

    #[test]
    fn layout_tables_are_not_tables() {
        // Вложенная таблица: внешняя — раскладка, внутренняя — данные.
        let c = md(
            "<table><tr><td>Top<td>login<tr><td><table><tr><th>A<th>B<tr><td>1<td>2</table><tr><td>foot</table>",
        );
        assert_eq!(c.text, "Top login\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\nfoot");
        assert_eq!(md("<table role=presentation><tr><td>a<td>b<tr><td>c<td>d</table>").text, "a b\nc d");
        // Вложенная таблица в ячейке данных — строками ячейки.
        let c = md("<table><tr><th>H<th>K<tr><td><table><tr><td>a<td>b<tr><td>c<td>d</table><td>x</table>");
        assert_eq!(c.text, "| H | K |\n| --- | --- |\n| a b<br>c d | x |");
    }

    #[test]
    fn pre_keeps_line_breaks() {
        let c = md("<table><tr><th>Code<th>N<tr><td><pre>def f():\n    return 1</pre><td>2</table>");
        assert_eq!(c.text, "| Code | N |\n| --- | --- |\n| `def f():`<br>`    return 1` | 2 |");
        let c = md("<pre><code><div>fn a() {</div><div>    b();</div><div>}</div></code></pre>");
        assert_eq!(c.text, "```\nfn a() {\n    b();\n}\n```");
        // Две колонки кода в одной строке — раскладка: обычные блоки.
        let c = md("<table><tr><td><pre>1\n2</pre><td><pre>a\nb</pre></table>");
        assert_eq!(c.text, "```\n1\n2\n```\n\n```\na\nb\n```");
    }

    #[test]
    fn spaces_at_inline_edges_are_kept() {
        assert_eq!(md("<p><a href=/q>one </a>two<code> x</code></p>").text, "[one](https://e.test/q) two `x`");
        assert_eq!(md("<p><code>a`b</code></p>").text, "`` a`b ``");
    }

    #[test]
    fn text_format() {
        let c = convert(
            "<h2>H</h2><p><a href=/q>link</a><img src=a alt=x></p><blockquote>q</blockquote>",
            &Url::parse("https://e.test/").unwrap(),
            Format::Text,
        );
        assert_eq!(c.text, "H\n\nlink\n\n  q");
    }

    #[test]
    fn encodings() {
        assert_eq!(decode(b"\xEF\xBB\xBFab", None, true), "ab");
        assert_eq!(
            decode(b"\xE9", Some("text/html; charset=\"iso-8859-1\""), true),
            "\u{e9}"
        );
        assert_eq!(
            decode(b"<meta charset=windows-1251>\xEF", None, true),
            "<meta charset=windows-1251>\u{43f}"
        );
        assert_eq!(decode(b"\xE9", None, true), "\u{e9}");
        assert_eq!(decode("\u{43f}".as_bytes(), None, true), "\u{43f}");
    }
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;

    fn el(tag: &str, attrs: &[(&str, &str)], children: Vec<SnapNode>) -> SnapNode {
        SnapNode::Element {
            tag: tag.into(),
            attrs: attrs.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect(),
            children,
        }
    }

    fn t(s: &str) -> SnapNode {
        SnapNode::Text(s.into())
    }

    #[test]
    fn forms_links_and_hidden() {
        let tree = vec![el(
            "html",
            &[],
            vec![el(
                "body",
                &[],
                vec![
                    el("h1", &[], vec![t("Title")]),
                    el("p", &[], vec![t("see "), el("a", &[("href", "/x")], vec![t("link")])]),
                    el("div", &[("hidden", "")], vec![t("secret")]),
                    el("form", &[], vec![
                        el("input", &[("name", "q"), ("value", "a \"b\"")], vec![]),
                        el("input", &[("type", "hidden"), ("name", "tok")], vec![]),
                        el("input", &[("type", "password"), ("name", "p"), ("value", "s3")], vec![]),
                        el("input", &[("type", "checkbox"), ("name", "c"), ("checked", "")], vec![]),
                        el("select", &[("name", "s")], vec![
                            el("option", &[("value", "1")], vec![t("One")]),
                            el("option", &[("value", "2"), ("selected", "")], vec![t("Two")]),
                        ]),
                        el("textarea", &[("name", "m"), ("value", "hello")], vec![t("markup default")]),
                        el("button", &[], vec![t("Go")]),
                    ]),
                    el("script", &[], vec![]),
                ],
            )],
        )];
        let url = Url::parse("http://h.test/a/").unwrap();
        let md = snapshot(tree, &url, Format::Markdown).text;
        assert!(md.contains("# Title"), "{md}");
        assert!(md.contains("[link](http://h.test/x)"), "{md}");
        assert!(!md.contains("secret") && !md.contains("tok") && !md.contains("s3"), "{md}");
        assert!(md.contains("[input type=text name=\"q\" value=\"a 'b'\"]"), "{md}");
        assert!(md.contains("[input type=checkbox name=\"c\" checked]"), "{md}");
        assert!(md.contains("[select name=\"s\" value=\"2\" options=\"One | Two\"]"), "{md}");
        assert!(md.contains("[textarea name=\"m\" value=\"hello\"]"), "{md}");
        assert!(!md.contains("markup default"), "{md}");
        assert!(md.contains("[button type=\"submit\"] Go"), "{md}");
    }

    #[test]
    fn field_flags_in_snapshot() {
        let tree = vec![
            el("input", &[("name", "e"), ("value", "x"), ("readonly", ""), ("required", ""), ("invalid", ""), ("disabled", "")], vec![]),
            el("input", &[("type", "password"), ("name", "p"), ("value", "s3"), ("required", "")], vec![]),
            el("textarea", &[("name", "m"), ("required", "")], vec![t("typed")]),
        ];
        let url = Url::parse("http://h.test/").unwrap();
        let md = snapshot(tree, &url, Format::Markdown).text;
        assert!(md.contains("[input type=text name=\"e\" value=\"x\" disabled readonly required invalid]"), "{md}");
        assert!(md.contains("[input type=password name=\"p\" required]"), "{md}");
        assert!(md.contains("[textarea name=\"m\" required value=\"typed\"]"), "{md}");
        let dirty = vec![el("textarea", &[("name", "d"), ("value", "now")], vec![t("default")])];
        let md = snapshot(dirty, &url, Format::Markdown).text;
        assert!(md.contains("[textarea name=\"d\" value=\"now\"]"), "{md}");
    }

    fn page(nodes: Vec<SnapNode>) -> String {
        snapshot(nodes, &Url::parse("http://h.test/").unwrap(), Format::Markdown).text
    }

    const BLOCK: (&str, &str) = (DISPLAY_ATTR, "block");
    const INV: (&str, &str) = (INVISIBLE_ATTR, "");

    #[test]
    fn styled_blocks_are_not_glued() {
        let price = el("p", &[BLOCK], vec![el("span", &[], vec![t("Price")]), el("span", &[BLOCK], vec![t("10 USD")])]);
        assert_eq!(page(vec![price]), "Price\n10 USD");
        let flex = el("div", &[(DISPLAY_ATTR, "flex")], vec![el("span", &[BLOCK], vec![t("s1")]), el("span", &[BLOCK], vec![t("s2")])]);
        assert_eq!(page(vec![flex]), "s1 s2");
        // Строчно-блочные буквы одного слова не разрываются.
        let word = [t("a"), el("span", &[(DISPLAY_ATTR, "inline-block")], vec![t("b")])];
        assert_eq!(page(Vec::from(word)), "ab");
    }

    #[test]
    fn styled_lines_of_pre_are_kept() {
        let line = |s: &str| el("span", &[BLOCK], vec![t(s)]);
        let code = el("code", &[(DISPLAY_ATTR, "grid")], vec![line("a"), t("\n"), line("  b")]);
        assert_eq!(page(vec![el("pre", &[BLOCK], vec![code])]), "```\na\n  b\n```");
    }

    #[test]
    fn invisible_is_left_out() {
        let menu = el("div", &[BLOCK, INV], vec![
            t("menu"),
            el("button", &[INV], vec![t("Hidden")]),
            el("a", &[("href", "/v")], vec![t("Shown")]),
        ]);
        assert_eq!(page(vec![menu, el("p", &[], vec![t("a"), el("span", &[INV], vec![t("b")])])]), "[Shown](http://h.test/v)\n\na");
        let row = el("tr", &[], vec![el("td", &[INV], vec![t("x")]), el("td", &[], vec![t("y")])]);
        let head = el("tr", &[], vec![el("th", &[], vec![t("A")]), el("th", &[], vec![t("B")])]);
        assert_eq!(page(vec![el("table", &[], vec![head, row])]), "| A | B |\n| --- | --- |\n|  | y |");
    }

    #[test]
    fn icons_take_their_names() {
        let svg = |title: &str| el("svg", &[], vec![el("title", &[("hidden", "")], vec![t(title)])]);
        let r = |n: &'static str| (REF_ATTR, n);
        assert_eq!(page(vec![el("button", &[("aria-label", "Close dialog"), r("5")], vec![svg("")])]), "[button type=\"submit\" ref=5] Close dialog");
        assert_eq!(page(vec![el("button", &[("title", "Settings")], vec![])]), "[button type=\"submit\"] Settings");
        assert_eq!(page(vec![el("button", &[], vec![el("img", &[("alt", "Menu"), ("src", "m.png")], vec![])])]), "[button type=\"submit\"] Menu");
        assert_eq!(page(vec![el("button", &[("aria-label", "Sort")], vec![t("Newest")])]), "[button type=\"submit\"] Sort (Newest)");
        assert_eq!(page(vec![el("a", &[("href", "/m"), r("6")], vec![svg("MDN")])]), "[MDN](http://h.test/m) [ref=6]");
        assert_eq!(page(vec![el("div", &[("role", "button"), ("aria-label", "Play"), r("7")], vec![t("\u{25b6}")])]), "Play \u{25b6} [ref=7]");
        assert_eq!(page(vec![el("div", &[("role", "combobox"), ("aria-label", "Country"), r("9")], vec![t("France")])]), "Country: France [ref=9]");
        assert_eq!(page(vec![el("div", &[("role", "tab"), r("3")], vec![svg("Home")])]), "Home [ref=3]");
        assert_eq!(page(vec![el("details", &[], vec![el("summary", &[r("8")], vec![t("More")])])]), "More [ref=8]");
        assert_eq!(page(vec![el("img", &[("title", "t"), ("src", "x.png")], vec![])]), "![t](http://h.test/x.png)");
    }

    /// Работа растёт с глубиной вложенных имён линейно, а не как 2^глубина.
    #[test]
    fn nested_names_are_walked_once() {
        let visits = |tag: &str, attrs: &[(&str, &str)], depth: usize| {
            let mut node = t("×");
            for _ in 0..depth {
                node = el(tag, attrs, vec![node]);
            }
            VISITS.with(|v| v.set(0));
            assert!(page(vec![node]).contains("Item"));
            VISITS.with(std::cell::Cell::get)
        };
        let named: &[(&str, &[(&str, &str)])] = &[
            ("div", &[("role", "treeitem"), ("aria-label", "Item"), (REF_ATTR, "1")]),
            ("span", &[("role", "button"), ("aria-label", "Item"), (REF_ATTR, "1")]),
            ("li", &[("role", "treeitem"), ("aria-label", "Item"), (REF_ATTR, "1")]),
            ("p", &[("role", "textbox"), ("aria-label", "Item"), (REF_ATTR, "1")]),
        ];
        for (tag, attrs) in named {
            let (short, long) = (visits(tag, attrs, 8), visits(tag, attrs, 16));
            assert!(long <= short * 3, "{tag}: глубина 8 — {short}, 16 — {long}");
        }
    }

    #[test]
    fn icon_glyphs_stay_out_of_names() {
        let icon = || el("i", &[(" ::before", "\u{f015}")], vec![]);
        let link = |c: Vec<SnapNode>| page(vec![el("a", &[("href", "/x")], c)]);
        assert_eq!(link(vec![icon(), t(" Home")]), "[Home](http://h.test/x)");
        let button = |a: &[(&str, &str)], c: Vec<SnapNode>| page(vec![el("button", a, c)]);
        assert_eq!(button(&[], vec![icon(), t(" Save")]), "[button type=\"submit\"] Save");
        assert_eq!(button(&[("title", "Menu")], vec![icon()]), "[button type=\"submit\"] Menu");
        // Кроме псевдоэлемента, ничего нет — он и есть подпись.
        assert_eq!(button(&[(" ::before", "Next")], vec![]), "[button type=\"submit\"] Next");
        assert_eq!(button(&[], vec![icon()]), "[button type=\"submit\"] \u{f015}");
    }

    #[test]
    fn names_are_not_lost_in_special_tags() {
        let named = |n: &'static str| [("role", "button"), ("aria-label", n), (REF_ATTR, "1")];
        assert_eq!(page(vec![el("h2", &named("Fold"), vec![])]), "## Fold [ref=1]");
        assert_eq!(page(vec![el("sup", &named("Note"), vec![t("*")])]), "<sup>Note</sup> [ref=1]");
        assert_eq!(page(vec![el("img", &named("Zoom"), vec![])]), "Zoom [ref=1]");
        // `ul` имени не печатает: имя внешней кнопки остаётся.
        let list = el("ul", &[("role", "tab"), ("aria-label", "Inner")], vec![]);
        assert!(page(vec![el("div", &named("Outer"), vec![list])]).starts_with("Outer"));
        let svg = el("svg", &[(" click", ""), (REF_ATTR, "2")], vec![el("title", &[], vec![t("Chart")]), el("text", &[], vec![t("42")])]);
        assert_eq!(page(vec![svg]), "Chart [ref=2]");
    }

    #[test]
    fn twenty_rows_are_data() {
        let table = |n: usize| {
            let rows = (0..n).map(|_| el("tr", &[], vec![el("td", &[], vec![t("a")])])).collect();
            page(vec![el("table", &[], rows)])
        };
        assert!(!table(19).contains('|') && table(20).starts_with("| a |\n| --- |"), "{}", table(20));
    }

    #[test]
    fn captions_of_layout_and_nested_tables_stay() {
        let row = || el("tr", &[], vec![el("td", &[], vec![t("a")]), el("td", &[], vec![t("b")])]);
        let table = |attrs: &[(&str, &str)]| el("table", attrs, vec![el("caption", &[], vec![t("Cap")]), row()]);
        assert_eq!(page(vec![table(&[("role", "presentation")])]), "Cap\na b");
        let head = el("tr", &[], vec![el("th", &[], vec![t("H")]), el("th", &[], vec![t("I")])]);
        let outer = el("table", &[], vec![head, el("tr", &[], vec![el("td", &[], vec![t("x")]), el("td", &[], vec![table(&[])])])]);
        assert_eq!(page(vec![outer]), "| H | I |\n| --- | --- |\n| x | Cap<br>a b |");
    }

    #[test]
    fn page_container_has_no_number() {
        let body = || {
            vec![
                el("h2", &[], vec![t("Head")]),
                el("a", &[("href", "/x"), (REF_ATTR, "3")], vec![t("More")]),
                el("button", &[(REF_ATTR, "4")], vec![t("Buy")]),
                el("div", &[(" click", ""), (REF_ATTR, "5")], vec![t("Own")]),
            ]
        };
        let shown = |attrs: &[(&str, &str)]| {
            let mut nodes = vec![el("div", attrs, body())];
            crate::aria::number(&mut nodes, false, &mut |r, _, _| r);
            page(nodes)
        };
        let s = shown(&[(" click", ""), (REF_ATTR, "1")]);
        assert_eq!(s, shown(&[]));
        assert_eq!(s, "## Head\n\n[More](http://h.test/x) [ref=3] [button type=\"submit\" ref=4] Buy\nOwn [ref=5]");
    }

    #[test]
    fn frame_content_stands_in_its_place() {
        let frame = el("iframe", &[], vec![el("html", &[], vec![el("body", &[], vec![t("Inside")])])]);
        assert_eq!(page(vec![t("a"), frame, t("b")]), "a\nInside\nb");
        let html = convert("<p>a</p><iframe src=/f>no frames</iframe>", &Url::parse("http://h.test/").unwrap(), Format::Markdown);
        assert_eq!(html.text, "a");
    }

    #[test]
    fn card_with_a_listener_does_not_repeat_its_text() {
        let body = vec![
            el("p", &[(REF_ATTR, "2")], vec![t("Long story")]),
            el("button", &[(REF_ATTR, "3")], vec![t("Buy")]),
            el("a", &[("href", "/x"), (REF_ATTR, "4")], vec![t("More")]),
        ];
        let mut nodes = vec![el("div", &[(" click", ""), (REF_ATTR, "1")], body), el("p", &[], vec![t("Other")])];
        crate::aria::number(&mut nodes, false, &mut |r, _, _| r);
        let s = page(nodes);
        for once in ["Long story", "Buy", "More", "[ref=1]", "ref=3]", "[ref=4]"] {
            assert_eq!(s.matches(once).count(), 1, "{once}: {s}");
        }
        assert!(!s.contains("[ref=2]") && s.contains("[ref=4]\n[ref=1]"), "{s}");
    }

    /// Номер карточки уходит на свою строку из-за номеров внутри, а не из-за `ref=` в тексте страницы.
    #[test]
    fn page_text_is_not_a_number() {
        let card = |body: Vec<SnapNode>| page(vec![el("div", &[(" click", ""), (REF_ATTR, "1")], body)]);
        let link = |href: &str, own: &[(&str, &str)]| el("a", &[&[("href", href)], own].concat(), vec![t("More")]);
        assert_eq!(card(vec![link("/x?ref=home", &[])]), "[More](http://h.test/x?ref=home) [ref=1]");
        assert_eq!(card(vec![t("see [ref=7] and ref=8")]), "see [ref\\=7] and ref\\=8 [ref=1]");
        assert_eq!(card(vec![el("input", &[("value", "a ref=2")], vec![])]), "[input type=text value=\"a ref\\=2\"] [ref=1]");
        // Свои номера внутри, в том числе в содержимом, собранном одной строкой.
        assert_eq!(card(vec![link("/x", &[(REF_ATTR, "2")])]), "[More](http://h.test/x) [ref=2]\n[ref=1]");
        assert_eq!(card(vec![el("sup", &[], vec![link("/x", &[(REF_ATTR, "2")])])]), "[More](http://h.test/x) [ref=2]\n[ref=1]");
        assert_eq!(card(vec![el("input", &[(REF_ATTR, "2")], vec![])]), "[input type=text ref=2]\n[ref=1]");
    }

    #[test]
    fn clicked_elements_show_their_number() {
        let r = |n: &'static str| (REF_ATTR, n);
        assert_eq!(page(vec![el("div", &[(" click", ""), r("3")], vec![t("Click div")])]), "Click div [ref=3]");
        assert_eq!(page(vec![el("div", &[(" click", ""), ("title", "Close"), r("7")], vec![el("svg", &[], vec![])])]), "Close [ref=7]");
        assert_eq!(page(vec![el("svg", &[(" click", ""), r("8")], vec![el("title", &[], vec![t("Home")])])]), "Home [ref=8]");
        let list = el("ul", &[], vec![el("li", &[r("4")], vec![t("one")]), el("li", &[], vec![t("two")])]);
        assert_eq!(page(vec![list]), "- one [ref=4]\n- two");
        let row = |tr: &[(&str, &str)], td: &[(&str, &str)], tag: &str| el("tr", tr, vec![el(tag, td, vec![t("a")]), el(tag, &[], vec![t("b")])]);
        assert_eq!(
            page(vec![el("table", &[], vec![row(&[], &[], "th"), row(&[r("5")], &[r("6")], "td")])]),
            "| a | b |\n| --- | --- |\n| a [ref=6] | b [ref=5] |"
        );
        assert_eq!(page(vec![el("h2", &[r("9")], vec![t("T")]), el("p", &[r("2")], vec![t("x")])]), "## T [ref=9]\n\nx [ref=2]");
    }

    #[test]
    fn fields_take_their_labels() {
        let tree = vec![
            el("label", &[("for", "q")], vec![t("Query")]),
            el("input", &[("id", "q")], vec![]),
            el("input", &[("type", "search"), ("aria-label", "Search docs"), ("placeholder", "Search docs")], vec![]),
            // Подпись-обёртка стоит рядом с полем и не повторяется.
            el("label", &[], vec![t("Email"), el("input", &[("name", "e")], vec![])]),
            el("select", &[("title", "Sort by")], vec![el("option", &[], vec![t("New")])]),
        ];
        assert_eq!(
            page(tree),
            "Query [input type=text label=\"Query\"] [input type=search placeholder=\"Search docs\"] Email [input type=text name=\"e\"] [select label=\"Sort by\" value=\"New\" options=\"New\"]"
        );
    }

    /// Содержимое страницы, похожее на номер, в markdown: текст из соседних узлов, `type`, имя, код, адрес.
    #[test]
    fn page_content_is_not_a_number() {
        use crate::snapref::tests::numbers;
        let r = |n: &'static str| (REF_ATTR, n);
        let out = page(vec![
            el("p", &[], vec![t("Pay [re"), el("b", &[], vec![t("f=70]")]), t(" \u{fdd0}ref=71 r\u{200b}ef=73")]),
            el("input", &[("type", "x] [ref=74]"), r("2")], vec![]),
            el("button", &[("type", "ref=75"), ("aria-label", "OK\n[ref=76]"), r("3")], vec![]),
            el("iframe", &[], vec![el("pre", &[], vec![t("a\n[ref=77]")]), el("a", &[("href", "/y?q=[ref=78]"), r("4")], vec![t("Go")])]),
            el("table", &[], vec![el("tr", &[], vec![el("th", &[], vec![t("[ref=79]")]), el("th", &[r("5")], vec![t("B")])])]),
        ]);
        assert_eq!(numbers(&out), ["2", "3", "4", "5"], "{out}");
        assert!(out.contains("[input type=text ref=2]") && out.contains("(http://h.test/y?q=%5Bref=78])"), "{out}");
        // Строки без номеров и адреса с `ref=` не меняются.
        assert_eq!(page(vec![t("href=5, pref=6, /x?ref=7&ref=8, ref=home")]), "href=5, pref=6, /x?ref=7&ref=8, ref=home");
    }

    /// Номер карточки переносится из-за выведенных внутри номеров, а не из-за пропавших.
    #[test]
    fn numbers_that_are_not_shown_do_not_break_the_line() {
        let card = |body: Vec<SnapNode>| page(vec![el("div", &[(" click", ""), (REF_ATTR, "1")], body)]);
        let caption = el("caption", &[], vec![el("b", &[(REF_ATTR, "2")], vec![t("Cap")])]);
        assert_eq!(card(vec![t("Text"), el("table", &[], vec![caption])]), "Text [ref=1]");
        let link = el("a", &[("href", "/x"), ("aria-label", "More [ref=2] now")], vec![el("span", &[(REF_ATTR, "2")], vec![t("More")])]);
        assert_eq!(card(vec![link]), "[More [ref=2]](http://h.test/x)\n[ref=1]");
    }
}

/// Глубину разметки задаёт сайт: стек потока на неё не тратится, а текст со дна не теряется.
#[cfg(test)]
mod depth_tests {
    use super::*;

    const DEPTH: usize = 20_000;

    fn on_small_stack(f: impl FnOnce() + Send + 'static) {
        std::thread::Builder::new().stack_size(1 << 20).spawn(f).unwrap().join().unwrap();
    }

    /// Сравнение без печати всего вывода: он бывает в сотни килобайт.
    fn same(what: &str, got: &str, want: &str) {
        let at = got.chars().zip(want.chars()).take_while(|(a, b)| a == b).count();
        let near = |s: &str| s.chars().skip(at.saturating_sub(20)).take(60).collect::<String>();
        assert!(got == want, "{what}: длина {} вместо {}, расходится с {at}: {:?} вместо {:?}", got.len(), want.len(), near(got), near(want));
    }

    /// Дерево страницы, где `open` вложен [`DEPTH`] раз. Две вложенности разбирает html5ever, остальные —
    /// копии второй: сам разбор `div` или `li` квадратичен по глубине, в отладочной сборке это минуты.
    /// Разбор на полной глубине — в [`deep_parsed`].
    fn deep(page: impl Fn(usize) -> String) -> Vec<Node> {
        let path = |dom: &[Node]| {
            let bottom = dom.iter().position(|n| matches!(&n.kind, Kind::Text(t) if t == "дно")).unwrap();
            std::iter::successors(dom[bottom].parent, |&p| dom[p].parent).collect::<Vec<_>>()
        };
        let mut dom = parse(&page(2));
        let up = path(&dom);
        let unit = up.len() - path(&parse(&page(1))).len();
        // Ссылка на дне, если она есть, остаётся на дне.
        let skip = usize::from(attr_of(&dom[up[0]].kind) == Some("/x"));
        let level: Vec<usize> = up[skip..skip + unit].iter().rev().copied().collect();
        let mut last = up[skip];
        let bottom = std::mem::take(&mut dom[last].children);
        for _ in 2..DEPTH {
            for &from in &level {
                let Kind::Element { name, attrs } = &dom[from].kind else { unreachable!() };
                let kind = Kind::Element { name: name.clone(), attrs: attrs.clone() };
                let id = dom.len();
                dom.push(Node { kind, parent: Some(last), children: Vec::new() });
                dom[last].children.push(id);
                last = id;
            }
        }
        for &c in &bottom {
            dom[c].parent = Some(last);
        }
        dom[last].children = bottom;
        dom
    }

    fn attr_of(kind: &Kind) -> Option<&str> {
        let Kind::Element { attrs, .. } = kind else { return None };
        attr(attrs, "href")
    }

    /// `text` и `markdown` — ожидаемый вывод куска с `дно` на дне.
    fn check(open: &'static str, close: &'static str, text: String, markdown: String) {
        on_small_stack(move || {
            let url = Url::parse("https://e.test/a").unwrap();
            let page = |bottom: &str| {
                let bottom = bottom.to_string();
                deep(move |n| format!("<p>верх</p>{}{bottom}{}<p>конец</p>", open.repeat(n), close.repeat(n)))
            };
            let dom = page("дно");
            for (format, want) in [(Format::Text, text), (Format::Markdown, markdown)] {
                same(&format!("{open} {format:?}"), &convert_dom(&dom, &url, format, false).text, &format!("верх\n\n{want}\n\nконец"));
            }
            let found = collect_links(&page("<a href=/x>дно</a>"), &url);
            let own = if open.contains("href") { DEPTH } else { 0 };
            assert_eq!(found.len(), own + 1, "{open}");
            assert!(found[..own].iter().all(|(u, t)| u == "https://e.test/l" && t == "дно"), "{open}");
            assert_eq!(found[own], ("https://e.test/x".to_string(), "дно".to_string()), "{open}");
        });
    }

    /// Весь путь от разметки, вместе с разбором.
    #[test]
    fn deep_parsed() {
        on_small_stack(|| {
            let url = Url::parse("https://e.test/a").unwrap();
            for (open, close) in [("<i>", "</i>"), ("<table><tr><td>", "</td></tr></table>")] {
                let page = format!("<p>верх</p>{}<a href=/x>дно</a>{}<p>конец</p>", open.repeat(DEPTH), close.repeat(DEPTH));
                same(open, &convert(&page, &url, Format::Text).text, "верх\n\nдно\n\nконец");
                same(open, &convert(&page, &url, Format::Markdown).text, "верх\n\n[дно](https://e.test/x)\n\nконец");
                assert_eq!(links(&page, &url), [("https://e.test/x".to_string(), "дно".to_string())], "{open}");
            }
        });
    }

    #[test]
    fn deep_inline() {
        check("<i>", "</i>", "дно".into(), "дно".into());
    }

    #[test]
    fn deep_blocks() {
        check("<div>", "</div>", "дно".into(), "дно".into());
    }

    /// Ссылка в ссылке напрямую не разбирается, а через `object` — да.
    #[test]
    fn deep_links() {
        let md = format!("{}дно{}", "[".repeat(DEPTH), "](https://e.test/l)".repeat(DEPTH));
        check("<a href=/l><object>", "</object></a>", "дно".into(), md);
    }

    #[test]
    fn deep_lists() {
        let line = format!("{}- дно", "  ".repeat(DEPTH - 1));
        check("<ul><li>", "</li></ul>", line.clone(), line);
    }

    #[test]
    fn deep_quotes() {
        check("<blockquote>", "</blockquote>", format!("{}дно", "  ".repeat(DEPTH)), format!("{}дно", "> ".repeat(DEPTH)));
    }

    #[test]
    fn deep_pre() {
        check("<pre>", "</pre>", "дно".into(), "```\nдно\n```".into());
    }

    #[test]
    fn deep_layout_tables() {
        check("<table><tr><td>", "</td></tr></table>", "дно".into(), "дно".into());
    }

    /// Внешняя таблица — таблица данных, остальные лежат в её ячейке.
    #[test]
    fn deep_data_tables() {
        check("<table><tr><th>", "</th></tr></table>", "дно".into(), "| дно |\n| --- |".into());
    }

    #[test]
    fn deep_shifted() {
        check("<sup>", "</sup>", "дно".into(), format!("{}дно{}", "<sup>".repeat(DEPTH), "</sup>".repeat(DEPTH)));
    }

    /// Текст внутри глубокой ссылки: блоки в ней разделяют слова.
    #[test]
    fn deep_blocks_in_a_link() {
        on_small_stack(|| {
            let dom = deep(|n| format!("<a href=/x>до{}дно{}после</a>", "<div>".repeat(n), "</div>".repeat(n)));
            let url = Url::parse("https://e.test/a").unwrap();
            assert_eq!(collect_links(&dom, &url), [("https://e.test/x".to_string(), "до дно после".to_string())]);
            assert_eq!(convert_dom(&dom, &url, Format::Markdown, false).text, "[до дно после](https://e.test/x)");
        });
    }

    /// Дерево снимка: сборка, поля форм и освобождение — тоже без рекурсии.
    #[test]
    fn deep_snapshot() {
        on_small_stack(|| {
            let url = Url::parse("https://e.test/a").unwrap();
            let show = |tag: &str| {
                let mut node = SnapNode::Text("дно".into());
                for _ in 0..DEPTH {
                    node = SnapNode::Element { tag: tag.into(), attrs: Vec::new(), children: vec![node] };
                }
                let mut dom = vec![Node { kind: Kind::Document, parent: None, children: Vec::new() }];
                build(&mut dom, vec![node]);
                convert_dom(&dom, &url, Format::Markdown, true).text
            };
            same("div", &show("div"), "дно");
            same("button", &show("button"), &format!("{}дно", "[button type=\"submit\"] ".repeat(DEPTH)));
        });
    }
}
