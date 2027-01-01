//! Иконки и манифест документа для браузерного слоя (ADR 102): Blink `Document::IconURLs` и
//! `Document::LinkManifest`. Странице не видно ничего: список читает `untra-page` после `load`.

use crate::node::{self, DocType, Node, NodeKind, Quirks};
use crate::subresources::{Env, strip};
use crate::window::Window;
use html5ever::ns;
use untra_bindings::DocumentMethods;
use untra_js::{Gc, Scope};
use url::Url;

/// Вид иконки `<link>` (Blink `mojom::FaviconIconType`): последнее слово `rel` из
/// `icon`/`apple-touch-icon`/`apple-touch-icon-precomposed` (`LinkRelAttribute`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconKind {
    Favicon,
    Touch,
    TouchPrecomposed,
}

/// Кандидат иконки (Blink `IconURL`): адрес, размеры `sizes` (`any` — 0×0) и вид; `default` —
/// `/favicon.ico` от корня (ссылок `rel=icon` нет).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IconLink {
    pub url: Url,
    pub sizes: Vec<(i32, i32)>,
    pub kind: IconKind,
    pub default: bool,
}

/// Blink `Document::IconURLs` с маской favicon и обоих touch: `<link>` — дети `<head>` (у
/// SVG-документа без `head` — все потомки корня `svg`), пустой адрес и несовпавший `media`
/// пропускаются; порядок — последний favicon, последний touch, последний touch-precomposed, затем
/// прочие в обратном порядке документа. Без favicon у документа `http(s)` — `/favicon.ico` от
/// корня (CSP `img-src` проверяет `untra-page` при запросе, ADR 106).
pub fn icon_urls<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Vec<IconLink> {
    let doc = w.document(cx);
    let quirks = doc.quirks(cx) == Quirks::Full;
    let env = Env::of(cx, w, quirks);
    let mut first: [Option<IconLink>; 3] = [None, None, None];
    let mut secondary = Vec::new();
    for_each_link(cx, doc, &mut |cx, link| {
        let Some(kind) = icon_kind(&link.attribute(cx, "rel").unwrap_or_default()) else { return };
        let Some(url) = href(cx, link) else { return };
        if let Some(media) = link.attribute(cx, "media").filter(|m| !m.is_empty())
            && !env.media_matches(&media)
        {
            return;
        }
        let sizes = parse_icon_sizes(&link.attribute(cx, "sizes").unwrap_or_default());
        let slot = &mut first[kind as usize];
        if let Some(prev) = slot.replace(IconLink { url, sizes, kind, default: false }) {
            secondary.push(prev);
        }
    });
    let [favicon, touch, precomposed] = first;
    let mut out = Vec::new();
    match favicon {
        Some(f) => out.push(f),
        None => {
            let url = w.url(cx);
            if matches!(url.scheme(), "http" | "https")
                && let Ok(icon) = url.join("/favicon.ico")
            {
                out.push(IconLink { url: icon, sizes: Vec::new(), kind: IconKind::Favicon, default: true });
            }
        }
    }
    out.extend(touch);
    out.extend(precomposed);
    out.extend(secondary.into_iter().rev());
    out
}

/// Blink `Document::LinkManifest`: первый ребёнок `<head>` — `<link>` со словом `manifest` в
/// `rel`; адрес и `crossorigin` (`use-credentials` — с учётными данными).
pub fn link_manifest<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Option<(Url, bool)> {
    let doc = w.document(cx);
    let head = <Node as DocumentMethods<crate::Dom>>::head(doc, cx)?;
    let mut cur = head.first_child(cx);
    while let Some(n) = cur {
        cur = n.next_sibling(cx);
        if !n.is_html_element("link") {
            continue;
        }
        let rel = n.attribute(cx, "rel").unwrap_or_default();
        if rel.split(crate::subresources::is_html_space).any(|t| t.eq_ignore_ascii_case("manifest")) {
            let credentials = n.attribute(cx, "crossorigin").is_some_and(|v| v.eq_ignore_ascii_case("use-credentials"));
            // `HTMLLinkElement::Href`: пустой атрибут (без обрезки) — пустой адрес, не документ.
            if n.attribute(cx, "href").is_some_and(|v| v.is_empty()) {
                return None;
            }
            return href(cx, n).map(|u| (u, credentials));
        }
    }
    None
}

/// `<link>` кандидатов: дети `<head>`; без `head` у SVG-документа с корнем `svg` — все потомки
/// корня в порядке дерева (Blink `Traversal<HTMLLinkElement>::Next`).
fn for_each_link<'s>(
    cx: &mut Scope<'s, '_>,
    doc: Gc<'s, Node>,
    f: &mut dyn FnMut(&mut Scope<'s, '_>, Gc<'s, Node>),
) {
    if let Some(head) = <Node as DocumentMethods<crate::Dom>>::head(doc, cx) {
        let mut cur = head.first_child(cx);
        while let Some(n) = cur {
            cur = n.next_sibling(cx);
            if n.is_html_element("link") {
                f(cx, n);
            }
        }
        return;
    }
    let svg_doc = matches!(doc.kind, NodeKind::Document { ty: DocType::Svg });
    let Some(root) = crate::document::document_element(cx, doc) else { return };
    if !svg_doc || !root.qual_name().is_some_and(|q| q.ns == ns!(svg) && &*q.local == "svg") {
        return;
    }
    // Обход в порядке дерева: стек — только в замыкании-обходчике, без хранения Gc в контейнере.
    let mut cur = Some(root);
    while let Some(n) = cur {
        if n.is_html_element("link") {
            f(cx, n);
        }
        cur = match n.first_child(cx) {
            Some(c) => Some(c),
            None => {
                let mut up = Some(n);
                let mut next = None;
                while let Some(u) = up {
                    if Gc::ptr_eq(u, root) {
                        break;
                    }
                    if let Some(s) = u.next_sibling(cx) {
                        next = Some(s);
                        break;
                    }
                    up = u.parent(cx);
                }
                next
            }
        };
    }
}

/// Blink `HTMLLinkElement::Href`: нет атрибута — нет адреса; иначе разбор относительно документа
/// (пустой — базовый URL); не разобравшийся — пропуск.
fn href<'s>(cx: &mut Scope<'s, '_>, link: Gc<'s, Node>) -> Option<Url> {
    let raw = link.attribute(cx, "href")?;
    let url = node::encoding_parse_url(cx, link, strip(&raw)).ok()?;
    crate::address::to_boundary(&url)
}

/// Вид иконки по `rel` (Blink `LinkRelAttribute`: слова через ASCII-пробелы, без учёта регистра;
/// последнее слово-иконка побеждает).
fn icon_kind(rel: &str) -> Option<IconKind> {
    let mut kind = None;
    for t in rel.split(crate::subresources::is_html_space).filter(|t| !t.is_empty()) {
        let t = t.to_ascii_lowercase();
        kind = match t.as_str() {
            "icon" => Some(IconKind::Favicon),
            "apple-touch-icon" => Some(IconKind::Touch),
            "apple-touch-icon-precomposed" => Some(IconKind::TouchPrecomposed),
            _ => kind,
        };
    }
    kind
}

/// Blink `WebIconSizesParser::ParseIconSizes`: слова через пробелы HTML; `any` (без учёта
/// регистра) — 0×0; `WxH` (`x` или `X`, числа без ведущего нуля) — размер, переполнение — 0;
/// прочее пропускается.
fn parse_icon_sizes(s: &str) -> Vec<(i32, i32)> {
    let b = s.as_bytes();
    let ws = |c: u8| matches!(c, b' ' | b'\t' | b'\n' | b'\x0C' | b'\r');
    let int_start = |c: u8| (b'1'..=b'9').contains(&c);
    let end_of_word = |mut i: usize| {
        while i < b.len() && !ws(b[i]) {
            i += 1;
        }
        i
    };
    let digits_end = |mut i: usize| {
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        i
    };
    let num = |a: usize, z: usize| s[a..z].parse::<i32>().unwrap_or(0);
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && ws(b[i]) {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        if b.len() - i >= 3 && b[i..i + 3].eq_ignore_ascii_case(b"any") && (i + 3 == b.len() || ws(b[i + 3])) {
            out.push((0, 0));
            i += 4;
            continue;
        }
        if !int_start(b[i]) {
            i = end_of_word(i) + 1;
            continue;
        }
        let w0 = i;
        i = digits_end(i);
        if i >= b.len() || !matches!(b[i], b'x' | b'X') {
            i = end_of_word(i) + 1;
            continue;
        }
        let w1 = i;
        i += 1;
        if i >= b.len() || !int_start(b[i]) {
            i = end_of_word(i) + 1;
            continue;
        }
        let h0 = i;
        i = digits_end(i);
        if i < b.len() && !ws(b[i]) {
            i = end_of_word(i) + 1;
            continue;
        }
        out.push((num(w0, w1), num(h0, i)));
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{IconKind, icon_kind, parse_icon_sizes};

    #[test]
    fn sizes() {
        assert_eq!(parse_icon_sizes("16x16 32X32"), vec![(16, 16), (32, 32)]);
        assert_eq!(parse_icon_sizes(" any  48x48 "), vec![(0, 0), (48, 48)]);
        assert_eq!(parse_icon_sizes("ANY"), vec![(0, 0)]);
        assert_eq!(parse_icon_sizes("anyx 016x16 16x 16x16a 0x0"), Vec::<(i32, i32)>::new());
        assert_eq!(parse_icon_sizes("99999999999x16"), vec![(0, 16)]);
        assert_eq!(parse_icon_sizes(""), Vec::<(i32, i32)>::new());
    }

    #[test]
    fn rel_kind() {
        assert_eq!(icon_kind("shortcut icon"), Some(IconKind::Favicon));
        assert_eq!(icon_kind("ICON apple-touch-icon"), Some(IconKind::Touch));
        assert_eq!(icon_kind("apple-touch-icon-precomposed\ticon"), Some(IconKind::Favicon));
        assert_eq!(icon_kind("stylesheet"), None);
    }
}
