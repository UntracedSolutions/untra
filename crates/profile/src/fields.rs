//! Таблица полей профиля (`untra profile fields`). Строка — поле схемы с пометками: `x-site` — видит ли его сайт,
//! `x-api` — где, `x-engine` — читает ли его движок (нет пометки — читает по коду, страницей не проверено), `x-rule` — чем значение ограничивает
//! `check_format` сверх схемы. Тип и значения берутся из самой схемы, запрет правки — из `edit::LOCKED`.

use crate::{edit, schema};
use serde::Serialize;
use serde_json::Value;

/// Видит ли поле сайт в Chrome; читает ли его движок — отдельно, `Field::engine`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Site {
    Yes,
    No,
    Indirect,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Field {
    pub path: String,
    #[serde(rename = "type")]
    pub kind: String,
    /// Допустимые значения; пусто — любое значение типа.
    pub values: String,
    /// Поля может не быть в профиле.
    pub optional: bool,
    pub site: Site,
    pub api: String,
    /// Читает ли поле движок: `yes` — проверено страницей, [`BY_CODE`], `no: …` или `partly: …`; `None` — сайт его не видит.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    /// `None` — поле меняет `set`; иначе причина отказа.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locked: Option<&'static str>,
}

/// Движок читает поле, судя по коду; страницей это не проверено.
pub const BY_CODE: &str = "reads by code, not checked on a page";

impl Field {
    /// Сайт видит поле, `set` его меняет, и движок его читает (хотя бы по коду).
    pub fn works(&self) -> bool {
        self.locked.is_none() && self.engine.as_deref().is_some_and(|e| e == "yes" || e == BY_CODE)
    }
}

/// Все поля профиля в порядке схемы. Ошибка — поле без пометок.
pub fn fields() -> Result<Vec<Field>, String> {
    let root: Value = serde_json::from_str(crate::SCHEMA_JSON).map_err(|e| format!("schema cannot be parsed: {e}"))?;
    let mut out = Vec::new();
    walk(&root, &root, "", true, &mut out)?;
    Ok(out)
}

/// Почему движок не читает поле `key` (само или строка таблицы, которая его описывает); `None` — читает хотя бы отчасти
/// либо сайт поля не видит.
pub fn unread(rows: &[Field], key: &str) -> Option<String> {
    let row = rows.iter().find(|f| f.path == key || edit::inside(key, &f.path))?;
    row.engine.as_deref()?.strip_prefix("no: ").map(String::from)
}

/// Таблица полей в Markdown; она же — `FIELDS.md`.
pub fn table() -> Result<String, String> {
    let rows = fields()?;
    let mut out = String::from("| Field | Type | Values | Site sees it | Where | Untra |\n|---|---|---|---|---|---|\n");
    for f in &rows {
        let site = match f.site {
            Site::Yes => "yes",
            Site::No => "no",
            Site::Indirect => "indirectly",
        };
        let mut state: Vec<&str> = f.locked.iter().map(|why| why.trim_start_matches("is ")).collect();
        state.extend(f.engine.as_deref());
        let optional = if f.optional { ", optional" } else { "" };
        out += &format!("| `{}` | {}{optional} | {} | {site} | {} | {} |\n", f.path, f.kind, f.values, f.api, state.join("; "));
    }
    let seen = rows.iter().filter(|f| f.site != Site::No).count();
    let works = rows.iter().filter(|f| f.works()).count();
    let checked = rows.iter().filter(|f| f.works() && f.engine.as_deref() == Some("yes")).count();
    out += &format!("\nA site can see {seen} fields. `untra profile set` changes and the engine reads {works} of them, {checked} checked on a page.\n");
    out += "`navigator.oscpu` is not configurable: Chrome has no such property.\n";
    Ok(out)
}

/// Строки поля `path` и всего, что внутри. Пометка раздела описывает его целиком, если внутри пометок нет.
fn walk(root: &Value, node: &Value, path: &str, required: bool, out: &mut Vec<Field>) -> Result<(), String> {
    let own = node.get("x-site").is_some();
    if own {
        out.push(row(root, node, path, !required)?);
    }
    let inner = schema::properties(root, node);
    if own && !inner.iter().any(|(_, n, _)| marked(root, n)) {
        return whole(root, node, path);
    }
    if inner.is_empty() {
        return Err(format!("schema: field `{path}` has no x-site"));
    }
    for (name, n, needed) in inner {
        let path = if path.is_empty() { name.to_string() } else { format!("{path}.{name}") };
        walk(root, n, &path, required && needed, out)?;
    }
    Ok(())
}

/// Раздел, описанный одной строкой: каждый объект в нём перечисляет свои поля в `x-whole`, новое поле без правки перечня — ошибка.
fn whole(root: &Value, node: &Value, path: &str) -> Result<(), String> {
    let node = schema::target(root, node);
    let list = |key: &str| node.get(key).and_then(Value::as_array).into_iter().flatten();
    let fields = || node.get("properties").and_then(Value::as_object).into_iter().flatten();
    if node.get("type").is_some_and(|t| t == "object") {
        let mut listed: Vec<&str> = list("x-whole").filter_map(Value::as_str).collect();
        let mut names: Vec<&str> = fields().map(|(k, _)| k.as_str()).collect();
        listed.sort_unstable();
        names.sort_unstable();
        if node.get("x-whole").is_none() || listed != names {
            return Err(format!("schema: `{path}` is one row, x-whole must list the fields {names:?}, not {listed:?}"));
        }
    }
    let rest = ["items", "additionalProperties"].into_iter().filter_map(|k| node.get(k));
    rest.chain(list("oneOf")).chain(fields().map(|(_, n)| n)).try_for_each(|n| whole(root, n, path))
}

fn marked(root: &Value, node: &Value) -> bool {
    node.get("x-site").is_some() || schema::properties(root, node).iter().any(|(_, n, _)| marked(root, n))
}

fn row(root: &Value, node: &Value, path: &str, optional: bool) -> Result<Field, String> {
    let text = |key: &str| node.get(key).and_then(Value::as_str);
    let bad = |key: &str| format!("schema: wrong {key} of `{path}`");
    let site = match text("x-site") {
        Some("yes") => Site::Yes,
        Some("no") => Site::No,
        Some("indirect") => Site::Indirect,
        _ => return Err(bad("x-site")),
    };
    let engine = match text("x-engine") {
        _ if site == Site::No => None,
        None => Some(BY_CODE.to_string()),
        Some(e) if e == "yes" || e.starts_with("no: ") || e.starts_with("partly: ") => Some(e.to_string()),
        Some(_) => return Err(bad("x-engine")),
    };
    let (kind, mut values) = describe(root, node);
    if let Some(rule) = text("x-rule") {
        values.push(rule.split_once(": ").ok_or_else(|| bad("x-rule"))?.1.to_string());
    }
    Ok(Field {
        path: path.to_string(),
        kind,
        values: values.join("; "),
        optional,
        site,
        api: text("x-api").ok_or_else(|| bad("x-api"))?.to_string(),
        engine,
        locked: edit::locked(path),
    })
}

/// Тип значения и его пределы — словами по ключам схемы.
fn describe(root: &Value, node: &Value) -> (String, Vec<String>) {
    let node = schema::target(root, node);
    if let Some(variants) = node.get("oneOf").and_then(Value::as_array) {
        let all: Vec<_> = variants.iter().map(|v| describe(root, v)).collect();
        return (all.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(" or "), all.into_iter().flat_map(|(_, v)| v).collect());
    }
    if let Some(list) = node.get("enum").and_then(Value::as_array) {
        let kind = if list.iter().any(Value::is_number) { "integer" } else { "string" };
        let names: Vec<String> = list.iter().map(|v| v.as_str().map_or_else(|| v.to_string(), |s| format!("`{s}`"))).collect();
        return (kind.into(), vec![names.join(", ")]);
    }
    if let Some(v) = node.get("const") {
        return ("integer".into(), vec![v.to_string()]);
    }
    let kind = match node.get("type") {
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" or "),
        t => t.and_then(Value::as_str).unwrap_or("any").to_string(),
    };
    let mut values = node.as_object().map(schema::range).unwrap_or_default();
    for (key, text) in [("minItems", "items: at least"), ("maxItems", "items: at most")] {
        if let Some(n) = node.get(key) {
            values.push(format!("{text} {n}"));
        }
    }
    if node.get("minLength").is_some() {
        values.push("not empty".into());
    }
    if let Some(items) = node.get("items") {
        let (kind, inner) = describe(root, items);
        values.push(format!("each: {}", std::iter::once(kind).chain(inner).collect::<Vec<_>>().join(", ")));
    }
    let names: Vec<String> = schema::properties(root, node).iter().map(|(n, _, _)| format!("`{n}`")).collect();
    if !names.is_empty() {
        values.push(names.join(", "));
    }
    (kind, values)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    /// В какой бы объект схемы ни добавили поле, без пометок и без правки `x-whole` таблица не строится.
    #[test]
    fn a_new_field_is_never_added_silently() {
        fn objects(v: &Value, path: &str, out: &mut Vec<String>) {
            if v.get("type").is_some_and(|t| t == "object") {
                out.push(path.to_string());
            }
            v.as_object().into_iter().flatten().for_each(|(k, v)| objects(v, &format!("{path}/{k}"), out));
            v.as_array().into_iter().flatten().enumerate().for_each(|(i, v)| objects(v, &format!("{path}/{i}"), out));
        }
        let root: Value = serde_json::from_str(crate::SCHEMA_JSON).unwrap();
        let mut all = Vec::new();
        objects(&root, "", &mut all);
        all.retain(|p| {
            let mut s = root.clone();
            s.pointer_mut(p).unwrap()["properties"]["zz_new"] = json!({"type": "string"});
            super::walk(&s, &s, "", true, &mut Vec::new()).is_ok()
        });
        assert!(all.is_empty(), "поле добавлено незаметно: {all:#?}");
    }

    #[test]
    fn a_strict_limit_is_shown_as_strict() {
        let node = json!({"type": "number", "minimum": 0, "exclusiveMaximum": 4});
        assert_eq!(super::describe(&node, &node), ("number".to_string(), vec!["at least 0".to_string(), "below 4".to_string()]));
    }
}
