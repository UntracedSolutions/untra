//! Текст CSS `content` элемента и его `::before`/`::after` для имени из содержимого дерева
//! доступности: Playwright `getCSSContent` и `parseCSSContentPropertyAsString` (injected
//! roleUtils.ts). Blink берёт тот же текст из боксов псевдоэлементов (`AXNodeObject`).

use cssparser::{Parser, Token};
use untra_js::{Gc, Scope};

use crate::node::Node;
use crate::style::{computed_pseudo_matched, computed_style};

/// Чей `content`: самого элемента или его псевдоэлемента.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentOf {
    Element,
    Before,
    After,
}

/// Текст `content` для имени доступности или `None` (нет `content`, `none`/`normal`, `display:
/// none`, `visibility: hidden`, неразбираемое значение). У псевдоэлемента не `display: inline` —
/// с пробелами по краям; у самого элемента в счёт идёт только альтернативный текст после `/`.
pub fn css_content_text<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, of: ContentOf) -> Option<String> {
    // Подпись `option`/`optgroup` из `label` идёт своим путём, `::before` у них не берётся.
    if of == ContentOf::Before && (el.is_html_element("option") || el.is_html_element("optgroup")) && el.attribute(cx, "label").is_some() {
        return None;
    }
    let style = match of {
        ContentOf::Element => computed_style(cx, el),
        // Без подошедших правил у псевдоэлемента `content: normal` — текста нет; без правил
        // псевдоэлемента в таблицах каскад не считается вовсе.
        ContentOf::Before => computed_pseudo_matched(cx, el, untra_style::Pseudo::Before),
        ContentOf::After => computed_pseudo_matched(cx, el, untra_style::Pseudo::After),
    }?;
    let content = style.value("content")?;
    let display = style.value("display");
    if matches!(content.as_str(), "" | "none" | "normal") || display.as_deref() == Some("none") || style.value("visibility").as_deref() == Some("hidden") {
        return None;
    }
    let text = parse_content(cx, el, &content, of != ContentOf::Element)?;
    Some(match display.as_deref() {
        Some("inline") | None => text,
        _ if of == ContentOf::Element => text,
        _ => format!(" {text} "),
    })
}

/// Строки и `attr(имя)` значения `content`; при `/` — только альтернативный текст после него, без
/// `/` у самого элемента (не псевдо) — `None`. Иное (`url()`, счётчики, кавычки) в используемой
/// части — `None`.
fn parse_content<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, content: &str, pseudo: bool) -> Option<String> {
    let mut p = Parser::new(content);
    let mut parts: Vec<Part> = Vec::new();
    let mut alt = None;
    while let Ok(t) = p.next() {
        match t {
            Token::QuotedString(s) => parts.push(Part::Text(s.to_string())),
            Token::Delim('/') if alt.is_none() => alt = Some(parts.len()),
            Token::Function(name) if name.eq_ignore_ascii_case("attr") => {
                let name = p.parse_nested_block(|b| {
                    let n = b.expect_ident()?.to_string();
                    b.expect_exhausted()?;
                    Ok::<_, cssparser::ParseError<()>>(n)
                });
                parts.push(name.map_or(Part::Other, Part::Attr));
            }
            _ => parts.push(Part::Other),
        }
    }
    let parts = match alt {
        Some(i) => &parts[i..],
        None if pseudo => &parts[..],
        None => return None,
    };
    let mut out = String::new();
    for part in parts {
        match part {
            Part::Text(s) => out.push_str(s),
            Part::Attr(n) => out.push_str(&el.attribute(cx, n).unwrap_or_default()),
            Part::Other => return None,
        }
    }
    Some(out)
}

enum Part {
    Text(String),
    Attr(String),
    Other,
}
