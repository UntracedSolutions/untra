//! `./x lint`: уровни доверия (ADR 014 п. 4). Политика — данные `harness/tiers.toml` (уровень
//! крейта, белый список прямых зависимостей, закрытые пакеты); её правит только сопровождающий.
//! Проверки — по разобранным манифестам и по токенам Rust (без комментариев, строк и символьных
//! литералов); каждая возвращает список нарушений `путь:строка: что`.
//!
//! - (а) уровень 3: нет идентификаторов `v8`, `glue` и имён закрытых ему крейтов;
//! - (б) токен `unsafe` есть только в крейтах, которым он разрешён политикой, включая тела
//!   `macro_rules!` и сгенерированный код;
//! - (в) proc-macro крейты — ровно отмеченные в политике;
//! - (г) закрытые пакеты (`v8`, крейт клея) — прямой зависимостью только у разрешённого уровня:
//!   манифесты (любые кавычки, `package = …`, переименования, `workspace = true`, корневой) и
//!   `Cargo.lock`;
//! - (д) клей (уровень 2 и сгенерированный код) не вызывает известных опасных мест `v8` мимо
//!   обёрток; псевдонимы запрещённых типов раскрываются;
//! - (е) манифесты против политики: все крейты описаны, зависимости из белого списка,
//!   `unsafe_code = "forbid"` из `[workspace.lints]` подключён, сборочные скрипты и настройки
//!   Cargo под контролем.

use std::path::{Path, PathBuf};

/// Токен: строка исходника и текст (идентификатор без `r#`, `::` или знак).
pub type Token = (usize, String);

/// Разбивает исходник Rust на токены, пропуская комментарии, строки
/// (обычные, байтовые, C, сырые) и символьные литералы.
pub fn tokens(src: &str) -> Vec<Token> {
    let c: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let (mut i, mut line) = (0usize, 1usize);
    let n = c.len();
    let at = |i: usize| c.get(i).copied().unwrap_or('\0');
    while i < n {
        let ch = c[i];
        if ch == '\n' {
            line += 1;
            i += 1;
        } else if ch.is_whitespace() {
            i += 1;
        } else if ch == '/' && at(i + 1) == '/' {
            while i < n && c[i] != '\n' {
                i += 1;
            }
        } else if ch == '/' && at(i + 1) == '*' {
            let mut depth = 0;
            while i < n {
                if c[i] == '/' && at(i + 1) == '*' {
                    depth += 1;
                    i += 2;
                } else if c[i] == '*' && at(i + 1) == '/' {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    if c[i] == '\n' {
                        line += 1;
                    }
                    i += 1;
                }
            }
        } else if let Some(skip) = raw_string_start(&c, i) {
            // r"..", r#".."#, br#".."#, cr"..": до кавычки и того же числа `#`.
            let hashes = skip.1;
            i = skip.0;
            while i < n {
                if c[i] == '"' && (0..hashes).all(|k| at(i + 1 + k) == '#') {
                    i += 1 + hashes;
                    break;
                }
                if c[i] == '\n' {
                    line += 1;
                }
                i += 1;
            }
        } else if ch == '"' || ((ch == 'b' || ch == 'c') && at(i + 1) == '"') {
            i += if ch == '"' { 1 } else { 2 };
            while i < n && c[i] != '"' {
                if c[i] == '\\' {
                    i += 1;
                }
                if at(i) == '\n' {
                    line += 1;
                }
                i += 1;
            }
            i += 1;
        } else if ch == '\'' || (ch == 'b' && at(i + 1) == '\'') {
            let j = if ch == '\'' { i + 1 } else { i + 2 };
            if at(j) == '\\' {
                // '\n', '\u{..}', b'\x00'
                let mut k = j + 2;
                while k < n && c[k] != '\'' && c[k] != '\n' {
                    k += 1;
                }
                i = k + 1;
            } else if at(j + 1) == '\'' {
                i = j + 2;
            } else {
                // Время жизни или метка: `'a` — дальше обычный идентификатор.
                i = j;
            }
        } else if ch.is_alphabetic() || ch == '_' {
            let start =
                if ch == 'r' && at(i + 1) == '#' && (at(i + 2).is_alphabetic() || at(i + 2) == '_')
                {
                    i + 2
                } else {
                    i
                };
            let mut j = start;
            while j < n && (c[j].is_alphanumeric() || c[j] == '_') {
                j += 1;
            }
            out.push((line, c[start..j].iter().collect()));
            i = j;
        } else if ch.is_ascii_digit() {
            while i < n && (c[i].is_alphanumeric() || c[i] == '_' || c[i] == '.') {
                if c[i] == '.' && !at(i + 1).is_ascii_digit() {
                    break;
                }
                i += 1;
            }
        } else if ch == ':' && at(i + 1) == ':' {
            out.push((line, "::".into()));
            i += 2;
        } else {
            out.push((line, ch.to_string()));
            i += 1;
        }
    }
    out
}

/// Начало сырой строки в `i`: (индекс после открывающей кавычки, число `#`).
fn raw_string_start(c: &[char], i: usize) -> Option<(usize, usize)> {
    let mut j = i;
    if matches!(c.get(j), Some('b') | Some('c')) {
        j += 1;
    }
    if c.get(j) != Some(&'r') {
        return None;
    }
    // Не часть идентификатора (`for"` не бывает, но `bar"` — тоже нет).
    if i > 0 && (c[i - 1].is_alphanumeric() || c[i - 1] == '_') {
        return None;
    }
    j += 1;
    let mut hashes = 0;
    while c.get(j) == Some(&'#') {
        hashes += 1;
        j += 1;
    }
    (c.get(j) == Some(&'"')).then_some((j + 1, hashes))
}

/// Все `.rs` под каталогом (без `target`).
pub fn rs_files(dir: &Path) -> Vec<PathBuf> {
    let mut acc = Vec::new();
    walk(dir, &mut |p| {
        if p.extension().is_some_and(|x| x == "rs") {
            acc.push(p.to_path_buf());
        }
    });
    acc.sort();
    acc
}

fn walk(dir: &Path, f: &mut dyn FnMut(&Path)) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if e.file_name() != "target" {
                walk(&p, f);
            }
        } else {
            f(&p);
        }
    }
}

fn rel(root: &Path, p: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).display().to_string()
}

fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap_or_default()
}

// ---------- политика уровней: harness/tiers.toml ----------

/// Где крейту разрешён `unsafe`.
#[derive(PartialEq, Clone, Copy, Debug)]
pub enum Unsafe {
    /// Нигде: ни токена, ни кода.
    No,
    /// Только как токен в порождаемом коде (proc-macro); сам крейт под `forbid`.
    Token,
    /// Крейт с `unsafe`-кодом.
    Code,
}

pub struct CrateRule {
    pub name: String,
    pub dir: String,
    pub level: u8,
    pub deps: Vec<String>,
    /// Зависимости, разрешённые только в `[dev-dependencies]` (тестам; в выпускаемый код не идут).
    pub dev_deps: Vec<String>,
    pub build: bool,
    pub proc_macro: bool,
    pub unsafe_mode: Unsafe,
    /// Каталоги с некомпилируемыми случаями тестов: в проверки по токенам не входят.
    pub fixtures: Vec<String>,
    /// Пакет выравнивания features (cargo-hakari, ADR 087): пустой крейт без кода; его список
    /// зависимостей порождает hakari, остальные крейты подключают его только в
    /// `[dev-dependencies]`.
    pub hack: bool,
}

/// `harness/tiers.toml`: уровни крейтов, белые списки прямых зависимостей и пакеты, закрытые
/// уровням ниже заданного. Файл правит только сопровождающий.
pub struct Policy {
    pub crates: Vec<CrateRule>,
    /// (пакет, наибольший номер уровня, которому он разрешён прямой зависимостью)
    pub restricted: Vec<(String, u8)>,
    /// Разрешённые записи `[patch.crates-io]` корневого манифеста: (пакет, каталог).
    pub patches: Vec<(String, String)>,
}

impl Policy {
    pub fn load(root: &Path) -> Result<Policy, String> {
        let t = parse(&root.join("harness/tiers.toml"))?;
        let mut crates = Vec::new();
        for (name, v) in t.get("crate").and_then(|c| c.as_table()).into_iter().flatten() {
            let get = |k: &str| v.get(k);
            let strs = |k: &str| -> Vec<String> {
                get(k)
                    .and_then(|d| d.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            };
            let level = get("level").and_then(|l| l.as_integer()).unwrap_or(0);
            let dir = get("dir").and_then(|d| d.as_str()).unwrap_or("");
            if !(1..=3).contains(&level) || dir.is_empty() {
                return Err(format!("harness/tiers.toml: crate.{name}: нужны dir и level 1..3"));
            }
            let unsafe_mode = match get("unsafe").and_then(|u| u.as_str()) {
                None => Unsafe::No,
                Some("token") => Unsafe::Token,
                Some("code") => Unsafe::Code,
                Some(o) => return Err(format!("harness/tiers.toml: crate.{name}: unsafe = {o:?}")),
            };
            if unsafe_mode != Unsafe::No && level != 1 {
                return Err(format!("harness/tiers.toml: crate.{name}: unsafe только на уровне 1"));
            }
            let flag = |k: &str| get(k).and_then(|b| b.as_bool()) == Some(true);
            if flag("hack") && (level != 3 || get("deps").is_some() || flag("proc_macro")) {
                return Err(format!(
                    "harness/tiers.toml: crate.{name}: hack — только уровень 3, без deps и proc_macro"
                ));
            }
            crates.push(CrateRule {
                name: name.clone(),
                dir: dir.to_string(),
                level: level as u8,
                deps: strs("deps"),
                dev_deps: strs("dev_deps"),
                build: flag("build"),
                proc_macro: flag("proc_macro"),
                unsafe_mode,
                fixtures: strs("fixtures"),
                hack: flag("hack"),
            });
        }
        if crates.is_empty() {
            return Err("harness/tiers.toml: нет ни одного [crate.*]".into());
        }
        let restricted = t
            .get("restricted")
            .and_then(|r| r.as_table())
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| v.as_integer().map(|n| (k.clone(), n as u8)))
            .collect();
        let patches = t
            .get("patches")
            .and_then(|r| r.as_table())
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| v.as_str().map(|d| (k.clone(), d.to_string())))
            .collect();
        Ok(Policy {
            crates,
            restricted,
            patches,
        })
    }

    fn by_dir(&self, dir: &str) -> Option<&CrateRule> {
        self.crates.iter().find(|c| c.dir == dir)
    }

    fn by_name(&self, name: &str) -> Option<&CrateRule> {
        self.crates.iter().find(|c| c.name == name)
    }

    /// Исходники крейта без вложенных крейтов политики (`crates/js/macros` внутри `crates/js`)
    /// и без каталогов `fixtures`.
    fn files(&self, root: &Path, c: &CrateRule) -> Vec<PathBuf> {
        let nested: Vec<PathBuf> = self
            .crates
            .iter()
            .filter(|o| o.dir != c.dir && o.dir.starts_with(&format!("{}/", c.dir)))
            .map(|o| root.join(&o.dir))
            .chain(c.fixtures.iter().map(|f| root.join(&c.dir).join(f)))
            .collect();
        rs_files(&root.join(&c.dir))
            .into_iter()
            .filter(|f| !nested.iter().any(|n| f.starts_with(n)))
            .collect()
    }

    /// Корни крейта, в которых обязан стоять `#![forbid(unsafe_code)]`.
    pub fn forbid_roots(&self, root: &Path) -> Vec<PathBuf> {
        let mut v = Vec::new();
        for c in self.crates.iter().filter(|c| c.unsafe_mode != Unsafe::Code) {
            for f in ["src/lib.rs", "src/main.rs", "build.rs"] {
                let p = root.join(&c.dir).join(f);
                if p.exists() {
                    v.push(p);
                }
            }
            // Каждый бинарник `src/bin` — свой корень: `src/bin/a.rs` и `src/bin/b/main.rs`.
            let bin = root.join(&c.dir).join("src/bin");
            v.extend(rs_files(&bin).into_iter().filter(|f| {
                f.parent() == Some(bin.as_path())
                    || (f.ends_with("main.rs")
                        && f.parent().and_then(Path::parent) == Some(bin.as_path()))
            }));
        }
        v.sort();
        v
    }
}

/// (а) Уровень 3 не называет `v8`, `glue` и крейты, закрытые ему политикой.
pub fn level3_paths(root: &Path, pol: &Policy) -> (usize, Vec<String>) {
    let mut bad = Vec::new();
    let mut files = 0;
    for c in pol.crates.iter().filter(|c| c.level == 3) {
        let mut banned = vec!["v8".to_string(), "glue".to_string()];
        for (pkg, max) in &pol.restricted {
            if c.level > *max {
                banned.push(pkg.replace('-', "_"));
            }
        }
        for f in pol.files(root, c) {
            files += 1;
            for (line, t) in tokens(&read(&f)) {
                if banned.contains(&t) {
                    bad.push(format!("{}:{line}: `{t}` на уровне 3", rel(root, &f)));
                }
            }
        }
    }
    (files, bad)
}

/// (б) Токен `unsafe` только в крейтах, которым он разрешён политикой.
pub fn unsafe_tokens(root: &Path, pol: &Policy, generated: &[PathBuf]) -> (usize, Vec<String>) {
    let mut bad = Vec::new();
    let mut files: Vec<PathBuf> = Vec::new();
    for c in pol.crates.iter().filter(|c| c.unsafe_mode == Unsafe::No) {
        files.extend(pol.files(root, c));
    }
    files.extend(generated.iter().cloned());
    for f in &files {
        for (line, t) in tokens(&read(f)) {
            if t == "unsafe" {
                bad.push(format!("{}:{line}: `unsafe` вне крейтов уровня 1", rel(root, f)));
            }
        }
    }
    (files.len(), bad)
}

/// Опасные места `v8`, закрытые обёртками клея (ADR 014 п. 4).
const GLUE_BANNED: &[&str] = &[
    "ContextOptions",
    "microtask_queue",
    "MicrotaskQueue",
    "Global",
    "Weak",
    "ReturnValue",
    "Isolate",
    "OwnedIsolate",
    "cppgc",
    "TracedReference",
    "External",
    "set_data",
    "get_data",
    "set_slot",
    "get_slot",
    "get_slot_mut",
    "clear_all_slots",
    "remove_slot",
    "set_accessor",
    "set_accessor_with_configuration",
    "set_accessor_with_setter",
    "set_lazy_data_property",
    "set_lazy_data_property_with_data",
    "set_named_property_handler",
    "set_indexed_property_handler",
    "set_call_as_function_handler",
    "set_aligned_pointer_in_internal_field",
    "set_aligned_pointer_in_embedder_data",
    "set_embedder_data",
    "get_cpp_heap",
    "set_default_context",
    "add_context",
    "add_isolate_data",
    "add_context_data",
    "create_blob",
    "get_isolate_data_from_snapshot_once",
    "get_context_data_from_snapshot_once",
];
/// `Тип::метод`, регистрирующие сырой колбэк или контекст.
const GLUE_BANNED_PATHS: &[(&str, &[&str])] = &[
    (
        "FunctionTemplate",
        &["new", "builder", "builder_raw", "new_raw"],
    ),
    ("Function", &["new", "builder", "builder_raw", "new_raw"]),
    ("Context", &["new", "from_snapshot"]),
];

/// Методы изолята и контекста, регистрирующие колбэки и очередь микрозадач: `pub fn` из
/// `src/isolate.rs` и `src/context.rs` крейта `v8` 152.2.0; сверять при `./x bump`.
const ISOLATE_CALLBACKS: &[&str] = &[
    "add_gc_epilogue_callback",
    "add_gc_prologue_callback",
    "add_message_listener",
    "add_message_listener_with_error_level",
    "add_near_heap_limit_callback",
    "remove_gc_epilogue_callback",
    "remove_gc_prologue_callback",
    "remove_near_heap_limit_callback",
    "set_allow_wasm_code_generation_callback",
    "set_host_create_shadow_realm_context_callback",
    "set_host_import_module_dynamically_callback",
    "set_host_import_module_with_phase_dynamically_callback",
    "set_host_initialize_import_meta_object_callback",
    "set_microtask_queue",
    "set_microtasks_policy",
    "set_modify_code_generation_from_strings_callback",
    "set_oom_error_handler",
    "set_prepare_stack_trace_callback",
    "set_promise_hook",
    "set_promise_reject_callback",
    "set_use_counter_callback",
    "set_wasm_async_resolve_promise_callback",
    "set_wasm_streaming_callback",
    "enqueue_microtask",
];

fn isolate_callback(t: &str) -> bool {
    ISOLATE_CALLBACKS.contains(&t)
}

/// Метод после типа в позиции `k`: `Ty::m`, `<Ty>::m`, `Ty::<..>::m`.
fn method_after(toks: &[Token], k: usize) -> Option<&str> {
    let at = |i: usize| toks.get(i).map(|x| x.1.as_str());
    let mut j = k + 1;
    if at(j) == Some(">") {
        j += 1;
    }
    if at(j) != Some("::") {
        return None;
    }
    j += 1;
    if at(j) == Some("<") {
        let mut depth = 0;
        while let Some(t) = at(j) {
            match t {
                "<" => depth += 1,
                ">" => depth -= 1,
                _ => {}
            }
            j += 1;
            if depth == 0 {
                break;
            }
        }
        if at(j) != Some("::") {
            return None;
        }
        j += 1;
    }
    at(j)
}

/// (д) Клей не обращается к опасным местам `v8` напрямую; псевдонимы (`use … as`, `type … =`)
/// запрещённых типов считаются теми же типами.
pub fn glue_calls(root: &Path, pol: &Policy, generated: &[PathBuf]) -> (usize, Vec<String>) {
    let mut files: Vec<PathBuf> = Vec::new();
    for c in pol.crates.iter().filter(|c| c.level == 2) {
        files.extend(pol.files(root, c));
    }
    files.extend(generated.iter().cloned());
    let mut bad = Vec::new();
    for f in &files {
        let toks = tokens(&read(f));
        // псевдоним → исходный тип из GLUE_BANNED_PATHS
        let mut alias: Vec<(String, &str)> = Vec::new();
        for (k, (_, t)) in toks.iter().enumerate() {
            for (ty, _) in GLUE_BANNED_PATHS {
                if t != ty {
                    continue;
                }
                if toks.get(k + 1).is_some_and(|x| x.1 == "as")
                    && let Some(a) = toks.get(k + 2)
                {
                    alias.push((a.1.clone(), ty));
                }
                // `type A = …Ty;` / `type A = …Ty<..>;`: назад до `type`, без `;` по пути
                let mut i = k;
                while i > 0 && toks[i].1 != ";" && toks[i].1 != "type" {
                    i -= 1;
                }
                if toks[i].1 == "type"
                    && toks.get(i + 2).is_some_and(|x| x.1 == "=")
                    && let Some(a) = toks.get(i + 1)
                {
                    alias.push((a.1.clone(), ty));
                }
            }
        }
        for (k, (line, t)) in toks.iter().enumerate() {
            if GLUE_BANNED.contains(&t.as_str()) || isolate_callback(t) {
                bad.push(format!("{}:{line}: `{t}` в клее", rel(root, f)));
            }
            // строка флагов V8 — только из `untra-page`
            if t == "init_with_flags" && !f.starts_with(root.join("crates/page")) {
                bad.push(format!("{}:{line}: `{t}` вне crates/page", rel(root, f)));
            }
            let real = GLUE_BANNED_PATHS
                .iter()
                .map(|(ty, _)| *ty)
                .find(|ty| t == ty)
                .or_else(|| alias.iter().find(|(a, _)| a == t).map(|(_, ty)| *ty));
            if let Some(ty) = real
                && let Some(m) = method_after(&toks, k)
                && GLUE_BANNED_PATHS
                    .iter()
                    .any(|(x, methods)| *x == ty && methods.contains(&m))
            {
                let shown = if t == ty { ty.to_string() } else { format!("{t} (= {ty})") };
                bad.push(format!("{}:{line}: `{shown}::{m}` в клее", rel(root, f)));
            }
        }
    }
    (files.len(), bad)
}

/// Все манифесты рабочего пространства: корневой, `crates/**`, `harness`.
fn manifests(root: &Path) -> Vec<PathBuf> {
    let mut v = vec![root.join("Cargo.toml")];
    for dir in [root.join("crates"), root.join("harness")] {
        walk(&dir, &mut |p| {
            if p.file_name().is_some_and(|n| n == "Cargo.toml") {
                v.push(p.to_path_buf());
            }
        });
    }
    v.sort();
    v
}

fn parse(p: &Path) -> Result<toml::Table, String> {
    read(p)
        .parse::<toml::Table>()
        .map_err(|e| format!("{}: не разобран: {e}", p.display()))
}

/// Каталог манифеста относительно корня (`crates/dom`), для корневого — пустая строка.
fn manifest_dir(root: &Path, m: &Path) -> String {
    rel(root, m.parent().unwrap_or(root))
}

/// (в) proc-macro крейты — ровно отмеченные в политике.
pub fn proc_macros(root: &Path, pol: &Policy) -> (usize, Vec<String>) {
    let mut found = Vec::new();
    let mut bad = Vec::new();
    let all = manifests(root);
    for m in &all {
        let t = match parse(m) {
            Ok(t) => t,
            Err(e) => {
                bad.push(e);
                continue;
            }
        };
        let lib = t.get("lib").and_then(|l| l.as_table());
        let pm = lib.is_some_and(|l| {
            ["proc-macro", "proc_macro"]
                .iter()
                .any(|k| l.get(*k).and_then(|v| v.as_bool()) == Some(true))
        });
        if pm {
            found.push(manifest_dir(root, m));
        }
    }
    let mut want: Vec<String> = pol
        .crates
        .iter()
        .filter(|c| c.proc_macro)
        .map(|c| c.dir.clone())
        .collect();
    want.sort();
    found.sort();
    if found != want {
        bad.push(format!(
            "proc-macro крейты: {found:?}, по harness/tiers.toml — {want:?}"
        ));
    }
    (all.len(), bad)
}

/// Таблицы зависимостей манифеста: `*dependencies` и `target.*.*dependencies`.
fn dep_tables(t: &toml::Table) -> Vec<(String, &toml::Table)> {
    let mut v = Vec::new();
    for (k, val) in t {
        if k.ends_with("dependencies")
            && let Some(tab) = val.as_table()
        {
            v.push((k.clone(), tab));
        }
    }
    if let Some(targets) = t.get("target").and_then(|x| x.as_table()) {
        for (cfg, tt) in targets {
            if let Some(tt) = tt.as_table() {
                for (k, tab) in dep_tables(tt) {
                    v.push((format!("target.{cfg}.{k}"), tab));
                }
            }
        }
    }
    v
}

/// Имя пакета зависимости `key = val`; `workspace = true` — по корню.
fn dep_package(key: &str, val: &toml::Value, ws: Option<&toml::Table>) -> String {
    let tab = val.as_table();
    if let Some(p) = tab.and_then(|t| t.get("package")).and_then(|p| p.as_str()) {
        return p.to_string();
    }
    if tab.is_some_and(|t| t.get("workspace").and_then(|w| w.as_bool()) == Some(true))
        && let Some(def) = ws.and_then(|w| w.get(key))
    {
        return dep_package(key, def, None);
    }
    key.to_string()
}

/// Нормализует путь без обращения к диску: убирает `.` и схлопывает `..`.
fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            o => out.push(o),
        }
    }
    out
}

/// Источник зависимости: `git` и нестандартный реестр запрещены; `path` обязан вести в каталог
/// крейта из политики с тем же именем пакета. Иначе под разрешённым именем подключается чужой код.
fn dep_source(
    root: &Path,
    pol: &Policy,
    base: &Path,
    pkg: &str,
    val: &toml::Value,
) -> Option<String> {
    let tab = val.as_table()?;
    for k in ["git", "registry", "registry-index"] {
        if tab.contains_key(k) {
            return Some(format!("{pkg}: источник `{k}`"));
        }
    }
    let path = tab.get("path")?.as_str()?;
    let dir = rel(root, &normalize(&base.join(path)));
    match pol.by_dir(&dir) {
        Some(c) if c.name == pkg => None,
        _ => Some(format!("{pkg}: path = {path:?} не каталог этого крейта по harness/tiers.toml")),
    }
}

fn ws_deps(root_t: &toml::Table) -> Option<&toml::Table> {
    root_t
        .get("workspace")
        .and_then(|w| w.get("dependencies"))
        .and_then(|d| d.as_table())
}

/// (г) Закрытые пакеты (`[restricted]`: `v8`, крейт клея) — прямой зависимостью только у крейтов
/// разрешённого уровня: манифесты (любые кавычки, `package = …`, переименования,
/// `workspace = true`, корневой) и `Cargo.lock`.
pub fn restricted_deps(root: &Path, pol: &Policy) -> (usize, Vec<String>) {
    let mut bad = Vec::new();
    let all = manifests(root);
    let root_t = parse(&root.join("Cargo.toml")).unwrap_or_default();
    let ws = ws_deps(&root_t);
    let max_of = |pkg: &str| pol.restricted.iter().find(|(p, _)| p == pkg).map(|(_, n)| *n);
    if let Some(ws) = ws {
        for (k, v) in ws {
            // Определение закрытого пакета в корне допустимо только под своим именем.
            let pkg = dep_package(k, v, None);
            if max_of(&pkg).is_some() && *k != pkg {
                bad.push(format!(
                    "Cargo.toml: workspace.dependencies.{k} — переименованный {pkg}"
                ));
            }
        }
    }
    for m in &all {
        let t = match parse(m) {
            Ok(t) => t,
            Err(e) => {
                bad.push(e);
                continue;
            }
        };
        // корневой манифест и крейты вне политики — как уровень 3
        let level = pol.by_dir(&manifest_dir(root, m)).map_or(3, |c| c.level);
        for (sec, tab) in dep_tables(&t) {
            for (k, v) in tab {
                let pkg = dep_package(k, v, ws);
                if max_of(&pkg).is_some_and(|max| level > max) {
                    bad.push(format!("{}: [{sec}] {k} → {pkg}", rel(root, m)));
                }
            }
        }
    }
    let lock = root.join("Cargo.lock");
    match parse(&lock) {
        Ok(t) => {
            for p in t
                .get("package")
                .and_then(|p| p.as_array())
                .into_iter()
                .flatten()
            {
                let name = p.get("name").and_then(|n| n.as_str()).unwrap_or("");
                let level = pol.by_name(name).map_or(u8::MAX, |c| c.level);
                for d in p
                    .get("dependencies")
                    .and_then(|d| d.as_array())
                    .into_iter()
                    .flatten()
                {
                    let dep = d
                        .as_str()
                        .and_then(|s| s.split_whitespace().next())
                        .unwrap_or("");
                    if max_of(dep).is_some_and(|max| level > max) {
                        bad.push(format!("Cargo.lock: {name} зависит от {dep}"));
                    }
                }
            }
        }
        Err(e) => bad.push(e),
    }
    (all.len(), bad)
}

/// (е) Манифесты против политики: каждый крейт рабочего пространства описан в
/// `harness/tiers.toml`; прямые зависимости (все виды) — только из его белого списка;
/// `unsafe_code = "forbid"` задан в `[workspace.lints]` и подключён (`[lints] workspace = true`)
/// всеми крейтами без `unsafe`-кода; сборочный скрипт — только где разрешён; настройки Cargo в
/// репозитории не трогают компилятор и его флаги.
pub fn manifests_policy(root: &Path, pol: &Policy) -> (usize, Vec<String>) {
    let mut bad = Vec::new();
    let all = manifests(root);
    let root_t = parse(&root.join("Cargo.toml")).unwrap_or_default();
    let ws = ws_deps(&root_t);
    let forbid = root_t
        .get("workspace")
        .and_then(|w| w.get("lints"))
        .and_then(|l| l.get("rust"))
        .and_then(|r| r.get("unsafe_code"));
    let forbid_ok = forbid.is_some_and(|v| {
        v.as_str() == Some("forbid")
            || v.get("level").and_then(|l| l.as_str()) == Some("forbid")
    });
    if !forbid_ok {
        bad.push("Cargo.toml: нет [workspace.lints.rust] unsafe_code = \"forbid\"".into());
    }
    for k in root_t.keys() {
        if k == "package" || k.ends_with("dependencies") || k == "replace" {
            bad.push(format!("Cargo.toml: корневой манифест не должен иметь [{k}]"));
        }
    }
    // [patch]: только записи из политики и только на каталоги из неё.
    for (reg, tab) in root_t.get("patch").and_then(|p| p.as_table()).into_iter().flatten() {
        for (pkg, v) in tab.as_table().into_iter().flatten() {
            let path = v.get("path").and_then(|p| p.as_str()).unwrap_or("");
            let dir = rel(root, &normalize(&root.join(path)));
            let known = reg == "crates-io"
                && !path.is_empty()
                && pol.patches.iter().any(|(p, d)| p == pkg && *d == dir);
            if !known {
                bad.push(format!("Cargo.toml: [patch.{reg}] {pkg} нет в [patches] harness/tiers.toml"));
            }
        }
    }
    // Определения зависимостей рабочего пространства и состав members.
    for (k, v) in ws.into_iter().flatten() {
        let pkg = dep_package(k, v, None);
        if let Some(e) = dep_source(root, pol, root, &pkg, v) {
            bad.push(format!("Cargo.toml: workspace.dependencies: {e}"));
        }
    }
    let mut members: Vec<String> = root_t
        .get("workspace")
        .and_then(|w| w.get("members"))
        .and_then(|m| m.as_array())
        .into_iter()
        .flatten()
        .filter_map(|x| x.as_str().map(str::to_string))
        .collect();
    members.sort();
    let mut dirs: Vec<String> = pol.crates.iter().map(|c| c.dir.clone()).collect();
    dirs.sort();
    if members != dirs {
        bad.push(format!(
            "Cargo.toml: workspace.members {members:?} не совпадает с крейтами harness/tiers.toml"
        ));
    }
    let mut seen = Vec::new();
    for m in all.iter().filter(|m| **m != root.join("Cargo.toml")) {
        let dir = manifest_dir(root, m);
        let Some(c) = pol.by_dir(&dir) else {
            bad.push(format!("{dir}: крейта нет в harness/tiers.toml"));
            continue;
        };
        seen.push(c.name.as_str());
        let t = match parse(m) {
            Ok(t) => t,
            Err(e) => {
                bad.push(e);
                continue;
            }
        };
        let pkg = t.get("package").and_then(|p| p.as_table());
        let name = pkg.and_then(|p| p.get("name")).and_then(|n| n.as_str()).unwrap_or("");
        if name != c.name {
            bad.push(format!("{dir}: пакет {name:?}, в harness/tiers.toml — {:?}", c.name));
        }
        for (sec, tab) in dep_tables(&t) {
            for (k, v) in tab {
                let dep = dep_package(k, v, ws);
                let dep_is_hack = pol.by_name(&dep).is_some_and(|h| h.hack);
                if c.hack {
                    // Список порождает hakari: только реестр и только открытые пакеты.
                    let local = v.get("path").is_some() || pol.by_name(&dep).is_some();
                    if local || pol.restricted.iter().any(|(p, _)| *p == dep) {
                        bad.push(format!(
                            "{}: [{sec}] {dep} — пакету выравнивания можно только открытые пакеты реестра",
                            rel(root, m)
                        ));
                    }
                } else if dep_is_hack {
                    if sec != "dev-dependencies" {
                        bad.push(format!(
                            "{}: [{sec}] {dep} — пакет выравнивания только в [dev-dependencies]",
                            rel(root, m)
                        ));
                    }
                } else if sec == "dev-dependencies" && (dep == c.name || c.dev_deps.contains(&dep)) {
                    // Тестам: сам крейт с тестовыми features (выравнивание сборок) и dev_deps.
                } else if !c.deps.contains(&dep) {
                    bad.push(format!(
                        "{}: [{sec}] {dep} нет в белом списке harness/tiers.toml",
                        rel(root, m)
                    ));
                }
                if let Some(e) = dep_source(root, pol, &root.join(&dir), &dep, v) {
                    bad.push(format!("{}: [{sec}] {e}", rel(root, m)));
                }
            }
        }
        let lints_ws = t
            .get("lints")
            .and_then(|l| l.get("workspace"))
            .and_then(|w| w.as_bool())
            == Some(true);
        if c.unsafe_mode != Unsafe::Code && !lints_ws {
            bad.push(format!("{}: нет [lints] workspace = true", rel(root, m)));
        }
        let has_build = root.join(&dir).join("build.rs").exists()
            || pkg.and_then(|p| p.get("build")).is_some_and(|b| b.as_bool() != Some(false));
        if has_build && !c.build {
            bad.push(format!("{dir}: сборочный скрипт не разрешён harness/tiers.toml"));
        }
        if c.hack {
            // Манифест не переносит цели сборки в другие файлы: только стандартные lib.rs и
            // build.rs, которые проверены ниже.
            for k in t.keys() {
                let known = ["package", "lints", "target"].contains(&k.as_str())
                    || k.ends_with("dependencies");
                if !known {
                    bad.push(format!("{}: [{k}] в пакете выравнивания запрещён", rel(root, m)));
                }
            }
            for k in pkg.into_iter().flat_map(|p| p.keys()) {
                let known = ["name", "version", "edition", "description", "publish", "license"];
                if !known.contains(&k.as_str()) {
                    bad.push(format!("{}: package.{k} в пакете выравнивания запрещён", rel(root, m)));
                }
            }
            // Других файлов в каталоге нет (в том числе в подкаталогах, которые обход .rs пропускает).
            let mut stack = vec![root.join(&dir)];
            while let Some(d) = stack.pop() {
                for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                    let p = e.path();
                    let name = rel(root, &p);
                    if p.is_dir() {
                        if name != format!("{dir}/src") {
                            bad.push(format!("{name}: лишний каталог в пакете выравнивания"));
                        }
                        stack.push(p);
                    } else if !["Cargo.toml", "build.rs", "src/lib.rs", ".gitignore", ".gitattributes"]
                        .iter()
                        .any(|f| name == format!("{dir}/{f}"))
                    {
                        bad.push(format!("{name}: лишний файл в пакете выравнивания"));
                    }
                }
            }
            // Кода в пакете выравнивания нет: пустой lib.rs и `fn main() {}` в build.rs.
            for f in rs_files(&root.join(&dir)) {
                let text: Vec<String> = tokens(&read(&f)).into_iter().map(|(_, t)| t).collect();
                let name = rel(root, &f);
                let text = text.concat();
                let body = text.strip_prefix("#![forbid(unsafe_code)]").unwrap_or(&text);
                let ok = if name == format!("{dir}/src/lib.rs") {
                    body.is_empty()
                } else {
                    name == format!("{dir}/build.rs") && body == "fnmain(){}"
                };
                if !ok {
                    bad.push(format!("{name}: в пакете выравнивания не должно быть кода"));
                }
            }
        }
    }
    for c in &pol.crates {
        if !seen.contains(&c.name.as_str()) {
            bad.push(format!("harness/tiers.toml: crate.{} — нет манифеста {}/Cargo.toml", c.name, c.dir));
        }
        if c.level > 1 && c.deps.iter().any(|d| d == "v8") {
            bad.push(format!("harness/tiers.toml: crate.{} — v8 в белом списке уровня {}", c.name, c.level));
        }
    }
    // Настройки Cargo внутри репозитория: флаги компилятора снимают forbid (`--cap-lints`).
    let mut cfgs = Vec::new();
    walk(root, &mut |p| {
        let in_cargo_dir = p.parent().and_then(|d| d.file_name()).is_some_and(|n| n == ".cargo");
        if in_cargo_dir && p.file_name().is_some_and(|n| n == "config.toml" || n == "config") {
            cfgs.push(p.to_path_buf());
        }
    });
    for p in cfgs {
        cargo_config(&p, &rel(root, &p), &mut bad);
    }
    (all.len(), bad)
}

/// Опасные места настроек Cargo: флаги и подмена компилятора, подмена реестра и пакетов.
fn cargo_config(p: &Path, shown: &str, bad: &mut Vec<String>) {
    let text = read(p).to_lowercase();
    for w in [
        "rustflags", "cap-lints", "rustc", "rustdoc", "unstable", "lints", "[source", "[patch",
        "paths",
    ] {
        if text.contains(w) {
            bad.push(format!("{shown}: `{w}` в настройках Cargo"));
        }
    }
}

/// (е, вне репозитория) Настройки Cargo, которые подхватываются сборкой, но лежат выше корня
/// или в `CARGO_HOME`: те же запреты, что и внутри репозитория.
pub fn outer_cargo_configs(root: &Path) -> (usize, Vec<String>) {
    let mut bad = Vec::new();
    let mut dirs: Vec<PathBuf> = root.ancestors().skip(1).map(|a| a.join(".cargo")).collect();
    if let Ok(h) = std::env::var("CARGO_HOME") {
        dirs.push(PathBuf::from(h));
    }
    let mut n = 0;
    for d in dirs {
        for f in ["config.toml", "config"] {
            let p = d.join(f);
            if p.exists() {
                n += 1;
                cargo_config(&p, &p.display().to_string(), &mut bad);
            }
        }
    }
    (n, bad)
}

/// Файлы больше `BIG` вне `reference/` и `third_party/`, принятые осознанно.
const BIG_ALLOWED: &[&str] = &[];
const BIG: u64 = 2 * 1024 * 1024;

fn litter_name(f: &str) -> bool {
    let name = f.rsplit('/').next().unwrap_or(f);
    name == ".cargo-ok"
        || [".log", ".orig", ".bak", ".tmp"].iter().any(|e| name.ends_with(e))
        || f.split('/').rev().skip(1).any(|d| d == "logs")
}

/// Абсолютный путь машины разработчика: том Untra, домашний каталог, `C:\Users\…`.
pub(crate) fn machine_path(line: &str) -> bool {
    let named = |mark: &str, end: char| {
        line.match_indices(mark).any(|(i, _)| {
            let rest = line[i + mark.len()..].trim_start_matches('\\');
            rest.find(end).is_some_and(|n| n > 0 && rest[..n].chars().all(|c| c.is_alphanumeric() || "._-".contains(c)))
        })
    };
    line.contains("/Volumes/") || named("/home/", '/') || named("C:\\Users\\", '\\') || named("C:\\\\Users\\\\", '\\')
}

/// Мусор в хранилище (файлы под git): журналы и остатки распаковки, большие файлы, пути машины в `crates/*/src`.
pub fn tree_litter(root: &Path) -> (usize, Vec<String>) {
    let listed = std::process::Command::new("git").arg("-C").arg(root).args(["ls-files", "-z"]).output();
    let listed = match listed {
        Ok(o) if o.status.success() => o.stdout,
        Ok(o) => return (0, vec![format!("git ls-files: {}", String::from_utf8_lossy(&o.stderr).trim())]),
        Err(e) => return (0, vec![format!("git ls-files: {e}")]),
    };
    let text = String::from_utf8_lossy(&listed);
    let files: Vec<&str> = text.split('\0').filter(|f| !f.is_empty()).collect();
    if files.is_empty() {
        return (0, vec!["git ls-files: пустой список".to_string()]);
    }
    let mut bad = Vec::new();
    for f in &files {
        if litter_name(f) {
            bad.push(format!("мусор в хранилище: {f}"));
        }
        let p = root.join(f);
        let data = f.starts_with("reference/") || f.starts_with("third_party/");
        let size = std::fs::metadata(&p).map_or(0, |m| m.len());
        if !data && size > BIG && !BIG_ALLOWED.contains(f) {
            bad.push(format!("файл больше 2 МБ: {f} ({size} байт)"));
        }
        if f.starts_with("crates/") && f.contains("/src/") {
            let src = String::from_utf8_lossy(&std::fs::read(&p).unwrap_or_default()).into_owned();
            let hits = src.lines().enumerate().filter(|(_, l)| machine_path(l));
            bad.extend(hits.map(|(i, _)| format!("путь этой машины: {f}:{}", i + 1)));
        }
    }
    (files.len(), bad)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_litter_finds_each_kind() {
        let t = Tree::new("litter");
        let git = |a: &[&str]| {
            assert!(std::process::Command::new("git").arg("-C").arg(&t.0).args(a).output().expect("git").status.success());
        };
        assert_eq!(tree_litter(&t.0.join("нет")).1.len(), 1, "отказ git — красный");
        git(&["init", "-q"]);
        assert_eq!(tree_litter(&t.0).1.len(), 1, "пустой список — красный");
        t.put("crates/a/src/lib.rs", "// C:\\fakepath\\x file:///C:/ /home/ /home/index.html\n");
        t.put("crates/a/tests/logs.rs", "// /Volumes/X\n");
        t.put("docs/catalog.md", "/Volumes/X\n");
        t.put("reference/big.json", &"x".repeat(BIG as usize + 1));
        git(&["add", "-A", "-f"]);
        assert_eq!(tree_litter(&t.0), (4, Vec::new()));
        for f in [".log", "a.log", "logs/a.md", "crates/a/logs/b.md", "third_party/b/Cargo.toml.orig", "third_party/b/.cargo-ok", "x.bak", "x.tmp"] {
            t.put(f, "");
        }
        t.put("docs/big.md", &"x".repeat(BIG as usize + 1));
        t.put("crates/a/src/m/p.rs", "// ok\n// /Volumes/X\n// /home/ann/x\n// C:\\Users\\ann\\x\nconst P: &str = \"C:\\\\Users\\\\ann\\\\x\";\n");
        assert_eq!(tree_litter(&t.0), (4, Vec::new()), "вне git не смотрит");
        git(&["add", "-A", "-f"]);
        let bad = tree_litter(&t.0).1;
        assert_eq!(bad.iter().filter(|b| b.starts_with("мусор")).count(), 8, "{bad:?}");
        assert_eq!(bad.iter().filter(|b| b.starts_with("файл больше")).count(), 1, "{bad:?}");
        assert_eq!(bad.iter().filter(|b| b.starts_with("путь этой машины: crates/a/src/m/p.rs")).count(), 4, "{bad:?}");
        assert_eq!(bad.len(), 13, "{bad:?}");
    }

    /// Временное дерево рабочего пространства в /Volumes/Untra/tmp.
    struct Tree(PathBuf);

    impl Tree {
        fn new(name: &str) -> Tree {
            let p = PathBuf::from("/Volumes/Untra/tmp")
                .join(format!("untra-lint-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).expect("tmp");
            Tree(p)
        }
        fn put(&self, rel: &str, text: &str) {
            let p = self.0.join(rel);
            std::fs::create_dir_all(p.parent().expect("каталог")).expect("каталог");
            std::fs::write(p, text).expect("запись");
        }
        fn pol(&self) -> Policy {
            Policy::load(&self.0).expect("политика")
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const ROOT: &str = "[workspace]\nmembers = [\"crates/js\", \"crates/js/macros\", \"crates/page\", \"crates/dom\", \"harness\"]\n[workspace.lints.rust]\nunsafe_code = \"forbid\"\n[workspace.dependencies]\nv8 = { version = \"=152.2.0\" }\n";
    const JS: &str = "[package]\nname = \"untra-js\"\n[dependencies]\nv8.workspace = true\n";
    const MACROS: &str =
        "[package]\nname = \"m\"\n[lib]\nproc-macro = true\n[lints]\nworkspace = true\n";
    const SAFE: &str = "[lints]\nworkspace = true\n";
    const LOCK: &str = "version = 4\n[[package]]\nname = \"untra-js\"\ndependencies = [\"v8\"]\n[[package]]\nname = \"v8\"\n";
    const TIERS: &str = "[restricted]\nv8 = 1\nuntra-js = 3\n[patches]\nwreq = \"third_party/wreq\"\n\
        [crate.untra-js]\ndir = \"crates/js\"\nlevel = 1\nunsafe = \"code\"\ndeps = [\"v8\"]\n\
        [crate.m]\ndir = \"crates/js/macros\"\nlevel = 1\nunsafe = \"token\"\nproc_macro = true\n\
        [crate.p]\ndir = \"crates/page\"\nlevel = 2\ndeps = [\"untra-js\"]\n\
        [crate.d]\ndir = \"crates/dom\"\nlevel = 3\n\
        [crate.h]\ndir = \"harness\"\nlevel = 3\n";

    fn base(name: &str) -> Tree {
        let t = Tree::new(name);
        t.put("Cargo.toml", ROOT);
        t.put("Cargo.lock", LOCK);
        t.put("harness/tiers.toml", TIERS);
        t.put("crates/js/Cargo.toml", JS);
        t.put("crates/js/src/lib.rs", "pub unsafe fn f() {}\n");
        t.put("crates/js/macros/Cargo.toml", MACROS);
        t.put("crates/js/macros/src/lib.rs", "fn f() { quote!(unsafe impl X for Y {}); }\n");
        t.put("crates/page/Cargo.toml", &format!("[package]\nname = \"p\"\n{SAFE}"));
        t.put("crates/dom/Cargo.toml", &format!("[package]\nname = \"d\"\n{SAFE}"));
        t.put("harness/Cargo.toml", &format!("[package]\nname = \"h\"\n{SAFE}"));
        t
    }

    #[test]
    fn clean_tree_is_green() {
        let t = base("clean");
        t.put(
            "crates/dom/src/lib.rs",
            "// v8 и glue в комментарии, unsafe тоже\nfn f() -> &'static str { \"unsafe v8::Isolate\" }\nfn g<'a>(x: &'a u8) -> char { let _ = x; 'v' }\nfn v8_used() {}\n",
        );
        t.put(
            "crates/page/src/lib.rs",
            "use untra_js::glue::GlobalRef;\nfn f() { let _ = r#\"unsafe \"# ; let _ = Function::call; }\n",
        );
        let p = t.pol();
        for (what, bad) in [
            ("а", level3_paths(&t.0, &p).1),
            ("б", unsafe_tokens(&t.0, &p, &[]).1),
            ("в", proc_macros(&t.0, &p).1),
            ("г", restricted_deps(&t.0, &p).1),
            ("д", glue_calls(&t.0, &p, &[]).1),
            ("е", manifests_policy(&t.0, &p).1),
        ] {
            assert!(bad.is_empty(), "({what}) {bad:#?}");
        }
    }

    #[test]
    fn unsafe_impl_trace_via_macro_rules_is_red() {
        let t = base("macro");
        t.put(
            "crates/dom/src/lib.rs",
            "macro_rules! tr { ($t:ty) => { unsafe impl untra_js::Trace for $t { fn trace(&self, _: &mut untra_js::Visitor<'_>) {} } }; }\n",
        );
        let bad = unsafe_tokens(&t.0, &t.pol(), &[]).1;
        assert_eq!(bad.len(), 1, "{bad:?}");
        assert!(bad[0].starts_with("crates/dom/src/lib.rs:1:"), "{bad:?}");
    }

    #[test]
    fn level3_cannot_name_v8_glue_or_restricted_crates() {
        let t = base("v8path");
        t.put(
            "harness/tiers.toml",
            &TIERS.replace("untra-js = 3", "untra-js = 3\nuntra-js-core = 2"),
        );
        t.put(
            "crates/dom/src/lib.rs",
            "use untra_js::{v8 as w};\nfn f(x: untra_js::glue::GlobalRef<()>) {}\nfn g() { r#v8::Isolate::new(); }\nuse untra_js_core as c;\n",
        );
        let bad = level3_paths(&t.0, &t.pol()).1;
        assert_eq!(bad.len(), 4, "{bad:?}");
    }

    #[test]
    fn glue_banned_calls_are_red() {
        let t = base("glue");
        t.put(
            "crates/page/src/lib.rs",
            "fn f(s: &mut S) { s.set_data(0, p); let _ = v8::FunctionTemplate::new(s, cb); let _: v8::Global<X>; v8::Context::new(s, Default::default()); }\n",
        );
        let bad = glue_calls(&t.0, &t.pol(), &[]).1;
        assert_eq!(bad.len(), 4, "{bad:?}");
    }

    #[test]
    fn glue_bans_catch_aliases_and_new_entries() {
        let t = base("alias");
        t.put(
            "crates/page/src/lib.rs",
            "use v8::{Function as F, FunctionTemplate};\ntype T = v8::Context;\n\
             fn f(s: &mut S, o: O) {\n F::new(s, cb);\n <FunctionTemplate>::builder(cb);\n T::new(s, d);\n Function::<X>::new(s, cb);\n\
             o.set_aligned_pointer_in_internal_field(0, p);\n o.set_accessor_with_setter(s, k, g, st);\n o.set_lazy_data_property(s, k, g);\n\
             s.get_cpp_heap();\n c.set_embedder_data(0, v);\n s.set_promise_reject_callback(cb);\n s.add_message_listener(cb);\n}\n",
        );
        let bad = glue_calls(&t.0, &t.pol(), &[]).1;
        assert_eq!(bad.len(), 11, "{bad:#?}");
    }

    #[test]
    fn second_proc_macro_crate_is_red() {
        let t = base("pm");
        t.put(
            "crates/dom/Cargo.toml",
            "[package]\nname = \"d\"\n[lib]\nproc_macro = true\n",
        );
        assert_eq!(proc_macros(&t.0, &t.pol()).1.len(), 1);
    }

    #[test]
    fn v8_dependency_in_any_form_is_red() {
        let t = base("dep");
        t.put(
            "crates/dom/Cargo.toml",
            "[package]\nname = \"d\"\n[dependencies]\nx = { package = 'v8', version = '1' }\n[target.'cfg(unix)'.dev-dependencies.\"v8\"]\nversion = \"1\"\n",
        );
        t.put(
            "harness/Cargo.toml",
            "[package]\nname = \"h\"\n[dependencies]\n'v8'.workspace = true\n",
        );
        t.put(
            "Cargo.toml",
            &format!("{ROOT}w = {{ package = \"v8\", version = \"1\" }}\n[package]\nname = \"root\"\n[dependencies]\nv8 = \"1\"\n"),
        );
        t.put(
            "Cargo.lock",
            &format!("{LOCK}[[package]]\nname = \"d\"\ndependencies = [\"v8 152.2.0 (registry+https://x)\"]\n"),
        );
        let bad = restricted_deps(&t.0, &t.pol()).1;
        assert_eq!(bad.len(), 6, "{bad:#?}");
    }

    #[test]
    fn glue_crate_is_closed_to_level3_by_cargo() {
        let t = base("gluedep");
        t.put(
            "harness/tiers.toml",
            &TIERS.replace("untra-js = 3", "untra-js = 2"),
        );
        t.put(
            "crates/dom/Cargo.toml",
            &format!("[package]\nname = \"d\"\n{SAFE}[build-dependencies]\nuntra-js = \"1\"\n"),
        );
        let p = t.pol();
        let bad = restricted_deps(&t.0, &p).1;
        assert_eq!(bad.len(), 1, "{bad:#?}");
        // и белый список: зависимость не объявлена для крейта
        assert_eq!(manifests_policy(&t.0, &p).1.len(), 1);
    }

    /// Дерево с пакетом выравнивания `wh` и крейтом `d`, подключающим его в секции `sec`.
    fn hack_tree(name: &str, sec: &str, hack_deps: &str, lib: &str, build: &str) -> Tree {
        let t = base(name);
        t.put(
            "Cargo.toml",
            &ROOT.replace("\"harness\"]", "\"harness\", \"crates/wh\"]"),
        );
        t.put(
            "harness/tiers.toml",
            &format!("{TIERS}[crate.wh]\ndir = \"crates/wh\"\nlevel = 3\nbuild = true\nhack = true\n"),
        );
        t.put(
            "crates/wh/Cargo.toml",
            &format!("[package]\nname = \"wh\"\n{SAFE}[dependencies]\n{hack_deps}"),
        );
        t.put("crates/wh/src/lib.rs", lib);
        t.put("crates/wh/build.rs", build);
        t.put(
            "crates/dom/Cargo.toml",
            &format!("[package]\nname = \"d\"\n{SAFE}[{sec}]\nwh = {{ path = \"../wh\" }}\n"),
        );
        t
    }

    #[test]
    fn hack_crate_is_dev_only_empty_and_registry_only() {
        const LIB: &str = "#![forbid(unsafe_code)]\n// This is a stub lib.rs.\n";
        const BUILD: &str = "// нужен cargo\nfn main() {}\n";
        let t = hack_tree("hack-ok", "dev-dependencies", "serde = \"1\"\n", LIB, BUILD);
        let bad = manifests_policy(&t.0, &t.pol()).1;
        assert!(bad.is_empty(), "{bad:#?}");
        // в обычных и сборочных зависимостях пакет выравнивания попал бы в выпускаемый бинарник
        for sec in ["dependencies", "build-dependencies", "target.'cfg(unix)'.dependencies"] {
            let t = hack_tree("hack-sec", sec, "serde = \"1\"\n", LIB, BUILD);
            let bad = manifests_policy(&t.0, &t.pol()).1;
            assert_eq!(bad.len(), 1, "{sec}: {bad:#?}");
        }
        // код в пакете выравнивания
        let t = hack_tree("hack-lib", "dev-dependencies", "", "pub fn f() {}\n", BUILD);
        assert_eq!(manifests_policy(&t.0, &t.pol()).1.len(), 1);
        let t = hack_tree("hack-build", "dev-dependencies", "", LIB, "fn main() { run(); }\n");
        assert_eq!(manifests_policy(&t.0, &t.pol()).1.len(), 1);
        let t = hack_tree("hack-extra", "dev-dependencies", "", LIB, BUILD);
        t.put("crates/wh/src/x.rs", "fn f() {}\n");
        assert_eq!(manifests_policy(&t.0, &t.pol()).1.len(), 2);
        // код мимо обхода .rs: цели сборки в манифесте, не-.rs файлы, подкаталоги
        for (extra, file) in [
            ("[lib]\npath = \"src/lib.txt\"\n", "crates/wh/src/lib.txt"),
            ("[lib]\npath = \"target/x.rs\"\n", "crates/wh/target/x.rs"),
            ("[[bin]]\nname = \"b\"\npath = \"b.txt\"\n", "crates/wh/b.txt"),
            ("[[test]]\nname = \"t\"\npath = \"t.txt\"\n", "crates/wh/t.txt"),
            ("[features]\nx = []\n", "crates/wh/src/lib.rs"),
        ] {
            let t = hack_tree("hack-target", "dev-dependencies", "", LIB, BUILD);
            t.put(
                "crates/wh/Cargo.toml",
                &format!("[package]\nname = \"wh\"\n{SAFE}{extra}"),
            );
            if !file.ends_with("lib.rs") {
                t.put(file, "pub extern crate serde;\n");
            }
            let bad = manifests_policy(&t.0, &t.pol()).1;
            assert!(!bad.is_empty(), "{extra}");
        }
        let t = hack_tree("hack-pkgbuild", "dev-dependencies", "", LIB, BUILD);
        t.put(
            "crates/wh/Cargo.toml",
            &format!("[package]\nname = \"wh\"\nbuild = \"build.rs\"\n{SAFE}"),
        );
        assert_eq!(manifests_policy(&t.0, &t.pol()).1.len(), 1);
        // закрытый пакет под другим именем
        let t = hack_tree(
            "hack-rename",
            "dev-dependencies",
            "w = { package = \"v8\", version = \"1\" }\n",
            LIB,
            BUILD,
        );
        assert_eq!(manifests_policy(&t.0, &t.pol()).1.len(), 1);
        // закрытый пакет, крейт проекта и path в списке пакета выравнивания
        for deps in ["v8 = \"1\"\n", "untra-js = \"1\"\n", "d = \"1\"\n", "x = { path = \"../x\" }\n"] {
            let t = hack_tree("hack-deps", "dev-dependencies", deps, LIB, BUILD);
            let bad = manifests_policy(&t.0, &t.pol()).1;
            assert!(!bad.is_empty(), "{deps}");
        }
        // dev_deps и сам крейт — только в [dev-dependencies]
        for (sec, n) in [("dev-dependencies", 0), ("dependencies", 2), ("build-dependencies", 2)] {
            let t = base("devdeps");
            t.put(
                "harness/tiers.toml",
                &TIERS.replace("[crate.d]\n", "[crate.d]\ndev_deps = [\"p\"]\n"),
            );
            t.put(
                "crates/dom/Cargo.toml",
                &format!("[package]\nname = \"d\"\n{SAFE}[{sec}]\nd = {{ path = \".\" }}\np = {{ path = \"../page\" }}\n"),
            );
            let bad = manifests_policy(&t.0, &t.pol()).1;
            assert_eq!(bad.len(), n, "{sec}: {bad:#?}");
        }
        // флаг несовместим с белым списком и уровнем выше 3
        let t = hack_tree("hack-flag", "dev-dependencies", "", LIB, BUILD);
        t.put(
            "harness/tiers.toml",
            &format!("{TIERS}[crate.wh]\ndir = \"crates/wh\"\nlevel = 2\nhack = true\n"),
        );
        assert!(Policy::load(&t.0).is_err());
    }

    #[test]
    fn manifest_policy_violations_are_red() {
        let t = base("policy");
        // зависимость вне белого списка, нет [lints], сборочный скрипт, неописанный крейт,
        // настройки Cargo с флагами компилятора
        t.put(
            "crates/dom/Cargo.toml",
            "[package]\nname = \"d\"\n[dependencies]\npaste = \"1\"\n",
        );
        t.put("crates/dom/build.rs", "fn main() {}\n");
        t.put("crates/extra/Cargo.toml", &format!("[package]\nname = \"e\"\n{SAFE}"));
        t.put(".cargo/config.toml", "[build]\nrustflags = [\"--cap-lints\", \"allow\"]\n");
        let bad = manifests_policy(&t.0, &t.pol()).1;
        assert_eq!(bad.len(), 7, "{bad:#?}");
    }

    #[test]
    fn dependency_sources_patches_and_members_are_checked() {
        let t = base("sources");
        // разрешённое имя с чужим источником: path мимо крейта политики и git
        t.put(
            "harness/tiers.toml",
            &TIERS.replace("[crate.d]\ndir = \"crates/dom\"\nlevel = 3\n", "[crate.d]\ndir = \"crates/dom\"\nlevel = 3\ndeps = [\"html5ever\", \"serde\", \"p\"]\n"),
        );
        t.put(
            "crates/dom/Cargo.toml",
            &format!("[package]\nname = \"d\"\n{SAFE}[dependencies]\nhtml5ever = {{ path = \"../../tmp/x\" }}\nserde = {{ git = \"https://x\" }}\np = {{ path = \"../page\" }}\n"),
        );
        t.put(
            "Cargo.toml",
            &format!("{ROOT}[patch.crates-io]\nwreq = {{ path = \"third_party/wreq\" }}\ntokio = {{ path = \"third_party/tokio\" }}\n[replace]\n\"a:1.0.0\" = {{ path = \"x\" }}\n").replace("\"harness\"]", "\"harness\", \"tools/extra\"]"),
        );
        let bad = manifests_policy(&t.0, &t.pol()).1;
        // html5ever path, serde git, patch tokio, replace, members
        assert_eq!(bad.len(), 5, "{bad:#?}");
    }

    #[test]
    fn workspace_forbid_is_required() {
        let t = base("forbid");
        t.put("Cargo.toml", &ROOT.replace("unsafe_code = \"forbid\"", "unsafe_code = \"deny\""));
        let bad = manifests_policy(&t.0, &t.pol()).1;
        assert_eq!(bad.len(), 1, "{bad:#?}");
    }

    #[test]
    fn fixtures_are_outside_token_checks_and_flags_only_in_page() {
        let t = base("fixtures");
        t.put(
            "harness/tiers.toml",
            &TIERS.replace("[crate.d]\ndir = \"crates/dom\"", "[crate.d]\nfixtures = [\"tests/cases\"]\ndir = \"crates/dom\""),
        );
        t.put("crates/dom/tests/cases/a.rs", "unsafe fn f() { v8::V8::x(); }\n");
        t.put("crates/dom/tests/t.rs", "fn ok() {}\n");
        t.put("crates/page/src/lib.rs", "fn i() { glue::init_with_flags(\"\"); }\n");
        t.put("crates/page/Cargo.toml", "[package]\nname = \"p\"\n[lints]\nworkspace = true\n");
        let p = t.pol();
        assert!(unsafe_tokens(&t.0, &p, &[]).1.is_empty());
        assert!(level3_paths(&t.0, &p).1.is_empty());
        assert!(glue_calls(&t.0, &p, &[]).1.is_empty());
        let generated = t.0.join("gen.rs");
        t.put("gen.rs", "fn i() { init_with_flags(\"\"); }\n");
        assert_eq!(glue_calls(&t.0, &p, &[generated]).1.len(), 1);
    }

    #[test]
    fn every_bin_is_a_forbid_root() {
        let t = base("bin-roots");
        let p = t.pol();
        let before = p.forbid_roots(&t.0);
        let c = p.crates.iter().find(|c| c.unsafe_mode != Unsafe::Code);
        let dir = &c.unwrap().dir;
        for f in ["a.rs", "b/main.rs", "b/part.rs"] {
            t.put(&format!("{dir}/src/bin/{f}"), "fn main() {}\n");
        }
        let mut new = p.forbid_roots(&t.0);
        new.retain(|f| !before.contains(f));
        let bin = t.0.join(dir).join("src/bin");
        assert_eq!(new, [bin.join("a.rs"), bin.join("b/main.rs")]);
    }

    #[test]
    fn nested_crate_files_belong_to_nested_crate() {
        let t = base("nested");
        let p = t.pol();
        // `unsafe` как токен в proc-macro крейте разрешён, файл не засчитан родителю
        assert!(unsafe_tokens(&t.0, &p, &[]).1.is_empty());
        assert_eq!(p.forbid_roots(&t.0).len(), 1);
    }
}
