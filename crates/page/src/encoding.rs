//! Тип и кодировка ответа: какой документ строить из ответа навигации (Blink
//! `DOMImplementation::createDocument` по типу MIME) и как декодировать байты
//! (HTML «encoding sniffing algorithm»; декодирование — `encoding_rs`, имена
//! кодировок — канонические имена Encoding Standard, как `document.characterSet`).

use encoding_rs::{Encoding, UTF_8, WINDOWS_1252, X_USER_DEFINED};

use crate::loader::Response;
use untra_dom::DocType;

/// Сколько байт начала документа просматривает HTML «prescan a byte stream to
/// determine its encoding».
const PRESCAN_BYTES: usize = 1024;

/// Тип MIME (MIME Sniffing «MIME type»): суть (`тип/подтип` в нижнем регистре)
/// и параметры (имена в нижнем регистре, по порядку, без повторов).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Mime {
    pub(crate) essence: String,
    params: Vec<(String, String)>,
}

impl Mime {
    /// MIME Sniffing «parse a MIME type»; `None` — неудача.
    pub(crate) fn parse(input: &str) -> Option<Mime> {
        let s: Vec<char> = input.trim_matches(is_http_ws).chars().collect();
        let mut pos = 0;
        let ty = collect(&s, &mut pos, |c| c != '/');
        if ty.is_empty() || !ty.chars().all(is_token) || pos >= s.len() {
            return None;
        }
        pos += 1;
        let sub = collect(&s, &mut pos, |c| c != ';');
        let sub = sub.trim_end_matches(is_http_ws);
        if sub.is_empty() || !sub.chars().all(is_token) {
            return None;
        }
        let mut mime = Mime { essence: format!("{ty}/{sub}").to_ascii_lowercase(), params: Vec::new() };
        while pos < s.len() {
            pos += 1;
            collect(&s, &mut pos, is_http_ws);
            let name = collect(&s, &mut pos, |c| c != ';' && c != '=').to_ascii_lowercase();
            if pos >= s.len() {
                break;
            }
            if s[pos] == ';' {
                continue;
            }
            pos += 1;
            if pos >= s.len() {
                break;
            }
            let value = if s[pos] == '"' {
                let v = quoted_string(&s, &mut pos, true);
                collect(&s, &mut pos, |c| c != ';');
                v
            } else {
                let v = collect(&s, &mut pos, |c| c != ';');
                let v = v.trim_end_matches(is_http_ws).to_string();
                if v.is_empty() {
                    continue;
                }
                v
            };
            if !name.is_empty()
                && name.chars().all(is_token)
                && value.chars().all(|c| matches!(c, '\t' | ' '..='~' | '\u{80}'..='\u{FF}'))
                && mime.param(&name).is_none()
            {
                mime.params.push((name, value));
            }
        }
        Some(mime)
    }

    /// Значение параметра `name` (имя в нижнем регистре).
    pub(crate) fn param(&self, name: &str) -> Option<&str> {
        self.params.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    /// Кодировка по параметру `charset` (Fetch «legacy extract an encoding»);
    /// нет или неизвестная метка — `None`.
    pub(crate) fn charset(&self) -> Option<&'static Encoding> {
        Encoding::for_label(self.param("charset")?.as_bytes())
    }
}

/// HTTP whitespace (Fetch).
fn is_http_ws(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | ' ')
}

/// HTTP token code point (Fetch).
fn is_token(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c)
}

/// Infra «collect a sequence of code points».
fn collect(s: &[char], pos: &mut usize, mut keep: impl FnMut(char) -> bool) -> String {
    let start = *pos;
    while *pos < s.len() && keep(s[*pos]) {
        *pos += 1;
    }
    s[start..*pos].iter().collect()
}

/// Fetch «collect an HTTP quoted string» (`s[*pos]` — `"`): `extract` — значение
/// без кавычек и экранирования, иначе — исходный отрезок.
fn quoted_string(s: &[char], pos: &mut usize, extract: bool) -> String {
    let start = *pos;
    let mut value = String::new();
    *pos += 1;
    loop {
        value.push_str(&collect(s, pos, |c| c != '"' && c != '\\'));
        if *pos >= s.len() {
            break;
        }
        let c = s[*pos];
        *pos += 1;
        if c == '\\' {
            if *pos >= s.len() {
                value.push('\\');
                break;
            }
            value.push(s[*pos]);
            *pos += 1;
        } else {
            break;
        }
    }
    if extract { value } else { s[start..*pos].iter().collect() }
}

/// Fetch «get, decode, and split» заголовка `name` ответа (все поля через «, »);
/// нет — `None`.
pub(crate) fn header_values(r: &Response, name: &str) -> Option<Vec<String>> {
    let s: Vec<char> = r.header_combined(name)?.chars().collect();
    let mut pos = 0;
    let mut values = Vec::new();
    let mut temp = String::new();
    loop {
        temp.push_str(&collect(&s, &mut pos, |c| c != '"' && c != ','));
        if pos < s.len() && s[pos] == '"' {
            temp.push_str(&quoted_string(&s, &mut pos, false));
            if pos < s.len() {
                continue;
            }
        }
        values.push(temp.trim_matches(['\t', ' ']).to_string());
        temp.clear();
        if pos >= s.len() {
            return Some(values);
        }
        pos += 1;
    }
}

/// Fetch «extract a MIME type» из `Content-Type` ответа (все поля заголовка:
/// последний разборный тип, кроме значения ровно `*/*`; `charset` нового значения
/// заменяет сохранённый, без него при той же сути сохраняется прежний — как
/// Chromium `HttpUtil::ParseContentType`); `None` — неудача.
pub(crate) fn extract_mime(r: &Response) -> Option<Mime> {
    let mut charset: Option<String> = None;
    let mut mime: Option<Mime> = None;
    for value in header_values(r, "content-type")? {
        if value == "*/*" {
            continue;
        }
        let Some(mut m) = Mime::parse(&value) else { continue };
        let same = mime.as_ref().is_some_and(|prev| prev.essence == m.essence);
        match m.param("charset") {
            Some(c) => charset = Some(c.to_string()),
            None if !same => charset = None,
            None => {
                if let Some(c) = &charset {
                    m.params.push(("charset".into(), c.clone()));
                }
            }
        }
        mime = Some(m);
    }
    mime
}

/// Кодировка из начала документа (`<meta charset>` или `http-equiv` с
/// `content`): HTML «prescan a byte stream to determine its encoding» по первым
/// [`PRESCAN_BYTES`] байтам. UTF-16 — UTF-8, `x-user-defined` — windows-1252.
pub(crate) fn prescan(bytes: &[u8]) -> Option<&'static Encoding> {
    let b = &bytes[..bytes.len().min(PRESCAN_BYTES)];
    let mut pos = 0;
    while pos < b.len() {
        let rest = &b[pos..];
        if rest.starts_with(b"<!--") {
            // Конец — первый `>` после двух `-`, позже `<` (в том числе `<!-->`).
            pos += 2 + find(&b[pos + 2..], b"-->")? + 2;
        } else if starts_with_ci(rest, b"<meta") && rest.get(5).is_some_and(|&c| is_space(c) || c == b'/') {
            pos += 5;
            if let Some(enc) = meta(b, &mut pos) {
                return Some(enc);
            }
        } else if rest.len() > 1
            && (rest[1].is_ascii_alphabetic() || (rest[1] == b'/' && rest.get(2).is_some_and(u8::is_ascii_alphabetic)))
            && rest[0] == b'<'
        {
            // Тег: пропустить имя и атрибуты.
            while pos < b.len() && !is_space(b[pos]) && b[pos] != b'>' {
                pos += 1;
            }
            while attribute(b, &mut pos).is_some() {}
        } else if rest.starts_with(b"<!") || rest.starts_with(b"</") || rest.starts_with(b"<?") {
            pos += 1 + b[pos + 1..].iter().position(|&c| c == b'>')?;
        }
        pos += 1;
    }
    None
}

/// Атрибуты элемента `meta` (позиция — после `<meta`): кодировка, если она
/// объявлена по правилам prescan.
fn meta(b: &[u8], pos: &mut usize) -> Option<&'static Encoding> {
    let mut seen: Vec<String> = Vec::new();
    let mut got_pragma = false;
    let mut need_pragma: Option<bool> = None;
    let mut charset: Option<&'static Encoding> = None;
    while let Some((name, value)) = attribute(b, pos) {
        if seen.contains(&name) {
            continue;
        }
        match name.as_str() {
            "http-equiv" if value == "content-type" => got_pragma = true,
            "content" if charset.is_none() => {
                if let Some(enc) = charset_from_content(&value).and_then(|l| Encoding::for_label(l.as_bytes())) {
                    charset = Some(enc);
                    need_pragma = Some(true);
                }
            }
            "charset" => {
                charset = Encoding::for_label(value.as_bytes());
                need_pragma = Some(false);
            }
            _ => {}
        }
        seen.push(name);
    }
    match need_pragma {
        None => None,
        Some(true) if !got_pragma => None,
        _ => charset.map(|e| {
            if e == encoding_rs::UTF_16BE || e == encoding_rs::UTF_16LE {
                UTF_8
            } else if e == X_USER_DEFINED {
                WINDOWS_1252
            } else {
                e
            }
        }),
    }
}

/// HTML «get an attribute» (prescan): имя и значение (ASCII в нижнем регистре,
/// байт — символ того же кода). `None` — атрибутов больше нет (`>` или конец).
fn attribute(b: &[u8], pos: &mut usize) -> Option<(String, String)> {
    let at = |p: usize| b.get(p).copied();
    while at(*pos).is_some_and(|c| is_space(c) || c == b'/') {
        *pos += 1;
    }
    let c = at(*pos)?;
    if c == b'>' {
        return None;
    }
    let mut name = String::new();
    let value = String::new();
    // Имя.
    loop {
        let c = at(*pos)?;
        if c == b'=' && !name.is_empty() {
            *pos += 1;
            return attribute_value(b, pos, name, value);
        }
        if is_space(c) {
            break;
        }
        if c == b'/' || c == b'>' {
            return Some((name, value));
        }
        name.push(char::from(c.to_ascii_lowercase()));
        *pos += 1;
    }
    // Пробелы после имени.
    while at(*pos).is_some_and(is_space) {
        *pos += 1;
    }
    if at(*pos)? != b'=' {
        return Some((name, value));
    }
    *pos += 1;
    attribute_value(b, pos, name, value)
}

/// Значение атрибута (позиция — после `=`).
fn attribute_value(b: &[u8], pos: &mut usize, name: String, mut value: String) -> Option<(String, String)> {
    let at = |p: usize| b.get(p).copied();
    while at(*pos).is_some_and(is_space) {
        *pos += 1;
    }
    let c = at(*pos)?;
    if c == b'"' || c == b'\'' {
        loop {
            *pos += 1;
            let d = at(*pos)?;
            if d == c {
                *pos += 1;
                return Some((name, value));
            }
            value.push(char::from(d.to_ascii_lowercase()));
        }
    }
    if c == b'>' {
        return Some((name, value));
    }
    loop {
        let c = at(*pos)?;
        if is_space(c) || c == b'>' {
            return Some((name, value));
        }
        value.push(char::from(c.to_ascii_lowercase()));
        *pos += 1;
    }
}

/// HTML «extracting a character encoding from a meta element» (значение
/// `content`, уже в нижнем регистре): метка после `charset=`.
fn charset_from_content(s: &str) -> Option<&str> {
    let b = s.as_bytes();
    let mut pos = 0;
    loop {
        pos += find(&b[pos..], b"charset")? + 7;
        let mut p = pos;
        while b.get(p).is_some_and(|&c| is_space(c)) {
            p += 1;
        }
        if b.get(p) != Some(&b'=') {
            continue;
        }
        p += 1;
        while b.get(p).is_some_and(|&c| is_space(c)) {
            p += 1;
        }
        let q = *b.get(p)?;
        if q == b'"' || q == b'\'' {
            let end = b[p + 1..].iter().position(|&c| c == q)?;
            return Some(&s[p + 1..p + 1 + end]);
        }
        let end = b[p..].iter().position(|&c| is_space(c) || c == b';').map_or(b.len(), |i| p + i);
        return Some(&s[p..end]);
    }
}

fn is_space(c: u8) -> bool {
    matches!(c, b'\t' | b'\n' | b'\x0c' | b'\r' | b' ')
}

fn starts_with_ci(s: &[u8], prefix: &[u8]) -> bool {
    s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix)
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Кодировка по умолчанию для документа без объявленной (HTML «implementation-defined
/// default»). У Chrome — настройка `intl.charset_default` из `IDS_DEFAULT_ENCODING`
/// языка интерфейса, а не из языков страницы: Chrome 157 эталона с
/// `navigator.languages` `ru-RU, ru, en-US, en` даёт документу без объявления
/// windows-1252 (`./x chrome`). Язык интерфейса в профиле есть (`locale.ui`), таблицы
/// кодировок по нему нет (долг) — windows-1252 (умолчание английского интерфейса).
pub(crate) const DEFAULT_ENCODING: &Encoding = WINDOWS_1252;

/// Документ, построенный из ответа: текст для разборщика (HTML или XML — по типу,
/// [`xml_type`]), кодировка и тип.
pub(crate) struct Document {
    pub html: String,
    pub encoding: &'static Encoding,
    /// Тип документа (`document.contentType`).
    pub content_type: String,
}

/// Какой документ строит Chrome по типу ответа навигации.
#[derive(Debug, PartialEq)]
enum Kind {
    Html,
    /// HTML-документ без HTML-просмотра кодировки: `text/xsl` (Blink
    /// `ComputeDocumentType` → `kHTML`, декодер — `kPlainTextContent`).
    HtmlAsText,
    /// XML-документ ([`xml_type`]): разбор XML (Blink `XMLDocumentParser`).
    Xml,
    /// Текст (`text/*`, типы JavaScript) — Blink `TextDocument`.
    Text,
    /// JSON — Blink `JSONDocument`, умолчание кодировки — UTF-8.
    Json,
}

/// Типы JavaScript, которые Chrome показывает текстом (Blink
/// `kSupportedJavascriptTypes`; начинающиеся с `text/` — и так текст).
const JAVASCRIPT_TYPES: &[&str] =
    &["application/ecmascript", "application/javascript", "application/x-ecmascript", "application/x-javascript"];

/// Текстовые типы, которые Chrome не показывает, а загружает (Blink
/// `kUnsupportedTextTypes`).
const DOWNLOADED_TEXT_TYPES: &[&str] = &[
    "text/calendar",
    "text/x-calendar",
    "text/x-vcalendar",
    "text/vcalendar",
    "text/vcard",
    "text/x-vcard",
    "text/directory",
    "text/ldif",
    "text/qif",
    "text/x-qif",
    "text/x-csv",
    "text/x-vcf",
    "text/rtf",
    "text/comma-separated-values",
    "text/csv",
    "text/tab-separated-values",
    "text/tsv",
    "text/ofx",
    "text/vnd.sun.j2me.app-descriptor",
    "text/x-ms-iqy",
    "text/x-ms-odc",
    "text/x-ms-rqy",
    "text/x-ms-contact",
];

/// Тип JSON (без параметров, в нижнем регистре; Blink `IsJSONMimeType`):
/// `application/json`, `text/json`, `application/*+json`.
fn is_json(mime: &str) -> bool {
    matches!(mime, "application/json" | "text/json")
        || mime.strip_prefix("application/").is_some_and(|s| s.ends_with("+json"))
}

/// Вид XML-документа по типу MIME (без параметров, в нижнем регистре) — Blink
/// `DocumentInit::ComputeDocumentType` → `DOMImplementation::createDocument`:
/// `application/xhtml+xml` — XHTML, `image/svg+xml` — SVG, прочие типы XML
/// (`MIMETypeRegistry::IsXMLMIMEType`: `text/xml`, `application/xml`,
/// `тип/подтип+xml`) — XML; `text/…+xml` раньше попадает в текстовые
/// (`IsTextMIMEType`), `text/xsl` — не XML (у Blink — HTML-документ). Не XML — `None`.
pub(crate) fn xml_type(mime: &str) -> Option<DocType> {
    match mime {
        "application/xhtml+xml" => return Some(DocType::Xhtml),
        "image/svg+xml" => return Some(DocType::Svg),
        "text/xml" | "application/xml" => return Some(DocType::Xml),
        _ => {}
    }
    // RFC 3023, RFC 2045: `^[0-9a-zA-Z_\-+~!$\^{}|.%'`#&*]+/[0-9a-zA-Z_\-+~!$\^{}|.%'`#&*]+\+xml$`.
    let token = |s: &str| {
        !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || b"_-+~!$^{}|.%'`#&*".contains(&c))
    };
    let (ty, sub) = mime.split_once('/')?;
    let sub = sub.strip_suffix("+xml")?;
    (ty != "text" && token(ty) && token(sub)).then_some(DocType::Xml)
}

/// Fetch/MIME Sniffing «rules for identifying an unknown MIME type» (без
/// распознавания картинок и архивов): ответ без типа — по началу тела.
fn sniff(body: &[u8]) -> &'static str {
    const TAGS: &[&[u8]] = &[
        b"<!doctype html", b"<html", b"<head", b"<script", b"<iframe", b"<h1", b"<div", b"<font", b"<table",
        b"<a", b"<style", b"<title", b"<b", b"<body", b"<br", b"<p", b"<!--",
    ];
    let head = &body[..body.len().min(1445)];
    let start = head.iter().position(|&c| !is_space(c)).unwrap_or(head.len());
    let s = &head[start..];
    for t in TAGS {
        if starts_with_ci(s, t) && s.get(t.len()).is_some_and(|&c| c == b' ' || c == b'>') {
            return "text/html";
        }
    }
    let bom = s.starts_with(b"\xFE\xFF") || s.starts_with(b"\xFF\xFE") || s.starts_with(b"\xEF\xBB\xBF");
    let binary = head
        .iter()
        .any(|&c| matches!(c, 0x00..=0x08 | 0x0B | 0x0E..=0x1A | 0x1C..=0x1F));
    if binary && !bom { "application/octet-stream" } else { "text/plain" }
}

/// Тип ответа навигации → вид документа (Blink `DocumentInit::ComputeDocumentType`
/// для типов, которые Chrome показывает, а не загружает): HTML, XML, текст (`text/*`
/// кроме `text/html`, `text/xml` и `text/xsl`; типы JavaScript), JSON. Прочее —
/// ошибка «тип не поддержан» (у Chrome — картинка, медиа, PDF или загрузка).
fn kind(r: &Response) -> Result<(Kind, String), String> {
    if attachment(r) {
        return Err("response is a download (Content-Disposition: attachment); downloads are not supported".into());
    }
    let mime = essence(r);
    let kind = kind_of(&mime).ok_or_else(|| {
        if DOWNLOADED_TEXT_TYPES.contains(&mime.as_str()) {
            format!("Chrome downloads responses of type '{mime}'; downloads are not supported")
        } else {
            format!("unsupported document type '{mime}' (supported: HTML, text, JSON and XML types)")
        }
    })?;
    Ok((kind, mime))
}

fn attachment(r: &Response) -> bool {
    let disposition = r.header("content-disposition").and_then(|v| v.split(';').next());
    disposition.is_some_and(|v| v.trim().eq_ignore_ascii_case("attachment"))
}

/// Тип ответа без параметров; незаявленный — по началу тела.
fn essence(r: &Response) -> String {
    let mime = extract_mime(r).map(|m| m.essence).unwrap_or_default();
    if mime.is_empty() || matches!(mime.as_str(), "unknown/unknown" | "application/unknown" | "*/*") {
        return sniff(&r.body).to_string();
    }
    mime
}

/// Ответ навигации скачивается, а не показывается (Chromium `NavigationURLLoaderImpl`: `attachment`
/// или тип, который не показывает ни документ, ни просмотр PDF).
pub(crate) fn is_download(r: &Response) -> bool {
    let mime = essence(r);
    attachment(r) || (kind_of(&mime).is_none() && mime != "application/pdf" && !untra_dom::is_supported_mime(&mime))
}

/// Вид документа по типу MIME (без параметров, в нижнем регистре); `None` — не
/// документ (картинка, медиа, загрузка).
fn kind_of(mime: &str) -> Option<Kind> {
    if matches!(mime, "text/html") {
        return Some(Kind::Html);
    }
    if matches!(mime, "application/xhtml+xml" | "image/svg+xml") {
        return Some(Kind::Xml);
    }
    if is_json(mime) {
        return Some(Kind::Json);
    }
    let text = mime.starts_with("text/") && !DOWNLOADED_TEXT_TYPES.contains(&mime);
    if JAVASCRIPT_TYPES.contains(&mime) || (text && !matches!(mime, "text/xml" | "text/xsl")) {
        return Some(Kind::Text);
    }
    if xml_type(mime).is_some() {
        return Some(Kind::Xml);
    }
    (mime == "text/xsl").then_some(Kind::HtmlAsText)
}

/// Кодировка из объявления XML (`<?xml … encoding="…"?>`) в начале документа.
fn xml_declaration(body: &[u8]) -> Option<&'static Encoding> {
    let head = &body[..body.len().min(PRESCAN_BYTES)];
    if !head.starts_with(b"<?xml") {
        return None;
    }
    let decl = &head[..find(head, b"?>")?];
    let at = find(decl, b"encoding")? + 8;
    let mut p = at;
    while decl.get(p).is_some_and(|&c| is_space(c)) {
        p += 1;
    }
    if decl.get(p) != Some(&b'=') {
        return None;
    }
    p += 1;
    while decl.get(p).is_some_and(|&c| is_space(c)) {
        p += 1;
    }
    let q = *decl.get(p)?;
    if q != b'"' && q != b'\'' {
        return None;
    }
    let end = decl[p + 1..].iter().position(|&c| c == q)?;
    Encoding::for_label(&decl[p + 1..p + 1 + end])
}

/// HTML «encoding sniffing algorithm» без ожидания байт: BOM (при
/// декодировании), `charset` ответа, просмотр начала (`prescan`), умолчание.
pub(crate) fn sniff_html(body: &[u8], charset: Option<&'static Encoding>, fallback: &'static Encoding) -> &'static Encoding {
    if let Some((enc, _)) = Encoding::for_bom(body) {
        return enc;
    }
    charset.or_else(|| prescan(body)).unwrap_or(fallback)
}

/// Текст в кодировке `enc` (BOM важнее неё и снимается; ошибки — заменой).
pub(crate) fn decode(body: &[u8], enc: &'static Encoding) -> (String, &'static Encoding) {
    let (text, used, _) = enc.decode(body);
    (text.into_owned(), used)
}

/// Разметка Blink `TextDocumentParser` для текста: в `head` — `meta`
/// `color-scheme`, в `body` — `pre` со стилем переноса, текст — как в
/// состоянии PLAINTEXT токенизатора (разметка не разбирается, U+0000 —
/// U+FFFD), первый перевод строки сохраняется. Сверено с Chrome 157 (`blob:`
/// `text/plain` в iframe): разметка, `\r\n` → `\n`, U+0000 → U+FFFD. Долг
/// (`untra-dom`): у Chrome документ без doctype в режиме без причуд
/// (`compatMode` «CSS1Compat»), здесь — режим причуд по разметке без doctype.
fn text_document(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 160);
    // Перевод строки после `<pre>` съедает разборщик: первый перевод строки
    // текста остаётся (у Blink он в тексте `pre`, сверено с Chrome 157).
    out.push_str("<meta name=\"color-scheme\" content=\"light dark\"><pre style=\"word-wrap: break-word; white-space: pre-wrap;\">\n");
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '\0' => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
    out.push_str("</pre>");
    out
}

/// Разметка Blink `JSONDocumentParser`: в `head` — `meta` `color-scheme` и
/// `meta charset`, в `body` — `pre` с текстом как есть (`insertAdjacentText`, без
/// предобработки входа HTML) и `div.json-formatter-container`. Перевод строки
/// сразу после `<pre>` съедает разборщик — добавлен свой; CR — ссылкой `&#13;`
/// (предобработка входа превратила бы его в LF). Долги: U+0000 разборщик
/// отбрасывает (у Chrome остаётся), теневого корня с флажком форматирования у
/// `div` нет (зона `untra-dom`).
fn json_document(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 160);
    out.push_str("<meta name=\"color-scheme\" content=\"light dark\"><meta charset=\"utf-8\"><pre>\n");
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '\r' => out.push_str("&#13;"),
            c => out.push(c),
        }
    }
    out.push_str("</pre><div class=\"json-formatter-container\"></div>");
    out
}

/// Документ из ответа навигации: тип (HTML, XML, текст) и кодировка — для
/// HTML по HTML «encoding sniffing algorithm», для текста — без просмотра
/// разметки, для XML — BOM, `charset`, объявление XML, иначе UTF-8.
/// Умолчание HTML и текста — [`DEFAULT_ENCODING`].
pub(crate) fn document(r: &Response) -> Result<Document, String> {
    document_in(r, DEFAULT_ENCODING)
}

/// Как [`document`] с умолчанием `fallback` для HTML и текста (кадр того же
/// происхождения, что родитель, — кодировка документа родителя: Blink
/// `BuildTextResourceDecoder`, `kEncodingFromParentFrame`).
pub(crate) fn document_in(r: &Response, fallback: &'static Encoding) -> Result<Document, String> {
    let (kind, content_type) = kind(r)?;
    let charset = extract_mime(r).and_then(|m| m.charset());
    let enc = match kind {
        Kind::Html => sniff_html(&r.body, charset, fallback),
        Kind::Text | Kind::HtmlAsText => charset.unwrap_or(fallback),
        // Blink `kJSONContent`: умолчание — UTF-8, кодировка родителя не наследуется;
        // `charset` ответа действует (Chrome 157 проваливает WPT
        // `json-document-utf8.html` «charset=windows-1251», принцип 7).
        Kind::Json => charset.unwrap_or(UTF_8),
        Kind::Xml => charset.or_else(|| xml_declaration(&r.body)).unwrap_or(UTF_8),
    };
    let (text, encoding) = decode(&r.body, enc);
    let html = match kind {
        Kind::Text => text_document(&text),
        Kind::Json => json_document(&text),
        Kind::Html | Kind::HtmlAsText | Kind::Xml => text,
    };
    Ok(Document { html, encoding, content_type })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pre(s: &str) -> Option<&'static str> {
        prescan(s.as_bytes()).map(Encoding::name)
    }

    #[test]
    fn prescan_meta_charset_and_pragma() {
        assert_eq!(pre("<meta charset=windows-1251>"), Some("windows-1251"));
        assert_eq!(pre("<!doctype html><html><head><META CHARSET='KOI8-R'>"), Some("KOI8-R"));
        assert_eq!(pre("<meta http-equiv=Content-Type content='text/html; charset=Shift_JIS'>"), Some("Shift_JIS"));
        // `content` без `http-equiv` — не объявление.
        assert_eq!(pre("<meta content='text/html; charset=Shift_JIS'>"), None);
        // Первое вхождение атрибута важнее повторного.
        assert_eq!(pre("<meta charset=gbk charset=big5>"), Some("GBK"));
        // UTF-16 из meta — UTF-8, x-user-defined — windows-1252.
        assert_eq!(pre("<meta charset=utf-16le>"), Some("UTF-8"));
        assert_eq!(pre("<meta charset=x-user-defined>"), Some("windows-1252"));
        // Неизвестная метка — дальше.
        assert_eq!(pre("<meta charset=nope><meta charset=euc-jp>"), Some("EUC-JP"));
        // Комментарий, атрибуты других тегов и `<metadata>` не считаются.
        assert_eq!(pre("<!-- <meta charset=big5> --><meta charset=iso-8859-5>"), Some("ISO-8859-5"));
        assert_eq!(pre("<!--><meta charset=iso-8859-5>"), Some("ISO-8859-5"));
        assert_eq!(pre("<div title='<meta charset=big5>'><metadata charset=big5>"), None);
        // Только первые 1024 байта.
        let far = format!("<p>{}<meta charset=big5>", " ".repeat(1100));
        assert_eq!(pre(&far), None);
    }

    #[test]
    fn charset_from_content_type() {
        let c = |s| Mime::parse(s).and_then(|m| m.charset()).map(Encoding::name);
        assert_eq!(c("text/html; charset=ISO-8859-1"), Some("windows-1252"));
        assert_eq!(c("text/html;CHARSET=\"utf-8\""), Some("UTF-8"));
        assert_eq!(c("text/html; charset=nope"), None);
        assert_eq!(c("text/html"), None);
    }

    #[test]
    fn sniff_order_bom_header_meta_default() {
        let s = |b: &[u8], ct: Option<&str>| sniff_html(b, ct.and_then(Mime::parse).and_then(|m| m.charset()), WINDOWS_1252).name();
        assert_eq!(s(b"\xEF\xBB\xBF<meta charset=big5>", Some("text/html; charset=gbk")), "UTF-8");
        assert_eq!(s(b"<meta charset=big5>", Some("text/html; charset=gbk")), "GBK");
        assert_eq!(s(b"<meta charset=big5>", Some("text/html")), "Big5");
        assert_eq!(s(b"<p>", None), "windows-1252");
    }

    #[test]
    fn xml_mime_types() {
        let t = |m| xml_type(m);
        assert_eq!(t("application/xhtml+xml"), Some(DocType::Xhtml));
        assert_eq!(t("image/svg+xml"), Some(DocType::Svg));
        for m in ["text/xml", "application/xml", "application/rss+xml", "application/vnd.a-b+xml"] {
            assert_eq!(t(m), Some(DocType::Xml), "{m}");
        }
        // `text/…+xml` у Blink — текстовый, `text/xsl` — HTML; без подтипа, с пробелом или не XML — нет.
        for m in ["text/rss+xml", "text/xsl", "application/+xml", "application/a b+xml", "/a+xml", "text/html", "application/json", "application/xml-dtd"] {
            assert_eq!(t(m), None, "{m}");
        }
    }

    #[test]
    fn document_kinds() {
        assert_eq!(kind_of("text/html"), Some(Kind::Html));
        assert_eq!(kind_of("text/xsl"), Some(Kind::HtmlAsText));
        for m in ["text/plain", "text/javascript", "text/css", "text/rss+xml", "text/x-foo", "application/javascript"] {
            assert_eq!(kind_of(m), Some(Kind::Text), "{m}");
        }
        for m in ["application/json", "text/json", "application/ld+json", "application/+json"] {
            assert_eq!(kind_of(m), Some(Kind::Json), "{m}");
        }
        for m in ["text/xml", "application/xml", "application/xhtml+xml", "image/svg+xml", "application/rss+xml"] {
            assert_eq!(kind_of(m), Some(Kind::Xml), "{m}");
        }
        for m in ["text/csv", "text/vcard", "image/png", "application/octet-stream", "video/mp4", "text+json/a"] {
            assert_eq!(kind_of(m), None, "{m}");
        }
    }

    fn response(ct: &str, body: &[u8]) -> Response {
        Response {
            nav: None,
            url: url::Url::parse("https://a.test/").unwrap(),
            status: 200,
            status_text: String::new(),
            headers: vec![("content-type".into(), ct.into())],
            body: body.to_vec(),
            redirects: Vec::new(),
            tainting: Default::default(),
        }
    }

    fn with_headers(cts: &[&str]) -> Response {
        let mut r = response("", b"");
        r.headers = cts.iter().map(|v| ("Content-Type".to_string(), v.to_string())).collect();
        r
    }

    #[test]
    fn mime_parsing() {
        let m = Mime::parse(" Text/HTML ; a=b;A=c; ;x;=y; q=\"v\\\"w\" tail; e= ;charset=GBK").unwrap();
        assert_eq!(m.essence, "text/html");
        assert_eq!(m.param("a"), Some("b"));
        assert_eq!(m.param("q"), Some("v\"w"));
        assert_eq!(m.param("e"), None);
        assert_eq!(m.charset().map(Encoding::name), Some("GBK"));
        for bad in ["", "text", "text/", "/html", "te xt/html", "text/ht ml", "text/ht\u{e9}"] {
            assert_eq!(Mime::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn extract_mime_over_all_fields() {
        let e = |cts: &[&str]| extract_mime(&with_headers(cts)).map(|m| (m.essence.clone(), m.param("charset").map(str::to_string)));
        let t = |s: &str, c: Option<&str>| Some((s.to_string(), c.map(str::to_string)));
        assert_eq!(e(&[]), None);
        assert_eq!(e(&["", "*/*"]), None);
        assert_eq!(e(&["text/html", "text/plain"]), t("text/plain", None));
        assert_eq!(e(&["text/html,text/plain"]), t("text/plain", None));
        // Пропускается только ровно `*/*`, с параметрами — обычный тип.
        assert_eq!(e(&["text/plain", "*/*"]), t("text/plain", None));
        assert_eq!(e(&["text/plain", "*/*;charset=gbk"]), t("*/*", Some("gbk")));
        // Та же суть сохраняет прежний `charset`, другая — сбрасывает.
        assert_eq!(e(&["text/plain;charset=gbk", "text/plain"]), t("text/plain", Some("gbk")));
        assert_eq!(e(&["text/plain;charset=gbk", "text/html"]), t("text/html", None));
        assert_eq!(e(&["text/plain;charset=gbk", "text/plain;charset=koi8-r"]), t("text/plain", Some("koi8-r")));
        // Новый `charset` той же сути заменяет сохранённый.
        assert_eq!(e(&["text/plain;charset=gbk", "text/plain;charset=koi8-r", "text/plain"]), t("text/plain", Some("koi8-r")));
        // Запятая внутри кавычек не делит значение.
        assert_eq!(e(&["text/html;x=\"a,text/plain\""]), t("text/html", None));
        assert_eq!(e(&["text/html;\"", "\"", "text/plain"]), t("text/plain", None));
        let r = with_headers(&["text/html;x=\"", "text/plain"]);
        assert_eq!(extract_mime(&r).unwrap().param("x"), Some(", text/plain"));
    }

    #[test]
    fn document_type_from_all_fields() {
        let d = document_in(&with_headers(&["text/html", "text/plain"]), WINDOWS_1252).unwrap();
        assert_eq!(d.content_type, "text/plain");
        let mut r = with_headers(&["text/html;charset=koi8-r", "text/html"]);
        r.body = b"\xF0".to_vec();
        assert_eq!(document_in(&r, WINDOWS_1252).unwrap().encoding.name(), "KOI8-R");
        // `*/*` с параметрами — неизвестный тип (MIME Sniffing): по началу тела.
        let mut r = with_headers(&["text/plain", "*/*;charset=koi8-r"]);
        r.body = b"<html>\xF0".to_vec();
        let d = document_in(&r, WINDOWS_1252).unwrap();
        assert_eq!((d.content_type.as_str(), d.encoding.name()), ("text/html", "KOI8-R"));
    }

    #[test]
    fn json_defaults_to_utf8() {
        let utf8 = "{\"text\":\"\u{2603}\u{e9}\"}";
        for ct in ["application/json", "application/json;charset=utf-8", "TEXT/JSON"] {
            let d = document_in(&response(ct, utf8.as_bytes()), WINDOWS_1252).unwrap();
            assert_eq!(d.encoding, UTF_8, "{ct}");
            assert!(d.html.contains(&format!("<pre>\n{utf8}</pre>")), "{ct}");
        }
        // `charset` ответа действует, BOM важнее него и снимается один.
        let d = document_in(&response("application/json; charset=koi8-r", b"\xF0"), WINDOWS_1252).unwrap();
        assert_eq!((d.encoding.name(), d.html.contains("<pre>\n\u{41f}</pre>")), ("KOI8-R", true));
        let d = document_in(&response("application/json; charset=koi8-r", b"\xEF\xBB\xBF\xEF\xBB\xBF1"), WINDOWS_1252).unwrap();
        assert_eq!((d.encoding, d.html.contains("<pre>\n\u{FEFF}1</pre>")), (UTF_8, true));
        let d = document_in(&response("application/json", b"\xFF\xFE1\0"), WINDOWS_1252).unwrap();
        assert_eq!((d.encoding.name(), d.html.contains("<pre>\n1</pre>")), ("UTF-16LE", true));
        let d = document_in(&response("application/json", b"[\"a\r\n<&\"]"), WINDOWS_1252).unwrap();
        assert!(d.html.contains("<pre>\n[\"a&#13;\n&lt;&amp;\"]</pre><div class=\"json-formatter-container\"></div>"));
        assert_eq!(d.content_type, "application/json");
    }

    #[test]
    fn text_types_use_charset_or_fallback() {
        let d = document_in(&response("text/javascript; charset=koi8-r", b"a"), WINDOWS_1252).unwrap();
        assert_eq!(d.encoding.name(), "KOI8-R");
        let d = document_in(&response("application/javascript", b"\xFE\xFF\0a"), WINDOWS_1252).unwrap();
        assert_eq!(d.encoding.name(), "UTF-16BE");
        assert!(d.html.contains("<pre style=\"word-wrap: break-word; white-space: pre-wrap;\">\na</pre>"));
        assert!(document_in(&response("text/csv", b"a,b"), WINDOWS_1252).is_err());
    }

    #[test]
    fn unknown_type_sniffing() {
        assert_eq!(sniff(b"  <!DOCTYPE html><p>"), "text/html");
        assert_eq!(sniff(b"<HTML>"), "text/html");
        assert_eq!(sniff(b"hello <p>"), "text/plain");
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\n\0\0"), "application/octet-stream");
    }
}
