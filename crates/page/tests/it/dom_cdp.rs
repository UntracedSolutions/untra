#![forbid(unsafe_code)]
//! CDP `DOM`/`CSS` над деревом страницы (`Page::cdp_document`, `cdp_child_nodes`, `cdp_push_nodes`,
//! `cdp_query`, `cdp_outer_html`, `cdp_computed_style`, `cdp_highlight_check`): решения Blink
//! `InspectorDOMAgent` — что строится на какой глубине, какие узлы передаются принудительно, какие
//! события `setChildNodes` идут по пути к узлу.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{DomMaps, DomNode, DomRel, LoadOptions, Page, Remote, RemoteOptions, RunLimits};

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
    p
}

fn backend(p: &mut Page, expr: &str) -> u32 {
    let ctx = p.main_context();
    let opts = RemoteOptions { await_promise: false, return_by_value: false, group: None };
    match p.evaluate_remote(ctx, expr, &opts).expect("вычисление") {
        Remote::Object(o) => p.remote_backend_node_id(o.handle).expect("узел"),
        _ => panic!("не объект: {expr}"),
    }
}

/// Первый узел выдачи с именем `name` и его номер (с 1).
fn find<'a>(nodes: &'a [DomNode], name: &str) -> (usize, &'a DomNode) {
    let i = nodes.iter().position(|n| n.node_name == name).unwrap_or_else(|| panic!("нет {name}: {nodes:#?}"));
    (i + 1, &nodes[i])
}

fn children_of(nodes: &[DomNode], parent: usize, rel: DomRel) -> Vec<&DomNode> {
    nodes.iter().filter(|n| n.parent as usize == parent && n.rel == rel).collect()
}

const TREE: &str = "<!DOCTYPE html><body><div id=h><span id=s>s</span></div><template id=t><b>q</b></template>\
<link rel=help href=x><p id=w> <i>i</i> </p><script>\
document.getElementById('h').attachShadow({mode: 'open'}).innerHTML = '<slot></slot>';</script>";

/// Глубина 3 доходит до детей `body` с глубиной 0: хозяин тени, шаблон и `link` передаются с детьми
/// (Blink `force_push_children`), прочие — без; теневой корень и содержимое шаблона — без детей.
#[test]
fn forced_children_shadow_template_link() {
    let mut p = load(TREE);
    let nodes = p.cdp_document(3, false, false).unwrap();
    assert_eq!((nodes[0].node_type, nodes[0].parent, nodes[0].children), (9, 0, true));
    let doc = nodes[0].document.as_ref().unwrap();
    assert_eq!((doc.xml_version.as_str(), doc.compatibility_mode.as_str()), ("", "NoQuirksMode"));

    let (h, host) = find(&nodes, "DIV");
    assert!(host.children, "{host:?}");
    let roots = children_of(&nodes, h, DomRel::ShadowRoot);
    assert_eq!((roots.len(), roots[0].shadow_root_type.as_deref(), roots[0].child_node_count, roots[0].children), (1, Some("open"), Some(1), false));
    let span = children_of(&nodes, h, DomRel::Child);
    assert_eq!(span[0].node_name, "SPAN");
    // Единственный текстовый ребёнок передаётся и на глубине 0.
    assert!(span[0].children, "{span:?}");
    let slot = span[0].assigned_slot.as_ref().expect("assignedSlot");
    assert_eq!((slot.node_type, slot.node_name.as_str()), (1, "SLOT"));

    let (t, template) = find(&nodes, "TEMPLATE");
    assert_eq!((template.children, template.child_node_count), (true, Some(0)));
    let content = children_of(&nodes, t, DomRel::TemplateContent);
    assert_eq!((content[0].node_type, content[0].child_node_count, content[0].children), (11, Some(1), false));

    let (_, link) = find(&nodes, "LINK");
    assert_eq!((link.children, link.child_node_count), (true, Some(0)));
    let (_, w) = find(&nodes, "P");
    // Пробельные тексты не считаются и не передаются.
    assert_eq!((w.children, w.child_node_count), (false, Some(1)));

    // Порядок выдачи — порядок номеров Blink: узел, теневой корень, затем дети.
    let order: Vec<&str> = nodes.iter().map(|n| n.node_name.as_str()).collect();
    let at = |name: &str| order.iter().position(|n| *n == name).unwrap();
    assert!(at("DIV") < at("#document-fragment") && at("#document-fragment") < at("SPAN"), "{order:?}");
}

/// `pierce`: теневое дерево строится вглубь, у `slot` в тени — `distributedNodes`;
/// `includeWhitespace: all` — пробельные тексты считаются.
#[test]
fn pierce_and_whitespace() {
    let mut p = load(TREE);
    let nodes = p.cdp_document(-1, true, false).unwrap();
    let (_, slot) = find(&nodes, "SLOT");
    let dist = slot.distributed_nodes.as_ref().expect("distributedNodes");
    assert_eq!(dist.iter().map(|d| d.node_name.as_str()).collect::<Vec<_>>(), ["SPAN"]);
    let nodes = p.cdp_document(-1, false, true).unwrap();
    let (w, para) = find(&nodes, "P");
    assert_eq!(para.child_node_count, Some(3));
    assert_eq!(children_of(&nodes, w, DomRel::Child).len(), 3);
    assert!(nodes.iter().all(|n| n.node_name != "SLOT"), "без pierce тень не раскрывается");
}

/// Длинный текст обрезается до 10000 единиц UTF-16 и «…»; `frameId` у ребёнка документа.
#[test]
fn long_text_and_frame() {
    let long = "a".repeat(10_001);
    let mut p = load(&format!("<!DOCTYPE html><p>{long}</p>"));
    let nodes = p.cdp_document(-1, false, false).unwrap();
    let (_, text) = find(&nodes, "#text");
    assert_eq!(text.node_value.chars().count(), 10_001);
    assert!(text.node_value.ends_with('…'), "{}", &text.node_value[9_990..]);
    let (_, html) = find(&nodes, "HTML");
    assert!(html.frame.is_some(), "{html:?}");
    assert!(find(&nodes, "BODY").1.frame.is_none());
}

/// Путь к узлу (Blink `PushNodePathToFrontend`): дети по уровням сверху вниз; известный узел — без
/// событий; отсоединённый — корень его дерева в новой карте; без документа в карте — 0.
#[test]
fn push_paths_and_dangling() {
    let mut p = load("<!DOCTYPE html><div id=a><p>x</p><span>y</span></div>");
    let doc = backend(&mut p, "document");
    let html = backend(&mut p, "document.documentElement");
    let span = backend(&mut p, "document.querySelector('span')");
    let maps = DomMaps { bound: vec![doc, html], requested: vec![doc], whitespace: false };
    let r = p.cdp_push_nodes(&[span], &maps).unwrap();
    let parents: Vec<Option<u32>> = r.groups.iter().map(|g| g.parent).collect();
    let body = backend(&mut p, "document.body");
    let div = backend(&mut p, "document.getElementById('a')");
    assert_eq!(parents, [Some(html), Some(body), Some(div)]);
    assert!(r.groups.iter().all(|g| g.map == 0));
    assert_eq!(r.found, [Some((0, span))]);

    let mut bound = maps.bound.clone();
    bound.extend(r.groups.iter().flat_map(|g| g.nodes.iter().map(|n| n.backend)));
    let known = DomMaps { bound, requested: vec![doc, html, body, div], whitespace: false };
    let r = p.cdp_push_nodes(&[span], &known).unwrap();
    assert!(r.groups.is_empty());
    assert_eq!(r.found, [Some((0, span))]);

    let b = backend(&mut p, "(() => { const b = document.createElement('b'); b.append(document.createElement('i')); return b.firstChild; })()");
    let r = p.cdp_push_nodes(&[b], &known).unwrap();
    assert_eq!(r.groups.iter().map(|g| (g.map, g.parent)).collect::<Vec<_>>(), [(1, None), (1, Some(r.groups[0].nodes[0].backend))]);
    assert_eq!(r.groups[0].nodes[0].node_name, "B");
    assert_eq!(r.found, [Some((1, b))]);

    let r = p.cdp_push_nodes(&[span], &DomMaps::default()).unwrap();
    assert_eq!(r.found, [None]);
}

/// `requestChildNodes`: дети уже переданы — вглубь по переданным; глубина ограничивает выдачу.
#[test]
fn child_nodes_depth() {
    let mut p = load("<!DOCTYPE html><div id=a><p><i>x</i></p></div>");
    let doc = backend(&mut p, "document");
    let html = backend(&mut p, "document.documentElement");
    let div = backend(&mut p, "document.getElementById('a')");
    let maps = DomMaps { bound: vec![doc, html, div], requested: vec![], whitespace: false };
    let g = p.cdp_child_nodes(div, 1, false, &maps).unwrap();
    assert_eq!((g.len(), g[0].parent, g[0].nodes.len()), (1, Some(div), 1));
    assert!(!g[0].nodes[0].children, "{g:?}");
    let g = p.cdp_child_nodes(div, -1, false, &maps).unwrap();
    assert_eq!(g[0].nodes.iter().map(|n| n.node_name.as_str()).collect::<Vec<_>>(), ["P", "I", "#text"]);
    // Дети `div` переданы, `p` — в карте: запрос вглубь идёт к `p`.
    let pb = g[0].nodes[0].backend;
    let maps = DomMaps { bound: vec![doc, html, div, pb], requested: vec![div], whitespace: false };
    let g = p.cdp_child_nodes(div, 2, false, &maps).unwrap();
    assert_eq!((g.len(), g[0].parent), (1, Some(pb)));
    assert!(p.cdp_child_nodes(div, 1, false, &maps).unwrap().is_empty());
}

#[test]
fn query_outer_html_style_and_highlight() {
    let mut p = load("<!DOCTYPE html><div id=h style='color: rgb(4, 5, 6)'>t</div><p style='color: rgb(7, 8, 9)'>u</p><script>\
        document.getElementById('h').attachShadow({mode: 'open'}).innerHTML = '<b>s</b>';</script>");
    let doc = backend(&mut p, "document");
    let host = backend(&mut p, "document.getElementById('h')");
    let maps = DomMaps { bound: vec![doc], requested: vec![], whitespace: false };
    let text = backend(&mut p, "document.getElementById('h').firstChild");
    assert_eq!(p.cdp_query(text, "b", false, &maps).unwrap_err(), "Not a container node");
    assert_eq!(p.cdp_query(doc, "##", true, &maps).unwrap_err(), "DOM Error while querying");
    assert_eq!(p.cdp_query(doc, "b", true, &maps).unwrap().found, Vec::<Option<(u32, u32)>>::new());
    assert_eq!(p.cdp_query(doc, "#h", false, &maps).unwrap().found, [Some((0, host))]);

    assert_eq!(p.cdp_outer_html(host, false).unwrap(), "<div id=\"h\" style=\"color: rgb(4, 5, 6)\">t</div>");
    let with_shadow = p.cdp_outer_html(host, true).unwrap();
    assert!(with_shadow.contains("<template shadowrootmode=\"open\"><b>s</b></template>"), "{with_shadow}");

    // Текст — стиль родителя в плоском дереве; у неназначенного ребёнка хозяина тени его нет
    // (Blink `FlatTreeTraversal::ParentElement`); документ — ошибка Blink.
    let u = backend(&mut p, "document.querySelector('p').firstChild");
    let style = p.cdp_computed_style(u).unwrap();
    assert!(style.contains(&("color".into(), "rgb(7, 8, 9)".into())), "{style:?}");
    assert_eq!(p.cdp_computed_style(text).unwrap_err(), "Node is not an element and does not have a parent element");
    assert_eq!(p.cdp_computed_style(doc).unwrap_err(), "Node does not have an owner document");

    assert_eq!(p.cdp_highlight_check(host), Ok(()));
    let inert = backend(&mut p, "document.implementation.createHTMLDocument('').createElement('i')");
    assert_eq!(p.cdp_highlight_check(inert).unwrap_err(), "The node's document is not active");
    assert_eq!(p.cdp_outer_html(999_999, false).unwrap_err(), "No node found for given backend id");
}
