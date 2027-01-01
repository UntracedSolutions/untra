//! `untra profile new` и `untra profile set <файл> gpu=<id>`: обёртка над `untra_profile::gen`.

use std::process::{Command, Output};
use untra_profile::r#gen::{GpuChoice, Opts, generate, to_text};
use untra_profile::short::ShortFile;

fn untra(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_untra"))
        .args(args)
        .output()
        .unwrap()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn lint(f: &str) -> String {
    String::from_utf8_lossy(&untra(&["profile", "lint", f]).stdout).into_owned()
}

#[test]
fn same_seed_same_bytes_and_library_hash() {
    let a = untra(&["profile", "new", "--seed", "42", "--gpu", "nvidia"]);
    let b = untra(&["profile", "new", "--seed", "42", "--gpu", "nvidia"]);
    assert_eq!(a.status.code(), Some(0), "{}", err(&a));
    assert_eq!(a.stdout, b.stdout);
    // побайтно то, что даёт библиотека (её хеши зёрен закреплены тестом крейта profile)
    let o = Opts {
        seed: 42,
        gpu: GpuChoice::Nvidia,
        lang: None,
        tz: None,
        screen: None,
        class: None,
    };
    let p = generate(&o).unwrap();
    assert_eq!(
        a.stdout,
        ShortFile::of(&p).unwrap().to_text().unwrap().into_bytes()
    );
    assert!(a.stdout.len() < 3072, "{}", a.stdout.len());
    assert!(a.stdout.ends_with(b"}\n"));
    assert!(
        err(&a).is_empty(),
        "с --seed зерно не печатается: {}",
        err(&a)
    );
}

#[test]
fn no_seed_prints_os_seed_that_reproduces() {
    let a = untra(&["profile", "new", "--gpu", "nvidia"]);
    assert_eq!(a.status.code(), Some(0), "{}", err(&a));
    let e = err(&a);
    let seed = e
        .split("--seed ")
        .nth(1)
        .and_then(|s| s.split(')').next())
        .unwrap_or_else(|| panic!("{e}"));
    let b = untra(&["profile", "new", "--gpu", "nvidia", "--seed", seed]);
    assert_eq!(a.stdout, b.stdout);
}

#[test]
fn intel_gen12lp_derived_passes_check() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("intel.json");
    let f = f.to_str().unwrap();
    let o = untra(&["profile", "new", "--seed", "1", "--gpu", "intel", "-o", f]);
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    assert!(lint(f).ends_with(": notes 0\n"), "{}", lint(f));
    let e = untra(&["profile", "expand", f]);
    assert_eq!(e.status.code(), Some(0), "{}", err(&e));
    let text = String::from_utf8_lossy(&e.stdout);
    assert!(text.contains("\"gen-12lp\""), "{text}");
}

#[test]
fn amd_from_snapshot_passes_check() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("amd.json");
    let f = f.to_str().unwrap();
    let o = untra(&["profile", "new", "--seed", "1", "--gpu", "amd", "-o", f]);
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    assert!(lint(f).ends_with(": notes 0\n"), "{}", lint(f));
}

#[test]
fn bad_flags_are_usage_errors() {
    for args in [
        &["profile", "new", "--gpu", "voodoo"][..],
        &["profile", "new", "--seed", "x"],
        &["profile", "new", "--screen", "big"],
        &["profile", "new", "--nope", "1"],
        &["profile", "new", "--seed"],
    ] {
        let o = untra(args);
        assert_eq!(o.status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn output_file_passes_check() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("gen.json");
    let f = f.to_str().unwrap();
    let o = untra(&[
        "profile",
        "new",
        "--seed",
        "7",
        "--gpu",
        "nvidia",
        "--lang",
        "ru-RU,ru",
        "--tz",
        "Europe/Berlin",
        "--screen",
        "2560x1440",
        "--class",
        "desktop",
        "-o",
        f,
    ]);
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    assert!(o.stdout.is_empty());
    let stdout = untra(&[
        "profile",
        "new",
        "--seed",
        "7",
        "--gpu",
        "nvidia",
        "--lang",
        "ru-RU,ru",
        "--tz",
        "Europe/Berlin",
        "--screen",
        "2560x1440",
        "--class",
        "desktop",
    ]);
    assert_eq!(std::fs::read(f).unwrap(), stdout.stdout);
    let c = untra(&["profile", "check", f]);
    assert_eq!(
        c.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&c.stdout)
    );
}

#[test]
fn set_gpu_inside_vendor_and_incompatible() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("gen.json");
    let f = f.to_str().unwrap();
    assert_eq!(
        untra(&[
            "profile", "new", "--seed", "1", "--gpu", "nvidia", "--class", "desktop", "-o", f
        ])
        .status
        .code(),
        Some(0)
    );
    let ok = untra(&["profile", "set", f, "gpu=nvidia-rtx-3060"]);
    assert_eq!(ok.status.code(), Some(0), "{}", err(&ok));
    assert!(String::from_utf8_lossy(&untra(&["profile", "show", f]).stdout).contains("RTX 3060"));
    assert_eq!(untra(&["profile", "check", f]).status.code(), Some(0));
    // неизвестный id: список допустимых id каталога, без карт, снимка которых нет
    let bad = untra(&["profile", "set", f, "gpu=nvidia-gt-710"]);
    assert_eq!(bad.status.code(), Some(1));
    assert!(
        ["nvidia-rtx-4090", "amd-rx-6600"].iter().all(|id| err(&bad).contains(id)) && !err(&bad).contains("intel-arc-a770"),
        "{}",
        err(&bad)
    );
    // ноутбучная модель при экране настольного класса — совет gpu-machine
    let inc = untra(&["profile", "set", f, "gpu=nvidia-rtx-4060-laptop"]);
    assert_eq!(inc.status.code(), Some(0), "{}", err(&inc));
    assert!(lint(f).contains("[gpu-machine]"), "{}", lint(f));
}

#[test]
fn profile_set_refuses_intel_outside_gen12lp() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("intel.json");
    let f = f.to_str().unwrap();
    let o = untra(&["profile", "new", "--seed", "1", "--gpu", "intel", "-o", f]);
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    let before = std::fs::read(f).unwrap();
    let bad = untra(&["profile", "set", f, "gpu=intel-uhd-620"]);
    assert_ne!(bad.status.code(), Some(0));
    assert!(err(&bad).contains("Gen12 LP"), "{}", err(&bad));
    assert_eq!(std::fs::read(f).unwrap(), before, "файл не изменён");
}

/// `expand` — все значения полным файлом; он читается как прежние полные файлы и правится на месте.
#[test]
fn expand_gives_the_full_file_with_the_same_hash() {
    let dir = tempfile::tempdir().unwrap();
    let path = |n: &str| dir.path().join(n).to_str().unwrap().to_string();
    let (short, full) = (path("short.json"), path("full.json"));
    assert_eq!(untra(&["profile", "new", "--seed", "9", "-o", &short]).status.code(), Some(0));
    let o = untra(&["profile", "expand", &short, "-o", &full]);
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    let opts = Opts { seed: 9, gpu: GpuChoice::Any, lang: None, tz: None, screen: None, class: None };
    let want = to_text(&generate(&opts).unwrap()).unwrap();
    assert_eq!(std::fs::read_to_string(&full).unwrap(), want);

    for f in [&short, &full] {
        let o = untra(&["profile", "set", f, "locale.timezone=Asia/Tokyo"]);
        assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    }
    let hash = |f: &str| {
        let o = untra(&["profile", "check", f]);
        assert_eq!(o.status.code(), Some(0), "{}", err(&o));
        String::from_utf8_lossy(&o.stdout).split("sha256 ").nth(1).unwrap().to_string()
    };
    assert_eq!(hash(&short), hash(&full));
    let short = std::fs::read_to_string(&short).unwrap();
    assert!(short.contains("\"locale.timezone\": \"Asia/Tokyo\"") && short.len() < 3072, "{short}");
    assert!(std::fs::read_to_string(&full).unwrap().len() > 50_000);
}

/// Файл другой версии каталога: ошибка с номерами, файл не меняется ни чтением, ни правкой.
#[test]
fn profile_of_an_unknown_catalog_is_refused_and_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("p.json");
    let new = untra(&["profile", "new", "--seed", "9"]);
    let text = String::from_utf8(new.stdout).unwrap();
    let ours = serde_json::from_str::<serde_json::Value>(&text).unwrap()["catalog"].as_u64().unwrap();
    assert_ne!(ours, 7);
    let text = text.replacen(&format!("\"catalog\": {ours},"), "\"catalog\": 7,", 1);
    assert_eq!(serde_json::from_str::<serde_json::Value>(&text).unwrap()["catalog"], 7);
    std::fs::write(&f, &text).unwrap();
    let f = f.to_str().unwrap();
    for args in [
        &["profile", "check", f][..],
        &["profile", "show", f],
        &["profile", "expand", f],
        &["profile", "set", f, "locale.timezone=Asia/Tokyo"],
        &["run", "about:blank", "--profile", f],
    ] {
        let o = untra(args);
        assert_ne!(o.status.code(), Some(0), "{args:?}");
        let out = String::from_utf8_lossy(&o.stdout).into_owned() + &err(&o);
        assert!(out.contains("catalog 7 is not in this program"), "{args:?}: {out}");
    }
    assert_eq!(std::fs::read_to_string(f).unwrap(), text);
}

/// Одновременные `profile set` не теряют правок друг друга; прежний файл не дописывается поверх.
#[test]
fn concurrent_sets_keep_every_edit() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("p.json");
    let path = f.to_str().unwrap();
    assert_eq!(untra(&["profile", "new", "--seed", "42", "--gpu", "nvidia", "-o", path]).status.code(), Some(0));
    let (before, old) = (std::fs::read_to_string(&f).unwrap(), dir.path().join("old.json"));
    std::fs::hard_link(&f, &old).unwrap();
    let pairs = [
        "connection.rtt_raw_ms=75",
        "locale.timezone=Asia/Tokyo",
        "screen.window.screen_x=4",
        "screen.window.screen_y=5",
        "fonts.families=-Calibri",
        "gpu=nvidia-rtx-3060",
    ];
    std::thread::scope(|s| {
        for pair in pairs {
            s.spawn(move || {
                let o = untra(&["profile", "set", path, pair]);
                assert_eq!(o.status.code(), Some(0), "{pair}: {}", err(&o));
            });
        }
    });
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
    for pair in pairs {
        assert!(v["edits"].get(pair.split('=').next().unwrap()).is_some(), "{pair}: {}", v["edits"]);
    }
    assert_eq!(std::fs::read_to_string(&old).unwrap(), before);
}

/// Целые в правках дробных полей не мешают сменить GPU — одной командой и отдельными, как в полном файле.
#[test]
fn gpu_after_integer_edits_equals_the_full_file() {
    let dir = tempfile::tempdir().unwrap();
    let pairs = ["navigator.device_memory=16", "screen.refresh_rate=144", "gpu=nvidia-rtx-3060"];
    let made = |name: &str, full: bool, sets: &[&[&str]]| {
        let f = dir.path().join(name);
        let path = f.to_str().unwrap();
        assert_eq!(untra(&["profile", "new", "--seed", "42", "--gpu", "nvidia", "-o", path]).status.code(), Some(0));
        if full {
            let o = untra(&["profile", "expand", path]);
            assert_eq!(o.status.code(), Some(0), "{}", err(&o));
            std::fs::write(&f, o.stdout).unwrap();
        }
        for set in sets {
            let o = untra(&[&["profile", "set", path], *set].concat());
            assert_eq!(o.status.code(), Some(0), "{name} {set:?}: {}", err(&o));
        }
        untra_profile::load(&std::fs::read_to_string(&f).unwrap()).unwrap().hash()
    };
    let want = made("full.json", true, &[&pairs]);
    assert_eq!(made("once.json", false, &[&pairs]), want);
    assert_eq!(made("apart.json", false, &[&pairs[..1], &pairs[1..2], &pairs[2..]]), want);
}
