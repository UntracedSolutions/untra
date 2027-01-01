//! Разбор XML 1.0 (5-я ред.) с пространствами имён — источник событий для построителя
//! дерева `xml.rs` (Blink `XMLDocumentParserRs` над `xml-rs` с настройками `xml_ffi.rs`):
//! без проверки по DTD; внутреннее подмножество DOCTYPE разбирается, его внутренние
//! общие сущности подставляются (в содержимом — с разметкой), внешние не загружаются;
//! первая ошибка корректности (well-formedness) фатальна.
//!
//! Чего не повторить: тексты ошибок `xml-rs` (исходника крейта в справочниках нет) —
//! здесь близкие по смыслу, позиция — место обнаружения.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::rc::Rc;

pub(crate) const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
pub(crate) const XMLNS_NS: &str = "http://www.w3.org/2000/xmlns/";

/// Обычный атрибут элемента (объявления пространств имён идут отдельно).
pub(crate) struct XmlAttr {
    pub prefix: Option<String>,
    pub local: String,
    pub ns: Option<String>,
    pub value: String,
}

pub(crate) enum Event {
    Doctype { name: String, public: String, system: String },
    /// `ns_decls` — объявления `xmlns`/`xmlns:p` этого элемента, по префиксу ("" первым);
    /// `line` — строка (с 1) конца открывающего тега (внутри сущности — ссылки на неё).
    Start { prefix: Option<String>, local: String, ns: Option<String>, ns_decls: Vec<(String, String)>, attrs: Vec<XmlAttr>, line: u32 },
    End,
    /// Текст подряд, включая подстановки ссылок, — одним событием.
    Text(String),
    CData(String),
    Comment(String),
    Pi { target: String, data: String },
    /// Объявление `<?xml …?>`: `encoding` и `standalone` как объявлены (Blink `StartDocument`).
    Decl { encoding: Option<String>, standalone: Option<bool> },
}

/// Фатальная ошибка: строка и столбец с 1.
#[derive(Debug, PartialEq)]
pub(crate) struct XmlError {
    pub line: usize,
    pub col: usize,
    pub msg: String,
}

enum Fail {
    Err(XmlError),
    /// Построитель остановил разбор (`Err` приёмника), ошибка уже снабжена позицией.
    Halt(XmlError),
}

type R<T> = Result<T, Fail>;

#[derive(Clone)]
enum Entity {
    Internal(Rc<[char]>),
    External,
}

/// Предел суммарной длины подстановок сущностей (защита от «миллиарда смешков»).
const MAX_EXPANSION: usize = 1 << 22;

/// Предел вложенности раскрываемых сущностей (libxml2 `xmlCtxtPushInput`: с `XML_PARSE_HUGE`,
/// который ставит Blink `XMLDocumentParser`, — 40). Раскрытие рекурсивно: без предела цепочка
/// разных сущностей переполняет стек.
const MAX_ENTITY_DEPTH: usize = 40;

/// Открытые имена (Blink `MatchesXHTMLSubsetDTD`): с ними действуют именованные ссылки HTML.
const XHTML_PUBLIC_IDS: &[&str] = &[
    "-//W3C//DTD XHTML 1.0 Transitional//EN",
    "-//W3C//DTD XHTML 1.1//EN",
    "-//W3C//DTD XHTML 1.0 Strict//EN",
    "-//W3C//DTD XHTML 1.0 Frameset//EN",
    "-//W3C//DTD XHTML Basic 1.0//EN",
    "-//W3C//DTD XHTML 1.1 plus MathML 2.0//EN",
    "-//W3C//DTD XHTML 1.1 plus MathML 2.0 plus SVG 1.1//EN",
    "-//W3C//DTD MathML 2.0//EN",
    "-//WAPFORUM//DTD XHTML Mobile 1.0//EN",
    "-//WAPFORUM//DTD XHTML Mobile 1.1//EN",
    "-//WAPFORUM//DTD XHTML Mobile 1.2//EN",
];

/// Разбирает `input`, передавая события `sink`. `Err` приёмника останавливает разбор
/// фатальной ошибкой с его текстом в текущей позиции.
pub(crate) fn parse(input: &str, sink: &mut dyn FnMut(Event) -> Result<(), String>) -> Result<(), XmlError> {
    // xml_ffi `append_to_source`: ведущий BOM снимается; XML 1.0 §2.11 — концы строк.
    let input = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    let mut chars = Vec::with_capacity(input.len());
    let mut it = input.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\r' {
            if it.peek() == Some(&'\n') {
                it.next();
            }
            chars.push('\n');
        } else {
            chars.push(c);
        }
    }
    let mut p = Parser {
        src: Rc::from(chars),
        pos: 0,
        frames: Vec::new(),
        entities: HashMap::new(),
        html_entities: false,
        ns: vec![("xml".into(), XML_NS.into()), ("xmlns".into(), XMLNS_NS.into())],
        open: Vec::new(),
        text: String::new(),
        expanded: 0,
        line_mark: (0, 1),
        sink,
    };
    match p.document() {
        Ok(()) => Ok(()),
        Err(Fail::Err(e) | Fail::Halt(e)) => Err(e),
    }
}

struct Parser<'a> {
    src: Rc<[char]>,
    pos: usize,
    /// Раскрываемые сущности: имя, внешний источник и позиция в нём.
    frames: Vec<(String, Rc<[char]>, usize)>,
    entities: HashMap<String, Entity>,
    html_entities: bool,
    /// Привязки префиксов (последняя побеждает); "" — пространство по умолчанию.
    ns: Vec<(String, String)>,
    /// Открытые элементы: полное имя и высота `ns` до их объявлений.
    open: Vec<(String, usize)>,
    text: String,
    expanded: usize,
    /// Позиция во внешнем источнике и её строка: [`Parser::line`] считает от неё вперёд.
    line_mark: (usize, u32),
    sink: &'a mut dyn FnMut(Event) -> Result<(), String>,
}

fn is_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r')
}

pub(crate) fn is_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..)
}

pub(crate) fn is_name_start(c: char) -> bool {
    matches!(c,
        ':' | 'A'..='Z' | '_' | 'a'..='z' | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}'
        | '\u{F8}'..='\u{2FF}' | '\u{370}'..='\u{37D}' | '\u{37F}'..='\u{1FFF}'
        | '\u{200C}'..='\u{200D}' | '\u{2070}'..='\u{218F}' | '\u{2C00}'..='\u{2FEF}'
        | '\u{3001}'..='\u{D7FF}' | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}'
        | '\u{10000}'..='\u{EFFFF}')
}

pub(crate) fn is_name_char(c: char) -> bool {
    is_name_start(c)
        || matches!(c, '-' | '.' | '0'..='9' | '\u{B7}' | '\u{300}'..='\u{36F}' | '\u{203F}'..='\u{2040}')
}

fn is_ncname(s: &str) -> bool {
    let mut it = s.chars();
    it.next().is_some_and(|c| c != ':' && is_name_start(c)) && it.all(|c| c != ':' && is_name_char(c))
}

fn is_pubid_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || " \n\r-'()+,./:=?;!*#@$_%".contains(c)
}

/// Префикс и локальная часть полного имени (Namespaces in XML, `QName`).
fn split_qname(q: &str) -> Option<(Option<&str>, &str)> {
    match q.split_once(':') {
        Some((p, l)) => (is_ncname(p) && is_ncname(l)).then_some((Some(p), l)),
        None => is_ncname(q).then_some((None, q)),
    }
}

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.src.get(self.pos).copied()
    }

    fn at(&self, i: usize) -> Option<char> {
        self.src.get(self.pos + i).copied()
    }

    fn starts(&self, s: &str) -> bool {
        s.chars().enumerate().all(|(i, c)| self.src.get(self.pos + i) == Some(&c))
    }

    fn eat(&mut self, s: &str) -> bool {
        if self.starts(s) {
            self.pos += s.chars().count();
            true
        } else {
            false
        }
    }

    fn skip_ws(&mut self) -> bool {
        let start = self.pos;
        while self.peek().is_some_and(is_ws) {
            self.pos += 1;
        }
        self.pos > start
    }

    /// Позиция для сообщения: внутри сущности — место ссылки на самую внешнюю.
    fn position(&self, pos: usize) -> (usize, usize) {
        let (src, pos) = match self.frames.first() {
            Some((_, s, p)) => (s, *p),
            None => (&self.src, pos),
        };
        let mut line = 1;
        let mut col = 1;
        for &c in &src[..pos.min(src.len())] {
            if c == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
        }
        (line, col)
    }

    /// Строка текущей позиции (как у [`Parser::position`]) за время, линейное по входу.
    fn line(&mut self) -> u32 {
        let (src, pos) = match self.frames.first() {
            Some((_, s, p)) => (s, *p),
            None => (&self.src, self.pos),
        };
        let pos = pos.min(src.len());
        if pos < self.line_mark.0 {
            self.line_mark = (0, 1);
        }
        let (from, line) = self.line_mark;
        let n = src[from..pos].iter().filter(|&&c| c == '\n').count();
        let line = line.saturating_add(u32::try_from(n).unwrap_or(u32::MAX));
        self.line_mark = (pos, line);
        line
    }

    fn err_at(&self, pos: usize, msg: impl Into<String>) -> Fail {
        let (line, col) = self.position(pos);
        Fail::Err(XmlError { line, col, msg: msg.into() })
    }

    fn err(&self, msg: impl Into<String>) -> Fail {
        self.err_at(self.pos, msg)
    }

    fn eof(&self) -> Fail {
        self.err("Unexpected end of stream")
    }

    fn unexpected(&self) -> Fail {
        match self.peek() {
            Some(c) => self.err(format!("Unexpected token: {c}")),
            None => self.eof(),
        }
    }

    fn emit(&mut self, e: Event) -> R<()> {
        (self.sink)(e).map_err(|msg| {
            let (line, col) = self.position(self.pos);
            Fail::Halt(XmlError { line, col, msg })
        })
    }

    fn flush(&mut self) -> R<()> {
        if self.text.is_empty() {
            return Ok(());
        }
        let t = std::mem::take(&mut self.text);
        self.emit(Event::Text(t))
    }

    fn require_ws(&mut self) -> R<()> {
        if self.skip_ws() { Ok(()) } else { Err(self.unexpected()) }
    }

    fn name(&mut self) -> R<String> {
        match self.peek() {
            Some(c) if is_name_start(c) => {}
            _ => return Err(self.unexpected()),
        }
        let start = self.pos;
        while self.peek().is_some_and(is_name_char) {
            self.pos += 1;
        }
        Ok(self.src[start..self.pos].iter().collect())
    }

    /// Текст до `end` (не включая), с проверкой символов.
    fn until(&mut self, end: &str, what: &str) -> R<String> {
        let mut out = String::new();
        loop {
            if self.eat(end) {
                return Ok(out);
            }
            match self.peek() {
                None => return Err(self.err(format!("Unclosed {what}"))),
                Some(c) if !is_char(c) => return Err(self.err(format!("Invalid character U+{:04X}", u32::from(c)))),
                Some(c) => {
                    out.push(c);
                    self.pos += 1;
                }
            }
        }
    }

    fn quoted(&mut self) -> R<(char, usize)> {
        match self.peek() {
            Some(q @ ('"' | '\'')) => {
                self.pos += 1;
                Ok((q, self.pos))
            }
            _ => Err(self.unexpected()),
        }
    }

    fn literal(&mut self, pubid: bool) -> R<String> {
        let (q, _) = self.quoted()?;
        let mut out = String::new();
        loop {
            match self.peek() {
                None => return Err(self.eof()),
                Some(c) if c == q => {
                    self.pos += 1;
                    return Ok(out);
                }
                Some(c) if !is_char(c) || (pubid && !is_pubid_char(c)) => return Err(self.unexpected()),
                Some(c) => {
                    out.push(c);
                    self.pos += 1;
                }
            }
        }
    }

    fn document(&mut self) -> R<()> {
        if self.starts("<?xml") && self.at(5).is_some_and(is_ws) {
            self.xml_decl()?;
        }
        let (mut doctype, mut root) = (false, false);
        loop {
            self.skip_ws();
            let Some(c) = self.peek() else { break };
            if c != '<' {
                return Err(self.err(format!("Unexpected characters outside the root element: {c}")));
            }
            if self.starts("<?") {
                let (target, data) = self.pi()?;
                self.emit(Event::Pi { target, data })?;
            } else if self.starts("<!--") {
                let c = self.comment()?;
                self.emit(Event::Comment(c))?;
            } else if self.starts("<!DOCTYPE") && !doctype && !root {
                self.doctype()?;
                doctype = true;
            } else if root || self.starts("<!") || self.starts("</") {
                return Err(self.err("Unexpected characters outside the root element: <"));
            } else {
                root = true;
                self.start_tag()?;
                self.content(false)?;
            }
        }
        if !root {
            return Err(self.err("Unexpected end of stream: no root element found"));
        }
        Ok(())
    }

    fn xml_decl(&mut self) -> R<()> {
        self.pos += 5;
        let mut seen = 0;
        let (mut encoding, mut standalone) = (None, None);
        loop {
            let ws = self.skip_ws();
            if self.eat("?>") {
                break;
            }
            if !ws {
                return Err(self.unexpected());
            }
            let at = self.pos;
            let n = self.name()?;
            self.skip_ws();
            if !self.eat("=") {
                return Err(self.unexpected());
            }
            self.skip_ws();
            let v = self.literal(false)?;
            let ok = match (n.as_str(), seen) {
                ("version", 0) => {
                    let ok = v.strip_prefix("1.").is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()));
                    if !ok {
                        return Err(self.err_at(at, format!("Invalid XML version: {v}")));
                    }
                    seen = 1;
                    true
                }
                ("encoding", 1) => {
                    let mut it = v.chars();
                    let ok = it.next().is_some_and(|c| c.is_ascii_alphabetic())
                        && it.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
                    seen = 2;
                    encoding = Some(v.clone());
                    ok
                }
                ("standalone", 1 | 2) => {
                    if v != "yes" && v != "no" {
                        return Err(self.err_at(at, format!("Invalid standalone declaration value: {v}")));
                    }
                    seen = 3;
                    standalone = Some(v == "yes");
                    true
                }
                _ => false,
            };
            if !ok {
                return Err(self.err_at(at, format!("Unexpected name inside XML declaration: {n}")));
            }
        }
        if seen == 0 {
            return Err(self.err("Unexpected name inside XML declaration: version is missing"));
        }
        self.emit(Event::Decl { encoding, standalone })?;
        Ok(())
    }

    fn pi(&mut self) -> R<(String, String)> {
        self.pos += 2;
        let at = self.pos;
        let target = self.name()?;
        if target.eq_ignore_ascii_case("xml") {
            return Err(self.err_at(at, format!("Invalid processing instruction: <?{target} - \"<?xml\"-like PI is only valid at the beginning of the document")));
        }
        if self.eat("?>") {
            return Ok((target, String::new()));
        }
        self.require_ws()?;
        let data = self.until("?>", "processing instruction")?;
        Ok((target, data))
    }

    fn comment(&mut self) -> R<String> {
        self.pos += 4;
        let mut out = String::new();
        loop {
            if self.starts("--") {
                if self.at(2) == Some('>') {
                    self.pos += 3;
                    return Ok(out);
                }
                return Err(self.err("Unexpected token '--' before comment end"));
            }
            match self.peek() {
                None => return Err(self.err("Unclosed comment")),
                Some(c) if !is_char(c) => return Err(self.err(format!("Invalid character U+{:04X}", u32::from(c)))),
                Some(c) => {
                    out.push(c);
                    self.pos += 1;
                }
            }
        }
    }

    fn doctype(&mut self) -> R<()> {
        self.pos += 9;
        self.require_ws()?;
        let name = self.name()?;
        let ws = self.skip_ws();
        let (mut public, mut system) = (String::new(), String::new());
        if ws && self.eat("PUBLIC") {
            self.require_ws()?;
            public = self.literal(true)?;
            self.require_ws()?;
            system = self.literal(false)?;
            self.skip_ws();
        } else if ws && self.eat("SYSTEM") {
            self.require_ws()?;
            system = self.literal(false)?;
            self.skip_ws();
        }
        if self.eat("[") {
            self.internal_subset()?;
            self.skip_ws();
        }
        if !self.eat(">") {
            return Err(self.unexpected());
        }
        if XHTML_PUBLIC_IDS.contains(&public.as_str()) {
            self.html_entities = true;
        }
        self.emit(Event::Doctype { name, public, system })
    }

    fn internal_subset(&mut self) -> R<()> {
        loop {
            self.skip_ws();
            match self.peek() {
                None => return Err(self.eof()),
                Some(']') => {
                    self.pos += 1;
                    return Ok(());
                }
                Some('%') => {
                    // Ссылка на параметрическую сущность: внешние не загружаются (как `xml-rs`).
                    self.pos += 1;
                    self.name()?;
                    if !self.eat(";") {
                        return Err(self.unexpected());
                    }
                }
                _ if self.starts("<!--") => {
                    self.comment()?;
                }
                _ if self.starts("<?") => {
                    self.pi()?;
                }
                _ if self.starts("<!ENTITY") => self.entity_decl()?,
                _ if self.starts("<!ELEMENT") || self.starts("<!ATTLIST") || self.starts("<!NOTATION") => {
                    self.pos += 2;
                    self.name()?;
                    self.require_ws()?;
                    loop {
                        match self.peek() {
                            None => return Err(self.eof()),
                            Some('>') => {
                                self.pos += 1;
                                break;
                            }
                            Some('"' | '\'') => {
                                self.literal(false)?;
                            }
                            Some(_) => self.pos += 1,
                        }
                    }
                }
                _ => return Err(self.unexpected()),
            }
        }
    }

    fn entity_decl(&mut self) -> R<()> {
        self.pos += 8;
        self.require_ws()?;
        let param = self.eat("%");
        if param {
            self.require_ws()?;
        }
        let name = self.name()?;
        if name.contains(':') {
            return Err(self.err(format!("Qualified name is invalid: {name}")));
        }
        self.require_ws()?;
        let value = if self.starts("SYSTEM") || self.starts("PUBLIC") {
            let public = self.eat("PUBLIC");
            if !public {
                self.pos += 6;
            }
            self.require_ws()?;
            if public {
                self.literal(true)?;
                self.require_ws()?;
            }
            self.literal(false)?;
            let ws = self.skip_ws();
            if ws && !param && self.eat("NDATA") {
                self.require_ws()?;
                self.name()?;
            }
            Entity::External
        } else {
            Entity::Internal(self.entity_value()?)
        };
        self.skip_ws();
        if !self.eat(">") {
            return Err(self.unexpected());
        }
        // XML 1.0 §4.2: первое объявление действует; предопределённые не переопределяются.
        if !param && !matches!(name.as_str(), "lt" | "gt" | "amp" | "apos" | "quot") {
            self.entities.entry(name).or_insert(value);
        }
        Ok(())
    }

    /// `EntityValue`: символьные ссылки раскрываются при объявлении, общие — обходятся.
    fn entity_value(&mut self) -> R<Rc<[char]>> {
        let (q, _) = self.quoted()?;
        let mut out = Vec::new();
        loop {
            match self.peek() {
                None => return Err(self.eof()),
                Some(c) if c == q => {
                    self.pos += 1;
                    return Ok(Rc::from(out));
                }
                Some('%') => return Err(self.err("Parameter entity references are not allowed in the internal subset")),
                Some('&') if self.at(1) == Some('#') => out.push(self.char_ref()?),
                Some('&') => {
                    self.pos += 1;
                    let n = self.name()?;
                    if !self.eat(";") {
                        return Err(self.unexpected());
                    }
                    out.push('&');
                    out.extend(n.chars());
                    out.push(';');
                }
                Some(c) if !is_char(c) => return Err(self.unexpected()),
                Some(c) => {
                    out.push(c);
                    self.pos += 1;
                }
            }
        }
    }

    /// `&#…;` у курсора.
    fn char_ref(&mut self) -> R<char> {
        let at = self.pos;
        self.pos += 2;
        let hex = self.eat("x");
        let start = self.pos;
        while self.peek().is_some_and(|c| if hex { c.is_ascii_hexdigit() } else { c.is_ascii_digit() }) {
            self.pos += 1;
        }
        let digits: String = self.src[start..self.pos].iter().collect();
        if digits.is_empty() || !self.eat(";") {
            return Err(self.err_at(at, format!("Invalid numeric entity: {digits}")));
        }
        let v = u32::from_str_radix(&digits, if hex { 16 } else { 10 }).ok();
        match v.and_then(char::from_u32).filter(|&c| is_char(c)) {
            Some(c) => Ok(c),
            None => Err(self.err_at(at, format!("Invalid character entity: {digits}"))),
        }
    }

    /// Имя общей сущности после `&` (курсор на `&`).
    fn entity_name(&mut self) -> R<String> {
        self.pos += 1;
        let n = self.name()?;
        if !self.eat(";") {
            return Err(self.unexpected());
        }
        Ok(n)
    }

    fn predefined(name: &str) -> Option<char> {
        Some(match name {
            "lt" => '<',
            "gt" => '>',
            "amp" => '&',
            "apos" => '\'',
            "quot" => '"',
            _ => return None,
        })
    }

    /// Именованная ссылка HTML (с публичным id XHTML, Blink `add_xhtml_entities`).
    fn html_entity(&self, name: &str) -> Option<String> {
        if !self.html_entities {
            return None;
        }
        let (a, b) = *html5ever::data::NAMED_ENTITIES.get(format!("{name};").as_str())?;
        let mut s = String::new();
        s.extend(char::from_u32(a));
        if b != 0 {
            s.extend(char::from_u32(b));
        }
        Some(s)
    }

    /// Вход в текст сущности: дальнейший разбор идёт по нему до конца.
    fn enter(&mut self, at: usize, name: String, text: Rc<[char]>) -> R<()> {
        if self.frames.iter().any(|(n, ..)| *n == name) {
            return Err(self.err_at(at, format!("Recursive entity: {name}")));
        }
        if self.frames.len() >= MAX_ENTITY_DEPTH {
            return Err(self.err_at(at, "Maximum entity nesting depth exceeded"));
        }
        self.expanded += text.len();
        if self.expanded > MAX_EXPANSION {
            return Err(self.err_at(at, "Entity too big"));
        }
        let src = std::mem::replace(&mut self.src, text);
        let pos = std::mem::replace(&mut self.pos, 0);
        self.frames.push((name, src, pos));
        Ok(())
    }

    fn leave(&mut self) {
        let (_, src, pos) = self.frames.pop().expect("кадр сущности");
        self.src = src;
        self.pos = pos;
    }

    fn lookup_entity(&self, at: usize, name: &str) -> R<Result<Rc<[char]>, String>> {
        match self.entities.get(name) {
            Some(Entity::Internal(t)) => Ok(Ok(t.clone())),
            Some(Entity::External) => Err(self.err_at(at, format!("Unexpected entity: {name}"))),
            None => match self.html_entity(name) {
                Some(s) => Ok(Err(s)),
                None => Err(self.err_at(at, format!("Unexpected entity: {name}"))),
            },
        }
    }

    fn reference_in_content(&mut self) -> R<()> {
        if self.at(1) == Some('#') {
            let c = self.char_ref()?;
            self.text.push(c);
            return Ok(());
        }
        let at = self.pos;
        let name = self.entity_name()?;
        if let Some(c) = Self::predefined(&name) {
            self.text.push(c);
            return Ok(());
        }
        match self.lookup_entity(at, &name)? {
            Err(s) => self.text.push_str(&s),
            Ok(t) => {
                self.enter(at, name, t)?;
                self.content(true)?;
                self.leave();
            }
        }
        Ok(())
    }

    /// Содержимое элемента; `entity` — текст сущности до конца (сбалансированный).
    fn content(&mut self, entity: bool) -> R<()> {
        let depth = self.open.len();
        loop {
            if !entity && self.open.is_empty() {
                return Ok(());
            }
            let Some(c) = self.peek() else {
                if !entity {
                    return Err(self.err("Unexpected end of stream: still inside the root element"));
                }
                if self.open.len() != depth {
                    return Err(self.err("Unexpected end of entity: unclosed element"));
                }
                return Ok(());
            };
            match c {
                '<' if self.starts("</") => {
                    if entity && self.open.len() == depth {
                        return Err(self.err("Unexpected closing tag in entity"));
                    }
                    self.flush()?;
                    self.end_tag()?;
                }
                '<' if self.starts("<!--") => {
                    self.flush()?;
                    let c = self.comment()?;
                    self.emit(Event::Comment(c))?;
                }
                '<' if self.starts("<![CDATA[") => {
                    self.flush()?;
                    self.pos += 9;
                    let d = self.until("]]>", "<![CDATA[")?;
                    self.emit(Event::CData(d))?;
                }
                '<' if self.starts("<?") => {
                    self.flush()?;
                    let (target, data) = self.pi()?;
                    self.emit(Event::Pi { target, data })?;
                }
                '<' if self.starts("<!") => return Err(self.unexpected()),
                '<' => {
                    self.flush()?;
                    self.start_tag()?;
                }
                '&' => self.reference_in_content()?,
                ']' if self.starts("]]>") => return Err(self.err("Unexpected token: ]]>")),
                c if !is_char(c) => return Err(self.err(format!("Invalid character U+{:04X}", u32::from(c)))),
                c => {
                    self.text.push(c);
                    self.pos += 1;
                }
            }
        }
    }

    /// Значение атрибута с нормализацией (XML 1.0 §3.3.3, без DTD — как CDATA).
    fn attr_value(&mut self) -> R<String> {
        let (q, _) = self.quoted()?;
        let mut out = String::new();
        self.attr_chars(&mut out, Some(q))?;
        Ok(out)
    }

    fn attr_chars(&mut self, out: &mut String, quote: Option<char>) -> R<()> {
        loop {
            match self.peek() {
                None if quote.is_none() => return Ok(()),
                None => return Err(self.eof()),
                Some(c) if Some(c) == quote => {
                    self.pos += 1;
                    return Ok(());
                }
                Some('<') => return Err(self.err("'<' is not allowed in attributes")),
                Some('&') if self.at(1) == Some('#') => out.push(self.char_ref()?),
                Some('&') => {
                    let at = self.pos;
                    let name = self.entity_name()?;
                    if let Some(c) = Self::predefined(&name) {
                        out.push(c);
                        continue;
                    }
                    match self.lookup_entity(at, &name)? {
                        Err(s) => out.push_str(&s),
                        Ok(t) => {
                            self.enter(at, name, t)?;
                            self.attr_chars(out, None)?;
                            self.leave();
                        }
                    }
                }
                Some('\t' | '\n' | '\r') => {
                    out.push(' ');
                    self.pos += 1;
                }
                Some(c) if !is_char(c) => return Err(self.err(format!("Invalid character U+{:04X}", u32::from(c)))),
                Some(c) => {
                    out.push(c);
                    self.pos += 1;
                }
            }
        }
    }

    fn lookup_ns(&self, prefix: &str) -> Option<&str> {
        self.ns.iter().rev().find(|(p, _)| p == prefix).map(|(_, u)| u.as_str())
    }

    fn start_tag(&mut self) -> R<()> {
        let at = self.pos;
        self.pos += 1;
        let qn = self.name()?;
        let mut raw: Vec<(String, String, usize)> = Vec::new();
        let empty = loop {
            let ws = self.skip_ws();
            match self.peek() {
                Some('/') => {
                    if !self.eat("/>") {
                        self.pos += 1;
                        return Err(self.unexpected());
                    }
                    break true;
                }
                Some('>') => {
                    self.pos += 1;
                    break false;
                }
                Some(_) if ws => {
                    let a = self.pos;
                    let n = self.name()?;
                    self.skip_ws();
                    if !self.eat("=") {
                        return Err(self.unexpected());
                    }
                    self.skip_ws();
                    let v = self.attr_value()?;
                    if raw.iter().any(|(k, ..)| *k == n) {
                        return Err(self.err_at(a, format!("Attribute '{n}' is redefined")));
                    }
                    raw.push((n, v, a));
                }
                _ => return Err(self.unexpected()),
            }
        };
        // Namespaces in XML §3–5.
        let mark = self.ns.len();
        let mut decls: BTreeMap<String, String> = BTreeMap::new();
        let mut plain = Vec::new();
        for (n, v, a) in raw {
            if n == "xmlns" {
                if v == XML_NS || v == XMLNS_NS {
                    return Err(self.err_at(a, format!("Namespace '{v}' cannot be default")));
                }
                decls.insert(String::new(), v);
            } else if let Some(p) = n.strip_prefix("xmlns:") {
                if !is_ncname(p) {
                    return Err(self.err_at(a, format!("Qualified name is invalid: {n}")));
                }
                let bad = match p {
                    "xmlns" => true,
                    "xml" => v != XML_NS,
                    _ => v == XML_NS || v == XMLNS_NS,
                };
                if bad {
                    return Err(self.err_at(a, format!("Cannot redefine prefix '{p}'")));
                }
                if v.is_empty() {
                    return Err(self.err_at(a, format!("Cannot undefine prefix '{p}'")));
                }
                decls.insert(p.to_string(), v);
            } else {
                plain.push((n, v, a));
            }
        }
        self.ns.extend(decls.iter().map(|(p, u)| (p.clone(), u.clone())));
        let Some((prefix, local)) = split_qname(&qn) else {
            return Err(self.err_at(at, format!("Qualified name is invalid: {qn}")));
        };
        if prefix == Some("xmlns") {
            return Err(self.err_at(at, "'xmlns' cannot be an element name prefix"));
        }
        let ns = match prefix {
            Some(p) => match self.lookup_ns(p) {
                Some(u) => Some(u.to_string()),
                None => return Err(self.err_at(at, format!("Element {qn} prefix is unbound"))),
            },
            None => self.lookup_ns("").filter(|u| !u.is_empty()).map(str::to_string),
        };
        let mut attrs: Vec<XmlAttr> = Vec::with_capacity(plain.len());
        for (n, value, a) in plain {
            let Some((p, l)) = split_qname(&n) else {
                return Err(self.err_at(a, format!("Qualified name is invalid: {n}")));
            };
            let ans = match p {
                Some(p) => match self.lookup_ns(p) {
                    Some(u) => Some(u.to_string()),
                    None => return Err(self.err_at(a, format!("Attribute {n} prefix is unbound"))),
                },
                None => None,
            };
            if attrs.iter().any(|x| x.local == l && x.ns == ans) {
                return Err(self.err_at(a, format!("Attribute '{n}' is redefined")));
            }
            attrs.push(XmlAttr { prefix: p.map(str::to_string), local: l.to_string(), ns: ans, value });
        }
        let (prefix, local) = (prefix.map(str::to_string), local.to_string());
        let line = self.line();
        self.emit(Event::Start { prefix, local, ns, ns_decls: decls.into_iter().collect(), attrs, line })?;
        if empty {
            self.ns.truncate(mark);
            self.emit(Event::End)?;
        } else {
            self.open.push((qn, mark));
        }
        Ok(())
    }

    fn end_tag(&mut self) -> R<()> {
        let at = self.pos;
        self.pos += 2;
        let n = self.name()?;
        self.skip_ws();
        if !self.eat(">") {
            return Err(self.unexpected());
        }
        match self.open.pop() {
            Some((open, mark)) if open == n => {
                self.ns.truncate(mark);
                self.emit(Event::End)
            }
            Some((open, _)) => Err(self.err_at(at, format!("Unexpected closing tag: {open} != {n}"))),
            None => Err(self.err_at(at, format!("Unexpected closing tag: {n}"))),
        }
    }
}

/// Blink `kMaxXMLTreeDepth`: глубже — фатальная ошибка (элемент уже вставлен).
pub(crate) const MAX_XML_DEPTH: usize = 5000;

/// Построитель дерева для [`XmlDriver`] — колбэки SAX Blink `XMLDocumentParser`.
pub(crate) trait XmlTree {
    type Handle;
    /// Узел события в `parent` (`End` сюда не приходит); у `Start` — узел, куда пойдут
    /// дети (у `template` — его содержимое).
    fn insert(&mut self, parent: &Self::Handle, ev: Event) -> Option<Self::Handle>;
    /// Blink `EndElementNs` для текущего узла `node` (до снятия со стека): `true` —
    /// разбор ждёт блокирующий скрипт (`PauseParsing`).
    fn end(&mut self, node: &Self::Handle) -> bool;
    /// Фатальная ошибка (Blink `HandleError` → `StopParsing`): разбор окончен.
    fn fatal(&mut self, error: &XmlError);
}

/// Применение событий разбора с паузой на блокирующем скрипте (Blink `XMLDocumentParser`
/// над libxml2): во время паузы вход разбирается дальше, а колбэки копятся
/// (`pending_callbacks_`, ошибка — `PendingErrorCallback`) и применяются по
/// `ResumeParsing`. Вход дан целиком, поэтому события собираются сразу.
pub(crate) struct XmlDriver<H> {
    events: VecDeque<Event>,
    error: Option<XmlError>,
    /// Текущий узел и его предки (Blink `current_node_stack_`), снизу — корень.
    stack: Vec<H>,
}

impl<H> XmlDriver<H> {
    pub(crate) fn new(input: &str, root: H) -> Self {
        let mut events = VecDeque::new();
        let mut depth = 0usize;
        let res = parse(input, &mut |ev| {
            let deeper = matches!(ev, Event::Start { .. });
            if matches!(ev, Event::End) {
                depth -= 1;
            }
            events.push_back(ev);
            if deeper {
                depth += 1;
                if depth > MAX_XML_DEPTH {
                    return Err("Excessive node nesting.".into());
                }
            }
            Ok(())
        });
        XmlDriver { events, error: res.err(), stack: vec![root] }
    }

    /// Применяет события к `tree` до блокирующего скрипта (`false`; продолжает
    /// следующий вызов) или до конца входа (`true`, ошибка — [`XmlTree::fatal`];
    /// стек узлов освобождается).
    pub(crate) fn run<T: XmlTree<Handle = H>>(&mut self, tree: &mut T) -> bool {
        while let Some(ev) = self.events.pop_front() {
            let Some(top) = self.stack.last() else { break };
            if let Event::End = ev {
                let blocked = tree.end(top);
                self.stack.pop();
                if blocked {
                    return false;
                }
            } else if let Some(n) = tree.insert(top, ev) {
                self.stack.push(n);
            }
        }
        self.events.clear();
        self.stack.clear();
        if let Some(e) = self.error.take() {
            tree.fatal(&e);
        }
        true
    }

    /// Корень (документ), пока разбор не окончен.
    pub(crate) fn root(&self) -> Option<&H> {
        self.stack.first()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(s: &str) -> (Vec<String>, Option<XmlError>) {
        let mut out = Vec::new();
        let r = parse(s, &mut |e| {
            out.push(match e {
                Event::Doctype { name, public, system } => format!("doctype {name} [{public}] [{system}]"),
                Event::Start { prefix, local, ns, ns_decls, attrs, .. } => {
                    let mut s = format!("<{}{local} {{{}}}", prefix.map(|p| p + ":").unwrap_or_default(), ns.unwrap_or_default());
                    for (p, u) in ns_decls {
                        s += &format!(" xmlns:{p}={u}");
                    }
                    for a in attrs {
                        s += &format!(" {}{}{{{}}}={}", a.prefix.map(|p| p + ":").unwrap_or_default(), a.local, a.ns.unwrap_or_default(), a.value);
                    }
                    s
                }
                Event::End => "/".into(),
                Event::Text(t) => format!("t{t:?}"),
                Event::CData(t) => format!("c{t:?}"),
                Event::Comment(t) => format!("!{t:?}"),
                Event::Pi { target, data } => format!("?{target} {data:?}"),
                Event::Decl { .. } => return Ok(()),
            });
            Ok(())
        });
        (out, r.err())
    }

    /// Цепочка разных сущностей: глубже предела — ошибка, а не переполнение стека.
    #[test]
    fn entity_chain_depth_limit() {
        let chain = |n: usize| {
            let mut d = String::from("<!DOCTYPE r [<!ENTITY e0 \"x\">");
            for i in 1..n {
                d += &format!("<!ENTITY e{i} \"&e{};\">", i - 1);
            }
            d + &format!("]><r>&e{};</r>", n - 1)
        };
        let (ev, err) = run(&chain(40));
        assert_eq!(err, None);
        assert!(ev.contains(&"t\"x\"".to_string()));
        let (_, err) = run(&chain(41));
        assert!(err.is_some_and(|e| e.msg.contains("Maximum entity nesting depth exceeded")));
        let (_, err) = run(&chain(200_000));
        assert!(err.is_some());
    }

    #[test]
    fn basic_tree_and_namespaces() {
        let (ev, err) = run("\u{FEFF}<?xml version='1.0' encoding=\"UTF-8\"?>\r\n<!-- c --><?pi  data ?>\
            <a xmlns:z='urn:z' xmlns='urn:d' b='1' z:c='2'>x&amp;&#x41;<z:b/><![CDATA[<]]>y</a> ");
        assert_eq!(err, None);
        assert_eq!(
            ev,
            [
                "!\" c \"",
                "?pi \"data \"",
                "<a {urn:d} xmlns:=urn:d xmlns:z=urn:z b{}=1 z:c{urn:z}=2",
                "t\"x&A\"",
                "<z:b {urn:z}",
                "/",
                "c\"<\"",
                "t\"y\"",
                "/",
            ]
        );
    }

    #[test]
    fn entities_and_doctype() {
        let (ev, err) = run("<!DOCTYPE r PUBLIC \"-//W3C//DTD XHTML 1.0 Strict//EN\" \"x.dtd\" [\
            <!ENTITY e \"<b>&f;</b>\"><!ENTITY f 'F&#33;'><!ATTLIST r a CDATA '>'>]>\
            <r a=\"&f;\t\">&e;&nbsp;</r>");
        assert_eq!(err, None);
        assert_eq!(ev, ["doctype r [-//W3C//DTD XHTML 1.0 Strict//EN] [x.dtd]", "<r {} a{}=F! ", "<b {}", "t\"F!\"", "/", "t\"\\u{a0}\"", "/"]);
        let (_, err) = run("<r>&nbsp;</r>");
        assert_eq!(err.map(|e| (e.line, e.col)), Some((1, 4)));
        let (_, err) = run("<!DOCTYPE r [<!ENTITY a '&b;'><!ENTITY b '&a;'>]><r>&a;</r>");
        assert!(err.is_some_and(|e| e.msg.contains("Recursive")));
    }

    #[test]
    fn errors_are_fatal() {
        let (ev, err) = run("<a>\n  <b></c></a>");
        assert_eq!(ev, ["<a {}", "t\"\\n  \"", "<b {}"]);
        assert_eq!(err.map(|e| (e.line, e.col)), Some((2, 6)));
        for bad in ["", "<a>", "<a/><b/>", "<p:a/>", "<a xmlns:p=''/>", "<a b='<'/>", "<a b='1' b='2'/>", "<a><!-- -- --></a>", "x<a/>", "<a/>x", "<?xml version='2.0'?><a/>", "<a>]]></a>", "<a:b:c/>"] {
            assert!(run(bad).1.is_some(), "{bad}");
        }
    }

    #[test]
    fn sink_halts() {
        let mut n = 0;
        let r = parse("<a><b><c/></b></a>", &mut |_| {
            n += 1;
            if n == 2 { Err("stop".into()) } else { Ok(()) }
        });
        assert_eq!(r.map_err(|e| e.msg), Err("stop".to_string()));
        assert_eq!(n, 2);
    }

    #[test]
    fn start_tag_line() {
        let mut lines = Vec::new();
        let r = parse("<a>\n<b\n x='1'><c/>\r\n\n<d/></b></a>", &mut |e| {
            if let Event::Start { local, line, .. } = e {
                lines.push((local, line));
            }
            Ok(())
        });
        assert_eq!(r, Ok(()));
        let want = [("a", 1), ("b", 3), ("c", 3), ("d", 5)].map(|(l, n)| (l.to_string(), n));
        assert_eq!(lines, want);
    }

    /// Дерево-заглушка: узлы с подписями; `script` (по [`crate::is_script_name`]) отдаёт
    /// снимок дерева на момент закрытия, с `src`/`href` — блокирующий.
    struct Mock {
        nodes: Vec<(String, Vec<usize>, Option<bool>)>,
        log: Vec<String>,
    }

    impl Mock {
        fn new() -> Mock {
            Mock { nodes: vec![("#doc".into(), Vec::new(), None)], log: Vec::new() }
        }

        fn render(&self, n: usize) -> String {
            let (label, kids, _) = &self.nodes[n];
            if kids.is_empty() {
                return label.clone();
            }
            let kids: Vec<String> = kids.iter().map(|&k| self.render(k)).collect();
            format!("{label}({})", kids.join(" "))
        }
    }

    impl XmlTree for Mock {
        type Handle = usize;

        fn insert(&mut self, parent: &usize, ev: Event) -> Option<usize> {
            let (label, script, start) = match ev {
                Event::Start { local, ns, attrs, .. } => {
                    let name = html5ever::QualName::new(None, html5ever::Namespace::from(ns.unwrap_or_default()), html5ever::LocalName::from(local.as_str()));
                    let script = crate::is_script_name(&name).then(|| attrs.iter().any(|a| a.local == "src" || a.local == "href"));
                    (local, script, true)
                }
                Event::Text(t) => (format!("{t:?}"), None, false),
                _ => ("#other".into(), None, false),
            };
            self.nodes.push((label, Vec::new(), script));
            let id = self.nodes.len() - 1;
            self.nodes[*parent].1.push(id);
            start.then_some(id)
        }

        fn end(&mut self, node: &usize) -> bool {
            let Some(blocking) = self.nodes[*node].2 else { return false };
            let seen = self.render(0);
            self.log.push(seen);
            blocking
        }

        fn fatal(&mut self, e: &XmlError) {
            self.log.push(format!("error {}:{} {}", e.line, e.col, e.msg));
        }
    }

    const XHTML: &str = "http://www.w3.org/1999/xhtml";
    const SVG: &str = "http://www.w3.org/2000/svg";

    #[test]
    fn inline_scripts_see_tree_up_to_close() {
        let src = format!("<html xmlns='{XHTML}'><p>a</p><script>1</script><p>b</p><svg xmlns='{SVG}'><script>2</script></svg></html>");
        let mut t = Mock::new();
        let mut d = XmlDriver::new(&src, 0);
        assert!(d.run(&mut t));
        assert_eq!(
            t.log,
            [
                "#doc(html(p(\"a\") script(\"1\")))",
                "#doc(html(p(\"a\") script(\"1\") p(\"b\") svg(script(\"2\"))))",
            ]
        );
        assert_eq!(t.render(0), "#doc(html(p(\"a\") script(\"1\") p(\"b\") svg(script(\"2\"))))");
        assert!(d.root().is_none());
    }

    #[test]
    fn script_outside_html_and_svg_is_not_run() {
        for src in [
            "<script>1</script>".to_string(),
            "<r xmlns='urn:x'><script>1</script></r>".to_string(),
            "<math xmlns='http://www.w3.org/1998/Math/MathML'><script>1</script></math>".to_string(),
            format!("<html xmlns='{XHTML}'><SCRIPT>1</SCRIPT></html>"),
        ] {
            let mut t = Mock::new();
            assert!(XmlDriver::new(&src, 0).run(&mut t));
            assert!(t.log.is_empty(), "{src}");
        }
    }

    #[test]
    fn external_script_pauses_until_resumed() {
        let src = format!("<svg xmlns='{SVG}'><script href='a.js'/><g>x</g><script>2</script><g/></svg>");
        let mut t = Mock::new();
        let mut d = XmlDriver::new(&src, 0);
        assert!(!d.run(&mut t));
        assert_eq!(t.render(0), "#doc(svg(script))");
        assert_eq!(t.log, ["#doc(svg(script))"]);
        assert!(d.run(&mut t));
        assert_eq!(t.log[1], "#doc(svg(script g(\"x\") script(\"2\")))");
        assert_eq!(t.render(0), "#doc(svg(script g(\"x\") script(\"2\") g))");
    }

    #[test]
    fn error_after_pause_is_applied_on_resume() {
        let src = format!("<html xmlns='{XHTML}'><script src='a.js'></script><p/></bad>");
        let mut t = Mock::new();
        let mut d = XmlDriver::new(&src, 0);
        assert!(!d.run(&mut t));
        assert_eq!(t.log.len(), 1);
        assert!(d.run(&mut t));
        assert_eq!(t.render(0), "#doc(html(script p))");
        assert_eq!(t.log[1], "error 1:76 Unexpected closing tag: html != bad");
        assert!(d.run(&mut t));
        assert_eq!(t.log.len(), 2);
    }

    #[test]
    fn excessive_nesting_is_fatal_after_insert() {
        let src = "<a>".repeat(MAX_XML_DEPTH + 1);
        let mut t = Mock::new();
        assert!(XmlDriver::new(&src, 0).run(&mut t));
        assert_eq!(t.nodes.len(), MAX_XML_DEPTH + 2);
        let last = t.log.last().expect("ошибка");
        assert!(last.ends_with("Excessive node nesting."), "{last}");
    }
}
