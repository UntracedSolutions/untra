//! Полевое состояние признаков Blink (ADR 023): вывод из эталона формы и сверка.
//!
//! Генератор привязок выдаёт «ворота признаков» (`untra features`): состояние признака по
//! исходникам Chromium и все места формы окна, зависящие только от него. Здесь по эталону живого
//! Chrome выводится состояние признака целиком; записываются только отличия от исходников.

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

use serde_json::{Map, Value, json};

use crate::collect::{cfg, pretty, ref_dir, sha_hex};
use crate::{Out, untra_bin};

const FILE: &str = "features.json";

/// Платформа Blink для каталога эталона ворот (ADR 044: `UNTRA_GATE_PLATFORM`).
fn host_platform() -> &'static str {
    let gate = crate::collect::gate_platform();
    match gate.split('-').next().unwrap_or_default() {
        "macos" => "Mac",
        "linux" => "Linux",
        "windows" => "Win",
        _ => std::env::consts::OS,
    }
}

fn gates() -> Result<Value, String> {
    let o = Command::new(untra_bin())
        .arg("features")
        .output()
        .map_err(|e| format!("запуск untra features: {e}"))?;
    if !o.status.success() {
        let err = String::from_utf8_lossy(&o.stderr);
        return Err(format!(
            "untra features: {}",
            err.lines().next().unwrap_or("код возврата не 0")
        ));
    }
    serde_json::from_slice(&o.stdout).map_err(|e| format!("ворота признаков не разбираются: {e}"))
}

struct Derived {
    doc: Value,
    /// Признаки, чьи места в эталоне есть лишь частично: записи не дают.
    mixed: Vec<String>,
    /// Полевое состояние совпало с исходниками.
    same: usize,
    /// Ни у одного места нет владельца в эталоне.
    no_evidence: usize,
}

fn derive(gates: &Value, keys: &BTreeMap<String, BTreeSet<String>>, want: &str) -> Result<Derived, String> {
    let platform = gates["platform"].as_str().ok_or("в воротах признаков нет platform")?;
    if platform != want {
        return Err(format!("ворота признаков для {platform}, а эталон — {want}"));
    }
    let feats = gates["features"]
        .as_object()
        .ok_or("в воротах признаков нет features")?;
    let mut entries = Map::new();
    let (mut mixed, mut same, mut no_evidence) = (Vec::new(), 0, 0);
    for (name, f) in feats {
        let items = f["items"]
            .as_array()
            .ok_or_else(|| format!("{name}: нет items"))?;
        let (mut present, mut total) = (0usize, 0usize);
        for it in items {
            let (Some(holder), Some(key)) = (it[0].as_str(), it[1].as_str()) else {
                return Err(format!("{name}: место не пара строк: {it}"));
            };
            // Владельца нет в эталоне (закрыт чем-то ещё) — место не свидетельство.
            let Some(ks) = keys.get(holder) else { continue };
            total += 1;
            if ks.contains(key) {
                present += 1;
            }
        }
        if total == 0 {
            no_evidence += 1;
            continue;
        }
        let field = if present == total {
            true
        } else if present == 0 {
            false
        } else {
            mixed.push(format!("{name}: в эталоне {present} мест из {total}"));
            continue;
        };
        if f["source"].as_bool() == Some(field) {
            same += 1;
        } else {
            // `source: null` — исходники не дали ответа: запись закрывает пробел выборки,
            // а не отличие поля от исходников.
            entries.insert(
                name.clone(),
                json!({"state": field, "source": f["source"], "present": present, "total": total}),
            );
        }
    }
    Ok(Derived {
        doc: json!({"platform": platform, "features": entries}),
        mixed,
        same,
        no_evidence,
    })
}

fn derived() -> Result<Derived, String> {
    // эталон Windows снимается с Linux (ADR 076): ворота его платформы — из `--all`, как при сверке
    let g = if crate::collect::collect_windows() {
        gates_all()?[host_platform()].clone()
    } else {
        gates()?
    };
    derive(&g, &crate::shape::reference_keys()?, host_platform())
}

/// Ворота признаков всех платформ эталона (`untra features --all`).
fn gates_all() -> Result<Value, String> {
    let o = Command::new(untra_bin())
        .args(["features", "--all"])
        .output()
        .map_err(|e| format!("запуск untra features --all: {e}"))?;
    if !o.status.success() {
        let err = String::from_utf8_lossy(&o.stderr);
        return Err(format!("untra features --all: {}", err.lines().next().unwrap_or("код возврата не 0")));
    }
    serde_json::from_slice(&o.stdout).map_err(|e| format!("ворота признаков не разбираются: {e}"))
}

/// Платформа Blink каталога эталона (`macos-…` → `Mac`; как `gates::platform_of_dir` генератора).
fn platform_of_dir(dir: &str) -> Option<&'static str> {
    [("macos-", "Mac"), ("linux-", "Linux"), ("windows-", "Win")]
        .iter()
        .find(|(p, _)| dir.starts_with(p))
        .map(|(_, n)| *n)
}

/// Сверка файла полевого состояния другой платформы: вывод заново по воротам её платформы и
/// её эталону формы — побайтно как у своей (ADR 023 п. 5).
fn verify_foreign(out: &mut Out, all: &Value, file: &std::path::Path) -> bool {
    let dir = file.parent().unwrap_or(file);
    let name = dir.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()).unwrap_or_default();
    let Some(platform) = platform_of_dir(name) else {
        out.line(format!("{}: каталог эталона неизвестной платформы", file.display()));
        return false;
    };
    let d = match crate::shape::reference_keys_in(dir).and_then(|k| derive(&all[platform], &k, platform)) {
        Ok(d) => d,
        Err(e) => {
            out.line(format!("{}: {e}", file.display()));
            return false;
        }
    };
    if std::fs::read_to_string(file).ok().as_deref() == Some(pretty(&d.doc).as_str()) {
        out.line(format!("{name}: полевое состояние сверено ({} записей)", d.doc["features"].as_object().map_or(0, Map::len)));
        true
    } else {
        out.line(format!("{}: не совпадает с выведенным заново по эталону {name} (ADR 023 п. 5)", file.display()));
        false
    }
}

fn summary(out: &mut Out, d: &Derived, list: bool) {
    let n = d.doc["features"].as_object().map_or(0, Map::len);
    let unknown = d.doc["features"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, e)| e["source"].is_null())
        .count();
    out.line(format!(
        "полевое состояние признаков: записей {n} (из них без данных исходников {unknown}), совпало с исходниками {}, смешанных {}, без свидетельств {}",
        d.same,
        d.mixed.len(),
        d.no_evidence
    ));
    if !list {
        return;
    }
    for (name, e) in d.doc["features"].as_object().into_iter().flatten() {
        out.line(format!(
            "  {name}: в поле {} ({} из {}){}",
            if e["state"] == json!(true) { "включён" } else { "выключен" },
            e["present"],
            e["total"],
            if e["source"].is_null() { " — нет данных исходников" } else { "" }
        ));
    }
    for m in d.mixed.iter().take(15) {
        out.line(format!("  смешанный — {m}"));
    }
}

/// `./x collect features [--verify]`.
pub fn collect(out: &mut Out, args: &[String]) -> bool {
    let d = match derived() {
        Ok(d) => d,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    summary(out, &d, true);
    if args.iter().any(|a| a == "--verify") {
        return same_as_recorded(out, &d);
    }
    let c = match cfg() {
        Ok(c) => c,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    let dir = ref_dir(&c.version);
    let Some(mut meta) = std::fs::read_to_string(dir.join("meta.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    else {
        out.line("нет meta.json: сначала ./x collect values");
        return false;
    };
    let text = pretty(&d.doc);
    meta["files"][FILE] = json!(sha_hex(text.as_bytes()));
    match std::fs::write(dir.join(FILE), &text)
        .and_then(|_| std::fs::write(dir.join("meta.json"), pretty(&meta)))
    {
        Ok(()) => {
            out.line(format!("записано {FILE}; пересобрать и проверить: ./x shape"));
            true
        }
        Err(e) => {
            out.line(format!("запись {FILE}: {e}"));
            false
        }
    }
}

fn same_as_recorded(out: &mut Out, d: &Derived) -> bool {
    let c = match cfg() {
        Ok(c) => c,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    let want = pretty(&d.doc);
    let empty = d.doc["features"].as_object().is_none_or(Map::is_empty);
    match std::fs::read_to_string(ref_dir(&c.version).join(FILE)) {
        Ok(t) if t == want => true,
        Ok(_) => {
            out.line(format!(
                "{FILE} не совпадает с выведенным заново: ./x collect features (ADR 023 п. 5)"
            ));
            false
        }
        Err(_) if empty => true,
        Err(_) => {
            out.line(format!("нет {FILE}: ./x collect features"));
            false
        }
    }
}

/// Файлы полевого состояния других платформ: сверяются по воротам своей платформы.
fn foreign_files() -> Vec<std::path::PathBuf> {
    let Ok(c) = cfg() else { return Vec::new() };
    let host = ref_dir(&c.version);
    let mut found = Vec::new();
    for e in std::fs::read_dir(crate::root().join("reference")).into_iter().flatten().flatten() {
        let f = e.path().join(format!("chrome-{}", c.version)).join(FILE);
        if f.is_file() && f.parent() != Some(host.as_path()) {
            found.push(f);
        }
    }
    found.sort();
    found
}

/// Часть `./x ratchet`: записанное полевое состояние воспроизводится инструментом.
pub fn ratchet(out: &mut Out) -> bool {
    let foreign = foreign_files();
    let mut foreign_ok = true;
    if !foreign.is_empty() {
        match gates_all() {
            Ok(all) => {
                for f in &foreign {
                    foreign_ok &= verify_foreign(out, &all, f);
                }
            }
            Err(e) => {
                out.line(e);
                foreign_ok = false;
            }
        }
    }
    match derived() {
        Ok(d) => {
            summary(out, &d, false);
            same_as_recorded(out, &d) && foreign_ok
        }
        Err(e) => {
            out.line(e);
            false
        }
    }
}
