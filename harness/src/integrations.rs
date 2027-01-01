//! Ворота `integrations`: обёртки в `integrations/` разбираются и согласованы с `untra mcp`.
use crate::{root, Out};
use serde_json::Value;
use std::{fs, path::{Path, PathBuf}};

/// Поля `plugin.json`: `name` обязательно по документации, остальные требует проект. Источники: integrations/SOURCES.md.
const PLUGIN_FIELDS: [&str; 4] = ["name", "description", "version", "author"];
/// Предел `description` у SKILL.md (Agent Skills, integrations/SOURCES.md).
const SKILL_DESC_MAX: usize = 1024;

fn files(dir: &Path, v: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() { files(&p, v) } else { v.push(p) }
    }
}

/// Флаги и переменные, которые разбирает `crates/cli/src/mcp.rs`.
fn known(src: &str) -> Vec<String> {
    let mut k = Vec::new();
    for w in src.split('"').skip(1).step_by(2) {
        if w.starts_with("--") || w.starts_with("UNTRA_") { k.push(w.to_string()) }
    }
    k
}

/// Сервер MCP: (команда, аргументы, имена переменных окружения).
fn servers(v: &Value) -> Vec<(String, Vec<String>, Vec<String>)> {
    let mut r = Vec::new();
    for key in ["mcpServers", "servers", "context_servers"] {
        for s in v.get(key).and_then(Value::as_object).into_iter().flat_map(|o| o.values()) {
            let c = s["command"].as_str().unwrap_or("").to_string();
            let a = s["args"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
            let mut e: Vec<String> = s["env"].as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default();
            e.extend(s["env_vars"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)));
            r.push((c, a, e));
        }
    }
    r
}

fn check_server(name: &str, c: &str, a: &[String], e: &[String], known: &[String], bad: &mut Vec<String>) {
    if c != "untra" || a.first().map(String::as_str) != Some("mcp") { bad.push(format!("{name}: команда должна быть `untra mcp`")) }
    for x in a.iter().filter(|x| x.starts_with("--")).chain(e.iter()) {
        if !known.contains(x) { bad.push(format!("{name}: неизвестный флаг или переменная {x}")) }
    }
}

fn frontmatter(t: &str) -> Vec<(String, String)> {
    let mut it = t.lines();
    if it.next() != Some("---") { return Vec::new() }
    it.take_while(|l| *l != "---").filter_map(|l| l.split_once(": ").map(|(k, v)| (k.to_string(), v.to_string()))).collect()
}

pub fn gate(out: &mut Out) -> bool {
    let (dir, mut all, mut bad) = (root().join("integrations"), Vec::new(), Vec::<String>::new());
    files(&dir, &mut all);
    let src = fs::read_to_string(root().join("crates/cli/src/mcp.rs")).unwrap_or_default();
    let known = known(&src);
    for p in &all {
        let n = p.strip_prefix(&dir).unwrap_or(p).display().to_string();
        let t = fs::read_to_string(p).unwrap_or_default();
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
        let sv = match ext {
            "json" => match serde_json::from_str::<Value>(&t) {
                Ok(v) => { if n.ends_with("plugin.json") { for f in PLUGIN_FIELDS { if v.get(f).is_none() { bad.push(format!("{n}: нет поля {f}")) } } } v }
                Err(e) => { bad.push(format!("{n}: JSON: {e}")); continue }
            },
            "toml" => match t.parse::<toml::Table>().map_err(|e| e.to_string()).and_then(|v| serde_json::to_value(v).map_err(|e| e.to_string())) {
                Ok(v) => serde_json::json!({ "mcpServers": v["mcp_servers"] }),
                Err(e) => { bad.push(format!("{n}: TOML: {e}")); continue }
            },
            _ => Value::Null,
        };
        for (c, a, e) in servers(&sv) {
            check_server(&n, &c, &a, &e, &known, &mut bad);
        }
        if p.file_name().is_some_and(|f| f == "SKILL.md") {
            let fm = frontmatter(&t);
            let get = |k: &str| fm.iter().find(|(x, _)| x == k).map(|(_, v)| v.as_str()).unwrap_or("");
            let dirname = p.parent().and_then(|d| d.file_name()).and_then(|s| s.to_str()).unwrap_or("");
            let name_ok = !get("name").is_empty() && get("name").len() <= 64 && get("name").chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
            if !name_ok || get("name") != dirname { bad.push(format!("{n}: name пуст, неверен или не равен имени каталога")) }
            if get("description").is_empty() || get("description").chars().count() > SKILL_DESC_MAX { bad.push(format!("{n}: description пуст или длиннее {SKILL_DESC_MAX}")) }
        }
    }
    let skill = |p: &str| fs::read_to_string(dir.join(p)).unwrap_or_default();
    if skill("skills/untra/SKILL.md") != skill("claude-code/untra/skills/untra/SKILL.md") { bad.push("копии SKILL.md различаются".into()) }
    out.line(format!("integrations: файлов {}, проверено флагов/переменных: {}", all.len(), known.len()));
    for b in &bad { out.line(b.clone()) }
    bad.is_empty() && !all.is_empty()
}
