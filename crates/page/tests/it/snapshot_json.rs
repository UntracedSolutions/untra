//! `Page::snapshot`, `Page::evaluate_json`, `Page::errors`, `Page::url`/`status`.

use untra_page::{Evaluated, Page, SnapNode};

fn page(html: &str) -> Page {
    Page::load(html.as_bytes())
}

fn find<'a>(nodes: &'a [SnapNode], tag: &str) -> Option<&'a SnapNode> {
    for n in nodes {
        if let SnapNode::Element { tag: t, children, .. } = n {
            if t == tag {
                return Some(n);
            }
            if let Some(f) = find(children, tag) {
                return Some(f);
            }
        }
    }
    None
}

fn text(nodes: &[SnapNode], out: &mut String) {
    for n in nodes {
        match n {
            SnapNode::Text(t) => out.push_str(t),
            SnapNode::Element { children, .. } => text(children, out),
        }
    }
}

#[test]
fn snapshot_sees_script_changes_without_running_page_js() {
    let mut p = page(
        "<title>T</title><body><div id=a>x</div><script>document.getElementById('a').textContent='changed';\
         document.body.appendChild(document.createElement('p')).textContent='added';\
         Object.defineProperty(Node.prototype,'firstChild',{get(){throw new Error('spoof')}});\
         Object.defineProperty(Node.prototype,'textContent',{get(){return 'SPOOF'}});</script>\
         <a href=/x>l</a><input name=q value=v hidden><template><b>t</b></template>",
    );
    let s = p.snapshot();
    assert_eq!(s.title, "T");
    let mut t = String::new();
    text(&s.nodes, &mut t);
    assert!(t.contains("changed") && t.contains("added"), "{t}");
    assert!(!t.contains("SPOOF"), "{t}");
    let Some(SnapNode::Element { attrs, .. }) = find(&s.nodes, "a") else { panic!() };
    assert!(attrs.contains(&("href".into(), "/x".into())));
    let Some(SnapNode::Element { attrs, .. }) = find(&s.nodes, "input") else { panic!() };
    assert!(attrs.iter().any(|(k, _)| k == "hidden"));
    // Содержимое `script` и `template` не берётся.
    let Some(SnapNode::Element { children, .. }) = find(&s.nodes, "script") else { panic!() };
    assert!(children.is_empty());
    let Some(SnapNode::Element { children, .. }) = find(&s.nodes, "template") else { panic!() };
    assert!(children.is_empty());
    assert!(!s.truncated);
}

#[test]
fn snapshot_depth_is_bounded() {
    let html = format!("{}x{}", "<span>".repeat(2000), "</span>".repeat(2000));
    let mut p = page(&html);
    assert!(p.snapshot().truncated);
}

#[test]
fn evaluate_json_values() {
    let mut p = page("<p>");
    let j = |p: &mut Page, e: &str| p.evaluate_json(e, false);
    assert_eq!(j(&mut p, "1+1"), Ok(Evaluated::Json("2".into())));
    assert_eq!(j(&mut p, "'a\"b\\n'"), Ok(Evaluated::Json("\"a\\\"b\\n\"".into())));
    assert_eq!(j(&mut p, "null"), Ok(Evaluated::Json("null".into())));
    assert_eq!(j(&mut p, "true"), Ok(Evaluated::Json("true".into())));
    assert_eq!(
        j(&mut p, "({a:1,b:[1,undefined,()=>1,'x'],c:undefined,d:{e:null},n:NaN})"),
        Ok(Evaluated::Json("{\"a\":1,\"b\":[1,null,null,\"x\"],\"d\":{\"e\":null},\"n\":null}".into()))
    );
    assert_eq!(j(&mut p, "new Date(0)"), Ok(Evaluated::Json("\"1970-01-01T00:00:00.000Z\"".into())));
    assert_eq!(j(&mut p, "undefined"), Ok(Evaluated::Opaque("undefined".into())));
    assert_eq!(j(&mut p, "(function(){})"), Ok(Evaluated::Opaque("function".into())));
    assert_eq!(j(&mut p, "Symbol('s')"), Ok(Evaluated::Opaque("symbol".into())));
    assert_eq!(j(&mut p, "1n"), Ok(Evaluated::Opaque("bigint".into())));
    assert_eq!(j(&mut p, "NaN"), Ok(Evaluated::Opaque("number NaN".into())));
    assert_eq!(j(&mut p, "Promise.resolve(1)"), Ok(Evaluated::Opaque("promise".into())));
    let Ok(Evaluated::Opaque(c)) = j(&mut p, "var o={}; o.o=o; o") else { panic!() };
    assert!(c.contains("circular"), "{c}");
    assert!(j(&mut p, "throw new Error('boom')").unwrap_err().contains("boom"));
    assert!(j(&mut p, "(").is_err());
}

#[test]
fn evaluate_json_ignores_page_json_override() {
    let mut p = page("<p>");
    p.evaluate("JSON.stringify = () => 'SPOOF'; Object.prototype.toJSON = undefined; Array.prototype.join = () => 'SPOOF'").unwrap();
    assert_eq!(p.evaluate_json("[1,{a:2}]", false), Ok(Evaluated::Json("[1,{\"a\":2}]".into())));
}

#[test]
fn evaluate_json_awaits_promise() {
    let mut p = page("<p>");
    assert_eq!(
        p.evaluate_json("new Promise(r => setTimeout(() => r({ok:1}), 5))", true),
        Ok(Evaluated::Json("{\"ok\":1}".into()))
    );
    assert!(p.evaluate_json("Promise.reject(new Error('no'))", true).unwrap_err().contains("no"));
}

#[test]
fn errors_are_logged_and_reset_on_load() {
    let mut p = page("<script>throw new Error('one')</script><script>Promise.reject(new Error('two'))</script>");
    p.run_until_idle(untra_page::RunLimits { max_tasks: 1000, max_time: std::time::Duration::from_millis(100) });
    let e = p.errors();
    assert_eq!(e.total, 2, "{e:?}");
    assert!(e.messages[0].contains("one") && e.messages[1].contains("two"), "{e:?}");
    assert_eq!(p.status(), None);
    assert_eq!(p.url().as_str(), "about:blank");
    drop(p);
    let q = page("<p>");
    assert_eq!(q.errors().total, 0);
}

fn attrs_of<'a>(nodes: &'a [SnapNode], tag: &str) -> &'a [(String, String)] {
    let Some(SnapNode::Element { attrs, .. }) = find(nodes, tag) else { panic!("нет {tag}") };
    attrs
}

#[test]
fn snapshot_takes_current_field_state() {
    let mut p = page(
        "<form><fieldset disabled><input id=a value=old required invalid></fieldset>\
         <input id=b type=checkbox checked><textarea id=c value=attr>def</textarea></form>\
         <script>const q = i => document.getElementById(i); q('a').value='new'; q('b').checked=false; q('c').value='typed'</script>",
    );
    let s = p.snapshot();
    let a = attrs_of(&s.nodes, "input");
    assert!(a.contains(&("value".into(), "new".into())), "{a:?}");
    assert!(a.contains(&("disabled".into(), String::new())), "{a:?}");
    assert!(a.contains(&("required".into(), String::new())), "{a:?}");
    // fieldset отключает поле: оно не кандидат на проверку, `invalid` из разметки не читается
    assert!(!a.iter().any(|(k, _)| k == "invalid"), "{a:?}");
    let c = attrs_of(&s.nodes, "textarea");
    assert!(c.contains(&("value".into(), "typed".into())), "{c:?}");
}

#[test]
fn snapshot_invalid_comes_from_validation() {
    let mut p = page("<input id=a required><input id=b type=checkbox checked><input id=c invalid>");
    let s = p.snapshot();
    let mut inputs = Vec::new();
    fn all<'a>(n: &'a [SnapNode], out: &mut Vec<&'a [(String, String)]>) {
        for x in n {
            if let SnapNode::Element { tag, attrs, children } = x {
                if tag == "input" {
                    out.push(attrs);
                }
                all(children, out);
            }
        }
    }
    all(&s.nodes, &mut inputs);
    assert!(inputs[0].iter().any(|(k, _)| k == "invalid"));
    assert!(!inputs[1].iter().any(|(k, _)| k == "invalid"));
    assert!(inputs[1].iter().any(|(k, _)| k == "checked"));
    assert!(!inputs[2].iter().any(|(k, _)| k == "invalid"));
}

#[test]
fn snapshot_never_carries_password_value() {
    let mut p = page("<input id=a type=password value=markup required><script>document.getElementById('a').value='live'</script>");
    let s = p.snapshot();
    let a = attrs_of(&s.nodes, "input");
    assert!(!a.iter().any(|(k, _)| k == "value"), "{a:?}");
    assert!(a.contains(&("required".into(), String::new())), "{a:?}");
}

#[test]
fn snapshot_unchecked_checkbox_has_no_checked_attr() {
    let mut p = page(
        "<input id=b type=checkbox checked><script>document.getElementById('b').checked=false</script>",
    );
    let s = p.snapshot();
    let a = attrs_of(&s.nodes, "input");
    assert!(!a.iter().any(|(k, _)| k == "checked"), "{a:?}");
    drop(p);
    let mut q = page("<input id=b type=checkbox checked>");
    let s = q.snapshot();
    assert!(attrs_of(&s.nodes, "input").iter().any(|(k, _)| k == "checked"));
}

/// Скрытость в снимке — по вычисленному `display` (как отрисовка Chrome): `display: none`
/// автора и `dialog` без `open` — `hidden`; `hidden`, переопределённый автором, — виден.
#[test]
fn snapshot_hidden_follows_computed_display() {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = std::sync::Arc::new(untra_profile::load(text).expect("профиль"));
    let opts = untra_page::LoadOptions { profile: Some(profile), ..untra_page::LoadOptions::DEFAULT };
    let html = "<!DOCTYPE html><style>.v[hidden]{display:block}</style>\
                <p style=display:none>a</p><dialog>d</dialog><dialog open>o</dialog>\
                <section class=v hidden>s</section><article>v</article>\
                <aside style=display:none><span class=v>i</span></aside>";
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let s = p.snapshot();
    let hidden = |tag: &str| attrs_of(&s.nodes, tag).iter().any(|(k, _)| k == "hidden");
    assert!(hidden("p"));
    assert!(hidden("dialog"));
    assert!(!hidden("section"));
    assert!(!hidden("article"));
    assert!(hidden("aside"));
    assert!(hidden("span"));
    let open = s.nodes.iter().flat_map(|n| match n {
        SnapNode::Element { children, .. } => children.clone(),
        _ => vec![],
    });
    let dialogs: Vec<_> = open
        .flat_map(|n| match n {
            SnapNode::Element { tag, children, .. } if tag == "body" => children,
            _ => vec![],
        })
        .filter_map(|n| match n {
            SnapNode::Element { tag, attrs, .. } if tag == "dialog" => Some(attrs.iter().any(|(k, _)| k == "hidden")),
            _ => None,
        })
        .collect();
    assert_eq!(dialogs, [true, false]);
}

fn by_id<'a>(nodes: &'a [SnapNode], id: &str) -> Option<&'a [(String, String)]> {
    nodes.iter().find_map(|n| match n {
        SnapNode::Element { attrs, children, .. } => {
            if attrs.iter().any(|(k, v)| k == "id" && v == id) { Some(attrs.as_slice()) } else { by_id(children, id) }
        }
        SnapNode::Text(_) => None,
    })
}

/// Скрытость по отрисовке, как у дерева доступности Chrome: вычисленная `visibility` не `visible`
/// — признак [`SNAPSHOT_INVISIBLE`] у самого элемента (потомок со своей `visibility: visible`
/// виден); содержимое под замком `content-visibility: hidden` (`hidden=until-found` у блока) не
/// отрисовано — `hidden`; у строки таблицы и строчного элемента замок не держится (Blink
/// `DisplayLockContext::ShouldForceUnlock`) — содержимое видно.
#[test]
fn snapshot_hidden_follows_visibility_and_display_locks() {
    use untra_page::SNAPSHOT_INVISIBLE;
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = std::sync::Arc::new(untra_profile::load(text).expect("профиль"));
    let opts = untra_page::LoadOptions { profile: Some(profile), ..untra_page::LoadOptions::DEFAULT };
    let html = "<!DOCTYPE html><style>.fold [hidden=until-found]{display:block}.menu{visibility:hidden}</style>\
                <table class=fold><tr><td>head</td></tr><tr id=r1 hidden=until-found><td><a id=a1 href=#1>One</a></td></tr></table>\
                <table><tr hidden=until-found><td><a id=a2 href=#2>Two</a></td></tr></table>\
                <div id=d3 hidden=until-found><a id=a3 href=#3>Three</a></div>\
                <span hidden=until-found><a id=a4 href=#4>Four</a></span>\
                <div id=m class=menu><a id=a5 href=#5>Five</a><a id=a6 style=visibility:visible href=#6>Six</a></div>\
                <a id=a7 href=#7>Seven</a>\
                <div id=c8 style=display:contents;visibility:hidden><a id=a8 href=#8>Eight</a></div>\
                <select style=visibility:hidden><option id=o9>Nine</option><optgroup><option id=o10>Ten</option></optgroup></select>\
                <div><option id=o11 style=visibility:hidden>Eleven</option></div>";
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let s = p.snapshot();
    let has = |id: &str, k: &str| by_id(&s.nodes, id).unwrap_or_else(|| panic!("нет {id}")).iter().any(|(n, _)| n == k);
    assert!(!has("r1", "hidden") && !has("d3", "hidden"), "сам элемент с замком отрисован");
    assert!(has("a1", "hidden"), "строка display:block под замком");
    assert!(!has("a2", "hidden"), "у table-row замок не держится");
    assert!(has("a3", "hidden"), "блок под замком");
    assert!(!has("a4", "hidden"), "у строчного замок не держится");
    assert!(has("m", SNAPSHOT_INVISIBLE) && has("a5", SNAPSHOT_INVISIBLE));
    assert!(!has("a6", SNAPSHOT_INVISIBLE) && !has("a6", "hidden"));
    assert!(!has("a7", SNAPSHOT_INVISIBLE) && !has("a7", "hidden"));
    // Как Playwright `isElementHiddenForAria`: `display: contents` не судится по `visibility`
    // (судятся потомки), `option` внутри `select` — тоже; вне `select` — судится.
    assert!(!has("c8", SNAPSHOT_INVISIBLE) && has("a8", SNAPSHOT_INVISIBLE));
    assert!(!has("o9", SNAPSHOT_INVISIBLE) && !has("o10", SNAPSHOT_INVISIBLE));
    assert!(has("o11", SNAPSHOT_INVISIBLE));
}

/// Признаки для имени из содержимого: `display` не `inline`, текст `content` у `::before`/
/// `::after` (не строчный — с пробелами), альтернативный текст `content` элемента после `/`.
#[test]
fn snapshot_carries_display_and_css_content() {
    use untra_page::{SNAPSHOT_AFTER, SNAPSHOT_BEFORE, SNAPSHOT_CONTENT, SNAPSHOT_DISPLAY};
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = std::sync::Arc::new(untra_profile::load(text).expect("профиль"));
    let opts = untra_page::LoadOptions { profile: Some(profile), ..untra_page::LoadOptions::DEFAULT };
    let html = "<!DOCTYPE html><style>#b::before{content:'[' '7'}#b::after{content:']';display:block}\
                #c::before{content:url(x.png) / 'alt'}#d::before{content:counter(x)}#e{content:url(x.png) / 'E'}</style>\
                <a id=a href=#a><span id=s>x</span><div id=v>y</div></a>\
                <a id=b href=#b>b</a><a id=c href=#c>c</a><a id=d href=#d>d</a><a id=e href=#e>e</a>";
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let s = p.snapshot();
    let get = |id: &str, k: &str| {
        by_id(&s.nodes, id).unwrap_or_else(|| panic!("нет {id}")).iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())
    };
    assert_eq!(get("s", SNAPSHOT_DISPLAY), None);
    assert_eq!(get("v", SNAPSHOT_DISPLAY).as_deref(), Some("block"));
    assert_eq!(get("b", SNAPSHOT_BEFORE).as_deref(), Some("[7"));
    assert_eq!(get("b", SNAPSHOT_AFTER).as_deref(), Some(" ] "));
    assert_eq!(get("c", SNAPSHOT_BEFORE).as_deref(), Some("alt"));
    assert_eq!(get("d", SNAPSHOT_BEFORE), None);
    assert_eq!(get("a", SNAPSHOT_CONTENT), None);
    assert_eq!(get("e", SNAPSHOT_CONTENT).as_deref(), Some("E"));
}
