#![forbid(unsafe_code)]
//! Класс `swiftshader`: его записывает правка строки карты на основе SwiftShader, больше ничего.

use serde_json::{Value, json};
use untra_profile::{check_format, edit, load};

const CARD: &str = include_str!("../examples/windows-x64-chrome157.json");
const SWIFTSHADER: &str = "ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (Subzero) (0x0000C0DE)), SwiftShader driver)";
const MINE: &str = "ANGLE (NVIDIA, NVIDIA GeForce RTX 9999 Direct3D11 vs_5_0 ps_5_0, D3D11)";

/// Профиль Chrome без аппаратного GPU: строка SwiftShader, класса нет.
fn base() -> String {
    let mut v: Value = serde_json::from_str(CARD).unwrap();
    v["gpu"]["unmasked_renderer"] = json!(SWIFTSHADER);
    for c in ["webgl", "webgl2"] {
        v["gpu"][c]["params"]["UNMASKED_RENDERER_WEBGL"] = json!(SWIFTSHADER);
    }
    let text = serde_json::to_string_pretty(&v).unwrap();
    assert!(check_format(&text, None).violations.is_empty());
    text
}

fn set(text: &str, key: &str, value: &str) -> String {
    edit::apply(text, &[(key.into(), value.into())]).unwrap_or_else(|e| panic!("{key}: {e}"))
}

fn value(text: &str) -> Value {
    serde_json::to_value(load(text).unwrap()).unwrap()
}

#[test]
fn a_new_string_on_swiftshader_keeps_its_class() {
    let was = value(&base());
    assert!(was.get("gpu_class").is_none_or(Value::is_null));
    for key in [
        "gpu.unmasked_renderer",
        "gpu.webgl.params.UNMASKED_RENDERER_WEBGL",
        "gpu.webgl2.params.UNMASKED_RENDERER_WEBGL",
    ] {
        let text = set(&base(), key, MINE);
        let mut now = value(&text);
        assert_eq!(now["gpu_class"], json!({"name": "swiftshader", "backend": "cpu"}), "{key}");
        assert_eq!(now["gpu"]["unmasked_renderer"], MINE, "{key}");
        // Записанный класс остаётся при следующих правках.
        assert_eq!(value(&set(&text, key, "Mine"))["gpu_class"], now["gpu_class"], "{key}");
        // Кроме строки и класса не изменилось ничего.
        now["gpu"] = was["gpu"].clone();
        now.as_object_mut().unwrap().remove("gpu_class");
        let mut was = was.clone();
        was.as_object_mut().unwrap().remove("gpu_class");
        assert_eq!(now, was, "{key}");
    }
}

#[test]
fn other_edits_and_other_cards_get_no_class() {
    for (key, v) in [("navigator.device_memory", "8"), ("gpu.unmasked_vendor", "Mine")] {
        assert!(!set(&base(), key, v).contains("gpu_class"), "{key}");
    }
    assert!(!set(CARD, "gpu.unmasked_renderer", MINE).contains("gpu_class"));
}

#[test]
fn a_class_of_the_profile_is_not_replaced() {
    let text = set(&base(), "gpu_class", r#"{"name":"nvidia-graphite","backend":"graphite"}"#);
    assert_eq!(value(&set(&text, "gpu.unmasked_renderer", MINE))["gpu_class"]["name"], "nvidia-graphite");
}

#[test]
fn a_catalog_card_replaces_the_class() {
    let text = set(&base(), "gpu.unmasked_renderer", MINE);
    let v = value(&edit::set_gpu(&text, "nvidia-rtx-4060").unwrap());
    assert_eq!(v["gpu_class"]["name"], "nvidia-graphite");
}
