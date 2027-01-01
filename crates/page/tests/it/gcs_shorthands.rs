//! Shorthand-ы `getComputedStyle` (Blink `shorthands_custom.cc`, `ComputedStyleUtils::ValuesFor*`):
//! `getPropertyValue` и именованные свойства отдают значения, собранные из longhand-ов; где Blink
//! возвращает `nullptr` — пустая строка.
#![forbid(unsafe_code)]

use std::sync::Arc;
use untra_page::{LoadOptions, Page};
use untra_profile::Profile;

const HTML: &str = "<!DOCTYPE html><style>
#plain { margin: 0 }
#st { margin: 1px 2px 3px 2px; padding: 4px 4px 5px 6px; overflow: hidden auto;
  white-space: pre-wrap; text-wrap-style: balance; container: sidebar / inline-size;
  text-decoration: underline dotted; flex: 1 2 30px; gap: 5px 7px;
  font: italic small-caps bold 12px/1.5 Arial }
#nw { text-wrap: nowrap; white-space: nowrap }
</style><body><div id=plain></div><div id=st></div><div id=nw></div>";

fn run(script: &str) -> String {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile: Profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(HTML.as_bytes(), opts).expect("загрузка");
    p.evaluate(script).expect("сценарий")
}

fn check(props: &[&str], id: &str, want: &[&str]) {
    let list = props.iter().map(|p| format!("{p:?}")).collect::<Vec<_>>().join(",");
    let got = run(&format!(
        "const s=getComputedStyle(document.getElementById('{id}'));[{list}].map(n=>n+'='+s.getPropertyValue(n)).join('\\n')"
    ));
    let got: Vec<&str> = got.lines().collect();
    assert_eq!(got, want);
}

#[test]
fn initial_values() {
    check(
        &["white-space", "text-wrap", "container", "columns", "overflow", "text-decoration", "font",
          "margin", "padding", "all", "rule-inset", "timeline-trigger", "rule-break"],
        "plain",
        &["white-space=normal", "text-wrap=wrap", "container=none", "columns=auto", "overflow=visible",
          "text-decoration=none", "font=16px \"Times New Roman\"", "margin=0px", "padding=0px", "all=",
          "rule-inset=0px", "timeline-trigger=none", "rule-break=normal"],
    );
}

#[test]
fn authored_values() {
    check(
        &["margin", "padding", "overflow", "white-space", "text-wrap", "container",
          "text-decoration", "flex", "gap", "font"],
        "st",
        &["margin=1px 2px 3px", "padding=4px 4px 5px 6px", "overflow=hidden auto",
          "white-space=pre-wrap", "text-wrap=balance", "container=sidebar / inline-size",
          "text-decoration=underline dotted",
          "flex=1 2 30px", "gap=5px 7px",
          "font=italic small-caps 700 12px / 18px Arial"],
    );
    check(&["white-space", "text-wrap"], "nw", &["white-space=nowrap", "text-wrap=nowrap"]);
}

#[test]
fn named_properties_match_get_property_value() {
    let got = run(
        "const s=getComputedStyle(document.getElementById('st'));\
         [s.margin===s.getPropertyValue('margin'),s.whiteSpace,s.textWrap,s.container,s.all].join('|')",
    );
    assert_eq!(got, "true|pre-wrap|balance|sidebar / inline-size|");
}
