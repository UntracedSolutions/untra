//! Короткий хеш сборки для `untra --version`: `UNTRA_BUILD_HASH` (`abcdef123`, при незакоммиченных
//! правках исходников `abcdef123-dirty`). Без git или вне репозитория — не задан, сборка не падает.
//! Под x86_64 linux-gnu ещё и флаги линковки: ICF и порядок функций старта (`build_order.rs`).
#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "build_order.rs"]
mod order;

/// Что входит в сборку: по этим путям проверяется чистота дерева, и при их правке хеш считается заново.
const SOURCES: &[&str] =
    &["crates", "third_party", "Cargo.toml", "Cargo.lock", ".cargo", "rust-toolchain.toml", "versions.toml", "env.sh"];

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git").arg("--no-optional-locks").arg("-C").arg(root).args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Ставит обёртку линковки, которая раскладывает функции старта рядом.
fn order_functions(root: &Path) -> Result<(), String> {
    let cc = std::env::var_os("RUSTC_LINKER").unwrap_or_else(|| "cc".into());
    // `-wrapper` знает только gcc; clang с ним не собрал бы ничего.
    let probe = Command::new(&cc).args(["-wrapper", "true", "-E", "-x", "c", "/dev/null"]).output();
    if !probe.is_ok_and(|o| o.status.success()) {
        return Err(format!("{} не принимает -wrapper (нужен gcc)", cc.display()));
    }
    let dir = PathBuf::from(std::env::var_os("OUT_DIR").ok_or("нет OUT_DIR")?).join("ld");
    let tool = order::install(&dir, &root.join("crates/cli/order-linux-x64.txt"))?;
    println!("cargo::rustc-link-arg-bins=-wrapper");
    println!("cargo::rustc-link-arg-bins={tool}");
    Ok(())
}

fn main() {
    // Копия этого же файла под именем `order-ld` — обёртка линковки.
    if let Ok(exe) = std::env::current_exe()
        && exe.file_name().is_some_and(|n| n == order::TOOL)
        && let Some(dir) = exe.parent()
    {
        let args: Vec<_> = std::env::args_os().skip(1).collect();
        std::process::exit(order::link(dir, &args));
    }
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=build_order.rs");
    println!("cargo::rerun-if-changed=func_names.rs");
    println!("cargo::rerun-if-changed=order-linux-x64.txt");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    // Одинаковые функции, чей адрес не сравнивается, — одной копией. Флаг знает LLD: rustc берёт его сам только на x86_64 linux-gnu.
    let target = |k: &str| std::env::var(format!("CARGO_CFG_TARGET_{k}")).unwrap_or_default();
    if target("OS") == "linux" && target("ENV") == "gnu" && target("ARCH") == "x86_64" {
        println!("cargo::rustc-link-arg-bins=-Wl,--icf=safe");
        if let Err(e) = order_functions(&root) {
            println!("cargo::warning=порядок функций: {e}; линковка без порядка");
        }
    }
    // Без `.git` в корне git нашёл бы чужой репозиторий выше.
    if !root.join(".git").exists() {
        return;
    }
    let Some(hash) = git(&root, &["rev-parse", "--short=9", "HEAD"]) else { return };
    let mut status = vec!["status", "--porcelain", "--"];
    status.extend(SOURCES.iter().filter(|s| root.join(s).exists()));
    let Some(changes) = git(&root, &status) else { return };
    let dirty = if changes.is_empty() { "" } else { "-dirty" };
    println!("cargo::rustc-env=UNTRA_BUILD_HASH={hash}{dirty}");
    for s in SOURCES {
        if root.join(s).exists() {
            println!("cargo::rerun-if-changed={}", root.join(s).display());
        }
    }
    // Смена коммита: HEAD и его журнал (ссылка из packed-refs может стать файлом), ссылка ветки, упакованные ссылки (в worktree `.git` — файл).
    let branch = git(&root, &["symbolic-ref", "-q", "HEAD"]);
    for name in ["HEAD", "logs/HEAD", "packed-refs"].into_iter().chain(branch.as_deref()) {
        let Some(path) = git(&root, &["rev-parse", "--git-path", name]) else { continue };
        let path = root.join(path);
        // Несуществующий путь пересобирал бы каждый раз.
        if path.exists() {
            println!("cargo::rerun-if-changed={}", path.display());
        }
    }
}
