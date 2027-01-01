//! Проверка значения по JSON Schema для подмножества ключевых слов, которое использует
//! `schema/profile.schema.json` (ADR 150). Ключевое слово вне подмножества — ошибка схемы,
//! а не молчаливый пропуск: проверка не ослабляется.

use serde_json::{Map, Value};
use std::collections::HashSet;
use std::fmt;

/// Ошибки `instance` относительно `schema` (пусто — соответствует).
pub(crate) fn errors(schema: &Value, instance: &Value) -> Vec<String> {
    errors_at(schema, schema, instance)
}

/// Подсхема поля `key` объекта, который описывает `schema`; `None` — такого поля схема не знает. Поле раздела
/// без перечня полей (`gpu.webgl.params`) — [`any`].
pub(crate) fn field<'a>(root: &'a Value, schema: &'a Value, key: &str) -> Option<&'a Value> {
    if let Some(r) = schema.get("$ref").and_then(Value::as_str) {
        return field(root, resolve(root, r)?, key);
    }
    if let Some(variants) = schema.get("oneOf").and_then(Value::as_array) {
        return variants.iter().find_map(|s| field(root, s, key));
    }
    match (schema.get("properties").and_then(|p| p.get(key)), schema.get("additionalProperties")) {
        (Some(s), _) => Some(s),
        (None, Some(rest)) => Some(rest).filter(|s| s.is_object()),
        (None, None) => (schema.get("type")? == "object").then(any),
    }
}

/// Схема, на которую указывает `$ref` (или сама `node`).
pub(crate) fn target<'a>(root: &'a Value, node: &'a Value) -> &'a Value {
    match node.get("$ref").and_then(Value::as_str).and_then(|r| resolve(root, r)) {
        Some(to) => target(root, to),
        None => node,
    }
}

/// Числовые пределы подсхемы словами: и для ошибки, и для таблицы полей.
pub(crate) fn range(schema: &Map<String, Value>) -> Vec<String> {
    [("minimum", "at least"), ("exclusiveMinimum", "above"), ("maximum", "at most"), ("exclusiveMaximum", "below")]
        .iter()
        .filter_map(|(key, text)| Some(format!("{text} {}", schema.get(*key)?)))
        .collect()
}

/// Поля раздела `node`: имя, подсхема, обязательно ли; у `oneOf` — поля всех вариантов, все необязательные.
pub(crate) fn properties<'a>(root: &'a Value, node: &'a Value) -> Vec<(&'a str, &'a Value, bool)> {
    let node = target(root, node);
    if let Some(variants) = node.get("oneOf").and_then(Value::as_array) {
        return variants.iter().flat_map(|v| properties(root, v)).map(|(k, n, _)| (k, n, false)).collect();
    }
    let needed = |name: &str| node.get("required").and_then(Value::as_array).is_some_and(|r| r.iter().any(|x| x == name));
    let all = node.get("properties").and_then(Value::as_object);
    all.into_iter().flatten().map(|(k, n)| (k.as_str(), n, needed(k))).collect()
}

/// Подсхема, которой годится всё.
pub(crate) fn any() -> &'static Value {
    static ANY: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    ANY.get_or_init(|| Value::Object(Map::new()))
}

/// Ошибки `value` относительно подсхемы `node` документа `root`.
pub(crate) fn errors_at(root: &Value, node: &Value, value: &Value) -> Vec<String> {
    let mut texts = Vec::new();
    check(root, node, value, &Path::Root, &mut Out::Texts(&mut texts));
    texts
}

/// Место значения в профиле: цепочка ссылок на стеке, строка (JSON Pointer) — только в тексте ошибки.
enum Path<'a> {
    Root,
    Key(&'a Path<'a>, &'a str),
    Index(&'a Path<'a>, usize),
}

impl fmt::Display for Path<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Path::Root => Ok(()),
            Path::Key(up, name) => write!(f, "{up}/{}", name.replace('~', "~0").replace('/', "~1")),
            Path::Index(up, i) => write!(f, "{up}/{i}"),
        }
    }
}

/// Куда идут ошибки: тексты или, для варианта `oneOf`, только признак, что ошибка есть.
enum Out<'a> {
    Texts(&'a mut Vec<String>),
    Failed(bool),
}

impl Out<'_> {
    fn push(&mut self, text: impl FnOnce() -> String) {
        match self {
            Out::Texts(v) => v.push(text()),
            Out::Failed(failed) => *failed = true,
        }
    }
}

fn check(root: &Value, schema: &Value, inst: &Value, path: &Path<'_>, out: &mut Out<'_>) {
    let Some(obj) = schema.as_object() else {
        out.push(|| format!("schema: expected an object (in {path})"));
        return;
    };
    if let Some(m) = inst.as_object() {
        object_keywords(root, obj, m, path, out);
    }
    let mut in_range = true;
    for (key, arg) in obj {
        match key.as_str() {
            "$schema" | "$id" | "$comment" | "title" | "description" | "$defs" => {}
            // Пометки таблицы полей (`fields`).
            "x-site" | "x-api" | "x-engine" | "x-rule" | "x-whole" => {}
            "$ref" => match arg.as_str().and_then(|r| resolve(root, r)) {
                Some(target) => check(root, target, inst, path, out),
                None => out.push(|| format!("schema: reference {arg} cannot be resolved")),
            },
            "type" => {
                let ok = match arg {
                    Value::String(t) => has_type(inst, t),
                    Value::Array(a) => a
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|t| has_type(inst, t)),
                    _ => false,
                };
                if !ok {
                    out.push(|| format!("{inst} does not have type {arg} (in {path})"));
                }
            }
            "const" => {
                if !same(arg, inst) {
                    out.push(|| format!("expected {arg}, got {inst} (in {path})"));
                }
            }
            "enum" => {
                let ok = arg
                    .as_array()
                    .is_some_and(|a| a.iter().any(|v| same(v, inst)));
                if !ok {
                    out.push(|| format!("{inst} is not in {arg} (in {path})"));
                }
            }
            "minimum" | "exclusiveMinimum" | "maximum" | "exclusiveMaximum" => {
                if let (Some(n), Some(x)) = (inst.as_f64(), arg.as_f64()) {
                    let bad = match key.as_str() {
                        "minimum" => n < x,
                        "maximum" => n > x,
                        "exclusiveMaximum" => n >= x,
                        _ => n <= x,
                    };
                    // Текст называет все пределы сразу: нарушены два — строка всё равно одна.
                    if bad && std::mem::take(&mut in_range) {
                        out.push(|| format!("{inst} is out of range: expected {} (in {path})", range(obj).join(", ")));
                    }
                }
            }
            "minLength" => {
                if let (Some(s), Some(m)) = (inst.as_str(), arg.as_u64())
                    && (s.chars().count() as u64) < m
                {
                    out.push(|| format!("{inst} is shorter than {m} (in {path})"));
                }
            }
            "minItems" | "maxItems" => {
                if let (Some(a), Some(m)) = (inst.as_array(), arg.as_u64()) {
                    let n = a.len() as u64;
                    if (key == "minItems" && n < m) || (key == "maxItems" && n > m) {
                        out.push(|| format!("{inst} violates {key} {m} (in {path})"));
                    }
                }
            }
            "uniqueItems" => {
                if let (Some(a), Some(true)) = (inst.as_array(), arg.as_bool())
                    && has_duplicates(a)
                {
                    out.push(|| format!("{inst} contains duplicates (in {path})"));
                }
            }
            "items" => {
                if let Some(a) = inst.as_array() {
                    for (i, item) in a.iter().enumerate() {
                        check(root, arg, item, &Path::Index(path, i), out);
                    }
                }
            }
            "oneOf" => {
                let n = arg.as_array().map_or(0, |a| {
                    a.iter()
                        .filter(|s| {
                            let mut sub = Out::Failed(false);
                            check(root, s, inst, path, &mut sub);
                            matches!(sub, Out::Failed(false))
                        })
                        .count()
                });
                if n != 1 {
                    out.push(|| {
                        format!("{inst}: {n} oneOf variants matched instead of one (in {path})")
                    });
                }
            }
            "required" => {
                if let (Some(m), Some(names)) = (inst.as_object(), arg.as_array()) {
                    for name in names.iter().filter_map(Value::as_str) {
                        if !m.contains_key(name) {
                            out.push(|| format!("\"{name}\" is required (in {path})"));
                        }
                    }
                }
            }
            "properties" | "additionalProperties" => {}
            "pattern" => {
                if let (Some(s), Some(p)) = (inst.as_str(), arg.as_str())
                    && !pattern_ok(p, s)
                {
                    out.push(|| format!("{inst} does not match pattern {p} (in {path})"));
                }
            }
            other => out.push(|| format!("schema: keyword \"{other}\" is not supported")),
        }
    }
}

/// `properties` и `additionalProperties` разбираются вместе, один раз на объект.
fn object_keywords(
    root: &Value,
    schema: &Map<String, Value>,
    inst: &Map<String, Value>,
    path: &Path<'_>,
    out: &mut Out<'_>,
) {
    let props = schema.get("properties").and_then(Value::as_object);
    for (name, value) in inst {
        let path = &Path::Key(path, name);
        match props.and_then(|p| p.get(name)) {
            Some(sub) => check(root, sub, value, path, out),
            None => match schema.get("additionalProperties") {
                Some(Value::Bool(false)) => {
                    out.push(|| format!("unexpected field \"{name}\" (in {path})"))
                }
                Some(Value::Bool(true)) | None => {}
                Some(sub) => check(root, sub, value, path, out),
            },
        }
    }
}

/// `#/a/b` без экранирования идёт по ключам объектов без копий строк, остальное — `Value::pointer`.
fn resolve<'a>(root: &'a Value, r: &str) -> Option<&'a Value> {
    let pointer = r.strip_prefix('#')?;
    let plain = pointer.strip_prefix('/').filter(|p| !p.contains('~'));
    plain
        .and_then(|p| {
            p.split('/')
                .try_fold(root, |v, key| v.as_object()?.get(key))
        })
        .or_else(|| root.pointer(pointer))
}

fn has_type(v: &Value, t: &str) -> bool {
    match t {
        "object" => v.is_object(),
        "array" => v.is_array(),
        "string" => v.is_string(),
        "boolean" => v.is_boolean(),
        "null" => v.is_null(),
        "number" => v.is_number(),
        "integer" => v.as_number().is_some_and(|n| {
            n.is_u64() || n.is_i64() || n.as_f64().is_some_and(|f| f.fract() == 0.0)
        }),
        _ => false,
    }
}

/// Повторы в массиве: строки сверяются множеством, остальное — попарно через `same`.
fn has_duplicates(a: &[Value]) -> bool {
    if a.iter().all(Value::is_string) {
        let mut seen = HashSet::with_capacity(a.len());
        return !a.iter().filter_map(Value::as_str).all(|s| seen.insert(s));
    }
    a.iter()
        .enumerate()
        .any(|(i, v)| a[..i].iter().any(|w| same(v, w)))
}

/// Равенство JSON-значений, числа сравниваются по значению (2 == 2.0).
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        _ => a == b,
    }
}

/// Шаблоны схемы: версия Chrome, хеш ревизии и точечный числовой идентификатор; другие шаблоны
/// без движка регулярных выражений не поддерживаются (ADR 150).
fn pattern_ok(pattern: &str, s: &str) -> bool {
    match pattern {
        r"^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$" => {
            let parts: Vec<&str> = s.split('.').collect();
            parts.len() == 4
                && parts
                    .iter()
                    .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        }
        r"^(0|[1-9][0-9]*)(\.(0|[1-9][0-9]*))*$" => s.split('.').all(|p| {
            !p.is_empty()
                && p.bytes().all(|b| b.is_ascii_digit())
                && (p == "0" || !p.starts_with('0'))
        }),
        "^@[0-9a-f]{40}$" => s.strip_prefix('@').is_some_and(|h| {
            h.len() == 40 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        }),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::errors;
    use serde_json::json;

    #[test]
    fn unsupported_keyword_is_an_error_not_a_skip() {
        assert!(!errors(&json!({"maxLength": 1}), &json!("a")).is_empty());
        assert!(!errors(&json!({"allOf": []}), &json!(1)).is_empty());
    }

    #[test]
    fn unknown_pattern_and_dangling_ref_are_errors() {
        assert!(!errors(&json!({"pattern": "^a$"}), &json!("a")).is_empty());
        assert!(!errors(&json!({"$ref": "#/nope"}), &json!(1)).is_empty());
    }

    #[test]
    fn one_of_requires_exactly_one_match() {
        let s = json!({"oneOf": [{"type": "number"}, {"type": "integer"}]});
        assert!(!errors(&s, &json!(1)).is_empty(), "два совпадения");
        assert!(errors(&s, &json!(1.5)).is_empty());
        assert!(!errors(&s, &json!("x")).is_empty(), "ноль совпадений");
    }

    #[test]
    fn two_broken_limits_are_one_error() {
        let s = json!({"type": "number", "minimum": 0, "exclusiveMinimum": 0});
        assert_eq!(errors(&s, &json!(-1)).len(), 1);
    }

    #[test]
    fn exclusive_maximum_refuses_the_limit_itself() {
        let s = json!({"properties": {"x": {"type": "number", "minimum": 0, "exclusiveMaximum": 4}}});
        let of = |x: f64| errors(&s, &json!({ "x": x }));
        assert!(of(0.0).is_empty() && of(3.99).is_empty());
        assert_eq!(of(4.0), ["4.0 is out of range: expected at least 0, below 4 (in /x)"]);
        assert_eq!((of(4.5).len(), of(-0.1).len()), (1, 1));
    }

    #[test]
    fn additional_properties_schema_form_is_checked() {
        let s = json!({"additionalProperties": {"type": "integer"}});
        assert!(errors(&s, &json!({"a": 1})).is_empty());
        assert!(!errors(&s, &json!({"a": "x"})).is_empty());
    }
}
