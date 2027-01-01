#![forbid(unsafe_code)]
//! Подбор граней семейства не повторяется на каждый символ (`FontFaceCache::Get` Blink считает
//! `CSSSegmentedFontFace` один раз на набор граней), а изменение набора граней его сбрасывает.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Tainting, Url};
use untra_profile::Profile;

const WOFF2: &[u8] = include_bytes!("../../../gfx/tests/data/webfont/KaTeX_Main-Regular.woff2");

struct Server;

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        let (status, ty, body): (u16, &str, Vec<u8>) = match request.url.path() {
            p if p.ends_with("missing.woff2") => (404, "text/html", b"no".to_vec()),
            p if p.ends_with(".woff2") => (200, "font/woff2", WOFF2.to_vec()),
            _ => (404, "text/plain", Vec::new()),
        };
        reply.send(Ok(Response {
            status,
            headers: vec![("content-type".into(), ty.into())],
            body,
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
            nav: None,
        }));
    }
}

fn page(head: &str, body: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut profile: Profile = untra_profile::load(text).expect("пример профиля");
    // Кадры идут только при частоте экрана: обновление стиля и граней после правки — в кадре.
    profile.screen.refresh_rate = Some(60.0);
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/page.html").unwrap()),
        loader: Some(Arc::new(Server) as Arc<dyn ResourceLoader>),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let html = format!("<!DOCTYPE html><html><head>{head}</head><body>{body}");
    crate::testfonts::setup();
    Page::load_with(html.as_bytes(), opts).expect("загрузка")
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn width(p: &mut Page, id: &str) -> String {
    p.evaluate(&format!("document.getElementById('{id}').getBoundingClientRect().width")).unwrap()
}

const FACE: &str = "@font-face { font-family: A; src: url(a.woff2) } span { white-space: pre }";

/// Число вычислений подбора за загрузку и раскладку страницы с текстом `text`.
fn computed_for(text: &str) -> u64 {
    let before = untra_dom::segmented_count_for_testing();
    let mut p = page(&format!("<style>{FACE}</style>"), &format!("<span id=a style='font-family: A'>{text}</span>"));
    idle(&mut p);
    let _ = width(&mut p, "a");
    untra_dom::segmented_count_for_testing() - before
}

/// Число вычислений не растёт с числом символов: подбор считается на набор граней и запрос.
#[test]
fn segmentation_not_per_char() {
    let short = computed_for("Mmmmm iiiii");
    let long = computed_for(&"Mmmmm iiiii wwwww ".repeat(30));
    assert!(short > 0);
    assert_eq!(short, long);
}

/// Грань, добавленная после первой раскладки, применяется (кеш подбора сброшен).
#[test]
fn added_face_applies_and_removed_stops() {
    let mut p = page(
        "<style>span { white-space: pre }</style>",
        "<span id=a style='font-family: A'>Mmmmm iiiii</span><br><span id=b>Mmmmm iiiii</span>",
    );
    idle(&mut p);
    let fallback = width(&mut p, "b");
    assert_eq!(width(&mut p, "a"), fallback);
    p.evaluate(&format!("var s = document.createElement('style'); s.id = 's'; s.textContent = '{FACE}'; document.head.appendChild(s); requestAnimationFrame(() => {{  }}); 0"))
        .unwrap();
    // Кадр обновляет стиль и грани, раскладка начинает загрузку; пришла — перемер.
    idle(&mut p);
    assert_ne!(width(&mut p, "a"), fallback);
    assert_eq!(width(&mut p, "b"), fallback);
    p.evaluate("document.getElementById('s').remove(); requestAnimationFrame(() => {}); 0").unwrap();
    idle(&mut p);
    assert_eq!(width(&mut p, "a"), fallback);
}

/// Грань в ошибке — запасной шрифт, также после повторных раскладок.
#[test]
fn errored_face_falls_back() {
    let mut p = page(
        "<style>@font-face { font-family: A; src: url(missing.woff2) } span { white-space: pre }</style>",
        "<span id=a style='font-family: A'>Mmmmm iiiii</span><br><span id=b>Mmmmm iiiii</span>",
    );
    idle(&mut p);
    assert_eq!(width(&mut p, "a"), width(&mut p, "b"));
    p.evaluate("document.getElementById('b').textContent = 'Mmmmm iiiii x'; 0").unwrap();
    idle(&mut p);
    p.evaluate("document.getElementById('a').textContent = 'Mmmmm iiiii x'; 0").unwrap();
    idle(&mut p);
    assert_eq!(width(&mut p, "a"), width(&mut p, "b"));
}

/// Положить таблицу `css` в `head` перед таблицей `before` (или в конец) и дать кадру обновить грани.
fn add_sheet(p: &mut Page, id: &str, css: &str, before: Option<&str>) {
    let place = match before {
        Some(b) => format!("document.head.insertBefore(s, document.getElementById('{b}'))"),
        None => "document.head.appendChild(s)".to_owned(),
    };
    p.evaluate(&format!(
        "var s = document.createElement('style'); s.id = '{id}'; s.textContent = '{css}'; {place}; requestAnimationFrame(() => {{}}); 0"
    ))
    .unwrap();
    idle(p);
}

/// Раскладка до прихода граней и после: ширины читаются, пока идут загрузки.
fn settle(p: &mut Page, ids: &[&str]) {
    for _ in 0..2 {
        for id in ids {
            let _ = width(p, id);
        }
        idle(p);
    }
}

/// `f` и `fb` — тот же текст запасным шрифтом, обычным и жирным.
const SPANS: &str = "<span id=a style='font-family: A'>Mmmmm iiiii</span><br>\
                     <span id=ab style='font-family: A; font-weight: 700'>Mmmmm iiiii</span><br>\
                     <span id=b style='font-family: B'>Mmmmm iiiii</span><br>\
                     <span id=f>Mmmmm iiiii</span><br><span id=fb style='font-weight: 700'>Mmmmm iiiii</span>";

fn base() -> Page {
    let mut p = page("<style id=first>@font-face { font-family: A; src: url(a.woff2) } span { white-space: pre }</style>", SPANS);
    settle(&mut p, &["a", "ab", "b"]);
    p
}

/// Грань, вставленная перед загруженной, сдвигает индексы: кеш подбора не должен указывать на
/// чужую грань. Грань `B` в ошибке (404): текст `B` — запасной шрифт (ширина как у `f`), `A` — по-прежнему гранью.
#[test]
fn face_inserted_before_loaded_one() {
    let mut p = base();
    let fallback = width(&mut p, "f");
    assert_ne!(width(&mut p, "a"), fallback);
    assert_eq!(width(&mut p, "b"), fallback);
    add_sheet(&mut p, "sb", "@font-face { font-family: B; src: url(missing.woff2) }", Some("first"));
    settle(&mut p, &["a", "ab", "b"]);
    assert_ne!(width(&mut p, "a"), fallback);
    assert_eq!(width(&mut p, "b"), fallback);
}

/// Вторая грань `A` с `font-weight: 700` (в ошибке): жирный текст — запасной шрифт, обычный — прежняя грань.
#[test]
fn bold_face_added_to_family() {
    let mut p = base();
    let (regular, bold) = (width(&mut p, "a"), width(&mut p, "fb"));
    assert_ne!(regular, width(&mut p, "f"));
    assert_ne!(width(&mut p, "ab"), bold);
    add_sheet(&mut p, "sb", "@font-face { font-family: A; font-weight: 700; src: url(missing.woff2) }", None);
    settle(&mut p, &["a", "ab", "b"]);
    assert_eq!(width(&mut p, "a"), regular);
    assert_eq!(width(&mut p, "ab"), bold);
}

/// Таблица с гранью, стоявшей раньше, ушла: оставшаяся грань применяется, индексы не выходят за набор.
#[test]
fn earlier_sheet_removed() {
    let mut p = page("<style id=first>@font-face { font-family: B; src: url(b.woff2) }</style>", SPANS);
    add_sheet(&mut p, "second", "@font-face { font-family: A; src: url(a.woff2) } span { white-space: pre }", None);
    settle(&mut p, &["a", "ab", "b"]);
    let (a, b) = (width(&mut p, "a"), width(&mut p, "b"));
    let fallback = width(&mut p, "f");
    assert_ne!(a, fallback);
    assert_ne!(b, fallback);
    p.evaluate("document.getElementById('first').remove(); requestAnimationFrame(() => {}); 0").unwrap();
    idle(&mut p);
    settle(&mut p, &["a", "ab", "b"]);
    assert_eq!(width(&mut p, "a"), a);
    assert_eq!(width(&mut p, "b"), fallback);
}
