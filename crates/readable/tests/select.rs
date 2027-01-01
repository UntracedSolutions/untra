//! Выбор основного содержимого на своей мини-арене: разбор маленьких HTML-фикстур (только
//! правильно вложенная разметка, void-теги, `/>`), атрибут `_имя` означает живой факт `" имя"`.

use std::collections::HashSet;

use untra_readable::{Mode, Scope, Selection, Tree, select};

struct N {
    tag: Option<String>,
    text: Option<String>,
    attrs: Vec<(String, String)>,
    kids: Vec<usize>,
}

struct Doc(Vec<N>);

impl Tree for Doc {
    type Id = usize;
    fn root(&self) -> usize {
        0
    }
    fn children(&self, n: usize) -> impl Iterator<Item = usize> + '_ {
        self.0[n].kids.iter().copied()
    }
    fn tag(&self, n: usize) -> Option<&str> {
        self.0[n].tag.as_deref()
    }
    fn text(&self, n: usize) -> Option<&str> {
        self.0[n].text.as_deref()
    }
    fn attr(&self, n: usize, name: &str) -> Option<&str> {
        self.0[n].attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

const VOID: &[&str] = &["img", "br", "hr", "input", "meta", "link", "wbr", "source"];

fn attrs(s: &str) -> Vec<(String, String)> {
    let b = s.as_bytes();
    let mut v = Vec::new();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let st = i;
        while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'=' {
            i += 1;
        }
        if st == i {
            break;
        }
        let mut name = s[st..i].to_string();
        if let Some(live) = name.strip_prefix('_') {
            name = format!(" {live}");
        }
        let mut val = String::new();
        if i < b.len() && b[i] == b'=' {
            i += 1;
            if i < b.len() && (b[i] == b'"' || b[i] == b'\'') {
                let q = b[i];
                let e = i + 1 + b[i + 1..].iter().position(|&c| c == q).expect("кавычка");
                val = s[i + 1..e].to_string();
                i = e + 1;
            } else {
                let e = i + b[i..].iter().position(|c| c.is_ascii_whitespace()).unwrap_or(b.len() - i);
                val = s[i..e].to_string();
                i = e;
            }
        }
        v.push((name, val));
    }
    v
}

fn parse(html: &str) -> Doc {
    let mut n = vec![N { tag: None, text: None, attrs: Vec::new(), kids: Vec::new() }];
    let mut open = vec![0usize];
    let mut i = 0;
    while i < html.len() {
        let rest = &html[i..];
        if let Some(close) = rest.strip_prefix("</") {
            let e = close.find('>').expect("конец тега");
            let name = close[..e].trim();
            let top = open.pop().expect("открытый тег");
            assert_eq!(n[top].tag.as_deref(), Some(name), "фикстура: вложенность");
            i += 2 + e + 1;
        } else if let Some(inner) = rest.strip_prefix('<') {
            let e = inner.find('>').expect("конец тега");
            let body = &inner[..e];
            let closed = body.ends_with('/');
            let body = body.trim_end_matches('/');
            let (name, a) = body.split_once(char::is_whitespace).unwrap_or((body, ""));
            let name = name.to_ascii_lowercase();
            let id = n.len();
            let void = closed || VOID.contains(&name.as_str());
            n.push(N { tag: Some(name), text: None, attrs: attrs(a), kids: Vec::new() });
            let p = *open.last().expect("корень");
            n[p].kids.push(id);
            if !void {
                open.push(id);
            }
            i += 1 + e + 1;
        } else {
            let e = rest.find('<').unwrap_or(rest.len());
            let id = n.len();
            n.push(N { tag: None, text: Some(rest[..e].to_string()), attrs: Vec::new(), kids: Vec::new() });
            let p = *open.last().expect("корень");
            n[p].kids.push(id);
            i += e;
        }
    }
    assert_eq!(open, [0], "фикстура: незакрытые теги");
    Doc(n)
}

/// Узел по атрибуту `id` (только для проверок; алгоритм id не читает).
fn by_id(d: &Doc, v: &str) -> usize {
    (0..d.0.len()).find(|&i| d.attr(i, "id") == Some(v)).unwrap_or_else(|| panic!("нет id={v}"))
}

/// Текст выбора: обход от корней с пропуском выброшенного, без рекурсии.
fn shown(d: &Doc, s: &Selection<usize>) -> String {
    let mut out = String::new();
    let mut stack: Vec<usize> = s.roots.iter().rev().copied().collect();
    while let Some(i) = stack.pop() {
        if s.dropped.contains(&i) {
            continue;
        }
        if let Some(t) = d.text(i) {
            out.push(' ');
            out.push_str(t);
        }
        stack.extend(d.0[i].kids.iter().rev().copied());
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Абзац прозы (~220 символов, четыре запятые), различимый по номеру.
fn para(k: usize) -> String {
    format!(
        "<p>Paragraph {k} tells a calm story about rivers, hills, old towns, and the people who \
         live there, with enough plain words to look like real prose that a reader would want \
         to keep in the final text of the page {k}.</p>"
    )
}

fn paras(r: std::ops::Range<usize>) -> String {
    r.map(para).collect()
}

fn links(n: usize, tag: &str) -> String {
    (1..=n).map(|k| format!("<{tag}><a href=\"/p{k}\">Menu link {k}</a></{tag}>")).collect()
}

fn page(body: &str) -> Doc {
    parse(&format!(
        "<html><head><title>Title text</title><script>var secret = 1;</script></head>\
         <body>{body}</body></html>"
    ))
}

#[test]
fn article_with_template_selects_main() {
    let d = page(&format!(
        "<header><a href=\"/\">Site brand</a></header><nav>{}</nav>\
         <main id=m><h1>Headline</h1>{}<form><input type=search><button>Go</button></form></main>\
         <aside>Related stories, more stories, other stories</aside>\
         <footer>Copyright notice, all rights reserved</footer>",
        links(5, "span"),
        paras(0..4)
    ));
    let s = select(&d, Scope::Main);
    assert_eq!(s.mode, Mode::Main);
    assert_eq!(s.roots, [by_id(&d, "m")]);
    let t = shown(&d, &s);
    assert!(t.contains("Headline") && t.contains("Paragraph 3 tells"));
    for gone in ["Site brand", "Menu link", "Related stories", "Copyright", "var secret", "Go"] {
        assert!(!t.contains(gone), "{gone} в {t}");
    }
}

#[test]
fn header_and_aside_inside_article_stay() {
    let d = page(&format!(
        "<nav>{}</nav><article id=a><header><h1>Story headline</h1></header>{}\
         <aside>Pull quote from the story</aside>{}</article><footer>Site footer text</footer>",
        links(8, "span"),
        paras(0..2),
        paras(2..4)
    ));
    let s = select(&d, Scope::Main);
    assert_eq!((s.mode, s.roots.clone()), (Mode::Main, vec![by_id(&d, "a")]));
    let t = shown(&d, &s);
    assert!(t.contains("Story headline") && t.contains("Pull quote"));
    assert!(!t.contains("Site footer") && !t.contains("Menu link"));
}

#[test]
fn div_soup_scored() {
    let menu: String = (1..=30).map(|k| format!("<a href=\"/m{k}\">Menu link {k}</a> ")).collect();
    let d = page(&format!(
        "<div id=menu>{menu}</div><div id=c>{}</div>\
         <div id=f>Copyright 2026 Company, all rights reserved, terms, privacy, contacts</div>",
        paras(0..5)
    ));
    let s = select(&d, Scope::Main);
    assert_eq!((s.mode, s.roots.clone()), (Mode::Scored, vec![by_id(&d, "c")]));
    let t = shown(&d, &s);
    assert!(t.contains("Paragraph 0 tells") && t.contains("Paragraph 4 tells"));
    assert!(!t.contains("Menu link") && !t.contains("Copyright"));
}

#[test]
fn table_and_pre_inside_main_stay() {
    let d = page(&format!(
        "<nav>{}</nav><main>{}<table id=t><tr><th>Name</th><th>Value</th></tr>\
         <tr><td>alpha cell</td><td>42</td></tr></table>\
         <pre id=code><code>fn main() {{ println!(\"x\"); }}</code></pre>{}</main>",
        links(4, "span"),
        paras(0..2),
        paras(2..4)
    ));
    let s = select(&d, Scope::Main);
    assert_eq!(s.mode, Mode::Main);
    assert!(!s.dropped.contains(&by_id(&d, "t")) && !s.dropped.contains(&by_id(&d, "code")));
    let t = shown(&d, &s);
    assert!(t.contains("Name Value alpha cell 42") && t.contains("println!"));
}

#[test]
fn layout_table_picks_content_cell() {
    let d = page(&format!(
        "<table><tr><td id=side>{}</td><td id=body>{}</td></tr></table>",
        links(20, "div"),
        paras(0..4)
    ));
    let s = select(&d, Scope::Main);
    assert_eq!((s.mode, s.roots.clone()), (Mode::Scored, vec![by_id(&d, "body")]));
    assert!(!shown(&d, &s).contains("Menu link"));
}

#[test]
fn consent_dialog_and_fixed_are_template() {
    // Корень внутри fixed-обёртки: обёртка — предок корня и не мешает.
    let d = page(&format!(
        "<div _fixed><main id=m>{}<div _fixed>Chat with us now</div></main></div>\
         <div role=dialog>We use cookies, partners, vendors, and storage to personalise ads, \
         measure content, and improve services; accept or reject.</div>",
        paras(0..4)
    ));
    let s = select(&d, Scope::Main);
    assert_eq!((s.mode, s.roots.clone()), (Mode::Main, vec![by_id(&d, "m")]));
    let t = shown(&d, &s);
    assert!(!t.contains("Chat with us") && !t.contains("cookies"));

    // Без main: длинный текст согласия и липкая панель в оценку не входят.
    let d = page(&format!(
        "<div id=c>{}</div><div role=\"alertdialog\"><div>{}</div></div><div _fixed=sticky>{}</div>",
        paras(0..4),
        paras(10..16),
        paras(20..26)
    ));
    let s = select(&d, Scope::Main);
    assert_eq!((s.mode, s.roots.clone()), (Mode::Scored, vec![by_id(&d, "c")]));
}

#[test]
fn tracking_pixels_dropped() {
    let d = page(&format!(
        "<main>{}<img id=p1 alt=\"pixel one\" width=1 height=1>\
         <img id=p0 alt=zero width=\"0\" height=\"0\"><img id=nosize alt=photo src=a.jpg>\
         <img id=wide alt=wide width=600 height=400><img id=live alt=live _size=\"1x1\">\
         <img id=livebig alt=livebig _size=\"300x200\" width=1 height=1>\
         <img id=pct alt=pct width=\"1%\" height=\"50%\"><img id=px alt=px width=\"1px\">\
         <iframe id=f width=\"1\" height=\"1\"></iframe><iframe id=fbig width=300 height=200></iframe></main>",
        paras(0..4)
    ));
    let s = select(&d, Scope::Main);
    for id in ["p1", "p0", "live", "px", "f"] {
        assert!(s.dropped.contains(&by_id(&d, id)), "{id} не отброшен");
    }
    for id in ["nosize", "wide", "livebig", "pct", "fbig"] {
        assert!(!s.dropped.contains(&by_id(&d, id)), "{id} отброшен");
    }
}

#[test]
fn hidden_kinds_dropped() {
    let d = page(&format!(
        "<main>{}<p hidden>Hidden attribute text</p><p aria-hidden=\"TRUE\">Aria hidden text</p>\
         <p _unseen=opacity>Unseen opacity text</p><dialog>Closed dialog text</dialog>\
         <dialog open>Open dialog text</dialog><noscript>Noscript text</noscript>\
         <template>Template text</template><svg><text>Svg text</text></svg>\
         <p aria-hidden=false>Aria false text</p></main>",
        paras(0..4)
    ));
    let s = select(&d, Scope::Main);
    let t = shown(&d, &s);
    for gone in ["Hidden attribute", "Aria hidden", "Unseen", "Closed dialog", "Open dialog", "Noscript", "Template text", "Svg text"] {
        assert!(!t.contains(gone), "{gone} в выводе");
    }
    assert!(t.contains("Aria false text"));
}

#[test]
fn invisible_drops_own_text_only() {
    let d = page(&format!(
        "<main>{}<div id=inv _invisible>Hidden words<p id=vis>Visible child</p></div>\
         <span id=all _invisible>Invisible span<img _invisible alt=x></span></main>",
        paras(0..4)
    ));
    let s = select(&d, Scope::Main);
    let t = shown(&d, &s);
    assert!(t.contains("Visible child") && !t.contains("Hidden words") && !t.contains("Invisible span"));
    assert!(!s.dropped.contains(&by_id(&d, "inv")));
    assert!(s.dropped.contains(&by_id(&d, "all")));
}

#[test]
fn table_of_contents_falls_back_to_all() {
    let d = page(&format!("<h1>Index of pages</h1><ul>{}</ul>", links(40, "li")));
    let s = select(&d, Scope::Main);
    assert_eq!((s.mode, s.roots.clone()), (Mode::All, vec![0]));
    let t = shown(&d, &s);
    assert!(t.contains("Index of pages") && t.contains("Menu link 1 ") && t.contains("Menu link 40"));
    assert!(!t.contains("var secret"));
}

#[test]
fn empty_main_goes_to_scoring() {
    let d = page(&format!("<main id=m></main><div id=c>{}</div>", paras(0..5)));
    let s = select(&d, Scope::Main);
    assert_eq!((s.mode, s.roots.clone()), (Mode::Scored, vec![by_id(&d, "c")]));
}

#[test]
fn feed_of_articles_takes_container() {
    let items: String =
        (0..6).map(|k| format!("<article><h2>Item {k}</h2>{}</article>", paras(2 * k..2 * k + 2))).collect();
    let d = page(&format!("<nav>{}</nav><div id=feed>{items}</div>", links(6, "span")));
    let s = select(&d, Scope::Main);
    assert_eq!((s.mode, s.roots.clone()), (Mode::Scored, vec![by_id(&d, "feed")]));
}

#[test]
fn full_scope_keeps_template() {
    let d = page(&format!(
        "<nav>Nav words</nav><main>{}<p hidden>Hidden attribute text</p>\
         <img id=p alt=pix width=1 height=1></main><footer>Footer words</footer>",
        paras(0..4)
    ));
    let s = select(&d, Scope::Full);
    assert_eq!((s.mode, s.roots.clone()), (Mode::All, vec![0]));
    let t = shown(&d, &s);
    assert!(t.contains("Nav words") && t.contains("Footer words") && !t.contains("Title text"));
    assert!(!t.contains("Hidden attribute") && !t.contains("var secret"));
    assert!(s.dropped.contains(&by_id(&d, "p")));
}

#[test]
fn deterministic_and_ties_go_first() {
    let block = paras(0..3);
    let d = page(&format!(
        "<div><div id=a>{block}</div><span>x</span></div><div><div id=b>{block}</div><span>y</span></div>"
    ));
    let s = select(&d, Scope::Main);
    assert_eq!((s.mode, s.roots.clone()), (Mode::Scored, vec![by_id(&d, "a")]));
    for _ in 0..3 {
        assert_eq!(select(&d, Scope::Main), s);
    }
}

#[test]
fn short_page_with_main() {
    let d = page(&format!("<nav>{}</nav><main id=m><h1>Short</h1>{}</main>", links(3, "span"), para(1)));
    let s = select(&d, Scope::Main);
    assert_eq!((s.mode, s.roots.clone()), (Mode::Main, vec![by_id(&d, "m")]));

    // main < 500 символов, навигация сравнимого объёма и короткий текст вне main: принимает
    // только «не меньше половины целого» (без него — All с навигацией).
    let d = page(&format!(
        "<nav>{}</nav><main id=m>{}</main><div id=o>Short note outside the main region, ok.</div>",
        links(16, "span"),
        para(1)
    ));
    let s = select(&d, Scope::Main);
    assert_eq!((s.mode, s.roots.clone()), (Mode::Main, vec![by_id(&d, "m")]));
    assert!(!shown(&d, &s).contains("Menu link"));
}

#[test]
fn main_below_fifth_rejected() {
    // main длиннее 500 символов, но меньше пятой доли текста без шаблона — не принимается.
    let d = page(&format!("<main id=m>{}</main><div id=c>{}</div>", paras(0..3), paras(10..30)));
    let s = select(&d, Scope::Main);
    assert_eq!((s.mode, s.roots.clone()), (Mode::Scored, vec![by_id(&d, "c")]));
}

#[test]
fn empty_document() {
    let d = parse("");
    let s = select(&d, Scope::Main);
    assert_eq!((s.mode, s.roots.clone(), s.dropped.clone()), (Mode::All, vec![0], HashSet::new()));
    let s = select(&page(""), Scope::Main);
    assert_eq!((s.mode, s.roots.clone()), (Mode::All, vec![0]));
}

#[test]
fn deep_tree_no_stack_overflow() {
    const DEPTH: usize = 100_000;
    let html = format!("{}{}{}", "<div>".repeat(DEPTH), paras(0..5), "</div>".repeat(DEPTH));
    let d = parse(&html);
    let s = select(&d, Scope::Main);
    assert_eq!(s.mode, Mode::Scored);
    assert!(shown(&d, &s).contains("Paragraph 4 tells"));
    assert_eq!(select(&d, Scope::Full).roots, [0]);
}
