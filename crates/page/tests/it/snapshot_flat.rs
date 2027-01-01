#![forbid(unsafe_code)]
//! Снимок по плоскому дереву: теневые деревья, слоты, `details`, кадры — и ввод по ссылкам
//! на их узлы. Что видно — по дереву доступности Chrome for Testing 157 (`Accessibility.
//! getFullAXTree` всех кадров): закрытая тень, кадр другого происхождения и из песочницы — есть;
//! содержимое закрытого `details`, неназначенные дети хозяина, кадр без бокса или с
//! `visibility: hidden` — нет.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use untra_input::{Actor, Button, ClickKind, Mode};
use untra_page::{LoadOptions, Page, RefNode, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, SNAPSHOT_CLICK, SNAPSHOT_INVISIBLE, SNAPSHOT_TREE, Url};

struct MemLoader(HashMap<&'static str, &'static str>);

impl ResourceLoader for MemLoader {
    fn start(&self, request: Request, reply: Reply) {
        let body = self.0.get(request.url.as_str()).copied();
        reply.send(Ok(Response {
            nav: None,
            status: if body.is_some() { 200 } else { 404 },
            status_text: String::new(),
            headers: vec![("content-type".into(), "text/html".into())],
            body: body.unwrap_or_default().into(),
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        }));
    }
}

const INNER: &str = "<!DOCTYPE html><title>Inner title</title><base href='https://b.test/base/'><h2>Inner head</h2>\
    <a id=rel href='x?q=1'>rel</a><a id=frag href='#f'>frag</a><button id=ib onclick='this.textContent = \"done\"'>Inner button</button>";

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut profile = untra_profile::load(text).expect("пример профиля");
    profile.screen.refresh_rate = Some(60.0);
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(profile)),
        url: Some(Url::parse("https://a.test/dir/page.html").expect("URL теста")),
        loader: Some(Arc::new(MemLoader(HashMap::from([("https://a.test/inner", INNER), ("https://b.test/inner", INNER)])))),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(format!("<!DOCTYPE html>{html}").as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Видимые тексты по порядку, через `|`: без поддеревьев `hidden` и `head`, без пробельных.
fn seen(p: &mut Page) -> String {
    fn walk(nodes: &[RefNode], out: &mut Vec<String>) {
        for n in nodes {
            match n {
                RefNode::Text(t) if !t.trim().is_empty() => out.push(t.trim().to_string()),
                RefNode::Element { tag, attrs, children, .. } if tag != "head" && !attrs.iter().any(|(k, _)| k == "hidden") => walk(children, out),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(&p.snapshot_refs().nodes, &mut out);
    out.join("|")
}

fn find(p: &mut Page, id: &str) -> Option<(u32, Vec<(String, String)>)> {
    fn walk(nodes: &[RefNode], id: &str) -> Option<(u32, Vec<(String, String)>)> {
        nodes.iter().find_map(|n| match n {
            RefNode::Element { ref_id, attrs, children, .. } => {
                if attrs.iter().any(|(k, v)| k == "id" && v == id) { Some((*ref_id, attrs.clone())) } else { walk(children, id) }
            }
            RefNode::Text(_) => None,
        })
    }
    walk(&p.snapshot_refs().nodes, id)
}

fn attr(p: &mut Page, id: &str, name: &str) -> Option<String> {
    let (_, attrs) = find(p, id).unwrap_or_else(|| panic!("нет {id}"));
    attrs.into_iter().find(|(k, _)| k == name).map(|(_, v)| v)
}

fn actor(p: &mut Page) -> Actor {
    let mut a = p.actor(7).expect("сессия");
    a.mode = Mode::Fast;
    a
}

fn click(p: &mut Page, a: &mut Actor, id: &str) -> Result<(), String> {
    let (r, _) = find(p, id).unwrap_or_else(|| panic!("нет {id}"));
    let out = p.click(a, r, Button::Left, ClickKind::Single).map(|_| ());
    idle(p);
    out
}

const SHADOW: &str = "<body><div id=o><b>fallen</b><span id=light slot=s>slotted</span></div><div id=c><i>closed light</i></div>\
    <script>var n = 0;\
    o.attachShadow({mode: 'open'}).innerHTML = '<style>p { color: red }</style><button id=ob onclick=\"n += 1\">Open btn</button>\
      <p>before <slot name=s>unused fallback</slot> after <slot name=z>fallback</slot></p><input id=oi>';\
    c.attachShadow({mode: 'closed'}).innerHTML = '<button id=cb onclick=\"n += 10\">Closed btn</button>';</script>";

/// Открытая и закрытая тень, назначенный слоту узел — один раз и на своём месте, запасное
/// содержимое — только у пустого слота, неназначенного ребёнка хозяина нет.
#[test]
fn shadow_trees_and_slots() {
    let mut p = load(SHADOW);
    assert_eq!(seen(&mut p), "Open btn|before|slotted|after|fallback|Closed btn");
}

/// Щелчок по узлу, назначенному слоту: сам он — в дереве страницы.
#[test]
fn click_reaches_slotted_nodes() {
    let mut p = load(SHADOW);
    ev(&mut p, "light.style.cssText = 'display: inline-block; width: 40px; height: 20px'; light.onclick = () => { n += 100 }");
    let mut a = actor(&mut p);
    click(&mut p, &mut a, "light").expect("узел в слоте");
    assert_eq!(ev(&mut p, "n"), "100");
}

/// Щелчок и заполнение по ссылкам: кнопка открытой и закрытой тени, поле в тени.
#[test]
fn input_reaches_shadow_nodes() {
    let mut p = load(SHADOW);
    let mut a = actor(&mut p);
    for (id, n) in [("ob", "1"), ("cb", "11")] {
        click(&mut p, &mut a, id).unwrap_or_else(|e| panic!("{id}: {e}"));
        assert_eq!(ev(&mut p, "n"), n, "{id}");
    }
    let (oi, _) = find(&mut p, "oi").expect("поле тени");
    p.fill(&mut a, oi, "text").expect("заполнение");
    assert_eq!(ev(&mut p, "o.shadowRoot.getElementById('oi').value"), "text");
    assert_eq!(attr(&mut p, "oi", "value").as_deref(), Some("text"));
}

/// Ссылка узла тени стабильна между снимками и снимается, когда хозяин ушёл из документа.
#[test]
fn shadow_refs_live_with_the_host() {
    let mut p = load(SHADOW);
    let (r, _) = find(&mut p, "ob").expect("кнопка");
    assert_eq!(find(&mut p, "ob").expect("кнопка").0, r);
    assert!(p.node_exists(r));
    ev(&mut p, "o.remove()");
    assert!(!p.node_exists(r));
}

/// Закрытый `details`: виден первый `summary`, где бы он ни стоял; текст и элементы — нет.
/// Открытый: `summary` первым, затем остальное по порядку.
#[test]
fn details_shows_what_is_rendered() {
    let mut p = load(
        "<body><details id=d><p id=x>before</p><summary>Late</summary>bare text<summary>Second</summary></details>\
         <details open><p>one</p><summary>Less</summary>two</details><details><p>no summary</p></details>\
         <div style='content-visibility: hidden'>locked text<p>locked p</p></div>\
         <details style='content-visibility: hidden'><summary>locked summary</summary></details>",
    );
    assert_eq!(seen(&mut p), "Late|Less|one|two");
    assert!(attr(&mut p, "x", "hidden").is_some());
    ev(&mut p, "d.open = true");
    assert_eq!(seen(&mut p), "Late|before|bare text|Second|Less|one|two");
    assert!(attr(&mut p, "x", "hidden").is_none());
}

/// Кадры: `srcdoc`, свой и чужой источник, песочница; запасной разметки `iframe` нет; без бокса и
/// с `visibility: hidden` — содержимое `hidden`.
#[test]
fn frames_are_part_of_the_snapshot() {
    let mut p = load(
        "<body><p>top</p><iframe srcdoc='<button>Srcdoc</button>'>markup fallback</iframe>\
         <iframe src='/inner'></iframe><iframe src='https://b.test/inner'></iframe>\
         <iframe sandbox srcdoc='<button>Sandbox</button>'></iframe>\
         <iframe style='display: none' srcdoc='<p>no box</p>'></iframe>\
         <iframe id=v style='visibility: hidden' srcdoc='<p id=vp>unseen</p>'></iframe><p>end</p>",
    );
    let inner = "Inner head|rel|frag|Inner button";
    assert_eq!(seen(&mut p), format!("top|Srcdoc|{inner}|{inner}|Sandbox|end"));
    assert!(attr(&mut p, "v", SNAPSHOT_INVISIBLE).is_some());
    assert!(attr(&mut p, "vp", "hidden").is_some());
}

/// Ссылки узлов кадра разрешены относительно его базы; `title` и `base` кадра в снимок не входят,
/// ссылки самой страницы — как в разметке.
#[test]
fn frame_links_are_absolute() {
    let mut p = load("<body><a id=own href='own'>own</a><iframe src='https://b.test/inner'></iframe>");
    assert_eq!(attr(&mut p, "own", "href").as_deref(), Some("own"));
    assert_eq!(attr(&mut p, "rel", "href").as_deref(), Some("https://b.test/base/x?q=1"));
    assert_eq!(attr(&mut p, "frag", "href").as_deref(), Some("#f"));
    let all = format!("{:?}", p.snapshot().nodes);
    assert!(!all.contains("Inner title") && !all.contains("\"base\""), "{all}");
}

/// Ссылка узла кадра снимается навигацией кадра и удалением его владельца.
#[test]
fn frame_refs_live_with_the_document() {
    let mut p = load("<body><iframe id=f src='/inner'></iframe>");
    let (r, _) = find(&mut p, "ib").expect("кнопка кадра");
    assert!(p.node_exists(r));
    ev(&mut p, "f.srcdoc = '<button id=nb>next</button>'; 0");
    idle(&mut p);
    assert!(!p.node_exists(r), "документ до навигации");
    let (r, _) = find(&mut p, "nb").expect("кнопка нового документа");
    assert!(p.node_exists(r));
    ev(&mut p, "f.remove()");
    assert!(!p.node_exists(r), "владелец удалён");
}

/// Щелчок по кнопке кадра своего и чужого источника.
#[test]
fn click_reaches_frame_nodes() {
    for src in ["/inner", "https://b.test/inner"] {
        let mut p = load(&format!("<body><p>top</p><iframe src='{src}' width=400 height=200></iframe>"));
        let mut a = actor(&mut p);
        click(&mut p, &mut a, "ib").unwrap_or_else(|e| panic!("{src}: {e}"));
        assert!(seen(&mut p).ends_with("|done"), "{src}");
    }
}

const COUNTING: &str = "<body style=\"margin: 0\"><button id=ib onclick=\"parent.n += 1\">In</button>";

/// Щелчок по `ib` в кадре: исход и сколько раз он сработал.
fn click_in_frame(html: &str) -> (Result<(), String>, String) {
    let mut p = load(&html.replace("COUNTING", COUNTING));
    let mut a = actor(&mut p);
    let out = click(&mut p, &mut a, "ib");
    (out, ev(&mut p, "n"))
}

/// Кнопку кадра, накрытую слоем внешней страницы, щелчок не достаёт — ни обычным слоем, ни
/// закреплённым; слой, прозрачный для указателя, не мешает.
#[test]
fn outer_layer_over_a_frame_still_covers() {
    let page = |style: &str| {
        format!(
            "<body style='margin: 0'><script>var n = 0</script><iframe srcdoc='COUNTING' width=400 height=200></iframe>\
             <div id=layer style='top: 0; left: 0; width: 500px; height: 300px; {style}'></div>"
        )
    };
    for style in ["position: absolute", "position: fixed"] {
        let (out, n) = click_in_frame(&page(style));
        assert!(out.as_ref().is_err_and(|e| e.contains("div#layer")), "{style}: {out:?}");
        assert_eq!(n, "0", "{style}");
    }
    assert_eq!(click_in_frame(&page("position: absolute; pointer-events: none")), (Ok(()), "1".into()));
}

/// Слой внутри самого кадра тоже перекрывает, и назван он, а не кадр.
#[test]
fn layer_inside_the_frame_covers() {
    let (out, n) = click_in_frame(
        "<body><script>var n = 0</script><iframe srcdoc='COUNTING<div id=veil style=\"position: absolute; inset: 0\"></div>'></iframe>",
    );
    assert!(out.as_ref().is_err_and(|e| e.contains("div#veil")), "{out:?}");
    assert_eq!(n, "0");
}

/// Кадр с рамкой и отступом, масштабированный, повёрнутый, в перспективе, ниже окна и вложенный.
#[test]
fn click_reaches_placed_frames() {
    for style in [
        "border: 7px solid; padding: 11px",
        "transform: scale(.5); transform-origin: 0 0",
        "margin: 200px; transform: rotate(90deg)",
        "margin: 100px; transform: perspective(400px) rotateY(30deg)",
        "margin-top: 3000px",
    ] {
        let html = format!("<body><script>var n = 0</script><iframe style='{style}' srcdoc='COUNTING'></iframe>");
        assert_eq!(click_in_frame(&html), (Ok(()), "1".into()), "{style}");
    }
    let mut p = load(
        "<body><script>var n = 0</script><iframe id=o width=400 height=300 srcdoc='<p>mid</p><iframe id=i></iframe>'></iframe>\
         <script>o.onload = () => { const w = o.contentWindow; w.document.getElementById('i').srcdoc = \
         '<button id=ib onclick=\"parent.parent.n += 1\">In</button>' }</script>",
    );
    let mut a = actor(&mut p);
    click(&mut p, &mut a, "ib").expect("вложенный кадр");
    assert_eq!(ev(&mut p, "n"), "1");
}

/// `aria-labelledby` и значения ползунка доходят до снимка. Одинаковые `id` страницы, теней и
/// кадра различимы по дереву: ссылка и её подпись — с одним номером, узел в слоте — в дереве
/// хозяина.
#[test]
fn ids_are_told_apart_by_tree() {
    let mut p = load(
        "<body><b id=l>page</b><button id=b0 aria-labelledby=l></button>\
         <div id=v role=slider aria-valuenow=5 aria-valuetext=five></div>\
         <div id=h1><button id=light aria-labelledby=l>x</button></div><div id=h2></div>\
         <iframe srcdoc='<b id=l>frame</b><button id=b3 aria-labelledby=l></button>'></iframe>\
         <script>h1.attachShadow({mode: 'open'}).innerHTML = '<b id=l>one</b><button id=b1 aria-labelledby=l></button><slot></slot>';\
         h2.attachShadow({mode: 'open'}).innerHTML = '<b id=l>two</b><button id=b2 aria-labelledby=l></button>'</script>",
    );
    assert_eq!(attr(&mut p, "v", "aria-valuenow").as_deref(), Some("5"));
    assert_eq!(attr(&mut p, "v", "aria-valuetext").as_deref(), Some("five"));
    assert_eq!(attr(&mut p, "b0", SNAPSHOT_TREE), None);
    assert_eq!(attr(&mut p, "light", SNAPSHOT_TREE), None, "узел в слоте — дерево хозяина");
    // Подписи с `id=l`: дерево и текст.
    fn labels(nodes: &[RefNode], out: &mut Vec<(Option<String>, String)>) {
        for n in nodes {
            let RefNode::Element { attrs, children, .. } = n else { continue };
            let get = |k: &str| attrs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
            if get("id").as_deref() == Some("l")
                && let Some(RefNode::Text(t)) = children.first()
            {
                out.push((get(SNAPSHOT_TREE), t.clone()));
            }
            labels(children, out);
        }
    }
    let mut all = Vec::new();
    labels(&p.snapshot_refs().nodes, &mut all);
    for (button, want) in [("b0", "page"), ("b1", "one"), ("light", "page"), ("b2", "two"), ("b3", "frame")] {
        assert_eq!(attr(&mut p, button, "aria-labelledby").as_deref(), Some("l"));
        let tree = attr(&mut p, button, SNAPSHOT_TREE);
        let found: Vec<&str> = all.iter().filter(|(t, _)| *t == tree).map(|(_, s)| s.as_str()).collect();
        assert_eq!(found, [want], "{button}");
    }
}

/// Номер — у каждого элемента тени и кадра, с 1 по порядку обхода, и повторный снимок даёт те же.
/// Узел внешней тени, назначенный слоту вложенной, остаётся во внешней.
#[test]
fn trees_are_numbered_in_walk_order() {
    let mut p = load(
        "<body><div id=h></div><iframe srcdoc='<p id=fp>f</p><iframe id=ff></iframe>'></iframe><p id=end>end</p>\
         <script>const r = h.attachShadow({mode: 'open'});\
         r.innerHTML = '<p id=sp>s</p><div id=inner><i id=mid>mid</i></div><p id=after>a</p>';\
         r.getElementById('inner').attachShadow({mode: 'open'}).innerHTML = '<u id=deep><slot id=sl></slot></u>'</script>",
    );
    for _ in 0..2 {
        for (id, want) in [
            ("h", None), ("sp", Some("1")), ("inner", Some("1")), ("deep", Some("2")), ("sl", Some("2")), ("mid", Some("1")),
            ("after", Some("1")), ("fp", Some("3")), ("ff", Some("3")), ("end", None),
        ] {
            assert_eq!(attr(&mut p, id, SNAPSHOT_TREE).as_deref(), want, "{id}");
        }
    }
}

/// Признак слушателя `click`: атрибут, свойство, `addEventListener` (и с перехватом), узел тени и
/// кадра. Нет — у других событий, снятого слушателя, `html`/`body` и потомков делегирующего узла.
#[test]
fn click_listeners_are_marked() {
    let mut p = load(
        "<body id=body onclick='0'><div id=a onclick='0'>a</div><div id=b>b</div><div id=c>c</div><div id=d>d</div>\
         <div id=e onmousedown='0'>e</div><div id=f onclick='0'>f</div><div id=g>g</div><div id=h></div>\
         <div id=k><p id=kid>kid</p></div><iframe srcdoc='<div id=i onclick=0>i</div>'></iframe>\
         <script>const no = () => {}; b.onclick = no; c.addEventListener('click', no); d.addEventListener('click', no, true);\
         f.onclick = null; g.addEventListener('click', no); g.removeEventListener('click', no); k.addEventListener('click', no);\
         document.addEventListener('click', no); document.documentElement.id = 'root'; document.documentElement.onclick = no;\
         h.attachShadow({mode: 'closed'}).innerHTML = '<div id=s onclick=0>s</div>'</script>",
    );
    for id in ["a", "b", "c", "d", "k", "i", "s"] {
        assert!(attr(&mut p, id, SNAPSHOT_CLICK).is_some(), "{id}");
    }
    for id in ["e", "f", "g", "h", "kid", "body", "root"] {
        assert!(attr(&mut p, id, SNAPSHOT_CLICK).is_none(), "{id}");
    }
}

/// Ни признаков, ни номера дерева разметкой не подделать; чтение слушателей страница не замечает.
#[test]
fn service_marks_are_not_forgeable_or_observable() {
    let mut p = load(
        "<body><div id=a click tree=7>a</div><script>var seen = 0;\
         for (const k of ['addEventListener', 'removeEventListener', 'getAttribute']) {\
           const f = Element.prototype[k]; Element.prototype[k] = function (...x) { seen += 1; return f.apply(this, x) } }\
         Object.defineProperty(a, 'onclick', { get() { seen += 1; return () => {} } })</script>",
    );
    assert!(attr(&mut p, "a", SNAPSHOT_CLICK).is_none());
    assert!(attr(&mut p, "a", SNAPSHOT_TREE).is_none());
    assert_eq!(ev(&mut p, "seen"), "0");
}
