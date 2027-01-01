#![forbid(unsafe_code)]
//! `Range.getBoundingClientRect` и `getClientRects` из раскладки (Blink 157 `Range::GetBorderAndTextQuads`,
//! `LayoutText::AbsoluteQuadsForRange`, `FragmentItem::LineLeftAndRightForOffsets`). Эталон — ответы
//! Chrome 157 (CfT Linux) на ту же страницу с шрифтом Ahem 20px/30px: `data/range_rects.html`
//! (`html{width:780px}` — чтобы ширина «пустого div узлом» не зависела от окна),
//! `data/range_rects.cft.json` — ответ `window.done` в Chrome. Края частично выбранного текста — дробные
//! (19.984375): позиция символа внутри отрезка — `float`, начало — вниз, конец — вверх до 1/64
//! (`LayoutUnit::FromFloatEncompassRound`).

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, RunLimits, RunOutcome, Tainting, Url, Response};

const HTML: &str = include_str!("../data/range_rects.html");
const AHEM: &[u8] = include_bytes!("../data/Ahem.ttf");
const CFT: &str = include_str!("../data/range_rects.cft.json");

struct Server;

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        let (status, ty, body) = if request.url.path() == "/Ahem.ttf" {
            (200, "font/ttf", AHEM.to_vec())
        } else {
            (404, "text/plain", Vec::new())
        };
        reply.send(Ok(Response {
            nav: None,
            status,
            headers: vec![("content-type".into(), ty.into())],
            body,
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
        }));
    }
}

fn load() -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/range.html").unwrap()),
        loader: Some(Arc::new(Server)),
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    let mut p = Page::load_with(HTML.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    for _ in 0..5 {
        assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
        if p.evaluate("String(typeof window.done)").unwrap() == "string" {
            break;
        }
    }
    p
}

#[test]
fn range_rects_match_chrome_157() {
    let mut p = load();
    let got = p.evaluate("window.done").expect("ответ страницы");
    if got == "undefined" {
        let why = p.evaluate("[window.err, document.fonts.status, document.fonts.size].join(' | ')").unwrap_or_default();
        panic!("страница не дала ответа: {why}");
    }
    // Строки вывода — по ключам, чтобы падение показывало, какой случай разошёлся.
    let (got, want): (Vec<&str>, Vec<&str>) = (got.lines().collect(), CFT.trim_end().lines().collect());
    let mut diff = Vec::new();
    for i in 0..got.len().max(want.len()) {
        let (g, w) = (got.get(i).copied().unwrap_or("<нет>"), want.get(i).copied().unwrap_or("<нет>"));
        if g != w {
            diff.push(format!("{i}: получено {g} / Chrome {w}"));
        }
    }
    assert!(diff.is_empty(), "расхождения с Chrome 157:\n{}", diff.join("\n"));
}
