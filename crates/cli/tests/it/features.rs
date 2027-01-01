#![forbid(unsafe_code)]
//! `untra features`: ворота признаков — одна строка JSON в stdout, код 0.

use std::process::Command;

#[test]
fn features_prints_gates_json() {
    let out = Command::new(env!("CARGO_BIN_EXE_untra")).arg("features").output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8(out.stdout).unwrap();
    let line = text.strip_suffix('\n').expect("перевод строки в конце");
    assert!(!line.contains('\n'));
    let v: serde_json::Value = serde_json::from_str(line).unwrap();
    assert!(v["platform"].is_string());
    let fs = v["features"].as_object().expect("features — объект");
    assert!(!fs.is_empty());
    for f in fs.values() {
        assert!(f["source"].is_boolean() || f["source"].is_null());
        assert!(f["items"].as_array().is_some_and(|a| !a.is_empty()));
    }

    let bad = Command::new(env!("CARGO_BIN_EXE_untra")).args(["features", "x"]).output().unwrap();
    assert_eq!(bad.status.code(), Some(2));
}
