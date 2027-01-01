#![forbid(unsafe_code)]
//! Прокрутка к фрагменту (HTML «scroll to the fragment», Blink `ElementFragmentAnchor`):
//! `scrollX`/`scrollY` окна после раскладки документа — у документа с фрагментом URL, при
//! навигации к фрагменту и в кадре, который `location` родителя увёл через редирект (фрагмент
//! исходного URL сохраняется). Окно — внутренние размеры окна профиля (929×861).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Url};

const DOC: &str = "https://a.test/dir/page.html";

/// Как `fetch/redirect-navigate/resources/destination.html` WPT: `body` высотой 10000px, цели
/// на 2000px и 4000px; `onload` пишет URL и `scrollY` родителю. `font-size: 0`: боксы целей пусты и
/// область прокрутки не расширяют при любых шрифтах хоста, высота документа — ровно высота `body`.
const DEST: &str = "<!DOCTYPE html><style>body { height: 10000px; margin: 0 } p { position: absolute; margin: 0; font-size: 0 }</style>\
    <script>onload = () => { (parent === window ? globalThis : parent).seen = [location.href, scrollX, scrollY].join() }</script>\
    <body><p style='top: 2000px' id=target>T</p><p style='top: 4000px' id=fromRedirect>R</p>\
    <p style='top: 9990px' id=far>F</p><a name=named style='position: absolute; top: 300px'>N</a>";

/// Маршруты: URL без фрагмента → (статус, `Location` или тело); фрагмент `Location` без своего
/// наследует фрагмент шага (как `untra-net`).
struct Routes(HashMap<String, (u16, String)>);

impl ResourceLoader for Routes {
    fn start(&self, request: Request, reply: Reply) {
        let mut url = request.url.clone();
        let mut redirects = Vec::new();
        loop {
            let mut key = url.clone();
            key.set_fragment(None);
            let (status, value) = self.0.get(key.as_str()).cloned().unwrap_or((404, String::new()));
            if !(300..400).contains(&status) {
                reply.send(Ok(Response {
                    nav: None,
                    status,
                    status_text: String::new(),
                    headers: vec![("content-type".into(), "text/html".into())],
                    body: value.into_bytes(),
                    url,
                    redirects,
                    tainting: Default::default(),
                }));
                return;
            }
            let mut next = url.join(&value).unwrap();
            if next.fragment().is_none() {
                next.set_fragment(url.fragment());
            }
            redirects.push(std::mem::replace(&mut url, next));
        }
    }
}

fn load(html: &str, url: &str, routes: &[(&str, u16, &str)]) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let base = Url::parse(DOC).unwrap();
    let routes = Routes(routes.iter().map(|(u, s, v)| (base.join(u).unwrap().to_string(), (*s, v.to_string()))).collect());
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(url).unwrap()),
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        loader: Some(Arc::new(routes)),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    let lim = RunLimits {
        max_tasks: 10_000,
        max_time: Duration::from_secs(10),
    };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Фрагмент URL документа: к `load` окно прокручено к цели (`block: start`, `inline: nearest`),
/// предел — размер содержимого минус окно; `#top`, пустой и ненайденный фрагмент — 0; `name`
/// у `a` — цель.
#[test]
fn document_scrolls_to_fragment() {
    let at = |frag: &str| {
        let mut p = load(DEST, &format!("https://a.test/d.html{frag}"), &[]);
        ev(&mut p, "seen")
    };
    assert_eq!(at("#target"), "https://a.test/d.html#target,0,2000");
    assert_eq!(at("#fromRedirect"), "https://a.test/d.html#fromRedirect,0,4000");
    assert_eq!(at("#named"), "https://a.test/d.html#named,0,300");
    // Предел — 10000 - 861.
    assert_eq!(at("#far"), "https://a.test/d.html#far,0,9139");
    assert_eq!(at(""), "https://a.test/d.html,0,0");
    assert_eq!(at("#top"), "https://a.test/d.html#top,0,0");
    assert_eq!(at("#"), "https://a.test/d.html#,0,0");
    assert_eq!(at("#missing"), "https://a.test/d.html#missing,0,0");
}

/// Навигация к фрагменту в загруженном документе прокручивает к новой цели; ненайденный
/// фрагмент смещение не меняет; `#top` — к началу.
#[test]
fn fragment_navigation_scrolls() {
    let mut p = load(DEST, "https://a.test/d.html", &[]);
    assert_eq!(ev(&mut p, "location.hash = 'fromRedirect'; [scrollX, scrollY].join()"), "0,4000");
    assert_eq!(ev(&mut p, "location.hash = 'missing'; scrollY"), "4000");
    assert_eq!(ev(&mut p, "location.hash = 'target'; scrollY"), "2000");
    // Смещение зажимается в диапазон новой раскладки: 2100 - 861.
    assert_eq!(ev(&mut p, "document.body.style.height = '2100px'; scrollY"), "1239");
    assert_eq!(ev(&mut p, "location.hash = 'top'; scrollY"), "0");
}

/// `location` кадра из родителя через редиректы: фрагмент исходного URL сохраняется, если у
/// `Location` его нет, и документ кадра прокручен к нему к `load`.
#[test]
fn frame_location_through_redirect_keeps_fragment_and_scrolls() {
    let routes = [
        ("dest.html", 200, DEST),
        ("r1", 301, "dest.html"),
        ("r2", 302, "dest.html#fromRedirect"),
        ("r3", 307, "r1"),
        ("r4", 308, "r2"),
    ];
    let mut p = load("<!DOCTYPE html><iframe id=f></iframe>", DOC, &routes);
    let go = |p: &mut Page, url: &str| {
        ev(p, &format!("globalThis.seen = ''; document.getElementById('f').contentWindow.location = '{url}'"));
        idle(p);
        ev(p, "seen")
    };
    assert_eq!(go(&mut p, "r1#target"), "https://a.test/dir/dest.html#target,0,2000");
    assert_eq!(go(&mut p, "r2#target"), "https://a.test/dir/dest.html#fromRedirect,0,4000");
    assert_eq!(go(&mut p, "r3#target"), "https://a.test/dir/dest.html#target,0,2000");
    assert_eq!(go(&mut p, "r4#target"), "https://a.test/dir/dest.html#fromRedirect,0,4000");
    assert_eq!(go(&mut p, "dest.html"), "https://a.test/dir/dest.html,0,0");
}
