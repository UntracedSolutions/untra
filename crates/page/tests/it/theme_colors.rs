#![forbid(unsafe_code)]
//! Цвета темы ОС из раздела профиля `theme_colors`: стили страницы, холст 2D и `OffscreenCanvas`.
//! Числа Windows — Chrome for Testing 157 (`color_scheme.tsv`, страница `sysc`); светлый `<canvas>`
//! в съёмку не попал и взят из исходника (`Canvas2DRecorderContext::GetColorProvider`).

use std::sync::Arc;
use untra_page::{LoadOptions, Page};
use untra_profile::types::ForcedColors;

const WORDS: &str = "['ButtonFace','ThreeDFace','GrayText','LinkText','ActiveText','VisitedText']";

fn run(section: bool, forced: ForcedColors, script: &str) -> String {
    let mut profile = untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref.json")).expect("профиль");
    if !section {
        profile.theme_colors = None;
    }
    profile.features.media_queries.forced_colors = forced;
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let html = "<!DOCTYPE html><canvas id=c></canvas><div id=t></div>";
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.evaluate(script).expect("сценарий")
}

/// Стиль в обеих схемах: с разделом — тема ОС, без него — цвета движка; `forced_colors` профиля ни на то,
/// ни на другое не влияет.
#[test]
fn style_words() {
    let script = format!(
        "{WORDS}.flatMap(w=>['light','dark'].map(s=>{{t.style.cssText='color:'+w+';color-scheme:'+s;return getComputedStyle(t).color}})).join(' ')"
    );
    let with = "rgb(240, 240, 240) rgb(107, 107, 107) rgb(240, 240, 240) rgb(107, 107, 107) rgb(109, 109, 109) rgb(128, 128, 128) \
        rgb(0, 102, 204) rgb(158, 158, 255) rgb(0, 102, 204) rgb(255, 0, 0) rgb(0, 102, 204) rgb(208, 173, 240)";
    let without = "rgb(239, 239, 239) rgb(107, 107, 107) rgb(239, 239, 239) rgb(107, 107, 107) rgb(128, 128, 128) rgb(128, 128, 128) \
        rgb(0, 0, 238) rgb(158, 158, 255) rgb(255, 0, 0) rgb(255, 0, 0) rgb(85, 26, 139) rgb(208, 173, 240)";
    for forced in [ForcedColors::None, ForcedColors::Active] {
        assert_eq!(run(true, forced, &script), with, "{forced:?}");
        assert_eq!(run(false, forced, &script), without, "{forced:?}");
    }
}

/// `OffscreenCanvas` и градиент холста — цвета движка и с разделом, и без него; `<canvas>` — тема ОС.
#[test]
fn canvas_words() {
    let script = |context: &str| format!(
        "const x={context}.getContext('2d');{WORDS}.concat('ButtonBorder','AccentColor').map(w=>{{x.fillStyle='#123456';x.fillStyle=w;return x.fillStyle}}).join(' ')"
    );
    let engine = "#efefef #efefef #808080 #0000ee #ff0000 #551a8b";
    for section in [true, false] {
        let off = run(section, ForcedColors::None, &script("new OffscreenCanvas(4,4)"));
        assert_eq!(off, format!("{engine} #767676 #123456"), "раздел: {section}");
        let stop = "const x=c.getContext('2d'),g=x.createLinearGradient(0,0,4,0);g.addColorStop(0,'ButtonFace');g.addColorStop(1,'ButtonFace');\
            x.fillStyle=g;x.fillRect(0,0,4,4);[...x.getImageData(1,1,1,1).data].join()";
        assert_eq!(run(section, ForcedColors::None, stop), "239,239,239,255", "раздел: {section}");
    }
    let page = |section| run(section, ForcedColors::None, &script("c"));
    assert_eq!(page(true), "#f0f0f0 #f0f0f0 #6d6d6d #0066cc #0066cc #0066cc #000000 #123456");
    assert_eq!(page(false), format!("{engine} #000000 #123456"));
}
