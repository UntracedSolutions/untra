//! `runtime_enabled`: состояние признака из того же источника, что решает
//! `[RuntimeEnabled]` в генераторе (`gen/features.rs`, json5 выборки).
#![forbid(unsafe_code)]

use crate::features;
use crate::json5;

use std::path::PathBuf;
use untra_bindings::{Platform, runtime_enabled};

fn source(name: &str, p: Platform) -> bool {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../third_party/chromium-data/third_party/blink/renderer/platform/runtime_enabled_features.json5");
    let v = json5::parse(&std::fs::read_to_string(path).unwrap()).unwrap();
    let f = features::Features::parse(&v).unwrap();
    let bit = features::bit_of(match p {
        Platform::Mac => "Mac",
        Platform::Win => "Win",
        Platform::Android => "Android",
        Platform::ChromeOS => "ChromeOS",
        Platform::Ios => "iOS",
        Platform::Fuchsia => "Fuchsia",
        Platform::Linux => "Linux",
    })
    .unwrap();
    f.enabled(&f.raw(), name, bit).unwrap()
}

#[test]
fn enabled_known() {
    // `status: "stable"` в json5.
    assert!(source("AboutBlankPageRespectsDarkModeOnUserAction", Platform::Mac));
    assert!(runtime_enabled("AboutBlankPageRespectsDarkModeOnUserAction", Platform::Mac));
}

#[test]
fn disabled_known() {
    // `status: "test"` в json5.
    assert!(!source("AccessibilityCustomElementRoleNone", Platform::Mac));
    assert!(!runtime_enabled("AccessibilityCustomElementRoleNone", Platform::Mac));
}

#[test]
fn unknown_is_false() {
    assert!(!runtime_enabled("NoSuchFeatureAtAll", Platform::Mac));
    assert!(!runtime_enabled("", Platform::Linux));
}

#[test]
fn differs_by_platform() {
    // json5: `AIPromptAPI` — stable на Win/Mac/Linux/ChromeOS, на Android нет.
    for (p, on) in [(Platform::Linux, true), (Platform::Mac, true), (Platform::Android, false)] {
        assert_eq!(source("AIPromptAPI", p), on);
        assert_eq!(runtime_enabled("AIPromptAPI", p), on);
    }
}
