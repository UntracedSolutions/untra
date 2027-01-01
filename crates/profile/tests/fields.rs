//! Таблица полей (`fields`): совпадает со схемой, правилами формата и профилями; `FIELDS.md` — она же.

use serde_json::Value;
use std::collections::HashSet;
use untra_profile::fields::{Field, Site, fields, table};
use untra_profile::{SCHEMA_JSON, edit, rules};

const WIN: &str = include_str!("../examples/windows-x64-chrome157.json");
const NOGPU: &str = include_str!("../examples/windows-x64-chrome157-nogpu.json");
const EXAMPLES: [&str; 6] = [
    WIN,
    NOGPU,
    include_str!("../examples/windows-x64-cft157-ref.json"),
    include_str!("../examples/windows-x64-cft157-ref-amd-graphite.json"),
    include_str!("../examples/linux-x64-cft157-ref.json"),
    include_str!("../examples/linux-chrome157-draft.json"),
];

fn expanded(text: &str) -> Value {
    serde_json::to_value(untra_profile::load(text).unwrap()).unwrap()
}

/// Пути значений профиля; `stop` — строка таблицы, которая описывает раздел целиком.
fn leaves(v: &Value, path: &str, stop: &dyn Fn(&str) -> bool, out: &mut Vec<String>) {
    match v.as_object() {
        Some(m) if !stop(path) => {
            for (k, v) in m {
                leaves(v, &if path.is_empty() { k.clone() } else { format!("{path}.{k}") }, stop, out);
            }
        }
        _ => out.push(path.to_string()),
    }
}

fn whole(rows: &[Field]) -> HashSet<&str> {
    let inner = |f: &Field| rows.iter().any(|x| x.path.strip_prefix(&f.path).is_some_and(|r| r.starts_with('.')));
    rows.iter().filter(|f| !inner(f)).map(|f| f.path.as_str()).collect()
}

/// Каждое значение каждого профиля — в таблице; каждая обязательная строка — в профиле, необязательной может не быть.
#[test]
fn the_table_and_the_profiles_have_the_same_paths() {
    let rows = fields().unwrap();
    let paths: HashSet<&str> = rows.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths.len(), rows.len(), "строка повторяется");
    let whole = whole(&rows);
    for text in EXAMPLES {
        let v = expanded(text);
        let mut found = Vec::new();
        leaves(&v, "", &|p| whole.contains(p), &mut found);
        for p in &found {
            assert!(paths.contains(p.as_str()), "{p} нет в таблице");
        }
        for f in rows.iter().filter(|f| !f.optional) {
            assert!(v.pointer(&format!("/{}", f.path.replace('.', "/"))).is_some(), "{} обязательно, но в профиле его нет", f.path);
        }
    }
}

/// Поле, которого нет в профиле, в таблице есть и ставится.
#[test]
fn an_optional_field_is_listed_even_when_the_profile_has_none() {
    let rows = fields().unwrap();
    let v = expanded(NOGPU);
    let absent: Vec<&str> = rows
        .iter()
        .filter(|f| f.optional && v.pointer(&format!("/{}", f.path.replace('.', "/"))).is_none())
        .map(|f| f.path.as_str())
        .collect();
    assert!(absent.contains(&"meta.machine.cpu_name") && absent.contains(&"gpu.unmasked_renderer"), "{absent:?}");
    for p in absent {
        assert!(matches!(edit::get(NOGPU, p), Ok(None)), "{p}");
    }
}

/// `set` отказывает ровно там, где это сказано в таблице.
#[test]
fn set_refuses_exactly_the_locked_rows() {
    let v = expanded(WIN);
    for f in fields().unwrap() {
        let Some(now) = v.pointer(&format!("/{}", f.path.replace('.', "/"))) else { continue };
        let r = edit::apply(WIN, &[(f.path.clone(), now.to_string())]);
        match f.locked {
            Some(why) => assert!(r.unwrap_err().to_string().contains(why), "{}", f.path),
            None => assert!(r.is_ok(), "{}: {}", f.path, r.unwrap_err()),
        }
    }
    for path in ["net.tls_profile", "net.http2_profile"] {
        let f = fields().unwrap().into_iter().find(|f| f.path == path).unwrap();
        assert!(f.locked.unwrap().starts_with("is not configurable:") && !f.works(), "{path}");
    }
}

/// Правило формата названо у поля, которое оно ограничивает, и другого имени у пометки нет.
#[test]
fn every_format_rule_is_in_the_table() {
    fn names(v: &Value, out: &mut HashSet<String>) {
        if let Some(r) = v.get("x-rule").and_then(Value::as_str) {
            out.insert(r.split(':').next().unwrap().to_string());
        }
        for v in v.as_object().into_iter().flat_map(|m| m.values()).chain(v.as_array().into_iter().flatten()) {
            names(v, out);
        }
    }
    let mut found = HashSet::new();
    names(&serde_json::from_str(SCHEMA_JSON).unwrap(), &mut found);
    assert_eq!(found, rules::FORMAT.iter().map(|(n, _)| n.to_string()).collect());
}

/// Ячейки не рвут таблицу; `FIELDS.md` — вывод `untra profile fields`.
#[test]
fn fields_md_is_the_output_of_the_command() {
    let text = table().unwrap();
    let cells = |l: &str| l.matches('|').count();
    let rows: Vec<&str> = text.lines().filter(|l| l.starts_with('|')).collect();
    assert_eq!(rows.len(), fields().unwrap().len() + 2);
    assert!(rows.iter().all(|l| cells(l) == 7), "{rows:?}");
    let count = fields().unwrap().iter().filter(|f| f.site != Site::No).count();
    assert!(text.contains(&format!("A site can see {count} fields.")));
    assert!(include_str!("../FIELDS.md") == text, "обновить: untra profile fields > crates/profile/FIELDS.md\n{text}");
}
