//! The loaded page as its reader sees it, for `--dump text` and `--dump markdown`: the native
//! snapshot of the page (`Page::snapshot_refs`, what the MCP `snapshot` tool reads) written back as
//! HTML without what is not rendered. The conversion itself stays in `untra_mcp::dump`.

use untra_page::{RefNode, SNAPSHOT_AFTER, SNAPSHOT_BEFORE, SNAPSHOT_CONTENT, SNAPSHOT_DISPLAY, SNAPSHOT_INVISIBLE};

/// Snapshot fact with the reason why a rendered element is not seen (`untra_readable::UNSEEN`).
const UNSEEN: &str = " unseen";

/// Elements without an end tag; a tree under one of them would be lost by the parser.
const VOID: &[&str] = &["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];

type Attrs = [(String, String)];

fn attr<'a>(attrs: &'a Attrs, name: &str) -> Option<&'a str> {
    attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

/// The whole document, or the element with the reference `only`; `None` — it is not rendered.
pub fn html(nodes: &[RefNode], only: Option<u32>) -> Option<String> {
    let mut out = String::from("<!doctype html>");
    // Links stay relative to the base of the document, also when the base itself is not printed.
    if let Some(href) = base(nodes) {
        out.push_str("<base");
        write_attr(&mut out, "href", href);
        out.push('>');
    }
    match only {
        None => children(&mut out, nodes, false),
        Some(id) => {
            let (node, _) = find(nodes, id, false)?;
            if let RefNode::Element { attrs, .. } = node
                && (attr(attrs, "hidden").is_some() || attr(attrs, SNAPSHOT_INVISIBLE).is_some())
            {
                return None;
            }
            children(&mut out, std::slice::from_ref(node), false);
        }
    }
    Some(out)
}

fn base(nodes: &[RefNode]) -> Option<&str> {
    nodes.iter().find_map(|n| match n {
        RefNode::Element { tag, attrs, .. } if tag == "base" => attr(attrs, "href"),
        RefNode::Element { children, .. } => base(children),
        RefNode::Text(_) => None,
    })
}

/// The element `id`, and whether an element around it is transparent, clipped or off the page.
fn find(nodes: &[RefNode], id: u32, unseen: bool) -> Option<(&RefNode, bool)> {
    nodes.iter().find_map(|n| match n {
        RefNode::Element { ref_id, .. } if *ref_id == id => Some((n, unseen)),
        RefNode::Element { attrs, children, .. } => find(children, id, unseen || unseen_whole(attrs)),
        RefNode::Text(_) => None,
    })
}

/// Rendered and not seen with all that is in it; `text` is about the own text only.
fn unseen_whole(attrs: &Attrs) -> bool {
    attr(attrs, UNSEEN).is_some_and(|r| r != "text")
}

fn escape(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
}

fn write_attr(out: &mut String, name: &str, value: &str) {
    out.push(' ');
    out.push_str(name);
    out.push_str("=\"");
    escape(out, value);
    out.push('"');
}

/// `invisible`: the parent has `visibility: hidden`, its own text is not painted.
fn children(out: &mut String, nodes: &[RefNode], invisible: bool) {
    for n in nodes {
        match n {
            RefNode::Text(_) if invisible => {}
            RefNode::Text(t) => escape(out, t),
            RefNode::Element { tag, attrs, children, .. } => element(out, tag, attrs, children),
        }
    }
}

fn element(out: &mut String, tag: &str, attrs: &Attrs, kids: &[RefNode]) {
    // `base` is written once, in front; the rest of `head` has no text for a reader.
    if attr(attrs, "hidden").is_some() || matches!(tag, "head" | "base" | "script" | "style" | "template" | "noscript" | "svg") {
        return;
    }
    // The converter takes the tag alone; a hidden one may still have visible descendants.
    if attr(attrs, SNAPSHOT_INVISIBLE).is_some() {
        // The snapshot does not mark options: they are painted by their `select`.
        if tag != "select" {
            children(out, kids, true);
        }
        return;
    }
    let block = attr(attrs, SNAPSHOT_DISPLAY).is_some_and(|d| !(d.starts_with("inline") || d.starts_with("ruby") || matches!(d, "contents" | "table-cell")));
    let tag = match tag {
        "html" | "body" => return children(out, kids, false),
        "select" => {
            let mut options = Vec::new();
            labels(kids, &mut options);
            return escape(out, &options.join(" | "));
        }
        // What the frame shows, not the fallback markup the parser would take it for.
        "iframe" | "frame" | "frameset" => "div",
        // The parser takes markup inside these for text.
        "xmp" | "plaintext" | "listing" => "pre",
        t if (t == "span" || t.contains('-')) && block => "div",
        t if VOID.contains(&t) && !kids.is_empty() => "div",
        t => t,
    };
    out.push('<');
    out.push_str(tag);
    // The names that begin with a space are facts of the snapshot, not markup.
    for (k, v) in attrs.iter().filter(|(k, _)| !k.starts_with(' ')) {
        write_attr(out, k, v);
    }
    out.push('>');
    if VOID.contains(&tag) {
        return;
    }
    match (tag, attr(attrs, "value")) {
        ("textarea", Some(current)) => {
            out.push('\n');
            escape(out, current);
        }
        _ => {
            // The parser drops the first line break of these.
            if matches!(tag, "pre" | "textarea") {
                out.push('\n');
            }
            children(out, kids, false);
        }
    }
    out.push_str("</");
    out.push_str(tag);
    out.push('>');
}

/// The option labels of a `select`, as the page shows them.
fn labels(nodes: &[RefNode], out: &mut Vec<String>) {
    for n in nodes {
        let RefNode::Element { tag, attrs, children, .. } = n else { continue };
        if attr(attrs, "hidden").is_some() {
            continue;
        }
        if tag != "option" {
            labels(children, out);
            continue;
        }
        let mut s = String::new();
        text(children, &mut s);
        let shown = attr(attrs, "label").filter(|l| !l.is_empty()).unwrap_or(&s);
        let shown = shown.split_whitespace().collect::<Vec<_>>().join(" ");
        if !shown.is_empty() {
            out.push(shown);
        }
    }
}

/// What is on the screen and does not get into the text, each kind once; `None` — there is text to
/// print. `drawn`: the element has a box a reader can see.
pub fn unprinted(nodes: &[RefNode], only: Option<u32>, drawn: &mut dyn FnMut(u32) -> bool) -> Option<Vec<&'static str>> {
    let (nodes, unseen) = match only {
        None => (nodes, false),
        Some(id) => find(nodes, id, false).map(|(n, unseen)| (std::slice::from_ref(n), unseen))?,
    };
    let mut kinds = Vec::new();
    look(nodes, At { unseen, ..At::default() }, drawn, &mut kinds).then_some(kinds)
}

/// Where the walk of [`unprinted`] is.
#[derive(Clone, Copy, Default)]
struct At {
    /// `visibility: hidden`: the own text of the parent is neither printed nor painted.
    invisible: bool,
    /// Under `aria-hidden="true"`: the converter leaves it out.
    aria: bool,
    /// Rendered but not seen: transparent, clipped or off the page.
    unseen: bool,
    /// The same for the own text of the parent only (`font-size: 0`).
    unseen_text: bool,
}

/// `false` — printable text is found, the walk is over.
fn look(nodes: &[RefNode], at: At, drawn: &mut dyn FnMut(u32) -> bool, kinds: &mut Vec<&'static str>) -> bool {
    const ARIA: &str = "text marked aria-hidden";
    const CSS: &str = "text drawn by CSS";
    for n in nodes {
        let (ref_id, tag, attrs, kids) = match n {
            RefNode::Text(t) if at.invisible || t.trim().is_empty() => continue,
            RefNode::Text(_) if !at.aria => return false,
            RefNode::Text(_) => {
                if !at.unseen && !at.unseen_text && !kinds.contains(&ARIA) {
                    kinds.push(ARIA);
                }
                continue;
            }
            RefNode::Element { ref_id, tag, attrs, children } => (*ref_id, tag.as_str(), attrs, children),
        };
        if attr(attrs, "hidden").is_some() || matches!(tag, "head" | "base" | "script" | "style" | "template" | "noscript") {
            continue;
        }
        let here = At {
            invisible: attr(attrs, SNAPSHOT_INVISIBLE).is_some(),
            aria: at.aria || attr(attrs, "aria-hidden").is_some_and(|v| v.trim().eq_ignore_ascii_case("true")),
            unseen: at.unseen || unseen_whole(attrs),
            unseen_text: attr(attrs, UNSEEN).is_some(),
        };
        let seen = !here.invisible && !here.unseen;
        let kind = match tag {
            "canvas" => Some("a canvas"),
            "svg" => Some("SVG drawings"),
            "img" => Some("images"),
            "video" => Some("a video"),
            "input" => (!attr(attrs, "type").is_some_and(|t| t.trim().eq_ignore_ascii_case("hidden"))).then_some("form fields"),
            "textarea" => Some("form fields"),
            _ => None,
        };
        if let Some(kind) = kind
            && seen
            && !kinds.contains(&kind)
            && drawn(ref_id)
        {
            kinds.push(kind);
        }
        let by_css = [SNAPSHOT_BEFORE, SNAPSHOT_AFTER, SNAPSHOT_CONTENT].iter().any(|k| attr(attrs, k).is_some_and(|t| !t.trim().is_empty()));
        if by_css && seen && !kinds.contains(&CSS) {
            kinds.push(CSS);
        }
        let printed = match tag {
            "svg" => continue,
            "select" => {
                let mut options = Vec::new();
                if !here.invisible {
                    labels(kids, &mut options);
                }
                !options.is_empty()
            }
            "textarea" => !here.invisible && attr(attrs, "value").is_some_and(|v| !v.trim().is_empty()),
            _ => {
                if !look(kids, here, drawn, kinds) {
                    return false;
                }
                continue;
            }
        };
        if printed && !here.aria {
            return false;
        }
        if printed && seen && !kinds.contains(&ARIA) {
            kinds.push(ARIA);
        }
    }
    true
}

fn text(nodes: &[RefNode], out: &mut String) {
    for n in nodes {
        match n {
            RefNode::Text(t) => out.push_str(t),
            RefNode::Element { children, .. } => text(children, out),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn el(ref_id: u32, tag: &str, attrs: &[(&str, &str)], children: Vec<RefNode>) -> RefNode {
        let attrs = attrs.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect();
        RefNode::Element { ref_id, tag: tag.into(), attrs, children }
    }

    fn t(s: &str) -> RefNode {
        RefNode::Text(s.into())
    }

    fn markdown(html: &str) -> String {
        let url = untra_page::Url::parse("https://e.test/a/").unwrap();
        untra_mcp::dump(html.as_bytes(), "text/html; charset=utf-8", &url, untra_mcp::DumpFormat::Markdown).unwrap()
    }

    #[test]
    fn hidden_parts_are_left_out_and_the_base_is_kept() {
        let page = vec![el(1, "html", &[], vec![
            el(2, "head", &[("hidden", "")], vec![el(3, "base", &[("hidden", ""), ("href", "/b/")], vec![])]),
            el(4, "body", &[], vec![
                el(5, "p", &[], vec![t("a < b & c "), el(6, "a", &[("href", "x?1&2")], vec![t("link")])]),
                el(7, "div", &[("hidden", "")], vec![el(8, "p", &[("hidden", "")], vec![t("menu")])]),
                el(9, "div", &[(SNAPSHOT_INVISIBLE, "")], vec![t("ghost"), el(10, "b", &[], vec![t("seen")])]),
            ]),
        ])];
        assert_eq!(markdown(&html(&page, None).unwrap()), "a < b & c [link](https://e.test/b/x?1&2)\n\nseen");
        assert_eq!(markdown(&html(&page, Some(6)).unwrap()), "[link](https://e.test/b/x?1&2)");
        for unseen in [7, 8, 9, 99] {
            assert!(html(&page, Some(unseen)).is_none(), "{unseen}");
        }
    }

    #[test]
    fn options_frames_and_fields() {
        let page = vec![
            el(1, "select", &[], vec![
                t("\n"),
                el(2, "optgroup", &[("label", "G")], vec![el(3, "option", &[], vec![t(" One\n two ")])]),
                el(4, "option", &[("label", "Three")], vec![t("3")]),
                el(5, "option", &[("hidden", "")], vec![t("no")]),
            ]),
            el(6, "iframe", &[("src", "https://e.test/f")], vec![el(7, "html", &[], vec![el(8, "body", &[], vec![el(9, "p", &[], vec![t("inside")])])])]),
            el(10, "textarea", &[("value", "\nnow </textarea>")], vec![t("before")]),
            el(11, "pre", &[], vec![t("\nx\n  y")]),
        ];
        assert_eq!(markdown(&html(&page, None).unwrap()), "One two | Three\n\ninside\n\nnow </textarea>\n\n```\n\nx\n  y\n```");
    }

    #[test]
    fn a_hidden_select_prints_no_options() {
        let page = vec![el(1, "p", &[], vec![t("a")]), el(2, "select", &[(SNAPSHOT_INVISIBLE, "")], vec![el(3, "option", &[], vec![t("One")])])];
        assert_eq!(markdown(&html(&page, None).unwrap()), "a");
    }

    #[test]
    fn what_is_seen_and_not_printed_is_named() {
        let seen = |page: &[RefNode]| {
            let printed = markdown(&html(page, None).unwrap());
            let kinds = unprinted(page, None, &mut |id| id < 100);
            assert_eq!(kinds.is_none(), !printed.is_empty(), "{printed}");
            kinds
        };
        const ARIA: (&str, &str) = ("aria-hidden", "true");
        assert_eq!(seen(&[el(1, "div", &[], vec![t(" "), el(2, "p", &[("hidden", "")], vec![t("menu")])])]), Some(vec![]));
        assert_eq!(seen(&[el(1, "canvas", &[], vec![]), el(2, "p", &[], vec![t("text")])]), None);
        assert_eq!(
            seen(&[
                el(1, "div", &[ARIA], vec![el(2, "p", &[], vec![t("x")]), el(3, "select", &[], vec![el(4, "option", &[], vec![t("One")])])]),
                el(5, "canvas", &[], vec![]),
                el(6, "canvas", &[], vec![]),
                el(7, "svg", &[], vec![el(8, "text", &[], vec![t("42")])]),
                el(9, "input", &[("placeholder", "Search")], vec![]),
                el(10, "i", &[(SNAPSHOT_BEFORE, "*")], vec![]),
            ]),
            Some(vec!["text marked aria-hidden", "a canvas", "SVG drawings", "form fields", "text drawn by CSS"])
        );
        // No box, no visibility, transparent: a reader does not see these either.
        assert_eq!(
            seen(&[
                el(100, "canvas", &[], vec![]),
                el(1, "canvas", &[(SNAPSHOT_INVISIBLE, "")], vec![]),
                el(2, "div", &[(UNSEEN, "opacity")], vec![el(3, "svg", &[], vec![]), el(4, "b", &[ARIA], vec![t("x")])]),
                el(5, "input", &[("type", "hidden")], vec![]),
            ]),
            Some(vec![])
        );
    }

    #[test]
    fn a_selected_element_is_judged_with_what_is_around_it() {
        let page = vec![
            el(1, "div", &[(UNSEEN, "opacity")], vec![el(2, "p", &[], vec![el(3, "canvas", &[], vec![])])]),
            el(4, "div", &[(UNSEEN, "text")], vec![el(5, "canvas", &[], vec![])]),
        ];
        assert_eq!(unprinted(&page, Some(3), &mut |_| true), Some(vec![]));
        assert_eq!(unprinted(&page, Some(5), &mut |_| true), Some(vec!["a canvas"]));
    }

    #[test]
    fn custom_elements_that_are_blocks_do_not_run_together() {
        let card = |id, s: &str| el(id, "my-card", &[(SNAPSHOT_DISPLAY, "block")], vec![t(s)]);
        assert_eq!(markdown(&html(&[card(1, "one"), card(2, "two")], None).unwrap()), "one\ntwo");
    }
}
