//! Таблица возможностей Permissions Policy из
//! `services/network/public/cpp/permissions_policy/permissions_policy_features.json5`
//! (Chromium 157) — то, что генераторы Chromium раскладывают по
//! `permissions_policy_features_generated.cc` (умолчания) и `policy_helper.cc`
//! (карта имён `GetDefaultFeatureNameMap`, `DisabledByOriginTrial`):
//! `make_policy_helper.py` делит `depends_on` на признаки пробных версий (признак с
//! `origin_trial_feature_name` и все, что от него зависят по `depends_on`,
//! `make_runtime_features_utilities.origin_trials`) и обычные признаки Blink.

use crate::json5::Value;
use std::collections::{BTreeMap, BTreeSet};

/// `origin_trials`: признаки пробных версий и их зависимые (обход в глубину по `depends_on`).
fn origin_trials(runtime: &Value) -> BTreeSet<String> {
    let data = runtime.get("data").map(Value::as_arr).unwrap_or_default();
    let mut graph: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for f in data {
        let Some(name) = f.get("name").and_then(Value::as_str) else { continue };
        for d in f.get("depends_on").map(Value::as_arr).unwrap_or_default() {
            if let Some(d) = d.as_str() {
                graph.entry(d).or_default().push(name);
            }
        }
    }
    let mut set = BTreeSet::new();
    let mut stack: Vec<&str> = data
        .iter()
        .filter(|f| f.get("origin_trial_feature_name").is_some())
        .filter_map(|f| f.get("name").and_then(Value::as_str))
        .collect();
    while let Some(n) = stack.pop() {
        if set.insert(n.to_string()) {
            stack.extend(graph.get(n).into_iter().flatten().copied());
        }
    }
    set
}

fn strs(v: Option<&Value>) -> Result<Vec<String>, String> {
    v.map(Value::as_arr)
        .unwrap_or_default()
        .iter()
        .map(|d| d.as_str().map(String::from).ok_or_else(|| "ожидалась строка".to_string()))
        .collect()
}

/// Текст `&[PolicyFeature { … }, …]` в порядке json5 (`policy` — разобранный json5 возможностей,
/// `runtime` — `runtime_enabled_features.json5`).
pub fn emit(policy: &Value, runtime: &Value) -> Result<String, String> {
    let ot = origin_trials(runtime);
    let mut out = String::from("&[\n");
    let data = policy.get("data").map(Value::as_arr).unwrap_or_default();
    if data.is_empty() {
        return Err("нет data".into());
    }
    for f in data {
        let name = f.get("name").and_then(Value::as_str).ok_or("возможность без name")?;
        let policy_name = f
            .get("permissions_policy_name")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("{name}: нет permissions_policy_name"))?;
        let enable_for_all = match f.get("feature_default").and_then(Value::as_str).unwrap_or("EnableForSelf") {
            "EnableForAll" => true,
            "EnableForSelf" => false,
            d => return Err(format!("{name}: неизвестное feature_default {d}")),
        };
        let isolated_only = match f.get("visibility").and_then(Value::as_str).unwrap_or("All") {
            "All" => false,
            "IsolatedContext" => true,
            v => return Err(format!("{name}: неизвестная visibility {v}")),
        };
        // Умолчания за `base::Feature` (`default_value_behind_flag`) здесь не вычисляются:
        // в 157 их нет, появятся — генератор должен научиться, а не молча пропустить.
        if !f.get("default_value_behind_flag").map(Value::as_arr).unwrap_or_default().is_empty() {
            return Err(format!("{name}: default_value_behind_flag не поддержан"));
        }
        // `default_value_behind_switch` — ключи командной строки; у Chrome их нет, умолчание —
        // `feature_default`.
        let (trial, plain): (Vec<String>, Vec<String>) =
            strs(f.get("depends_on")).map_err(|e| format!("{name}: depends_on: {e}"))?.into_iter().partition(|d| ot.contains(d));
        out.push_str(&format!(
            "    crate::PolicyFeature {{ name: {policy_name:?}, enable_for_all: {enable_for_all}, isolated_only: {isolated_only}, origin_trial: &{trial:?}, runtime: &{plain:?} }},\n"
        ));
    }
    out.push(']');
    Ok(out)
}
