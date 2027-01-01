//! Тесты на некомпилируемость (ADR 014): каждый `tests/compile_fail/*.rs` —
//! бинарник фикстурного рабочего пространства из двух крейтов, как уровни
//! доверия: `l3` зависит только от `untra-js` (как `untra-dom` и выше),
//! `glue` — ещё и от `untra-js-core` (как клей); случай клея помечен строкой
//! `//@ уровень 2`. У обоих `unsafe_code = "forbid"` в `[lints]`, как
//! `[workspace.lints]` Untra. Один прогон `cargo check --message-format=json`
//! на все случаи; ошибки сверяются с пометками в исходнике случая:
//! - `//~ <код или текст>` в конце строки — на этой строке главная позиция
//!   ошибки, и её код (`E0599`, `unsafe_code`) равен пометке или сообщение
//!   её содержит;
//! - `//~* <код или текст>` — то же для ошибки с главной позицией вне файла
//!   случая (`include!`, `#[path]`);
//! - каждая ошибка случая помечена и каждая пометка сработала; случай без
//!   пометок (`ok_*`) обязан компилироваться.
//!
//! Фикстура и её каталог сборки — в `CARGO_TARGET_TMPDIR`; `DOCS_RS=1` —
//! сборочный скрипт `v8` не скачивает библиотеку (для `check` она не нужна);
//! `--offline` с `Cargo.lock` рабочего пространства.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

#[derive(Debug)]
struct Diag {
    code: Option<String>,
    message: String,
    /// Строка главной позиции в файле случая (0 — позиция вне его).
    line: usize,
}

fn cases_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/compile_fail")
}

fn results() -> &'static BTreeMap<String, Vec<Diag>> {
    static R: OnceLock<BTreeMap<String, Vec<Diag>>> = OnceLock::new();
    R.get_or_init(run_all)
}

fn run_all() -> BTreeMap<String, Vec<Diag>> {
    let mut names: Vec<String> = std::fs::read_dir(cases_dir())
        .expect("tests/compile_fail")
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.strip_suffix(".rs").map(str::to_string)
        })
        .collect();
    names.sort();
    let mut listed: Vec<&str> = CASES.to_vec();
    listed.sort();
    assert_eq!(
        names, listed,
        "файлы tests/compile_fail и список CASES расходятся"
    );

    let fixture = Path::new(env!("CARGO_TARGET_TMPDIR")).join("compile_fail");
    let js = Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = |p: &Path| format!("{{ path = {:?} }}", p.display().to_string());
    let deps = [
        ("l3", format!("untra-js = {}\n", path(js))),
        (
            "glue",
            format!(
                "untra-js = {}\nuntra-js-core = {}\n",
                path(js),
                path(&js.join("core"))
            ),
        ),
    ];
    for (pkg, dep) in &deps {
        let mut manifest = format!(
            "[package]\nname = \"untra-compile-fail-{pkg}\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n\
             [lints.rust]\nunsafe_code = \"forbid\"\n\n[dependencies]\n{dep}"
        );
        for n in names.iter().filter(|n| level(n) == *pkg) {
            let src = cases_dir().join(format!("{n}.rs"));
            manifest.push_str(&format!(
                "\n[[bin]]\nname = \"{n}\"\npath = {:?}\ntest = false\n",
                src.display().to_string()
            ));
        }
        std::fs::create_dir_all(fixture.join(pkg)).expect("каталог фикстуры");
        std::fs::write(fixture.join(pkg).join("Cargo.toml"), manifest)
            .expect("Cargo.toml фикстуры");
    }
    std::fs::write(
        fixture.join("Cargo.toml"),
        "[workspace]\nresolver = \"3\"\nmembers = [\"l3\", \"glue\"]\n",
    )
    .expect("Cargo.toml фикстуры");
    let lock = js.join("../../Cargo.lock");
    std::fs::copy(&lock, fixture.join("Cargo.lock")).expect("Cargo.lock");

    let cargo = std::env::var("CARGO").unwrap_or_else(|_| env!("CARGO").to_string());
    let out = Command::new(cargo)
        .current_dir(&fixture)
        .env("DOCS_RS", "1")
        .env("CARGO_TARGET_DIR", fixture.join("target"))
        .env_remove("RUSTFLAGS")
        .args([
            "check",
            "--workspace",
            "--offline",
            "--keep-going",
            "--bins",
            "--message-format=json",
            "--quiet",
        ])
        .output()
        .expect("запуск cargo check");
    let stdout = String::from_utf8_lossy(&out.stdout);

    let mut res: BTreeMap<String, Vec<Diag>> =
        names.iter().map(|n| (n.clone(), Vec::new())).collect();
    for line in stdout.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if v["reason"] != "compiler-message" || v["message"]["level"] != "error" {
            continue;
        }
        let target = v["target"]["name"].as_str().unwrap_or("");
        let msg = &v["message"];
        let message = msg["message"].as_str().unwrap_or("").to_string();
        if message.starts_with("aborting due to") {
            continue;
        }
        let Some(diags) = res.get_mut(target) else {
            panic!(
                "ошибка вне случаев ({target}): {}",
                msg["rendered"].as_str().unwrap_or(&message)
            );
        };
        let file = format!("{target}.rs");
        let line = msg["spans"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|s| s["is_primary"] == true)
            .find(|s| s["file_name"].as_str().is_some_and(|f| f.ends_with(&file)))
            .and_then(|s| s["line_start"].as_u64())
            .unwrap_or(0) as usize;
        diags.push(Diag {
            code: msg["code"]["code"].as_str().map(str::to_string),
            message,
            line,
        });
    }
    let total: usize = res.values().map(Vec::len).sum();
    assert!(
        total > 0 || out.status.success(),
        "cargo check не дал ни одной ошибки и упал: {}",
        String::from_utf8_lossy(&out.stderr)
            .lines()
            .take(20)
            .collect::<Vec<_>>()
            .join("\n")
    );
    res
}

/// Уровень случая: `glue`, если в нём есть строка `//@ уровень 2`, иначе `l3`.
fn level(name: &str) -> &'static str {
    let src = std::fs::read_to_string(cases_dir().join(format!("{name}.rs"))).expect("случай");
    if src.lines().any(|l| l.trim() == "//@ уровень 2") {
        "glue"
    } else {
        "l3"
    }
}

/// Пометки случая: (строка, ожидаемый код или текст); строка 0 — пометка
/// `//~*` (главная позиция ошибки вне файла случая).
fn annotations(name: &str) -> Vec<(usize, String)> {
    let src = std::fs::read_to_string(cases_dir().join(format!("{name}.rs"))).expect("случай");
    src.lines()
        .enumerate()
        .filter_map(|(i, l)| {
            if let Some((_, ann)) = l.split_once("//~* ") {
                return Some((0, ann.trim().to_string()));
            }
            let (_, ann) = l.split_once("//~ ")?;
            Some((i + 1, ann.trim().to_string()))
        })
        .collect()
}

fn matches(d: &Diag, line: usize, ann: &str) -> bool {
    d.line == line && (d.code.as_deref() == Some(ann) || d.message.contains(ann))
}

fn check(name: &str) {
    let diags = &results()[name];
    let anns = annotations(name);
    let mut problems = Vec::new();
    for d in diags {
        if !anns.iter().any(|(l, a)| matches(d, *l, a)) {
            problems.push(format!(
                "непомеченная ошибка: строка {} [{}] {}",
                d.line,
                d.code.as_deref().unwrap_or("-"),
                d.message
            ));
        }
    }
    for (l, a) in &anns {
        if !diags.iter().any(|d| matches(d, *l, a)) {
            problems.push(format!("пометка не сработала: строка {l} «{a}»"));
        }
    }
    assert!(problems.is_empty(), "{name}:\n{}", problems.join("\n"));
}

macro_rules! cases {
    ($($name:ident),* $(,)?) => {
        const CASES: &[&str] = &[$(stringify!($name)),*];
        $(
            #[test]
            fn $name() {
                check(stringify!($name));
            }
        )*
    };
}

cases!(
    f1_gc_escapes_guard,
    f1_gc_escapes_nested,
    f1_gc_escapes_runtime_scope,
    f2_member_new,
    f2_member_to_thread,
    f2_object_ref_to_thread,
    f3_drop,
    f3_gccell_swap_member,
    f3_no_trace_on_member,
    f3_no_trace_on_nested_member,
    f3_trace_safe_impl,
    f3_trace_unsafe_impl_forbidden,
    f5_cppgc,
    f5_isolate_new,
    f5_runtime_isolate,
    f6_traced_ref_new,
    g1_lazy_gc_escapes,
    g1_property_descriptor_absent,
    g1_raw_lazy_getter,
    ok_api,
    ok_level3,
    p3_allow_unsafe,
    p3_extern_crate_core,
    p3_facade_no_glue,
    p3_forbid_removed,
    p3_foreign_macro,
    p3_include_core,
    p3_init_typed,
    p3_no_core_crate,
    p3_path_core,
    p3_scope_pin_private,
    t2_global_ref_no_trace,
    t2_global_ref_to_thread,
    t2_guard_private,
    t2_raw_callback,
    t3_context_options_absent,
    t3_global_absent,
    t3_handle_is_opaque,
    t3_no_v8_crate,
    t3_runtime_scope_set_data,
    t3_scope_deref_isolate,
    t3_scope_set_data,
);
