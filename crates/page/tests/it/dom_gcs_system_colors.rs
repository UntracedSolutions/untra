//! `getComputedStyle`: системные цвета (`Menu`, `ButtonFace`, `Canvas`…) отдаются цветом по
//! используемой схеме (Blink `ResolveColorValueImpl` → `LayoutTheme::DefaultSystemColor`,
//! layout_theme.cc:644). Ожидания — WPT `css/cssom/getComputedStyle-resolved-colors.html` и
//! Chrome (linux headless) на той же разметке.

use std::sync::Arc;
use untra_page::{LoadOptions, Page};

const HTML: &str = r#"<!DOCTYPE html><html><head><style>
#t{background-color:Menu;border:1px solid Menu;caret-color:Menu;color:Menu;outline-color:Menu}
#c{caret-color:auto;color:ButtonText;border-top:1px solid currentcolor}
#k{cursor:text;user-select:text}
</style></head><body><div id=t></div><div id=c><span id=in></span></div><div id=k></div></body></html>"#;

fn run(script: &str) -> String {
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(crate::shadow_style::profile())),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(HTML.as_bytes(), opts).expect("page load");
    p.evaluate(script).expect("script evaluation")
}

/// Свойства подтестов WPT (кроме `box-shadow`) — цвет `rgb()`.
#[test]
fn resolved_system_colors() {
    let got = run("const s=getComputedStyle(document.getElementById('t'));\
        ['background-color','border-block-end-color','border-block-start-color','border-bottom-color',\
        'border-inline-end-color','border-inline-start-color','border-left-color','border-right-color',\
        'border-top-color','caret-color','color','outline-color','border-color','border-top']\
        .map(p=>p+'='+s.getPropertyValue(p)).join('\\n')");
    let want = [
        "background-color=rgb(255, 255, 255)",
        "border-block-end-color=rgb(255, 255, 255)",
        "border-block-start-color=rgb(255, 255, 255)",
        "border-bottom-color=rgb(255, 255, 255)",
        "border-inline-end-color=rgb(255, 255, 255)",
        "border-inline-start-color=rgb(255, 255, 255)",
        "border-left-color=rgb(255, 255, 255)",
        "border-right-color=rgb(255, 255, 255)",
        "border-top-color=rgb(255, 255, 255)",
        "caret-color=rgb(255, 255, 255)",
        "color=rgb(255, 255, 255)",
        "outline-color=rgb(255, 255, 255)",
        "border-color=rgb(255, 255, 255)",
        "border-top=1px solid rgb(255, 255, 255)",
    ];
    assert_eq!(got.lines().collect::<Vec<_>>(), want);
}

/// `currentcolor`, `caret-color: auto` и наследованный системный цвет; слова того же имени в
/// не цветовых свойствах (`cursor: text`) не трогаются.
#[test]
fn current_color_inherited_and_non_color_keywords() {
    let got = run(
        "const c=getComputedStyle(document.getElementById('c')),i=getComputedStyle(document.getElementById('in')),\
        k=getComputedStyle(document.getElementById('k'));\
        [c.caretColor,c.borderTopColor,i.color,k.cursor,k.userSelect].join('\\n')",
    );
    let want = [
        "rgb(0, 0, 0)",
        "rgb(0, 0, 0)",
        "rgb(0, 0, 0)",
        "text",
        "text",
    ];
    assert_eq!(got.lines().collect::<Vec<_>>(), want);
}
