//! Ворота `docs`: справочные разделы `docs/usage.md` пишутся из собранного `untra`
//! (`--help`, MCP `tools/list`, `profile fields`); `--check` только сверяет.
use crate::{Out, collect, course::Mcp, root, run_untra_args, tiers::machine_path};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const FILE: &str = "docs/usage.md";
/// Порядок команд в справочнике; набор сверяется с `untra --help`.
const COMMANDS: [&str; 6] = ["fetch", "run", "mcp", "cdp", "profile", "identity"];
/// Внутренние ссылки, которым не место в справке для пользователя (пути машины — `tiers::machine_path`).
const INTERNAL: [&str; 6] = ["docs/adr", "№", "PLAN.md", "STATE.md", "SPEC.md", "perf/"];

fn untra(args: &[&str]) -> Result<String, String> {
    let (stdout, stderr, ok) = run_untra_args(args);
    if !ok || stdout.trim().is_empty() {
        return Err(format!("untra {}: {}", args.join(" "), stderr.lines().next().unwrap_or("пустой вывод")));
    }
    Ok(stdout)
}

/// Имена из блока `commands:` общей справки.
fn listed_commands(help: &str) -> BTreeSet<&str> {
    help.lines()
        .skip_while(|l| *l != "commands:")
        .skip(1)
        .take_while(|l| l.starts_with("  "))
        .filter_map(|l| l.split_whitespace().next())
        .collect()
}

fn commands() -> Result<String, String> {
    let top = untra(&["--help"])?;
    let listed = listed_commands(&top);
    if listed != BTreeSet::from(COMMANDS) {
        return Err(format!("команды в `untra --help` ({listed:?}) не те, что в COMMANDS (harness/src/docs.rs)"));
    }
    let mut s = format!("### untra\n\n```text\n{}\n```\n", top.trim_end());
    for c in COMMANDS {
        s += &format!("\n### untra {c}\n\n```text\n{}\n```\n", untra(&[c, "--help"])?.trim_end());
    }
    Ok(s)
}

fn cell(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").replace('|', "\\|")
}

/// Ключи схемы, которые справочник показывает; `format` и `writeOnly` читателю не нужны, `$schema` служебный.
/// Другой ключ — ошибка: иначе ограничение пропало бы из справочника молча.
const KEYS: [&str; 16] = [
    "$defs", "$ref", "$schema", "anyOf", "default", "description", "enum", "format", "items", "maximum", "minimum", "oneOf",
    "properties", "required", "type", "writeOnly",
];
/// Что может стоять рядом с `$ref`, `anyOf`, `oneOf`: остальное при разборе потерялось бы.
const BESIDE: [&str; 3] = ["default", "description", "writeOnly"];

fn known_keys(p: &Value) -> Result<(), String> {
    let keys = || p.as_object().into_iter().flat_map(|m| m.keys().map(String::as_str));
    if let Some(k) = keys().find(|k| !KEYS.contains(k)) {
        return Err(format!("ключ схемы «{k}» справочник не показывает (KEYS в harness/src/docs.rs)"));
    }
    let Some(link) = keys().find(|k| ["$ref", "anyOf", "oneOf"].contains(k)) else { return Ok(()) };
    match keys().find(|k| *k != link && !BESIDE.contains(k)) {
        Some(k) => Err(format!("ключ схемы «{k}» рядом с «{link}» справочник не показывает")),
        None => Ok(()),
    }
}

/// Границы числа: ` (0..255)`, ` (min 0)`, ` (max 9)`.
fn bounds(v: &Value) -> String {
    match (v.get("minimum"), v.get("maximum")) {
        (Some(a), Some(b)) => format!(" ({a}..{b})"),
        (Some(a), None) => format!(" (min {a})"),
        (None, Some(b)) => format!(" (max {b})"),
        (None, None) => String::new(),
    }
}

/// Предел вложенности: схема со ссылкой на себя — ошибка, а не бесконечный разбор.
const DEPTH: usize = 8;

/// Схема после `$ref` (только `#/$defs/<имя>` корня).
fn resolve<'a>(defs: &'a Value, p: &'a Value) -> Result<&'a Value, String> {
    known_keys(p)?;
    let Some(r) = p["$ref"].as_str() else { return Ok(p) };
    let found = r.strip_prefix("#/$defs/").and_then(|n| defs.get(n));
    let found = found.ok_or_else(|| format!("$ref {r} не найден"))?;
    known_keys(found)?;
    Ok(found)
}

/// Варианты `anyOf`/`oneOf` или сама схема.
fn variants<'a>(defs: &'a Value, p: &'a Value) -> Result<Vec<&'a Value>, String> {
    let p = resolve(defs, p)?;
    match p["anyOf"].as_array().or(p["oneOf"].as_array()) {
        Some(v) => v.iter().map(|x| resolve(defs, x)).collect(),
        None => Ok(vec![p]),
    }
}

/// Тип для таблицы: `integer (min 0)/null`, `string[]/null`, `"a"/"b"` для `enum`.
fn type_of(defs: &Value, p: &Value, depth: usize) -> Result<String, String> {
    if depth == 0 {
        return Err("схема вложена слишком глубоко".into());
    }
    let mut names = Vec::new();
    for v in variants(defs, p)? {
        let limits = bounds(v);
        if let Some(values) = v.get("enum") {
            if !limits.is_empty() {
                return Err("enum вместе с minimum/maximum справочник не показывает".into());
            }
            names.extend(values.as_array().ok_or("enum — не список")?.iter().map(Value::to_string));
            continue;
        }
        let list = match &v["type"] {
            Value::String(s) => vec![s.as_str()],
            Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
            _ => return Err("нет type в схеме".into()),
        };
        let number = |t: &str| t == "integer" || t == "number";
        if !limits.is_empty() && !list.iter().any(|t| number(t)) {
            return Err("minimum/maximum не у числа".into());
        }
        for t in list {
            let t = match v.get("items") {
                Some(i) if t == "array" => {
                    if default(defs, i)?.is_some() {
                        return Err("default у элемента списка справочник не показывает".into());
                    }
                    let item = type_of(defs, i, depth - 1)?;
                    if item.contains(['/', ' ']) { format!("({item})[]") } else { format!("{item}[]") }
                }
                _ if number(t) => format!("{t}{limits}"),
                _ => t.to_string(),
            };
            if !names.contains(&t) {
                names.push(t);
            }
        }
    }
    Ok(names.join("/"))
}

/// Значение по умолчанию у поля или у схемы за `$ref`; внутри варианта `anyOf` — ошибка.
fn default<'a>(defs: &'a Value, p: &'a Value) -> Result<Option<&'a Value>, String> {
    let target = resolve(defs, p)?;
    let many = target.get("anyOf").or(target.get("oneOf")).is_some();
    if many && variants(defs, p)?.iter().any(|v| v.get("default").is_some()) {
        return Err("default внутри anyOf справочник не показывает".into());
    }
    Ok(p.get("default").or(target.get("default")))
}

/// Строки таблицы для полей объекта и всех вложенных: `fields`, `fields[].ref`.
fn rows(defs: &Value, schema: &Value, prefix: &str, depth: usize, out: &mut String) -> Result<(), String> {
    if depth == 0 {
        return Err(format!("{prefix}: схема вложена слишком глубоко"));
    }
    let required: Vec<&str> = schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let mut args: Vec<(&String, &Value)> = schema["properties"].as_object().into_iter().flatten().collect();
    args.sort_by_key(|(k, _)| *k);
    for (k, p) in args {
        let path = format!("{prefix}{k}");
        let ty = type_of(defs, p, depth).map_err(|e| format!("{path}: {e}"))?;
        let req = if required.contains(&k.as_str()) { "yes" } else { "" };
        let desc = p["description"].as_str().or(resolve(defs, p)?["description"].as_str()).unwrap_or("");
        let desc = match default(defs, p).map_err(|e| format!("{path}: {e}"))? {
            Some(d) => format!("{desc} Default: `{d}`."),
            None => desc.to_string(),
        };
        *out += &format!("| `{path}` | {} | {req} | {} |\n", cell(&ty), cell(&desc));
        for v in variants(defs, p)? {
            rows(defs, v, &format!("{path}."), depth - 1, out)?;
            if let Some(i) = v.get("items") {
                for v in variants(defs, i)? {
                    rows(defs, v, &format!("{path}[]."), depth - 1, out)?;
                }
            }
        }
    }
    Ok(())
}

fn by_name(list: &Value) -> Result<BTreeMap<&str, &Value>, String> {
    let tools = list["tools"].as_array().filter(|a| !a.is_empty()).ok_or("tools/list: пусто")?;
    tools.iter().map(|t| Ok((t["name"].as_str().ok_or("tools/list: инструмент без имени")?, t))).collect()
}

/// `handoff` — список сервера с `--handoff`: инструменты, которых нет в обычном, идут с пометкой.
fn render_tools(base: &Value, handoff: &Value) -> Result<String, String> {
    let (base, all) = (by_name(base)?, by_name(handoff)?);
    if let Some(n) = base.iter().find(|(n, t)| all.get(*n) != Some(t)).map(|(n, _)| n) {
        return Err(format!("{n}: с --handoff инструмент другой, справочник этого не показывает"));
    }
    let mut parts = Vec::new();
    for (name, t) in &all {
        let desc = t["description"].as_str().ok_or_else(|| format!("{name}: нет описания"))?;
        let mut s = format!("### {name}\n\n{}\n", desc.trim());
        if !base.contains_key(name) {
            s += "\nAvailable only when the server is started with `--handoff`.\n";
        }
        let schema = &t["inputSchema"];
        known_keys(schema).map_err(|e| format!("{name}: {e}"))?;
        let mut table = String::new();
        rows(&schema["$defs"], schema, "", DEPTH, &mut table).map_err(|e| format!("{name}: {e}"))?;
        if !table.is_empty() {
            s += &format!("\n| argument | type | required | description |\n|---|---|---|---|\n{table}");
        }
        parts.push(s);
    }
    Ok(parts.join("\n"))
}

/// Профиль — эталонный из репозитория: без `--profile` сервер взял бы профиль пользователя.
fn list_tools(extra: &[&str]) -> Result<Value, String> {
    let mut args = vec!["--profile".to_string(), collect::ref_profile().display().to_string()];
    args.extend(extra.iter().map(|s| s.to_string()));
    let mut m = Mcp::spawn(&args, None)?;
    let list = m.init().and_then(|_| m.rpc("tools/list", json!({})));
    let _ = m.finish();
    list
}

fn tools() -> Result<String, String> {
    render_tools(&list_tools(&[])?, &list_tools(&["--handoff"])?)
}

/// Раздел от своего заголовка до следующего `## ` вне блоков кода: (начало тела, конец).
fn section(text: &str, title: &str) -> Option<(usize, usize)> {
    let (mut pos, mut fence, mut start) = (0, false, None);
    for l in text.split_inclusive('\n') {
        if l.starts_with("```") {
            fence = !fence;
        } else if !fence && l.starts_with("## ") {
            if let Some(s) = start {
                return Some((s, pos));
            }
            if l.trim_end() == title {
                start = Some(pos + l.len());
            }
        }
        pos += l.len();
    }
    start.map(|s| (s, pos))
}

/// Новое тело раздела; проза между заголовком и первым `### ` или таблицей сохраняется.
fn replace(text: &str, title: &str, body: &str) -> Result<String, String> {
    let (start, end) = section(text, title).ok_or_else(|| format!("{FILE}: нет раздела «{title}»"))?;
    let prose: String =
        text[start..end].split_inclusive('\n').take_while(|l| !l.starts_with("### ") && !l.starts_with('|')).collect();
    let prose = match prose.trim() {
        "" => String::new(),
        p => format!("{p}\n\n"),
    };
    let gap = if end < text.len() { "\n" } else { "" };
    Ok(format!("{}\n{prose}{}\n{gap}{}", &text[..start], body.trim(), &text[end..]))
}

/// Текст с обновлёнными разделами и заголовки тех, что разошлись.
fn update(text: &str, bodies: &[(&'static str, String)]) -> Result<(String, Vec<&'static str>), String> {
    let (mut new, mut stale) = (text.to_string(), Vec::new());
    for (title, body) in bodies {
        let next = replace(&new, title, body)?;
        if next != new {
            stale.push(*title);
        }
        new = next;
    }
    Ok((new, stale))
}

/// Слово «ADR» с номером или без.
fn adr(l: &str) -> bool {
    l.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with("ADR"))
}

/// Относительный путь в каталоге `tmp/` репозитория; `/tmp/…` — обычный путь пользователя.
fn repo_tmp(l: &str) -> bool {
    l.split(|c: char| !c.is_alphanumeric() && !"/._-".contains(c)).any(|w| w.trim_start_matches("./").starts_with("tmp/"))
}

/// Диск машины разработчика: `/mnt/…`, `D:\…`. `C:\` — пример для читателя (`C:\Users\…` ловит `machine_path`).
fn machine_disk(l: &str) -> bool {
    let drive = |i: usize| {
        let mut before = l[..i].chars().rev();
        before.next().is_some_and(|c| c.is_ascii_alphabetic() && !c.eq_ignore_ascii_case(&'c'))
            && !before.next().is_some_and(char::is_alphanumeric)
    };
    l.contains("/mnt/") || [":\\", ":/"].iter().any(|m| l.match_indices(m).any(|(i, _)| drive(i)))
}

/// Якоря заголовков, как их строит GitHub: повтор получает `-1`, `-2`.
fn anchors(text: &str) -> BTreeSet<String> {
    let (mut fence, mut out) = (false, BTreeSet::new());
    for l in text.lines() {
        if l.starts_with("```") {
            fence = !fence;
        }
        let title = l.trim_start_matches('#');
        if fence || title.len() == l.len() || !title.starts_with(' ') {
            continue;
        }
        let kept = title.trim().chars().filter(|c| c.is_alphanumeric() || " -_".contains(*c));
        let slug = kept.collect::<String>().to_lowercase().replace(' ', "-");
        let free = (1..).map(|n| format!("{slug}-{n}")).find(|s| !out.contains(s));
        out.insert(if out.contains(&slug) { free.unwrap_or_default() } else { slug });
    }
    out
}

/// Относительные ссылки `](путь#якорь)`, которых нет: файла на диске или заголовка в `.md`; `dir` — каталог файла.
fn broken_links(text: &str, dir: &Path) -> Vec<String> {
    let mut bad = Vec::new();
    for (i, l) in text.lines().enumerate() {
        for t in l.split("](").skip(1).filter_map(|r| r.split(')').next()) {
            if t.contains("://") || t.starts_with("mailto:") {
                continue;
            }
            let (file, anchor) = t.split_once('#').unwrap_or((t, ""));
            let path = dir.join(file);
            let found = match anchor {
                "" => path.exists(),
                a if file.is_empty() => anchors(text).contains(a),
                a if file.ends_with(".md") => std::fs::read_to_string(&path).is_ok_and(|s| anchors(&s).contains(a)),
                _ => path.exists(),
            };
            if !found {
                bad.push(format!("{FILE}:{}: ссылка в никуда: {t}", i + 1));
            }
        }
    }
    bad
}

fn internal(text: &str) -> Vec<String> {
    text.lines()
        .enumerate()
        .filter(|(_, l)| machine_path(l) || machine_disk(l) || adr(l) || repo_tmp(l) || INTERNAL.iter().any(|w| l.contains(w)))
        .map(|(i, l)| format!("{FILE}:{}: внутренняя ссылка: {}", i + 1, l.chars().take(100).collect::<String>()))
        .collect()
}

fn run(out: &mut Out, check: bool) -> Result<bool, String> {
    let path = root().join(FILE);
    let old = std::fs::read_to_string(&path).map_err(|e| format!("{FILE}: {e}"))?;
    let bodies = [
        ("## Command reference", commands()?),
        ("## MCP tools", tools()?),
        ("## Profile fields", untra(&["profile", "fields"])?),
    ];
    let (new, stale) = update(&old, &bodies)?;
    let mut bad = internal(&new);
    bad.extend(broken_links(&new, path.parent().unwrap_or(Path::new("."))));
    for b in &bad {
        out.line(b.clone());
    }
    for s in &stale {
        out.line(if check { format!("{FILE}: раздел «{s}» устарел; лечить: ./x docs") } else { format!("{FILE}: раздел «{s}» обновлён") });
    }
    if stale.is_empty() {
        out.line(format!("docs: {FILE} совпадает с программой"));
    } else if !check {
        std::fs::write(&path, new).map_err(|e| format!("{FILE}: {e}"))?;
    }
    Ok(bad.is_empty() && (!check || stale.is_empty()))
}

pub fn gate(out: &mut Out, args: &[String]) -> bool {
    let check = match args {
        [] => false,
        [a] if a == "--check" => true,
        _ => {
            out.line("использование: ./x docs [--check]");
            return false;
        }
    };
    run(out, check).unwrap_or_else(|e| {
        out.line(format!("docs: {e}"));
        false
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = "# T\n\n## A\n\nhand\n\n## Command reference\n\n### untra\n\n```text\n## not a heading\n--x\n```\n\n## Profile fields\n\nprose\n\n| F |\n|---|\n| `a` |\n\nsum\n";

    fn bodies(cmd: &str, fields: &str) -> [(&'static str, String); 2] {
        [("## Command reference", cmd.into()), ("## Profile fields", fields.into())]
    }

    #[test]
    fn same_output_changes_nothing() {
        let b = bodies("### untra\n\n```text\n## not a heading\n--x\n```\n", "| F |\n|---|\n| `a` |\n\nsum\n");
        assert_eq!(update(DOC, &b).unwrap(), (DOC.to_string(), vec![]));
    }

    #[test]
    fn only_changed_section_is_stale_and_prose_stays() {
        let b = bodies("### untra\n\n```text\n## not a heading\n--x\n```\n", "| F |\n|---|\n| `b` |\n");
        let (new, stale) = update(DOC, &b).unwrap();
        assert_eq!(stale, ["## Profile fields"]);
        assert!(new.ends_with("## Profile fields\n\nprose\n\n| F |\n|---|\n| `b` |\n"), "{new}");
        assert_eq!(update(&new, &b).unwrap(), (new.clone(), vec![]));
        assert!(update("# T\n", &b).is_err());
    }

    fn list(field: &str) -> Value {
        json!({"tools": [
            {"name": "b", "description": "B", "inputSchema": {"properties": {}}},
            {"name": "a", "description": "A", "inputSchema": {
                "$defs": {"F": {"type": "object", "required": [field], "properties": {
                    (field): {"type": "integer", "description": "R"}, "v": {"type": ["array", "null"], "items": {"type": "string"}}}}},
                "required": ["x"], "properties": {
                    "y": {"type": ["integer", "null"], "description": "p|q\nr"}, "x": {"type": "string"},
                    "f": {"type": ["array", "null"], "items": {"$ref": "#/$defs/F"}},
                    "o": {"anyOf": [{"$ref": "#/$defs/F"}, {"type": "null"}]}}}},
        ]})
    }

    #[test]
    fn tools_are_sorted_escaped_and_nested() {
        let mut all = list("ref");
        all["tools"].as_array_mut().unwrap().push(json!({"name": "h", "description": "H", "inputSchema": {}}));
        let want = "### a\n\nA\n\n| argument | type | required | description |\n|---|---|---|---|\n\
            | `f` | object[]/null |  |  |\n| `f[].ref` | integer | yes | R |\n| `f[].v` | string[]/null |  |  |\n\
            | `o` | object/null |  |  |\n| `o.ref` | integer | yes | R |\n| `o.v` | string[]/null |  |  |\n\
            | `x` | string | yes |  |\n| `y` | integer/null |  | p\\|q r |\n\n### b\n\nB\n\n\
            ### h\n\nH\n\nAvailable only when the server is started with `--handoff`.\n";
        assert_eq!(render_tools(&list("ref"), &all).unwrap(), want);
        assert!(render_tools(&list("ref"), &list("other")).is_err());
        assert!(render_tools(&json!({"tools": []}), &all).is_err());
    }

    #[test]
    fn renamed_nested_field_is_stale() {
        let body = |f: &str| [("## MCP tools", render_tools(&list(f), &list(f)).unwrap())];
        let (doc, _) = update("## MCP tools\n", &body("ref")).unwrap();
        assert!(update(&doc, &body("ref")).unwrap().1.is_empty());
        assert_eq!(update(&doc, &body("reference")).unwrap().1, ["## MCP tools"]);
    }

    #[test]
    fn self_reference_and_unknown_schema_are_errors() {
        let tool = |p: Value| json!({"tools": [{"name": "a", "description": "A", "inputSchema": {
            "$defs": {"L": {"type": "object", "properties": {"n": {"$ref": "#/$defs/L"}}}}, "properties": {"p": p}}}]});
        for p in [json!({"$ref": "#/$defs/L"}), json!({"$ref": "#/$defs/No"}), json!({})] {
            assert!(render_tools(&tool(p.clone()), &tool(p.clone())).is_err(), "{p}");
        }
    }

    #[test]
    fn internal_references_are_found() {
        assert_eq!(internal("ok\nsee ADR 005\n/Volumes/x\nlog in tmp/out.log\nADR-12\n").len(), 4);
        for bad in ["wait for an ADR", "(ADRs)", "/mnt/e/x", "in `D:\\untra\\x`", "E:/refs", "`tmp/x`", "(./tmp/x)", "see crates/net/SPEC.md", "perf/baseline.json"] {
            assert_eq!(internal(bad).len(), 1, "{bad}");
        }
        for ok in ["QUADRO", "C:\\untra-build\\out", "https://example.com/", "socks5://h:1", "/tmp/page.html", "file:///tmp/a.html", "$HOME/tmp/x"] {
            assert!(internal(ok).is_empty(), "{ok}");
        }
    }

    #[test]
    fn broken_relative_links_are_found() {
        let t = "[a](../docs/usage.md#mcp-tools) [b](https://example.com/#x) [c](#top-it)\n[d](docs/usage.md)\n## Top: `it`\n";
        assert_eq!(broken_links(t, &root().join("docs")), ["docs/usage.md:2: ссылка в никуда: docs/usage.md"]);
        assert_eq!(broken_links("[a](#no)\n[b](../docs/usage.md#no)\n", &root().join("docs")).len(), 2);
        assert_eq!(anchors("# A b\n## A b\n```\n# c\n```\n#d\n"), BTreeSet::from(["a-b".to_string(), "a-b-1".to_string()]));
    }

    fn one(p: Value) -> Result<String, String> {
        let t = json!({"tools": [{"name": "a", "description": "A", "inputSchema": {
            "$defs": {"E": {"type": "string", "enum": ["x", "y"], "default": "x"}}, "properties": {"p": p}}}]});
        render_tools(&t, &t).map(|s| s.lines().last().unwrap_or("").to_string())
    }

    #[test]
    fn limits_are_shown() {
        for (p, want) in [
            (json!({"type": ["integer", "null"], "minimum": 0, "maximum": 255}), "| `p` | integer (0..255)/null |  |  |"),
            (json!({"type": "number", "minimum": 1, "default": 2, "description": "D"}), "| `p` | number (min 1) |  | D Default: `2`. |"),
            (json!({"type": "integer", "maximum": 9}), "| `p` | integer (max 9) |  |  |"),
            (json!({"$ref": "#/$defs/E"}), "| `p` | \"x\"/\"y\" |  | Default: `\"x\"`. |"),
            (json!({"type": "array", "items": {"type": "string", "enum": ["a", "b"]}}), "| `p` | (\"a\"/\"b\")[] |  |  |"),
        ] {
            assert_eq!(one(p).unwrap(), want);
        }
    }

    #[test]
    fn what_cannot_be_shown_is_an_error() {
        for p in [
            json!({"type": "string", "pattern": "a"}),
            json!({"$ref": "#/$defs/E", "enum": ["x"]}),
            json!({"type": "string", "minimum": 1}),
            json!({"type": "integer", "enum": [1], "minimum": 1}),
            json!({"type": "array", "items": {"$ref": "#/$defs/E"}}),
            json!({"anyOf": [{"$ref": "#/$defs/E"}, {"type": "null"}]}),
        ] {
            assert!(one(p.clone()).is_err(), "{p}");
        }
    }

    #[test]
    fn commands_block_is_read() {
        assert_eq!(listed_commands("usage\ncommands:\n  mcp   M\n  run   R\nexamples:\n  untra x\n"), BTreeSet::from(["mcp", "run"]));
    }
}
