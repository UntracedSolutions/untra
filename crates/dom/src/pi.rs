//! Атрибуты `ProcessingInstruction` (Blink `ProcessingInstruction`, флаг
//! `HTMLProcessingInstruction`, stable в 157): список «имя → значение» разбирается из
//! данных лениво и сбрасывается любой правкой данных (Blink `DidChangeData`); правка
//! списка (`setAttribute`/`removeAttribute`/`toggleAttribute`) пересобирает данные
//! (Blink `UpdateDataFromAttributes`) без поправки живых диапазонов, с записью
//! `characterData` (Blink `SetDataFromAttributeChange`), и список не сбрасывает.
//!
//! Разбор — Blink `ParseAttributes` (libxml2, `XMLParsingRust` в 157 выключен):
//! данные — список атрибутов тега `<attrs DATA />`; список есть, если открывающий тег
//! дочитан без фатальной ошибки (ошибки пространств имён не фатальны).
//!
//! Чего не повторить: порядок Blink — обход `HashMap<String, String>` (хеш `rapidhash`,
//! исходника нет в справочниках); здесь — порядок в данных.

use crate::node::{DocType, Node, NodeKind, dom_err, doc_of};
use crate::xml_parse::{is_char, is_name_char, is_name_start};
use crate::Dom;
use untra_bindings::ProcessingInstructionMethods;
use untra_js::{Fallible, Gc, Scope};

type Attrs = Vec<(String, String)>;

/// Пробел XML (`S`) после нормализации концов строк.
fn is_blank(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n')
}

fn skip_blanks(s: &[char], i: &mut usize) -> usize {
    let from = *i;
    while s.get(*i).copied().is_some_and(is_blank) {
        *i += 1;
    }
    *i - from
}

/// Знаки, пока `ok(номер, знак)`; пусто — `None`.
fn scan(s: &[char], i: &mut usize, ok: impl Fn(usize, char) -> bool) -> Option<String> {
    let from = *i;
    while let Some(&c) = s.get(*i) {
        if !ok(*i - from, c) {
            break;
        }
        *i += 1;
    }
    (*i > from).then(|| s[from..*i].iter().collect())
}

fn ncname(s: &[char], i: &mut usize) -> Option<String> {
    scan(s, i, |k, c| c != ':' && if k == 0 { is_name_start(c) } else { is_name_char(c) })
}

fn name(s: &[char], i: &mut usize) -> Option<String> {
    scan(s, i, |k, c| if k == 0 { is_name_start(c) } else { is_name_char(c) })
}

fn nmtoken(s: &[char], i: &mut usize) -> Option<String> {
    scan(s, i, |_, c| is_name_char(c))
}

/// libxml2 `xmlParseQName`: префикс и локальная часть. Имя, не являющееся QName,
/// но подходящее под `Name`, — ошибка пространств имён (не фатальна): префикса нет,
/// локальная часть — имя целиком.
fn qname(s: &[char], i: &mut usize) -> Option<(Option<String>, String)> {
    let Some(l) = ncname(s, i) else {
        return if s.get(*i) == Some(&':') { name(s, i).map(|n| (None, n)) } else { None };
    };
    if s.get(*i) != Some(&':') {
        return Some((None, l));
    }
    *i += 1;
    let Some(l2) = ncname(s, i) else {
        let rest = nmtoken(s, i).unwrap_or_default();
        return Some((None, format!("{l}:{rest}")));
    };
    if s.get(*i) == Some(&':') {
        *i += 1;
        return Some(match name(s, i) {
            Some(t) => (Some(l), format!("{l2}:{t}")),
            None => (Some(l), l2),
        });
    }
    Some((Some(l), l2))
}

/// Ссылка после `&` (XML `Reference`): ссылка на знак `Char` или предопределённая сущность.
fn reference(s: &[char], i: &mut usize) -> Option<char> {
    if s.get(*i) == Some(&'#') {
        *i += 1;
        let radix = if s.get(*i) == Some(&'x') {
            *i += 1;
            16
        } else {
            10
        };
        let mut val: u32 = 0;
        let mut digits = 0;
        while let Some(d) = s.get(*i).and_then(|c| c.to_digit(radix)) {
            val = val.saturating_mul(radix).saturating_add(d);
            *i += 1;
            digits += 1;
        }
        if digits == 0 || s.get(*i) != Some(&';') {
            return None;
        }
        *i += 1;
        return char::from_u32(val).filter(|&c| is_char(c));
    }
    let n = name(s, i)?;
    if s.get(*i) != Some(&';') {
        return None;
    }
    *i += 1;
    match n.as_str() {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => None,
    }
}

/// XML `AttValue` после открывающей кавычки; пробельные знаки — пробел (§3.3.3).
fn att_value(s: &[char], i: &mut usize, quote: char) -> Option<String> {
    let mut v = String::new();
    loop {
        let c = *s.get(*i)?;
        *i += 1;
        match c {
            _ if c == quote => return Some(v),
            '<' => return None,
            '&' => v.push(reference(s, i)?),
            '\t' | '\n' | ' ' => v.push(' '),
            _ if !is_char(c) => return None,
            _ => v.push(c),
        }
    }
}

/// Blink `ParseAttributes`: `None` — открывающий тег `<attrs DATA />` не дочитан
/// (фатальная ошибка). Объявления `xmlns`/`xmlns:p` в список не входят (SAX2
/// `startElementNs` передаёт их отдельно).
pub(crate) fn parse_pseudo_attrs(data: &str) -> Option<Attrs> {
    // XML 1.0 §2.11: концы строк.
    let src = format!(" {data} />").replace("\r\n", "\n").replace('\r', "\n");
    let s: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut out: Attrs = Vec::new();
    let mut decls: Vec<String> = Vec::new();
    loop {
        let blanks = skip_blanks(&s, &mut i);
        match s.get(i) {
            Some('>') => break,
            Some('/') if s.get(i + 1) == Some(&'>') => break,
            _ if blanks == 0 => return None,
            _ => {}
        }
        let (prefix, local) = qname(&s, &mut i)?;
        skip_blanks(&s, &mut i);
        if s.get(i) != Some(&'=') {
            return None;
        }
        i += 1;
        skip_blanks(&s, &mut i);
        let quote = match s.get(i) {
            Some(&q @ ('"' | '\'')) => q,
            _ => return None,
        };
        i += 1;
        let value = att_value(&s, &mut i, quote)?;
        let full = match &prefix {
            Some(p) => format!("{p}:{local}"),
            None => local.clone(),
        };
        let is_decl = match &prefix {
            Some(p) => p == "xmlns",
            None => local == "xmlns",
        };
        if is_decl {
            if decls.contains(&full) {
                return None;
            }
            decls.push(full);
            continue;
        }
        if out.iter().any(|(n, _)| *n == full) {
            return None;
        }
        out.push((full, value));
    }
    Some(out)
}

/// Blink `MarkupFormatter::AppendAttributeValue`: HTML — `& " < >` и U+00A0, XML — `& " < >`
/// и `\t \n \r`.
fn escape_value(v: &str, html: bool, out: &mut String) {
    if !html {
        crate::xml::esc_attr(v, out);
        return;
    }
    for c in v.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\u{A0}' => out.push_str("&nbsp;"),
            _ => out.push(c),
        }
    }
}

/// Список атрибутов PI (разбор данных, если сброшен) и действие над ним.
fn with_attrs<'s, R>(cx: &mut Scope<'s, '_>, this: Gc<'s, Node>, f: impl FnOnce(&mut Attrs) -> R) -> R {
    let rare = this.ensure_rare(cx);
    if rare.pi_attrs.with(cx, |a| a.is_none()) {
        let parsed = parse_pseudo_attrs(&this.data(cx)).unwrap_or_default();
        rare.pi_attrs.set(cx, Some(parsed));
    }
    rare.pi_attrs.with(cx, |a| f(a.get_or_insert_with(Vec::new)))
}

/// Правка данных PI: сбросить разобранный список (Blink `DidChangeData`).
pub(crate) fn data_changed<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) {
    if matches!(node.kind, NodeKind::Pi { .. })
        && let Some(rare) = node.rare(cx)
    {
        rare.pi_attrs.set(cx, None);
    }
}

/// Blink `UpdateDataFromAttributes` + `SetDataFromAttributeChange`.
fn update_data<'s>(cx: &mut Scope<'s, '_>, this: Gc<'s, Node>) {
    let html = doc_of(cx, this).is_some_and(|d| matches!(d.kind, NodeKind::Document { ty: DocType::Html }));
    let data = with_attrs(cx, this, |a| {
        let mut s = String::new();
        for (k, (n, v)) in a.iter().enumerate() {
            if k > 0 {
                s.push(' ');
            }
            s.push_str(n);
            s.push_str("=\"");
            escape_value(v, html, &mut s);
            s.push('"');
        }
        s
    });
    let old = this.data(cx);
    this.set_data(cx, data);
    crate::mutation::data_changed(cx, this, old);
}

fn check_name(name: &str) -> Fallible<()> {
    if crate::element::valid_attr_name(name) {
        Ok(())
    } else {
        Err(dom_err("InvalidCharacterError", format!("Invalid attribute name: {name}")))
    }
}

/// Blink `SetAttribute`: значение на месте или новый атрибут в конце.
fn set<'s>(cx: &mut Scope<'s, '_>, this: Gc<'s, Node>, name: String, value: String) {
    with_attrs(cx, this, |a| match a.iter_mut().find(|(n, _)| *n == name) {
        Some(slot) => slot.1 = value,
        None => a.push((name, value)),
    });
    update_data(cx, this);
}

impl ProcessingInstructionMethods<Dom> for Node {
    fn target<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        match &this.kind {
            NodeKind::Pi { target } => target.clone(),
            _ => String::new(),
        }
    }

    fn get_attribute<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Option<String> {
        with_attrs(cx, this, |a| a.iter().find(|(n, _)| *n == name).map(|(_, v)| v.clone()))
    }

    fn has_attribute<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> bool {
        with_attrs(cx, this, |a| a.iter().any(|(n, _)| *n == name))
    }

    fn set_attribute<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String, value: String) -> Fallible<()> {
        check_name(&name)?;
        set(cx, this, name, value);
        Ok(())
    }

    fn remove_attribute<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) {
        let removed = with_attrs(cx, this, |a| match a.iter().position(|(n, _)| *n == name) {
            Some(k) => {
                a.remove(k);
                true
            }
            None => false,
        });
        if removed {
            update_data(cx, this);
        }
    }

    fn toggle_attribute<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        name: String,
        force: Option<bool>,
    ) -> Fallible<()> {
        check_name(&name)?;
        let there = Self::has_attribute(this, cx, name.clone());
        if force.unwrap_or(!there) {
            if !there {
                set(cx, this, name, String::new());
            }
        } else {
            Self::remove_attribute(this, cx, name);
        }
        Ok(())
    }

    fn has_attributes<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        with_attrs(cx, this, |a| !a.is_empty())
    }

    fn get_attribute_names<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        with_attrs(cx, this, |a| a.iter().map(|(n, _)| n.clone()).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::parse_pseudo_attrs as p;

    fn ok(data: &str) -> Vec<(String, String)> {
        p(data).unwrap_or_else(|| panic!("{data:?} не разобрано"))
    }

    #[test]
    fn grammar() {
        assert_eq!(ok(r#"a="b" x='yy'"#), [("a".into(), "b".into()), ("x".into(), "yy".into())]);
        assert_eq!(ok(""), []);
        assert_eq!(ok(r#"a = "1""#), [("a".into(), "1".into())]);
        for bad in [r#"a=b"#, r#"n="p" n="q""#, r#"n="p"o="q""#, r#"n="p" junk"#, r#"n="p"#, r#"="q""#, "a=\"<\""] {
            assert!(p(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn names_and_namespaces() {
        for n in ["_a", ":a", "a:b", "a:-b", "a.b", "a\u{B7}", "a:b:c"] {
            assert_eq!(ok(&format!("{n}=\"1\"")), [(n.to_string(), "1".to_string())], "{n:?}");
        }
        for n in ["$", "1a", "-a", "\u{D7}", "\u{F0000}"] {
            assert!(p(&format!("{n}=\"1\"")).is_none(), "{n:?}");
        }
        assert_eq!(ok(r#"xmlns="u" xmlns:p="v" p:a="1""#), [("p:a".into(), "1".into())]);
    }

    #[test]
    fn references_and_whitespace() {
        let v = |lit: &str| p(&format!("a=\"{lit}\"")).map(|a| a[0].1.clone());
        assert_eq!(v("&#65;&#x4a;&amp;&apos;").as_deref(), Some("AJ&'"));
        assert_eq!(v("&#38;lt;").as_deref(), Some("&lt;"));
        assert_eq!(v("a\tb\r\nc").as_deref(), Some("a b c"));
        assert_eq!(v("&#9;").as_deref(), Some("\t"));
        for bad in ["&#X41;", "&#0;", "&#x110000;", "&AMP;", "&amp", "&", "a\0b"] {
            assert_eq!(v(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn start_tag_end() {
        assert_eq!(ok(r#"a="1">rest"#), [("a".into(), "1".into())]);
        assert_eq!(ok(r#"a="1"/> b"#), [("a".into(), "1".into())]);
    }
}
