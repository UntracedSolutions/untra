//! Форма JS-окружения: `./x collect shape` снимает эталон обходом `window` в Chrome,
//! `./x shape` сравнивает с ним тот же обход в `untra`. Формат — `harness/SPEC.md`, «Форма».

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

use serde_json::{Value, json};

use crate::collect::{self, canon, cfg, pretty, ref_dir, sha_hex};
use crate::{Out, root, untra_bin};

pub const SHAPE_JS: &str = include_str!("../collect/shape.js");
const FORMAT: u64 = 1;
const SECTIONS: [&str; 3] = ["objects", "calls", "async"];

/// Глобалы, которые ставит не V8 и которых нет в IDL (ставит Chrome вручную): не часть ECMAScript.
const NOT_ES: &[&str] = &["chrome"];

/// Глобальные виды воркеров: тот же обход от `self` внутри воркера из blob, эталон — `shape-worker-<вид>.json`
/// в формате `shape.json`.
pub(crate) const WORKER_KINDS: [&str; 2] = ["dedicated", "shared"];

/// Выражение страницы: запускает воркер вида `kind` с обходом `self` и отдаёт его результат (строку JSON).
/// Код воркера не меняет обходимое: `let` верхнего уровня — не свойства глобала, порт приходит слушателю, а не в `onconnect`
/// (его значение обход записал бы).
pub(crate) fn worker_expr(kind: &str) -> String {
    let src = serde_json::to_string(SHAPE_JS).unwrap_or_default();
    format!(
        r#"(() => {{
  const S = {src};
  const kind = {kind:?};
  const body = kind === 'shared'
    ? "let P = null, R = null; addEventListener('connect', (e) => {{ P = e.ports[0]; if (R !== null) P.postMessage(R); }}); (" + S + ")('async').then((r) => {{ R = r; if (P) P.postMessage(r); }}, (e) => {{ R = 'ERR ' + e; if (P) P.postMessage(R); }});"
    : "(" + S + ")('async').then((r) => postMessage(r), (e) => postMessage('ERR ' + e));";
  const url = URL.createObjectURL(new Blob([body], {{ type: 'text/javascript' }}));
  return new Promise((res, rej) => {{
    const done = (d) => (typeof d === 'string' && !d.startsWith('ERR ') ? res(d) : rej(new Error('воркер ' + kind + ': ' + d)));
    if (kind === 'shared') {{
      const w = new SharedWorker(url);
      w.port.onmessage = (e) => done(e.data);
      w.onerror = () => rej(new Error('SharedWorker: ошибка'));
    }} else {{
      const w = new Worker(url);
      w.onmessage = (e) => done(e.data);
      w.onerror = (e) => rej(new Error('Worker: ' + (e.message || 'ошибка')));
    }}
  }});
}})()"#
    )
}

const PROBE_OK: &str = "запущен";

/// Выражение страницы: запускается ли воркер вида `kind` — пустой воркер отвечает одним сообщением.
/// Отказ страница ловит и отдаёт строкой, чтобы сбой самого untra с ним не смешивался.
fn worker_probe(kind: &str) -> String {
    format!(
        r#"(async () => {{
  const shared = {kind:?} === 'shared';
  try {{
    return await new Promise((res, rej) => {{
      const body = shared
        ? "addEventListener('connect', (e) => e.ports[0].postMessage(1));"
        : "postMessage(1);";
      const url = URL.createObjectURL(new Blob([body], {{ type: 'text/javascript' }}));
      const w = shared ? new SharedWorker(url) : new Worker(url);
      w.onerror = (e) => rej(new Error(e.message || 'событие error'));
      (shared ? w.port : w).onmessage = () => res({PROBE_OK:?});
    }});
  }} catch (e) {{
    return 'отказ: ' + e;
  }}
}})()"#
    )
}

fn worker_file(kind: &str) -> String {
    format!("shape-worker-{kind}.json")
}

// ---------- текст эталона: одна строка на объект ----------

fn to_text(v: &Value) -> String {
    let empty = serde_json::Map::new();
    let obj = v.as_object().unwrap_or(&empty);
    let mut top: Vec<&String> = obj.keys().collect();
    top.sort();
    let mut parts = Vec::new();
    for k in top {
        let key = serde_json::to_string(k).expect("json");
        match &obj[k] {
            Value::Object(m) => {
                let mut ks: Vec<&String> = m.keys().collect();
                ks.sort();
                let lines: Vec<String> = ks
                    .iter()
                    .map(|p| {
                        format!(
                            "{}: {}",
                            serde_json::to_string(p).expect("json"),
                            serde_json::to_string(&canon(m[*p].clone())).expect("json")
                        )
                    })
                    .collect();
                parts.push(format!("{key}: {{\n{}\n}}", lines.join(",\n")));
            }
            o => parts.push(format!("{key}: {}", serde_json::to_string(o).expect("json"))),
        }
    }
    format!("{{\n{}\n}}\n", parts.join(",\n"))
}

fn parse(text: &str, who: &str) -> Result<Value, String> {
    let v: Value =
        serde_json::from_str(text).map_err(|e| format!("{who}: результат не JSON: {e}"))?;
    if v["format"] != json!(FORMAT) || !v["objects"].is_object() || !v["calls"].is_object() {
        return Err(format!("{who}: не формат {FORMAT} (нет objects/calls)"));
    }
    Ok(v)
}

// ---------- сбор ----------

fn snapshot_expr(expr: &str) -> Result<(String, String, String), String> {
    let c = cfg()?;
    let (s, product) = collect::eval_in_chrome(&c, expr, 180)?;
    let v = parse(&s, "Chrome")?;
    Ok((to_text(&v), product, c.version))
}

fn section_diff(a: &Value, b: &Value) -> Vec<String> {
    let mut d = Vec::new();
    for s in SECTIONS {
        let empty = serde_json::Map::new();
        let x = a[s].as_object().unwrap_or(&empty);
        let y = b[s].as_object().unwrap_or(&empty);
        let keys: BTreeSet<&String> = x.keys().chain(y.keys()).collect();
        for k in keys {
            if x.get(k) != y.get(k) {
                d.push(format!("{s}/{k}"));
            }
        }
    }
    d
}

pub fn collect_shape(out: &mut Out, args: &[String]) -> bool {
    if args.iter().any(|a| a == "--workers") {
        return WORKER_KINDS.iter().all(|k| collect_one(out, args, &worker_expr(k), &worker_file(k), "shape_worker_script_sha256"));
    }
    collect_one(out, args, &format!("({SHAPE_JS})('async')"), "shape.json", "shape_script_sha256")
}

/// Снимает эталон обходом `expr` в Chrome в файл `file` каталога эталона (с `--verify` — только сверка);
/// `sha_key` — поле `meta.json` с sha256 скрипта обхода: своё у окна и у воркеров, снимаются они порознь.
fn collect_one(out: &mut Out, args: &[String], expr: &str, file: &str, sha_key: &str) -> bool {
    let verify = args.iter().any(|a| a == "--verify");
    let snapshot = || snapshot_expr(expr);
    let first = match snapshot() {
        Ok(s) => s,
        Err(e) => {
            out.line(format!("сбор: {e}"));
            return false;
        }
    };
    if verify {
        let second = match snapshot() {
            Ok(s) => s,
            Err(e) => {
                out.line(format!("сбор (второй): {e}"));
                return false;
            }
        };
        let mut ok = true;
        if first.0 != second.0 {
            let a: Value = serde_json::from_str(&first.0).unwrap_or(Value::Null);
            let b: Value = serde_json::from_str(&second.0).unwrap_or(Value::Null);
            let d = section_diff(&a, &b);
            out.line(format!("расхождения между двумя снимками: {}", d.len()));
            for p in d.iter().take(30) {
                out.line(format!("  {p}"));
            }
            ok = false;
        }
        match std::fs::read_to_string(ref_dir(&first.2).join(file)) {
            Ok(t) if t == first.0 => {}
            Ok(t) => {
                let b: Value = serde_json::from_str(&t).unwrap_or(Value::Null);
                let a: Value = serde_json::from_str(&first.0).unwrap_or(Value::Null);
                let d = section_diff(&a, &b);
                out.line(format!("расхождения снимка с записанным эталоном: {}", d.len()));
                for p in d.iter().take(15) {
                    out.line(format!("  {p}"));
                }
                ok = false;
            }
            Err(_) => out.line("записанного эталона нет: сравнены только два снимка"),
        }
        if ok {
            out.line(format!("collect shape --verify ({file}): снимки совпадают побайтно"));
        }
        return ok;
    }
    let (text, product, version) = first;
    let dir = ref_dir(&version);
    let Ok(meta_txt) = std::fs::read_to_string(dir.join("meta.json")) else {
        out.line("нет meta.json: сначала ./x collect values");
        return false;
    };
    let Ok(mut meta) = serde_json::from_str::<Value>(&meta_txt) else {
        out.line("meta.json не разбирается");
        return false;
    };
    if meta["chrome_product"] != json!(product) {
        out.line(format!("Chrome {product}, а эталон снят с {}", meta["chrome_product"]));
        return false;
    }
    meta["files"][file] = json!(sha_hex(text.as_bytes()));
    meta[sha_key] = json!(sha_hex(SHAPE_JS.as_bytes()));
    if let Err(e) = std::fs::write(dir.join(file), &text)
        .and_then(|_| std::fs::write(dir.join("meta.json"), pretty(&meta)))
    {
        out.line(format!("запись эталона: {e}"));
        return false;
    }
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    out.line(format!("записано: {}", dir.join(file).display()));
    out.line(format!(
        "{file}: {} байт, объектов {}, вызовов {}, асинхронных исходов {}",
        text.len(),
        v["objects"].as_object().map_or(0, |m| m.len()),
        v["calls"].as_object().map_or(0, |m| m.len()),
        v["async"].as_object().map_or(0, |m| m.len()),
    ));
    true
}

// ---------- модель ----------

#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Key {
    pub(crate) name: String,
    pub(crate) flags: String,
    pub(crate) accessor: bool,
    /// данные: значение; аксессор: `get=… set=… [value=…]`
    pub(crate) val: String,
}

#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Rec {
    pub(crate) func: bool,
    pub(crate) class: String,
    pub(crate) ext: String,
    pub(crate) proto: Option<String>,
    pub(crate) ctor: bool,
    pub(crate) src: Option<String>,
    pub(crate) keys: Vec<Key>,
}

fn s(v: &Value) -> String {
    match v {
        Value::String(x) => x.clone(),
        Value::Null => "—".into(),
        o => o.to_string(),
    }
}

fn rec(v: &Value, fn_proto: &Option<String>) -> Rec {
    if let Some(c) = v.as_str() {
        // "f<length> <name>" — обычная встроенная функция
        let body = c.strip_prefix('f').unwrap_or(c);
        let (len, name) = body.split_once(' ').unwrap_or((body, ""));
        let key = |n: &str, val: String| Key {
            name: n.into(),
            flags: "c".into(),
            accessor: false,
            val,
        };
        return Rec {
            func: true,
            class: "Function".into(),
            ext: "true".into(),
            proto: fn_proto.clone(),
            ctor: false,
            src: None,
            keys: vec![key("length", format!("d:{len}")), key("name", format!("s:{name}"))],
        };
    }
    let keys = v["k"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|e| {
                    let accessor = e[2] == json!("a") && e.as_array().is_some_and(|x| x.len() >= 5);
                    let val = if accessor {
                        let mut t = format!("get={} set={}", s(&e[3]), s(&e[4]));
                        if let Some(x) = e.get(5) {
                            t.push_str(&format!(" value={}", s(x)));
                        }
                        t
                    } else {
                        s(&e[2])
                    };
                    Key {
                        name: s(&e[0]),
                        flags: s(&e[1]),
                        accessor,
                        val,
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    Rec {
        func: v["t"] == json!("f"),
        class: s(&v["c"]),
        ext: v.get("x").map_or("true".into(), s),
        proto: v["p"].as_str().map(str::to_string),
        ctor: v.get("n").is_some(),
        src: v.get("s").map(s),
        keys,
    }
}

pub(crate) struct Shape {
    pub(crate) objects: BTreeMap<String, Rec>,
    pub(crate) calls: BTreeMap<String, String>,
    pub(crate) asyncs: Option<BTreeMap<String, String>>,
}

pub(crate) fn shape(v: &Value) -> Shape {
    let fn_proto = v["fnProto"].as_str().map(str::to_string);
    let strs = |x: &Value| -> BTreeMap<String, String> {
        x.as_object()
            .map(|m| m.iter().map(|(k, v)| (k.clone(), s(v))).collect())
            .unwrap_or_default()
    };
    Shape {
        objects: v["objects"]
            .as_object()
            .map(|m| m.iter().map(|(k, v)| (k.clone(), rec(v, &fn_proto))).collect())
            .unwrap_or_default(),
        calls: strs(&v["calls"]),
        asyncs: v.get("async").map(strs),
    }
}

/// Первая составляющая пути: глобал или `%скрытый объект%`.
pub(crate) fn root_of(path: &str) -> &str {
    if let Some(rest) = path.strip_prefix('%') {
        return match rest.find('%') {
            Some(i) => &path[..i + 2],
            None => path,
        };
    }
    let end = path.find(['.', '<']).unwrap_or(path.len());
    &path[..end]
}

// ---------- часть ECMAScript ----------

/// Имена интерфейсов и членов `Window` из IDL Chromium на томе (`window.idl`, частичные
/// интерфейсы и миксины, которые включает `Window`). Разбор текстовый и независимый от генератора `crates/bindings`.
fn idl_names() -> BTreeSet<String> {
    fn walk(dir: &std::path::Path, acc: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, acc);
            } else if p.extension().is_some_and(|x| x == "idl")
                && let Ok(t) = std::fs::read_to_string(&p)
            {
                acc.push(t);
            }
        }
    }
    let mut files = Vec::new();
    walk(&root().join("third_party/chromium-data"), &mut files);
    // без комментариев
    let clean: Vec<String> = files
        .iter()
        .map(|t| {
            let mut o = String::new();
            let mut rest = t.as_str();
            while let Some(i) = rest.find("/*") {
                o.push_str(&rest[..i]);
                rest = rest[i..].find("*/").map_or("", |j| &rest[i + j + 2..]);
            }
            o.push_str(rest);
            o.lines()
                .map(|l| l.split("//").next().unwrap_or(""))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .collect();
    let mut mixins: BTreeSet<String> = BTreeSet::new();
    for t in &clean {
        for l in t.lines() {
            let w: Vec<&str> = l.split_whitespace().collect();
            if w.len() >= 3 && w[0] == "Window" && w[1] == "includes" {
                mixins.insert(w[2].trim_end_matches(';').to_string());
            }
        }
    }
    let mut names = BTreeSet::new();
    let ident = |x: &str| -> String {
        x.trim_start()
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect()
    };
    for t in &clean {
        // `namespace X`, `LegacyWindowAlias=X | (X, Y)`, `LegacyFactoryFunction=X(…)`
        for (i, _) in t.match_indices("namespace ") {
            names.insert(ident(&t[i + "namespace ".len()..]));
        }
        for attr in ["LegacyWindowAlias=", "LegacyFactoryFunction="] {
            for (i, _) in t.match_indices(attr) {
                let after = t[i + attr.len()..].trim_start();
                match after.strip_prefix('(') {
                    Some(list) => {
                        for n in list.split(')').next().unwrap_or("").split(',') {
                            names.insert(ident(n));
                        }
                    }
                    None => {
                        names.insert(ident(after));
                    }
                }
            }
        }
        let mut rest = t.as_str();
        while let Some(i) = rest.find("interface ") {
            let after = &rest[i + "interface ".len()..];
            let (is_mixin, after) = match after.trim_start().strip_prefix("mixin ") {
                Some(a) => (true, a),
                None => (false, after),
            };
            let name: String = after
                .trim_start()
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let Some(open) = after.find('{') else { break };
            let Some(close) = after[open..].find("};") else { break };
            let body = &after[open + 1..open + close];
            rest = &after[open + close..];
            if !is_mixin {
                names.insert(name.clone());
            }
            let wanted = if is_mixin { mixins.contains(&name) } else { name == "Window" };
            if !wanted {
                continue;
            }
            // расширенные атрибуты [..] убираются с учётом вложенности
            let mut flat = String::new();
            let mut depth = 0;
            for c in body.chars() {
                match c {
                    '[' => depth += 1,
                    ']' => depth -= 1,
                    _ if depth == 0 => flat.push(c),
                    _ => {}
                }
            }
            for m in flat.split(';') {
                let ident = |x: &str| -> String {
                    x.trim_end()
                        .chars()
                        .rev()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect()
                };
                let n = if let Some(p) = m.find('(') {
                    ident(&m[..p])
                } else if let Some(p) = m.find('=') {
                    ident(&m[..p])
                } else {
                    ident(m)
                };
                if !n.is_empty() {
                    names.insert(n);
                }
            }
        }
    }
    names
}

/// Глобальный объект по ECMA-262 (раздел «The Global Object») и ECMA-402 (`Intl`), плюс то, что
/// ставит сам V8: `console`, `WebAssembly`, `Temporal`. Только для перекрёстной проверки
/// (`--es --list`): чем отбор по IDL отличается от известного списка — так виден новый глобал V8.
const ES_KNOWN: &[&str] = &[
    "Object", "Function", "Array", "Number", "parseFloat", "parseInt", "Infinity", "NaN",
    "undefined", "Boolean", "String", "Symbol", "Date", "Promise", "RegExp", "Error",
    "AggregateError", "EvalError", "RangeError", "ReferenceError", "SyntaxError", "TypeError",
    "URIError", "SuppressedError", "globalThis", "JSON", "Math", "Intl", "ArrayBuffer", "Atomics",
    "Uint8Array", "Int8Array", "Uint16Array", "Int16Array", "Uint32Array", "Int32Array",
    "BigUint64Array", "BigInt64Array", "Uint8ClampedArray", "Float32Array", "Float64Array",
    "Float16Array", "DataView", "Map", "BigInt", "Set", "Iterator", "WeakMap", "WeakSet", "Proxy",
    "Reflect", "FinalizationRegistry", "WeakRef", "DisposableStack", "AsyncDisposableStack",
    "decodeURI", "decodeURIComponent", "encodeURI", "encodeURIComponent", "escape", "unescape",
    "eval", "isFinite", "isNaN", "console", "WebAssembly", "SharedArrayBuffer", "Temporal",
];

/// Глобалы части ECMAScript: ключи глобального объекта эталона, не объявленные в IDL Chromium
/// (интерфейсы, пространства имён, псевдонимы, фабричные функции, члены `Window`) и не входящие в
/// `NOT_ES`. Второе значение — отличия от `ES_KNOWN` в обе стороны (`+новое`, `-пропавшее`).
fn es_globals(reference: &Shape) -> (BTreeSet<String>, Vec<String>) {
    let web = idl_names();
    let mut es = BTreeSet::new();
    if let Some(g) = reference.objects.get("globalThis") {
        for k in &g.keys {
            let n = k.name.as_str();
            if !web.contains(n) && !NOT_ES.contains(&n) {
                es.insert(k.name.clone());
            }
        }
    }
    let mut delta: Vec<String> = es
        .iter()
        .filter(|n| !ES_KNOWN.contains(&n.as_str()))
        .map(|n| format!("+{n}"))
        .collect();
    delta.extend(
        ES_KNOWN
            .iter()
            .filter(|n| !es.contains(**n))
            .map(|n| format!("-{n}")),
    );
    (es, delta)
}

// ---------- сравнение ----------

pub(crate) const KINDS: [&str; 12] = [
    "нет объекта",
    "лишний объект",
    "вид объекта",
    "прототип",
    "текст функции",
    "нет свойства",
    "лишнее свойство",
    "флаги свойства",
    "значение свойства",
    "порядок ключей",
    "исход неверного вызова",
    "асинхронная часть",
];

pub(crate) struct Diff {
    pub(crate) kind: usize,
    pub(crate) path: String,
    pub(crate) detail: String,
    /// Вес для храповика: отсутствующий объект весит как он сам, его свойства и его вызовы,
    /// иначе удаление объекта с расхождениями уменьшало бы счёт.
    pub(crate) weight: usize,
}

pub(crate) struct Report {
    pub(crate) diffs: Vec<Diff>,
    objects: usize,
    props: usize,
    calls: usize,
    same_objects: usize,
}

pub(crate) fn compare(r: &Shape, g: &Shape, es: Option<&BTreeSet<String>>) -> Report {
    let in_scope = |path: &str| -> bool {
        match es {
            None => true,
            Some(set) => {
                let root = root_of(path);
                path == "globalThis"
                    || (root.starts_with('%') && !root.starts_with("%web:"))
                    || (root != "globalThis" && set.contains(root))
            }
        }
    };
    let key_scope = |path: &str, key: &str| -> bool {
        match es {
            Some(set) if path == "globalThis" => set.contains(key),
            _ => true,
        }
    };
    let mut d = Vec::new();
    let mut push = |kind: usize, path: String, detail: String| {
        d.push(Diff {
            kind,
            path,
            detail,
            weight: 1,
        })
    };
    let mut missing: Vec<(String, usize)> = Vec::new();
    let (mut objects, mut props, mut same) = (0, 0, 0);
    for (path, a) in r.objects.iter().filter(|(p, _)| in_scope(p)) {
        objects += 1;
        let Some(b) = g.objects.get(path) else {
            let keys = a.keys.iter().filter(|k| key_scope(path, &k.name)).count();
            props += keys;
            let calls = [path.clone(), format!("{path}<new>")]
                .iter()
                .filter(|c| r.calls.contains_key(*c))
                .count();
            missing.push((path.clone(), keys + calls));
            push(0, path.clone(), String::new());
            continue;
        };
        // порядок ключей глобального объекта в части ES не сравнивается: между ними стоят чужие
        let with_order = es.is_none() || path != "globalThis";
        let before = objects_diffs(&mut push, path, a, b, &key_scope, with_order, &mut props);
        if before == 0 {
            same += 1;
        }
    }
    for path in g.objects.keys().filter(|p| in_scope(p)) {
        if !r.objects.contains_key(path) {
            push(1, path.clone(), String::new());
        }
    }
    let obj_of = |c: &str| c.strip_suffix("<new>").unwrap_or(c).to_string();
    let mut calls = 0;
    for (c, want) in r.calls.iter().filter(|(c, _)| in_scope(c)) {
        calls += 1;
        if !g.objects.contains_key(&obj_of(c)) {
            continue;
        }
        match g.calls.get(c) {
            Some(got) if got == want => {}
            Some(got) => push(10, c.clone(), format!("{want} → {got}")),
            None => push(10, c.clone(), format!("{want} → нет")),
        }
    }
    for (c, got) in g.calls.iter().filter(|(c, _)| in_scope(c)) {
        if !r.calls.contains_key(c) && r.objects.contains_key(&obj_of(c)) {
            push(10, c.clone(), format!("нет → {got}"));
        }
    }
    if let Some(ra) = &r.asyncs {
        match &g.asyncs {
            None if es.is_none() => push(11, "async".into(), "не поддержано".into()),
            None => {}
            Some(ga) => {
                for (c, want) in ra.iter().filter(|(c, _)| in_scope(c)) {
                    if g.objects.contains_key(&obj_of(c)) && ga.get(c) != Some(want) {
                        let got = ga.get(c).map_or("нет", String::as_str);
                        push(11, c.clone(), format!("{want} → {got}"));
                    }
                }
            }
        }
    }
    for (path, extra) in missing {
        if let Some(x) = d.iter_mut().find(|x| x.kind == 0 && x.path == path) {
            x.weight += extra;
        }
    }
    Report {
        diffs: d,
        objects,
        props,
        calls,
        same_objects: same,
    }
}

/// Сравнивает две записи одного объекта; возвращает число найденных расхождений.
fn objects_diffs(
    push: &mut impl FnMut(usize, String, String),
    path: &str,
    a: &Rec,
    b: &Rec,
    key_scope: &impl Fn(&str, &str) -> bool,
    with_order: bool,
    props: &mut usize,
) -> usize {
    let mut n = 0;
    let mut hit = |kind: usize, p: String, detail: String| {
        n += 1;
        push(kind, p, detail);
    };
    let kind = |x: &Rec| format!("{} {} ext={} ctor={}", if x.func { "function" } else { "object" }, x.class, x.ext, x.ctor);
    if kind(a) != kind(b) {
        hit(2, path.into(), format!("{} → {}", kind(a), kind(b)));
    }
    if a.proto != b.proto {
        let f = |x: &Option<String>| x.clone().unwrap_or_else(|| "null".into());
        hit(3, path.into(), format!("{} → {}", f(&a.proto), f(&b.proto)));
    }
    if a.src != b.src {
        let f = |x: &Option<String>| x.clone().unwrap_or_else(|| "[native code]".into());
        hit(4, path.into(), format!("{} → {}", f(&a.src), f(&b.src)));
    }
    let child = |k: &str| {
        if path == "globalThis" {
            k.to_string()
        } else {
            format!("{path}.{k}")
        }
    };
    let bk: BTreeMap<&str, &Key> = b.keys.iter().map(|k| (k.name.as_str(), k)).collect();
    let ak: BTreeSet<&str> = a.keys.iter().map(|k| k.name.as_str()).collect();
    for k in a.keys.iter().filter(|k| key_scope(path, &k.name)) {
        *props += 1;
        let Some(o) = bk.get(k.name.as_str()) else {
            hit(5, child(&k.name), String::new());
            continue;
        };
        if k.flags != o.flags || k.accessor != o.accessor {
            let f = |x: &Key| format!("{}{}", if x.accessor { "аксессор " } else { "" }, if x.flags.is_empty() { "-" } else { &x.flags });
            hit(7, child(&k.name), format!("{} → {}", f(k), f(o)));
        }
        if k.accessor == o.accessor && k.val != o.val {
            hit(8, child(&k.name), format!("{} → {}", k.val, o.val));
        }
    }
    for k in b.keys.iter().filter(|k| key_scope(path, &k.name)) {
        if !ak.contains(k.name.as_str()) {
            hit(6, child(&k.name), String::new());
        }
    }
    if with_order {
        let common_a: Vec<&str> = a.keys.iter().map(|k| k.name.as_str()).filter(|k| bk.contains_key(k)).collect();
        let common_b: Vec<&str> = b.keys.iter().map(|k| k.name.as_str()).filter(|k| ak.contains(k)).collect();
        if let Some(i) = (0..common_a.len()).find(|&i| common_a[i] != common_b[i]) {
            hit(9, path.into(), format!("с ключа {}: в эталоне {}, получено {}", i, common_a[i], common_b[i]));
        }
    }
    n
}

// ---------- ворота ----------

/// Собственные ключи объектов эталона формы: путь объекта -> имена ключей (ADR 023).
pub(crate) fn reference_keys() -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    reference_keys_of(&load_reference()?)
}

/// Владельцы и ключи эталона формы из каталога эталона `dir` (любой платформы).
pub(crate) fn reference_keys_in(dir: &std::path::Path) -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    let file = dir.join("shape.json");
    let text = std::fs::read_to_string(&file)
        .map_err(|_| format!("нет эталона формы {}: ./x collect shape", file.display()))?;
    reference_keys_of(&parse(&text, "эталон")?)
}

fn reference_keys_of(v: &Value) -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    let r = shape(v);
    Ok(r.objects
        .into_iter()
        .map(|(p, rec)| (p, rec.keys.into_iter().map(|k| k.name).collect()))
        .collect())
}

fn load_reference() -> Result<Value, String> {
    load_reference_in(&ref_dir(&cfg()?.version))
}

/// Эталон формы из каталога `dir` (любой платформы).
pub(crate) fn load_reference_in(dir: &std::path::Path) -> Result<Value, String> {
    load_reference_file(dir, "shape.json")
}

fn load_reference_file(dir: &std::path::Path, name: &str) -> Result<Value, String> {
    let file = dir.join(name);
    let text = std::fs::read_to_string(&file)
        .map_err(|_| format!("нет эталона формы {}: ./x collect shape", file.display()))?;
    parse(&text, "эталон")
}

fn run_untra_shape() -> Result<Value, String> {
    run_untra_shape_with(&crate::collect::ref_profile(), false)
}

/// Обход в `untra` с профилем `profile`; `allow_arch` снимает проверку архитектуры профиля
/// (профиль другой платформы, чем хост, как у ворот с `UNTRA_GATE_PLATFORM`).
pub(crate) fn run_untra_shape_with(profile: &std::path::Path, allow_arch: bool) -> Result<Value, String> {
    run_untra_expr(profile, allow_arch, &format!("({SHAPE_JS})('async')"))
}

fn run_untra_expr(profile: &std::path::Path, allow_arch: bool, expr: &str) -> Result<Value, String> {
    parse(&run_untra_text(profile, allow_arch, expr)?, "untra")
}

fn run_untra_text(profile: &std::path::Path, allow_arch: bool, expr: &str) -> Result<String, String> {
    let page = root().join("harness/pages/shape.html");
    let o = Command::new(untra_bin())
        .arg("run")
        .arg(&page)
        // Как у эталона: страница сборщика открыта с http://127.0.0.1 (безопасный контекст),
        // профиль — построенный из того же эталона.
        .arg("--url")
        .arg("http://127.0.0.1/shape.html")
        .arg("--profile")
        .arg(profile)
        .arg("--eval")
        .arg(expr)
        .envs(allow_arch.then_some(("UNTRA_ALLOW_ARCH_MISMATCH", "1")))
        .output()
        .map_err(|e| format!("запуск untra: {e}"))?;
    if !o.status.success() {
        let err = String::from_utf8_lossy(&o.stderr);
        let first: Vec<&str> = err.lines().take(3).collect();
        return Err(format!("untra не выполнил обход: {}", first.join(" | ")));
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

fn clip(t: &str, n: usize) -> String {
    if t.chars().count() <= n {
        t.to_string()
    } else {
        format!("{}…", t.chars().take(n).collect::<String>())
    }
}

fn report(out: &mut Out, title: &str, rep: &Report, list: bool, grep: Option<&str>, skip: usize) {
    out.line(format!(
        "{title}: в эталоне объектов {}, свойств {}, вызовов {}; объектов совпало полностью {}; расхождений {}",
        rep.objects,
        rep.props,
        rep.calls,
        rep.same_objects,
        rep.diffs.len()
    ));
    let mut by_kind = [0usize; KINDS.len()];
    for d in &rep.diffs {
        by_kind[d.kind] += 1;
    }
    for (i, n) in by_kind.iter().enumerate().filter(|(_, n)| **n > 0) {
        out.line(format!("  {}: {n}", KINDS[i]));
    }
    if list {
        let mut lines: Vec<String> = rep
            .diffs
            .iter()
            .map(|d| {
                if d.detail.is_empty() {
                    format!("{}: {}", KINDS[d.kind], d.path)
                } else {
                    format!("{}: {}: {}", KINDS[d.kind], d.path, clip(&d.detail, 160))
                }
            })
            .filter(|l| grep.is_none_or(|g| l.contains(g)))
            .collect();
        lines.sort();
        let total = lines.len();
        for l in lines.into_iter().skip(skip).take(38) {
            out.line(l);
        }
        if total > skip + 38 {
            out.line(format!("… ещё {} (--skip {})", total - skip - 38, skip + 38));
        }
        return;
    }
    let mut groups: BTreeMap<&str, usize> = BTreeMap::new();
    for d in &rep.diffs {
        *groups.entry(root_of(&d.path)).or_default() += 1;
    }
    let mut g: Vec<(&str, usize)> = groups.into_iter().collect();
    g.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    out.line(format!("крупнейшие группы по глобалу (всего групп {}):", g.len()));
    for (name, n) in g.iter().take(30) {
        out.line(format!("  {name}: {n}"));
    }
}

fn self_check(out: &mut Out, reference: &Value) -> bool {
    let r = shape(reference);
    let same = compare(&r, &shape(reference), None);
    let mut ok = same.diffs.is_empty();
    out.line(format!("эталон против себя: расхождений {}", same.diffs.len()));
    // порча в памяти: по одному изменению каждого вида, каждое должно быть найдено своим видом
    let Some((path, _)) = r.objects.iter().find(|(p, x)| !x.func && x.keys.len() >= 3 && *p != "globalThis") else {
        out.line("в эталоне нет объекта с тремя свойствами");
        return false;
    };
    let call = r.calls.keys().next().cloned().unwrap_or_default();
    type Spoil = fn(&mut Shape, &str, &str);
    let cases: [(usize, Spoil); 12] = [
        (0, |s, p, _| { s.objects.remove(p); }),
        (1, |s, p, _| {
            let copy = s.objects[p].clone();
            s.objects.insert("лишний объект".into(), copy);
        }),
        (4, |s, _, c| {
            let f = c.strip_suffix("<new>").unwrap_or(c);
            s.objects.get_mut(f).expect("функция").src = Some("function f() {}".into());
        }),
        (11, |s, _, _| {
            let a = s.asyncs.as_mut().expect("async");
            let k = a.keys().next().cloned().expect("запись async");
            a.insert(k, "=испорчено".into());
        }),
        (2, |s, p, _| s.objects.get_mut(p).expect("объект").class.push('X')),
        (3, |s, p, _| s.objects.get_mut(p).expect("объект").proto = Some("нет такого".into())),
        (5, |s, p, _| { s.objects.get_mut(p).expect("объект").keys.remove(0); }),
        (6, |s, p, _| s.objects.get_mut(p).expect("объект").keys.push(Key { name: "лишнее".into(), flags: "w".into(), accessor: false, val: "u".into() })),
        (7, |s, p, _| s.objects.get_mut(p).expect("объект").keys[0].flags.push('?')),
        (8, |s, p, _| s.objects.get_mut(p).expect("объект").keys[0].val.push('?')),
        (9, |s, p, _| s.objects.get_mut(p).expect("объект").keys.swap(0, 2)),
        (10, |s, _, c| { s.calls.insert(c.to_string(), "=испорчено".into()); }),
    ];
    for (kind, spoil) in cases {
        let mut bad = shape(reference);
        spoil(&mut bad, path, &call);
        // порча на стороне «получено» для вида «нет объекта», иначе это «лишний объект»
        let rep = compare(&r, &bad, None);
        let found = rep.diffs.iter().any(|d| d.kind == kind);
        if !found {
            ok = false;
        }
        out.line(format!("  порча «{}»: {}", KINDS[kind], if found { "найдена" } else { "НЕ НАЙДЕНА" }));
    }
    ok
}

/// Храповик формы: расхождений не больше порога. Пороги — константы сопровождающего: после каждой
/// принятой партии привязок опускаются до достигнутого, исполнитель их не меняет.
const FULL_DIFFS_MAX: usize = 14;
const ES_DIFFS_MAX: usize = 1;
/// Ожидание храповика для глобала воркера.
#[derive(Clone, Copy)]
enum WorkerMax {
    /// Воркер в untra не запускается: форма не измеряется, порога нет.
    NotRunning,
    /// Воркер запускается: вес расхождений не больше.
    Max(usize),
}

/// То же для глобалов воркеров, в порядке `WORKER_KINDS`; отдельно от окна.
const WORKER_DIFFS_MAX: [WorkerMax; WORKER_KINDS.len()] = [WorkerMax::Max(11), WorkerMax::NotRunning];

/// Часть `./x ratchet`: число расхождений формы не выросло; флаги возможностей V8 в
/// `crates/page` совпадают с `versions.toml` (`[v8].feature_flags`, ADR 012 п. 5), как и таблица
/// перестановки ключей (`[v8.key_order].moves`, ADR 019).
pub fn ratchet(out: &mut Out) -> bool {
    let mut ok = true;
    let versions = std::fs::read_to_string(root().join("versions.toml"))
        .ok()
        .and_then(|t| t.parse::<toml::Table>().ok())
        .unwrap_or_default();
    let flags: Vec<String> = versions
        .get("v8")
        .and_then(|v| v.get("feature_flags"))
        .and_then(|f| f.as_array())
        .into_iter()
        .flatten()
        .filter_map(|x| x.as_str().map(str::to_string))
        .collect();
    let page = std::fs::read_to_string(root().join("crates/page/src/lib.rs")).unwrap_or_default();
    let in_page: Vec<&str> = page
        .split('"')
        .skip(1)
        .step_by(2)
        .filter(|s| s.starts_with("--") && !s.contains(' '))
        .collect();
    if flags.is_empty() || flags.iter().map(String::as_str).collect::<Vec<_>>() != in_page {
        out.line(format!(
            "флаги V8: versions.toml {flags:?}, crates/page/src/lib.rs {in_page:?}"
        ));
        ok = false;
    }
    // ADR 019: таблица перестановки ключей в `crates/page` совпадает с `[v8.key_order].moves`.
    let moves: Vec<String> = versions
        .get("v8")
        .and_then(|v| v.get("key_order"))
        .and_then(|k| k.get("moves"))
        .and_then(|m| m.as_array())
        .into_iter()
        .flatten()
        .filter_map(|row| row.as_array())
        .flatten()
        .filter_map(|x| x.as_str().map(str::to_string))
        .collect();
    let table: Vec<&str> = page
        .split_once("const V8_KEY_ORDER")
        .and_then(|(_, rest)| rest.split_once("];"))
        .map(|(body, _)| body.split('"').skip(1).step_by(2).collect())
        .unwrap_or_default();
    if moves.iter().map(String::as_str).collect::<Vec<_>>() != table {
        out.line(format!(
            "порядок ключей V8: versions.toml {moves:?}, crates/page/src/lib.rs {table:?}"
        ));
        ok = false;
    }
    // ADR 023: записанное полевое состояние признаков воспроизводится инструментом.
    if !crate::features::ratchet(out) {
        ok = false;
    }
    let (reference, got) = match (load_reference(), run_untra_shape()) {
        (Ok(r), Ok(g)) => (shape(&r), shape(&g)),
        (Err(e), _) | (_, Err(e)) => {
            out.line(e);
            return false;
        }
    };
    let (es, _) = es_globals(&reference);
    let full = weigh(&compare(&reference, &got, None));
    let es_n = weigh(&compare(&reference, &got, Some(&es)));
    out.line(format!(
        "вес расхождений формы {full} (порог {FULL_DIFFS_MAX}), части ECMAScript {es_n} (порог {ES_DIFFS_MAX})"
    ));
    if full < FULL_DIFFS_MAX || es_n < ES_DIFFS_MAX {
        out.line("стало лучше порога: сопровождающему опустить пороги в harness/src/shape.rs");
    }
    let workers = ratchet_workers(out);
    ok && workers && full <= FULL_DIFFS_MAX && es_n <= ES_DIFFS_MAX
}

fn weigh(rep: &Report) -> usize {
    rep.diffs.iter().map(|d| d.weight).sum()
}

/// Храповик формы глобала воркеров. Эталон воркеров снят не на всех платформах: где его нет, это печатается.
fn ratchet_workers(out: &mut Out) -> bool {
    let dir = match cfg() {
        Ok(c) => ref_dir(&c.version),
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    let mut ok = true;
    for (kind, max) in WORKER_KINDS.iter().zip(WORKER_DIFFS_MAX) {
        if !dir.join(worker_file(kind)).exists() && collect::gate_platform() != collect::WIN_PLATFORM {
            out.line(format!("форма воркера {kind}: не измерена, нет эталона {}", worker_file(kind)));
            continue;
        }
        match worker_run(&dir, kind) {
            Ok(run) => {
                let got = match &run {
                    WorkerRun::NotRunning(why) => Err(why.as_str()),
                    WorkerRun::Compared(rep) => Ok(weigh(rep)),
                };
                let (pass, line) = judge_worker(kind, max, got);
                out.line(line);
                ok &= pass;
            }
            Err(e) => {
                out.line(format!("форма воркера {kind}: {e}"));
                ok = false;
            }
        }
    }
    ok
}

/// Итог храповика воркера: `got` — вес расхождений или причина, по которой воркер не запустился.
fn judge_worker(kind: &str, max: WorkerMax, got: Result<usize, &str>) -> (bool, String) {
    match (max, got) {
        (WorkerMax::NotRunning, Err(why)) => {
            (true, format!("воркер {kind} в untra не запускается (так и записано), форма не измерена: {why}"))
        }
        (WorkerMax::NotRunning, Ok(n)) => (
            false,
            format!("воркер {kind} запустился, а порога нет: сопровождающему записать WorkerMax::Max({n}) в WORKER_DIFFS_MAX (harness/src/shape.rs)"),
        ),
        (WorkerMax::Max(m), Err(why)) => (false, format!("воркер {kind} не запустился, а порог {m} записан: {why}")),
        (WorkerMax::Max(m), Ok(n)) => {
            let hint = if n < m { "; стало лучше порога: сопровождающему опустить WORKER_DIFFS_MAX" } else { "" };
            (n <= m, format!("вес расхождений формы воркера {kind} {n} (порог {m}){hint}"))
        }
    }
}

enum WorkerRun {
    /// Причина, по которой пробный воркер не ответил.
    NotRunning(String),
    Compared(Report),
}

/// Сверка воркера вида `kind`. `Err` — измерить нельзя: нет эталона, сбой самого untra или обхода
/// в запустившемся воркере; за «не запускается» это не выдаётся.
fn worker_run(dir: &std::path::Path, kind: &str) -> Result<WorkerRun, String> {
    let r = load_reference_file(dir, &worker_file(kind)).map_err(|e| format!("{e} --workers"))?;
    let profile = collect::ref_profile();
    let probe = run_untra_text(&profile, false, &worker_probe(kind))?;
    if probe != PROBE_OK {
        return Ok(WorkerRun::NotRunning(probe));
    }
    let g = run_untra_expr(&profile, false, &worker_expr(kind))?;
    Ok(WorkerRun::Compared(compare(&shape(&r), &shape(&g), None)))
}

/// Форма глобала воркеров: тот же обход внутри воркера каждого вида — у Chrome (эталон) и у untra.
/// `only` — один вид из `WORKER_KINDS`: полный вывод двух видов не помещается в предел строк.
fn gate_workers(out: &mut Out, only: Option<&str>, grep: Option<&str>, skip: usize) -> bool {
    if let Some(k) = only
        && !WORKER_KINDS.contains(&k)
    {
        out.line(format!("нет вида воркера {k}: {}", WORKER_KINDS.join(", ")));
        return false;
    }
    let dir = match cfg() {
        Ok(c) => ref_dir(&c.version),
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    let mut ok = true;
    for k in WORKER_KINDS.into_iter().filter(|k| only.is_none_or(|o| o == *k)) {
        match worker_run(&dir, k) {
            Ok(WorkerRun::NotRunning(why)) => {
                out.line(format!("shape --workers {k}: воркер в untra не запускается, форма не измерена: {why}"));
                ok = false;
            }
            Ok(WorkerRun::Compared(rep)) => {
                report(out, &format!("shape --workers {k}, вес {}", weigh(&rep)), &rep, grep.is_some(), grep, skip);
                ok &= rep.diffs.is_empty();
            }
            Err(e) => {
                out.line(format!("{k}: {e}"));
                ok = false;
            }
        }
    }
    ok
}

pub fn gate(out: &mut Out, args: &[String]) -> bool {
    if args.iter().any(|a| a == "--ratchet") {
        return ratchet(out);
    }
    let flag = |f: &str| args.iter().any(|a| a == f);
    let opt = |f: &str| args.iter().position(|a| a == f).and_then(|i| args.get(i + 1));
    let reference = match load_reference() {
        Ok(v) => v,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    if flag("--self-check") {
        return self_check(out, &reference);
    }
    if flag("--workers") {
        let skip = opt("--skip").and_then(|x| x.parse().ok()).unwrap_or(0);
        return gate_workers(out, opt("--kind").map(String::as_str), opt("--grep").map(String::as_str), skip);
    }
    let r = shape(&reference);
    let (es, unknown) = es_globals(&r);
    if flag("--es") && flag("--list") {
        let names: Vec<&str> = es.iter().map(String::as_str).collect();
        out.line(format!("глобалов ECMAScript в эталоне: {}", names.len()));
        for chunk in names.chunks(8) {
            out.line(format!("  {}", chunk.join(" ")));
        }
        out.line(format!("отличия от известного списка ES_KNOWN: {}", unknown.len()));
        for chunk in unknown.chunks(6) {
            out.line(format!("  {}", chunk.join(" ")));
        }
        return true;
    }
    let got = match run_untra_shape() {
        Ok(v) => v,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    let g = shape(&got);
    let skip = opt("--skip").and_then(|x| x.parse().ok()).unwrap_or(0);
    let grep = opt("--grep").map(String::as_str);
    let rep = if flag("--es") {
        let rep = compare(&r, &g, Some(&es));
        report(out, "shape --es (часть ECMAScript)", &rep, true, grep, skip);
        rep
    } else {
        let rep = compare(&r, &g, None);
        report(out, "shape", &rep, grep.is_some(), grep, skip);
        rep
    };
    rep.diffs.is_empty()
}

#[cfg(test)]
mod worker_tests {
    use super::*;

    #[test]
    fn worker_expr_embeds_walker_as_string() {
        let e = worker_expr("shared");
        assert!(e.contains(&format!("const S = {};", serde_json::to_string(SHAPE_JS).unwrap())));
        assert!(e.contains("const kind = \"shared\";"));
        assert_eq!(worker_file("dedicated"), "shape-worker-dedicated.json");
    }

    #[test]
    fn not_running_worker_is_green_only_when_recorded() {
        assert!(judge_worker("shared", WorkerMax::NotRunning, Err("отказ")).0);
        assert!(!judge_worker("dedicated", WorkerMax::Max(11), Err("отказ")).0);
    }

    #[test]
    fn started_worker_without_max_is_red_and_names_the_max() {
        let (ok, line) = judge_worker("shared", WorkerMax::NotRunning, Ok(40));
        assert!(!ok);
        assert!(line.contains("WorkerMax::Max(40)"), "{line}");
        assert!(!judge_worker("shared", WorkerMax::NotRunning, Ok(0)).0);
    }

    #[test]
    fn started_worker_is_held_by_max() {
        assert!(judge_worker("dedicated", WorkerMax::Max(11), Ok(11)).0);
        assert!(judge_worker("dedicated", WorkerMax::Max(11), Ok(10)).0);
        assert!(!judge_worker("dedicated", WorkerMax::Max(11), Ok(12)).0);
    }
}
