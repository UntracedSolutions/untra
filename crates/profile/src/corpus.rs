//! Прогон корпуса: пример должен проходить, испорченные профили — отклоняться своим правилом.
//! Манифест `tests/fixtures/manifest.json` связывает файл с ожидаемым правилом.

use crate::{Host, validate};
use serde::Deserialize;
use std::path::Path;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub example: String,
    pub cases: Vec<Case>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Case {
    pub file: String,
    /// Идентификатор правила, которое одно должно сработать; несколько через `+` (например `load+schema`).
    pub rule: String,
    /// Архитектура «машины» для правила `arch-host`; без неё правило не проверяется.
    pub host_arch: Option<String>,
}

/// Проверяет корпус от корня крейта; возвращает строки-проблемы (пусто — всё в порядке).
pub fn run(crate_dir: &Path) -> Vec<String> {
    let mut problems = Vec::new();
    let read = |p: &Path| std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()));
    let manifest: Manifest = match read(&crate_dir.join("tests/fixtures/manifest.json"))
        .and_then(|t| serde_json::from_str(&t).map_err(|e| format!("manifest.json: {e}")))
    {
        Ok(m) => m,
        Err(e) => return vec![e],
    };
    match read(&crate_dir.join(&manifest.example)) {
        Err(e) => problems.push(e),
        Ok(t) => {
            for v in validate(&t, None).violations {
                problems.push(format!(
                    "example {}: [{}] {}",
                    manifest.example, v.rule, v.message
                ));
            }
        }
    }
    for c in &manifest.cases {
        let text = match read(&crate_dir.join(&c.file)) {
            Ok(t) => t,
            Err(e) => {
                problems.push(e);
                continue;
            }
        };
        let host = c
            .host_arch
            .as_deref()
            .and_then(crate::rules::arch_from_str)
            .map(|arch| Host {
                arch,
                allow_arch_mismatch: false,
            });
        let mut rules: Vec<String> = validate(&text, host)
            .violations
            .into_iter()
            .map(|v| v.rule)
            .collect();
        rules.sort();
        rules.dedup();
        let mut want: Vec<String> = c.rule.split('+').map(str::to_string).collect();
        want.sort();
        if rules != want {
            problems.push(format!(
                "{}: expected rule [{}], fired {:?}",
                c.file, c.rule, rules
            ));
        }
    }
    problems
}
