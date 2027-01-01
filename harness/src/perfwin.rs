//! `./x perf chrome --windows [untra.exe] [chrome.exe] [--runs N] [--cold N]`: тот же замер C, что и `perf chrome`,
//! но untra.exe против Chrome for Testing Windows x64. Измеряет Windows-python (`perfwin/perfwin.py`,
//! только stdlib, вызывается из WSL через interop): запуск, выход, загрузка, CPU и память
//! (private working set и working set по дереву процессов) снимаются средствами Windows, без установки.
//! Строки и json отчёта строит общий `perfchrome::report`; результат — `perf/chrome-windows.json`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;

use serde_json::{Value, json};

use crate::collect;
use crate::perfchrome::{self, Meta, PAGES, Run};
use crate::{Out, root, target_dir};

const DEFAULT_UNTRA: &str = "/mnt/e/untra-transfer/win/untra.exe";
const DEFAULT_CHROME: &str = "/mnt/e/untra-transfer/cft-win64/chrome-win64/chrome.exe";
/// Страницы кладутся на диск Windows: Windows-python читает их без \\wsl.localhost.
const PAGES_DIR: &str = "/mnt/d/untra-win/tmp/perf-pages";

/// Разбор аргументов после `--windows`: (untra.exe, chrome.exe, число прогонов, число холодных запусков).
fn parse_args(args: &[String]) -> Result<(String, String, usize, usize), String> {
    let mut paths = Vec::new();
    let (mut runs, mut cold) = (15usize, 0usize);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--runs" || a == "--cold" {
            let n: usize = it
                .next()
                .and_then(|v| v.parse().ok())
                .filter(|n| *n >= 1)
                .ok_or(format!("{a} N: нужно целое не меньше 1"))?;
            *(if a == "--runs" { &mut runs } else { &mut cold }) = n;
        } else {
            paths.push(a.clone());
        }
    }
    if paths.len() > 2 {
        return Err("использование: perf chrome --windows [untra.exe] [chrome.exe] [--runs N] [--cold N]".into());
    }
    let untra = paths.first().cloned().unwrap_or_else(|| DEFAULT_UNTRA.into());
    let chrome = paths.get(1).cloned().unwrap_or_else(|| DEFAULT_CHROME.into());
    Ok((untra, chrome, runs, cold))
}

/// Строка о холодном запуске: числа — только если `perfwin.py` подтвердил вытеснение, иначе причина.
fn cold_line(cold: &Value) -> Result<String, String> {
    if cold.is_null() {
        return Ok("холодный запуск: не измерялся (--cold N), столбцы «запуск» — тёплый кеш файлов".into());
    }
    if let Some(e) = cold["error"].as_str() {
        return Ok(format!("холодный запуск: не измерен — {e}"));
    }
    let side = |k: &str| -> Result<String, String> {
        let v: Option<Vec<f64>> = cold[k].as_array().map(|a| a.iter().filter_map(Value::as_f64).collect());
        let v = v.filter(|v| !v.is_empty()).ok_or(format!("холодный запуск: нет {k}"))?;
        let faults = &cold["hard_faults"][k];
        Ok(format!(
            "{k} {:.1} / {:.1} мс (жёстких сбоев страниц {} против {} в тёплом)",
            perfchrome::median(v.clone()),
            perfchrome::percentile(v, 0.9),
            faults[0],
            faults[1]
        ))
    };
    Ok(format!(
        "холодный запуск (медиана / p90; из кеша вытеснены файлы поставки, системные DLL и шрифты тёплые): {}; {}",
        side("untra")?,
        side("chrome")?
    ))
}

fn wslpath(flag: &str, p: &str) -> Result<String, String> {
    let o = Command::new("wslpath").arg(flag).arg(p).output().map_err(|e| format!("wslpath: {e}"))?;
    if !o.status.success() {
        return Err(format!("wslpath {flag} {p}: код {:?}", o.status.code()));
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// Версия Chrome по файлу `<версия>.manifest` рядом с chrome.exe (так лежит Chrome for Testing).
fn chrome_version(dir: &Path) -> Option<String> {
    std::fs::read_dir(dir).ok()?.flatten().find_map(|e| {
        let n = e.file_name().to_string_lossy().to_string();
        n.strip_suffix(".manifest").map(str::to_string).filter(|v| v.starts_with(|c: char| c.is_ascii_digit()))
    })
}

/// Размер поставки untra: exe и, если рядом лежит `untra.dll`, она тоже.
fn supply_bytes(exe: &Path) -> Result<u64, String> {
    let len = |p: &Path| std::fs::metadata(p).map(|m| m.len()).map_err(|e| format!("{}: {e}", p.display()));
    let dll = exe.with_file_name("untra.dll");
    let has_dll = dll.try_exists().map_err(|e| format!("{}: {e}", dll.display()))?;
    Ok(len(exe)? + if has_dll { len(&dll)? } else { 0 })
}

pub fn gate(out: &mut Out, args: &[String]) -> bool {
    match run(out, args) {
        Ok(ok) => ok,
        Err(e) => {
            out.line(format!("perf chrome --windows: {e}"));
            false
        }
    }
}

fn run(out: &mut Out, args: &[String]) -> Result<bool, String> {
    let (untra_arg, chrome_arg, runs, cold) = parse_args(args)?;
    let to_unix = |p: &str| if p.contains('\\') { wslpath("-u", p) } else { Ok(p.to_string()) };
    let (untra_u, chrome_u) = (PathBuf::from(to_unix(&untra_arg)?), PathBuf::from(to_unix(&chrome_arg)?));
    let c = collect::cfg()?;
    let chrome_dir = chrome_u.parent().ok_or("нет каталога Chrome")?;
    let version = chrome_version(chrome_dir).ok_or("рядом с chrome.exe нет <версия>.manifest: версия Chrome неизвестна")?;
    let allowed = to_unix(DEFAULT_CHROME)?;
    if !chrome_u.to_string_lossy().eq_ignore_ascii_case(&allowed) {
        return Err(format!("разрешён только {DEFAULT_CHROME} (Chrome for Testing), получено {}", chrome_u.display()));
    }
    if !version.starts_with("157.") {
        return Err(format!("нужен Chrome 157.*, найден {version}"));
    }
    if version != c.version {
        return Err(format!("Chrome {version} не совпадает с versions.toml ({}): для замера нужна та же версия", c.version));
    }
    let untra_size = supply_bytes(&untra_u)?;
    if !chrome_u.is_file() {
        return Err(format!("нет {}", chrome_u.display()));
    }
    let chrome_size = perfchrome::dir_bytes(chrome_dir);
    let pages = perfchrome::write_pages(Path::new(PAGES_DIR))?;
    let script = wslpath("-w", &root().join("harness/perfwin/perfwin.py").to_string_lossy())?;
    let res_json = Path::new(PAGES_DIR).join("result.json");
    let _ = std::fs::remove_file(&res_json);
    let log = target_dir().join("perf-windows.log");
    std::fs::create_dir_all(target_dir()).map_err(|e| format!("{}: {e}", target_dir().display()))?;
    let errf = std::fs::File::create(&log).map_err(|e| format!("{}: {e}", log.display()))?;
    let cold_args = if cold > 0 { vec!["--cold".to_string(), cold.to_string()] } else { Vec::new() };
    let status = Command::new("python.exe")
        .arg("-I")
        .arg(&script)
        .arg(wslpath("-w", &untra_u.to_string_lossy())?)
        .arg(wslpath("-w", &chrome_u.to_string_lossy())?)
        .arg(wslpath("-w", &pages.to_string_lossy())?)
        .arg(runs.to_string())
        .arg(wslpath("-w", &res_json.to_string_lossy())?)
        .args(cold_args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(errf)
        .status()
        .map_err(|e| format!("python.exe: {e}"))?;
    if status.code() == Some(2) {
        perfchrome::REFUSED.store(true, Ordering::Relaxed);
    }
    if !status.success() {
        let tail = std::fs::read_to_string(&log).unwrap_or_default();
        for l in tail.lines().rev().take(8).collect::<Vec<_>>().into_iter().rev() {
            out.line(l.trim_end().to_string());
        }
        return Err(format!("замер на Windows не удался, код {:?} (лог {})", status.code(), log.display()));
    }
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(&res_json).map_err(|e| format!("результат: {e}"))?)
        .map_err(|e| format!("результат: {e}"))?;
    let runs_of = |page: &str, side: &str| -> Result<Vec<Run>, String> {
        doc["pages"][page][side]
            .as_array()
            .ok_or(format!("нет {page}/{side}"))?
            .iter()
            .map(|r| {
                let f = |k: &str| r[k].as_f64().ok_or(format!("{page}/{side}: нет {k}"));
                Ok(Run {
                    pss: f("pss")?,
                    rss: f("rss")?,
                    startup_ms: f("startup_ms")?,
                    exit_ms: f("exit_ms")?,
                    load_ms: f("load_ms")?,
                    cpu_ms: f("cpu_ms")?,
                })
            })
            .collect()
    };
    let mut results = Vec::new();
    for p in PAGES {
        results.push((p.to_string(), runs_of(p, "chrome")?, runs_of(p, "untra")?));
    }
    let meta = Meta {
        title: format!(
            "perf chrome --windows: untra.exe против Chrome for Testing {version} Windows x64 (headless=new), медиана из {runs}, ABAB"
        ),
        host: "windows-x64".into(),
        chrome_version: version,
        runs,
        untra_size,
        chrome_size,
        mem_keys: ("private_ws_bytes", "ws_bytes"),
        mem_head: "       privWS МБ      WS МБ        запуск мс (медиана)   запуск p90      выход мс      загрузка мс    CPU мс",
        note: "память: private working set (страницы без бита Shared) и working set, пик в окне простоя 400 мс, сумма по дереву процессов (у Chrome — все дочерние). запуск/выход/загрузка/CPU — как в Linux-замере (Browser.close → выход Chrome; CPU user+kernel). Отказ: загрузка CPU Windows > 50 %, loadavg1 WSL > половины ядер, свободно < 2 ГБ — код 2.",
        json_path: root().join("perf/chrome-windows.json"),
        extra: vec![
            ("untra_exe", json!(untra_arg)),
            ("cold_start", doc["cold"].clone()),
        ],
    };
    let line = cold_line(&doc["cold"])?;
    perfchrome::report(out, &meta, &results)?;
    out.line(line);
    Ok(cold_done(cold, &doc["cold"]))
}

/// Холодный запуск, который просили (`--cold N`), измерен; не просили — нечего и требовать.
fn cold_done(asked: usize, cold: &Value) -> bool {
    asked == 0 || (cold.is_object() && cold["error"].is_null())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn args_defaults_and_runs() {
        let (u, c, r, cold) = parse_args(&[]).unwrap();
        assert_eq!((u.as_str(), c.as_str(), r, cold), (DEFAULT_UNTRA, DEFAULT_CHROME, 15, 0));
        let (u, c, r, cold) = parse_args(&v(&["a.exe", "b.exe", "--runs", "3", "--cold", "5"])).unwrap();
        assert_eq!((u.as_str(), c.as_str(), r, cold), ("a.exe", "b.exe", 3, 5));
        assert!(parse_args(&v(&["--cold", "x"])).is_err());
        assert!(parse_args(&v(&["--runs", "0"])).is_err());
        assert!(parse_args(&v(&["a", "b", "c"])).is_err());
    }

    #[test]
    fn cold_numbers_only_when_confirmed() {
        assert!(cold_line(&Value::Null).unwrap().contains("не измерялся"));
        let e = cold_line(&json!({"error": "untra: вытеснение не подтверждено"})).unwrap();
        assert!(e.contains("не измерен — untra") && !e.contains("мс"), "{e}");
        let ok = json!({"untra": [30.0, 10.0, 20.0], "chrome": [100.0], "hard_faults": {"untra": [900, 2], "chrome": [5000, 7]}});
        let l = cold_line(&ok).unwrap();
        assert!(l.contains("untra 20.0 / ") && l.contains("900 против 2") && l.contains("chrome 100.0 / "), "{l}");
        assert!(cold_line(&json!({"untra": [1.0]})).is_err());
        assert!(cold_done(0, &Value::Null) && cold_done(3, &ok));
        assert!(!cold_done(3, &json!({"error": "x"})) && !cold_done(3, &Value::Null), "просили и не измерили");
    }

    #[test]
    fn supply_counts_dll_next_to_exe() {
        let dir = std::env::temp_dir().join(format!("untra-supply-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("untra.exe");
        assert!(supply_bytes(&exe).is_err());
        std::fs::write(&exe, [0; 10]).unwrap();
        assert_eq!(supply_bytes(&exe), Ok(10));
        std::fs::write(dir.join("untra.dll"), [0; 32]).unwrap();
        assert_eq!(supply_bytes(&exe), Ok(42));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
