//! `untra profile set <файл> gpu.custom={…}`: выбор модели, отказы и `show`.

use std::process::{Command, Output};

const CARD: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-chrome157.json");

fn untra(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_untra")).args(args).output().unwrap()
}

fn copy() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("my.json");
    std::fs::copy(CARD, &path).unwrap();
    let path = path.to_str().unwrap().to_string();
    (dir, path)
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn custom(based_on: Option<&str>) -> String {
    let based_on = based_on.map(|id| format!(r#","based_on":"{id}""#)).unwrap_or_default();
    format!(r#"gpu.custom={{"unmasked_vendor":"Google Inc. (Intel)","unmasked_renderer":"Intel UHD Graphics 770 Mine"{based_on}}}"#)
}

fn get(file: &str, field: &str) -> String {
    text(&untra(&["profile", "get", file, field]).stdout).trim().trim_matches('"').to_string()
}

#[test]
fn set_names_the_model_and_what_is_not_verified() {
    for (based_on, chosen) in [(None, "(nearest)"), (Some("intel-uhd-770"), "(given)")] {
        let (_dir, file) = copy();
        let o = untra(&["profile", "set", &file, &custom(based_on)]);
        let err = text(&o.stderr);
        assert_eq!(o.status.code(), Some(0), "{err}");
        let mut lines = err.lines();
        let first = lines.next().unwrap();
        assert!(first.starts_with("untra: gpu: based on intel-uhd-770") && first.ends_with(chosen), "{err}");
        let second = lines.next().unwrap();
        assert!(second.contains("there is no capture") && second.contains("gpu.webgl"), "{err}");
        assert_eq!(get(&file, "gpu.webgl.params.UNMASKED_RENDERER_WEBGL"), "Intel UHD Graphics 770 Mine");

        let shown = text(&untra(&["profile", "show", &file]).stdout);
        let card: Vec<&str> = shown.lines().filter(|l| l.starts_with("card ")).collect();
        assert_eq!(card.len(), 2, "{shown}");
        assert!(card[0].contains("custom: the strings are yours") && card[0].contains(&get(&file, "gpu_class.name")), "{shown}");
    }
}

#[test]
fn a_field_of_the_same_command_wins() {
    let (_dir, file) = copy();
    let o = untra(&["profile", "set", &file, "gpu.unmasked_vendor=Mine", &custom(Some("intel-uhd-770"))]);
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    assert_eq!(get(&file, "gpu.unmasked_vendor"), "Mine");
}

#[test]
fn refusals_leave_the_file_as_it_was() {
    let (_dir, file) = copy();
    let before = std::fs::read(&file).unwrap();
    let card = custom(Some("nope"));
    for (args, code) in [
        (vec!["gpu.custom={}"], 1),
        (vec![card.as_str()], 1),
        (vec!["gpu=nvidia-rtx-4060", card.as_str()], 2),
        (vec!["meta.gpu_custom.based_on=nvidia-rtx-4060"], 2),
    ] {
        let mut all = vec!["profile", "set", file.as_str()];
        all.extend(&args);
        let o = untra(&all);
        assert_eq!(o.status.code(), Some(code), "{args:?}: {}", text(&o.stderr));
        assert_eq!(std::fs::read(&file).unwrap(), before, "{args:?}");
    }
}

#[test]
fn show_of_a_catalog_card_has_no_card_lines() {
    assert!(!text(&untra(&["profile", "show", CARD]).stdout).lines().any(|l| l.starts_with("card ")));
}
