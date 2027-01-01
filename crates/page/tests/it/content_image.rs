#![forbid(unsafe_code)]
//! Изображение `url()` в `content` псевдоэлемента (Blink `ImageContentData::CreateLayoutObject`,
//! `LayoutImage::GetNaturalDimensions`): анонимный замещаемый бокс собственных размеров.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome};

fn doc(css: &str, body: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    let html = format!("<!DOCTYPE html><style>body {{ margin: 0; font: 16px/20px sans-serif }} {css}</style><body>{body}");
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p.evaluate("0").expect("контрольная точка");
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p
}

fn size(p: &mut Page, id: &str) -> (f64, f64) {
    let s = p
        .evaluate(&format!("(() => {{ let r = {id}.getBoundingClientRect(); return r.width + ',' + r.height }})()"))
        .expect("размер");
    let (w, h) = s.split_once(',').expect("w,h");
    (w.parse().expect("w"), h.parse().expect("h"))
}

/// SVG `data:` с `width`/`height`: ширина строчного хозяина — ширина изображения.
#[test]
fn svg_data_url_sets_inline_width() {
    let mut p = doc("#s::before { content: url(\"data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='19' height='18'/>\") }", "<span id=s></span>");
    assert_eq!(size(&mut p, "s").0, 19.0);
}

/// Растр `data:` (PNG 3×2): собственные размеры изображения.
#[test]
fn png_data_url_sets_inline_width() {
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAMAAAACCAYAAACddGYaAAAAEklEQVR4nGP8z8Dwn4EIwEhIAQBgEQMADV5pOgAAAABJRU5ErkJggg==";
    let mut p = doc(&format!("#s::before {{ content: url(data:image/png;base64,{png}) }}"), "<span id=s></span>");
    assert_eq!(size(&mut p, "s").0, 3.0);
}

/// Не декодируется — размер 0×0.
#[test]
fn broken_data_url_is_empty() {
    let mut p = doc("#s::before { content: url(data:image/png;base64,AAAA) }", "<span id=s></span>");
    assert_eq!(size(&mut p, "s").0, 0.0);
}
