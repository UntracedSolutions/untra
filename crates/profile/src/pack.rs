//! Упаковка данных каталога развёртки (ADR 138): повторы хранятся один раз. Узел
//! `{"$like": "<JSON Pointer>", "$set": {"<Pointer внутри узла>": значение}, "$del": [Pointer]}` —
//! копия другого места того же документа с отличиями. Массивы сравниваются целиком.

use crate::catalog;
use serde_json::{Map, Value, json};

const LIKE: &str = "$like";
const MAX_DEPTH: u32 = 8;

/// Отличия `to` от `from`: `(Pointer, Some(новое) | None — ключа нет)`. Вглубь — только по объектам.
pub(crate) fn diff(from: &Value, to: &Value) -> Vec<(String, Option<Value>)> {
    fn walk(a: &Value, b: &Value, at: &str, out: &mut Vec<(String, Option<Value>)>) {
        match (a, b) {
            (Value::Object(x), Value::Object(y)) => {
                for k in x.keys().filter(|k| !y.contains_key(*k)) {
                    out.push((join(at, k), None));
                }
                for (k, v) in y {
                    match x.get(k) {
                        Some(old) => walk(old, v, &join(at, k), out),
                        None => out.push((join(at, k), Some(v.clone()))),
                    }
                }
            }
            _ if a != b => out.push((at.to_string(), Some(b.clone()))),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(from, to, "", &mut out);
    out
}

fn join(at: &str, key: &str) -> String {
    format!("{at}/{}", key.replace('~', "~0").replace('/', "~1"))
}

/// Ставит значение по указателю (родитель обязан существовать); `None` — убирает ключ.
pub(crate) fn put(root: &mut Value, ptr: &str, value: Option<Value>) -> Result<(), String> {
    let Some((parent, key)) = ptr.rsplit_once('/') else {
        *root = value.ok_or("the whole document cannot be removed")?;
        return Ok(());
    };
    let key = key.replace("~1", "/").replace("~0", "~");
    let obj = root
        .pointer_mut(parent)
        .and_then(Value::as_object_mut)
        .ok_or_else(|| format!("no section `{parent}`"))?;
    match value {
        Some(v) => obj.insert(key, v),
        None => obj.remove(&key),
    };
    Ok(())
}

/// Узел как отличия от `like` (другого места документа).
fn like(from: &Value, ptr: &str, to: &Value) -> Value {
    let (mut set, mut del) = (Map::new(), Vec::new());
    for (p, v) in diff(from, to) {
        match v {
            Some(v) => {
                set.insert(p, v);
            }
            None => del.push(Value::String(p)),
        }
    }
    let mut node = json!({ LIKE: ptr });
    if !set.is_empty() {
        node["$set"] = Value::Object(set);
    }
    if !del.is_empty() {
        node["$del"] = Value::Array(del);
    }
    node
}

/// Заменяет узел `at` ссылкой на `from`, если так короче.
fn share(doc: &mut Value, src: &Value, from: &str, at: &str) {
    if let (Some(a), Some(b)) = (src.pointer(from), src.pointer(at)) {
        let node = like(a, from, b);
        if node.to_string().len() < b.to_string().len()
            && let Some(slot) = doc.pointer_mut(at)
        {
            *slot = node;
        }
    }
}

/// Развёрнутая копия узла: ссылки `$like` ищутся от корня упакованного документа `root`.
pub(crate) fn unpack(root: &Value, node: &Value) -> Result<Value, String> {
    unpack_at(root, node, 0)
}

fn unpack_at(root: &Value, node: &Value, depth: u32) -> Result<Value, String> {
    match node {
        Value::Object(o) => match o.get(LIKE).and_then(Value::as_str) {
            Some(ptr) => {
                if depth >= MAX_DEPTH {
                    return Err(format!("catalog: `{ptr}`: references nest too deep"));
                }
                let from = root
                    .pointer(ptr)
                    .ok_or_else(|| format!("catalog: no `{ptr}`"))?;
                let mut v = unpack_at(root, from, depth + 1)?;
                for p in o.get("$del").and_then(Value::as_array).into_iter().flatten() {
                    put(&mut v, p.as_str().unwrap_or_default(), None)?;
                }
                for (p, x) in o.get("$set").and_then(Value::as_object).into_iter().flatten() {
                    put(&mut v, p, Some(x.clone()))?;
                }
                Ok(v)
            }
            None => o
                .iter()
                .map(|(k, v)| Ok((k.clone(), unpack_at(root, v, depth)?)))
                .collect::<Result<Map<_, _>, String>>()
                .map(Value::Object),
        },
        _ => Ok(node.clone()),
    }
}

/// Каталог развёртки версии `version` из полной основы, снимков вендоров (путь из `catalog/gpu.json` →
/// `values.json`) и текущих `catalog/*.json`. Пишет `catalog/expand-v<N>.json` тест
/// `catalog_file_is_built_from_its_sources`; программа этим не пользуется.
pub fn build_catalog(version: u32, base: &str, snapshots: &[(&str, &str)]) -> Result<String, String> {
    let base: Value = serde_json::from_str(base).map_err(|e| e.to_string())?;
    let mut packed = base.clone();
    let gpu2 = |x: &str| (format!("/gpu/webgl/{x}"), format!("/gpu/webgl2/{x}"));
    let mut pairs: Vec<(String, String)> = ["params", "extensions", "shader_precisions", "context_attributes"]
        .iter()
        .map(|x| gpu2(x))
        .collect();
    let keys = |p: &str| -> Vec<String> {
        base.pointer(p)
            .and_then(Value::as_object)
            .map(|o| o.keys().cloned().collect())
            .unwrap_or_default()
    };
    for k in keys("/fonts/fallback").iter().filter(|k| *k != "standard") {
        pairs.push(("/fonts/fallback/standard".into(), join("/fonts/fallback", k)));
    }
    for k in keys("/gpu/webgpu/adapters").iter().filter(|k| *k != "default") {
        pairs.push(("/gpu/webgpu/adapters/default".into(), join("/gpu/webgpu/adapters", k)));
    }
    // Плоские поля gpu.* — те же данные, что снимок WebGL 1.
    pairs.push(("/gpu/extensions".into(), "/gpu/webgl/extensions".into()));
    pairs.push(("/gpu/shader_precisions".into(), "/gpu/webgl/shader_precisions".into()));
    for (from, at) in &pairs {
        share(&mut packed, &base, from, at);
    }

    let mut snaps = Map::new();
    let mut vendors = Map::new();
    let mut models = Map::new();
    for v in catalog::vendors() {
        let Some(path) = v.snapshot.as_deref() else { continue };
        let patch = match snapshots.iter().find(|(p, _)| *p == path) {
            None => Value::Null,
            Some((_, text)) => {
                let snap: Value = serde_json::from_str(text).map_err(|e| format!("{path}: {e}"))?;
                let mut full = base.clone();
                crate::from_ref::put_gpu(&mut full, &snap);
                // DRM — свойство бренда основы (Widevine у Google Chrome), а не снимка CfT-эталона (ADR 115).
                let drm = full.pointer("/media/drm").cloned();
                crate::from_ref::put_media(&mut full, &snap);
                if let (Some(d), Some(m)) = (drm, full.pointer_mut("/media")) {
                    m["drm"] = d;
                }
                like(&base, "", &full)
            }
        };
        if !patch.is_null() {
            snaps.insert(path.to_string(), patch.clone());
        }
        let id = serde_json::to_value(v.vendor).map_err(|e| e.to_string())?;
        vendors.insert(
            id.as_str().unwrap_or_default().to_string(),
            json!({
                "snapshot": if patch.is_null() { Value::Null } else { path.into() },
                "gl_vendor": format!("Google Inc. ({})", v.angle),
                "webgpu_vendor": v.webgpu_vendor,
                "gpu_class": v.gpu_class,
                "derived": v.derive.is_some(),
                "unverified": v.unverified_fields,
            }),
        );
    }
    for m in catalog::gpu_models().iter().filter(|m| crate::r#gen::generable(m)) {
        let slim = crate::short::Model::from_catalog(m)?;
        models.insert(m.id.clone(), serde_json::to_value(slim).map_err(|e| e.to_string())?);
    }
    let classes: Vec<Value> = catalog::machine_classes()
        .iter()
        .map(|c| {
            let screens: Vec<Value> = c
                .screens
                .iter()
                .map(|s| {
                    let (w, h) = s.css_size();
                    json!({ "width": w, "height": h, "dpr": s.dpr, "refresh": s.refresh, "unverified": s.unverified_fields })
                })
                .collect();
            json!({
                "class": c.machine_class,
                "threads": c.hardware_concurrency.iter().map(|x| json!([x.value, x.unverified_fields])).collect::<Vec<_>>(),
                "memory": c.device_memory.iter().map(|x| json!([x.value, x.unverified_fields])).collect::<Vec<_>>(),
                "screens": screens,
                "unverified": c.unverified_fields,
            })
        })
        .collect();
    let mut doc = json!({
        "catalog": version,
        "snapshots": snaps,
        "vendors": vendors,
        "models": models,
        "classes": classes,
    });
    doc["base"] = packed;
    serde_json::to_string(&doc).map(|s| s + "\n").map_err(|e| e.to_string())
}
