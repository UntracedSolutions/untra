//! Постоянный кэш метаданных каталога шрифтов (`UNTRA_FONTS_CACHE_DIR`; пустая — кэш выключен): результат подбора на
//! кэше и без него совпадает, кэш устаревает по mtime, битый кэш игнорируется. Кэш читается
//! из окружения процесса, поэтому подбор выполняет дочерний запуск этого же тестового бинарника.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use untra_gfx::{FontQuery, Fonts};

const NAMES: [&str; 4] = ["KaTeX_Main", "Inter", "Fake", "Inter Variable"];

/// Дочерний режим: печатает результат подбора по каталогу из `UNTRA_PROBE_DIR`.
#[test]
fn probe_child() {
    let Some(dir) = std::env::var_os("UNTRA_PROBE_DIR") else { return };
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json")).unwrap();
    let mut settings = untra_profile::load(&text).unwrap().fonts;
    if std::env::var_os("UNTRA_PROBE_PLAIN").is_none() {
        settings.families.extend(NAMES.iter().map(|s| s.to_string()));
    }
    let fonts = Fonts::with_dir(&settings, Path::new(&dir)).unwrap();
    let mut out = String::new();
    for name in NAMES {
        for (weight, italic) in [(400, false), (700, false), (400, true)] {
            let fam = [name];
            let q = FontQuery { families: &fam, size_px: 16.0, weight, italic };
            match fonts.font(&q) {
                Some(f) => out += &format!("{name} {weight} {italic}: {} {:?}\n", f.family(), f.width("Hello, wörld").to_bits()),
                None => out += &format!("{name} {weight} {italic}: -\n"),
            }
        }
    }
    // Второй набор в том же процессе: предупреждение уже было, повторов нет.
    let _ = Fonts::with_dir(&settings, Path::new(&dir));
    std::fs::write(std::env::var_os("UNTRA_PROBE_OUT").unwrap(), out).unwrap();
}

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("untra-fontcache-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn probe(dir: &Path, cache: Option<&Path>) -> String {
    probe_err(dir, cache).0
}

/// Результат подбора и stderr дочернего запуска.
fn probe_err(dir: &Path, cache: Option<&Path>) -> (String, String) {
    let out = dir.with_extension("probe.txt");
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["fontindex_cache::probe_child", "--exact", "--nocapture", "--test-threads=1"])
        .env("UNTRA_PROBE_DIR", dir)
        .env("UNTRA_PROBE_OUT", &out)
        .env("UNTRA_FONTS_CACHE_DIR", cache.unwrap_or(Path::new("")));
    let o = cmd.output().unwrap();
    assert!(o.status.success());
    (std::fs::read_to_string(out).unwrap(), String::from_utf8_lossy(&o.stderr).into_owned())
}

fn fonts_dir(name: &str) -> PathBuf {
    let dir = temp(name);
    let data = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/webfont");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::copy(format!("{data}/KaTeX_Main-Regular.ttf"), dir.join("sub/Main.ttf")).unwrap();
    std::fs::copy(format!("{data}/Inter-VF.subset.ttf"), dir.join("Inter.ttf")).unwrap();
    dir
}

fn cache_file(cache: &Path) -> PathBuf {
    let mut it = std::fs::read_dir(cache).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "txt"));
    let f = it.next().expect("файл кэша");
    assert!(it.next().is_none());
    f
}

#[test]
fn cached_index_equals_scanned() {
    let dir = fonts_dir("eq");
    let cache = temp("eq-cache");
    let plain = probe(&dir, None);
    assert!(plain.contains("KaTeX_Main"), "{plain}");
    assert!(!cache.join("x").exists());
    let cold = probe(&dir, Some(&cache));
    let text = std::fs::read_to_string(cache_file(&cache)).unwrap();
    assert!(text.starts_with("untra-fonts-index\t3\n"), "{text}");
    let warm = probe(&dir, Some(&cache));
    assert_eq!(plain, cold);
    assert_eq!(plain, warm);
    assert_eq!(text, std::fs::read_to_string(cache_file(&cache)).unwrap(), "тёплый запуск не переписывает кэш");
}

#[test]
fn cache_goes_stale_by_mtime_and_size() {
    let dir = fonts_dir("stale");
    let cache = temp("stale-cache");
    let plain = probe(&dir, Some(&cache));
    // Подмена имени в кэше при тех же размере и mtime: кэш действительно читается.
    let file = cache_file(&cache);
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("KaTeX_Main"));
    std::fs::write(&file, text.replace("KaTeX_Main", "Fake")).unwrap();
    let tampered = probe(&dir, Some(&cache));
    assert_ne!(tampered, plain);
    assert!(tampered.contains("Fake 400 false: Fake"), "{tampered}");
    // mtime файла изменился — запись устарела и берётся из файла.
    let main = dir.join("sub/Main.ttf");
    let f = std::fs::OpenOptions::new().write(true).open(&main).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(3600)).unwrap();
    drop(f);
    assert_eq!(probe(&dir, Some(&cache)), plain);
    // Размер изменился (подмена файла другим шрифтом) — подбор видит новый файл.
    std::fs::copy(dir.join("Inter.ttf"), &main).unwrap();
    let replaced = probe(&dir, Some(&cache));
    assert_eq!(replaced, probe(&dir, None));
    assert!(replaced.contains("KaTeX_Main 400 false: -"), "{replaced}");
}

#[test]
fn corrupt_cache_is_ignored() {
    let dir = fonts_dir("bad");
    let cache = temp("bad-cache");
    let plain = probe(&dir, None);
    probe(&dir, Some(&cache));
    let file = cache_file(&cache);
    let good = std::fs::read_to_string(&file).unwrap();
    let swapped = good.replace("\tE\t", "\tZ\t");
    let garbage: [&[u8]; 6] = [b"", b"\xff\xfe\x00", b"untra-fonts-index\t3\n", b"mess", &good.as_bytes()[..good.len() / 2], swapped.as_bytes()];
    for g in garbage {
        std::fs::write(&file, g).unwrap();
        assert_eq!(probe(&dir, Some(&cache)), plain);
    }
    // Нечисловое поле в середине.
    std::fs::write(&file, good.replacen("\t400\t", "\tx\t", 1)).unwrap();
    assert_eq!(probe(&dir, Some(&cache)), plain);
    // Каталог кэша — файл: записать нельзя, это не ошибка.
    let blocked = temp("bad-block").join("f");
    std::fs::write(&blocked, "x").unwrap();
    assert_eq!(probe(&dir, Some(&blocked)), plain);
}

/// Кэш v1 сборки Skia без FreeType (Windows: `FontMgr::custom_empty` = `None`) — записи без граней
/// при верных штампах. Его надо игнорировать, иначе каталог остаётся «пустым» и после исправления сборки.
#[test]
fn v1_cache_with_empty_records_is_ignored() {
    let dir = fonts_dir("v1");
    let cache = temp("v1-cache");
    let plain = probe(&dir, None);
    probe(&dir, Some(&cache));
    let file = cache_file(&cache);
    let mut v1 = String::new();
    for line in std::fs::read_to_string(&file).unwrap().lines() {
        match line.split('\t').collect::<Vec<_>>().as_slice() {
            ["untra-fonts-index", _] => v1 += "untra-fonts-index\t1\n",
            ["F", path, size, mtime, _] => v1 += &format!("F\t{path}\t{size}\t{mtime}\t0\n"),
            ["E", ..] => {}
            _ => v1 += &format!("{line}\n"),
        }
    }
    std::fs::write(&file, v1).unwrap();
    assert_eq!(probe(&dir, Some(&cache)), plain);
}

#[test]
fn warns_once_when_no_profile_family_in_directory() {
    // Профиль из теста: семейства `NAMES` добавлены, «Fake» нет ни в одном каталоге; нужен каталог
    // без единого семейства профиля — только шрифт с чужим именем.
    let with = fonts_dir("warn-with");
    let (_, err) = probe_err(&with, None);
    assert!(!err.contains("untra: предупреждение:"), "{err}");

    let without = temp("warn-without");
    let data = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/webfont/KaTeX_Main-Regular.ttf");
    std::fs::copy(data, without.join("Main.ttf")).unwrap();
    let (_, err) = probe_err_without_names(&without);
    assert_eq!(err.matches("untra: предупреждение: ни одно семейство из fonts.families профиля не найдено в").count(), 1, "{err}");
    assert!(err.contains(&without.display().to_string()), "{err}");
}

fn probe_err_without_names(dir: &Path) -> (String, String) {
    let out = dir.with_extension("probe.txt");
    let o = Command::new(std::env::current_exe().unwrap())
        .args(["fontindex_cache::probe_child", "--exact", "--nocapture", "--test-threads=1"])
        .env("UNTRA_PROBE_DIR", dir)
        .env("UNTRA_PROBE_OUT", &out)
        .env("UNTRA_PROBE_PLAIN", "1")
        .env("UNTRA_FONTS_CACHE_DIR", "")
        .output()
        .unwrap();
    assert!(o.status.success());
    (String::new(), String::from_utf8_lossy(&o.stderr).into_owned())
}

#[test]
fn default_cache_dir_is_os_cache_dir() {
    let dir = fonts_dir("default");
    let home = temp("default-home");
    let run = |envs: &[(&str, &Path)]| {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["fontindex_cache::probe_child", "--exact", "--nocapture", "--test-threads=1"])
            .env("UNTRA_PROBE_DIR", &dir)
            .env("UNTRA_PROBE_OUT", dir.with_extension("probe.txt"))
            .env_remove("UNTRA_FONTS_CACHE_DIR")
            .env_remove("XDG_CACHE_HOME")
            .env_remove("LOCALAPPDATA");
        for (k, v) in envs {
            cmd.env(k, v);
        }
        assert!(cmd.output().unwrap().status.success());
    };
    let sub = "untra/fonts";
    if cfg!(target_os = "macos") {
        run(&[("HOME", &home)]);
        assert!(home.join("Library/Caches").join(sub).is_dir());
    } else if cfg!(windows) {
        run(&[("LOCALAPPDATA", &home)]);
        assert!(home.join(sub).is_dir());
    } else {
        run(&[("HOME", &home)]);
        assert!(home.join(".cache").join(sub).is_dir());
        let xdg = temp("default-xdg");
        run(&[("HOME", &home), ("XDG_CACHE_HOME", &xdg)]);
        assert!(xdg.join(sub).is_dir());
    }
}
