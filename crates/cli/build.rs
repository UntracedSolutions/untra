//! Короткий хеш сборки для `untra --version`: `UNTRA_BUILD_HASH` (`abcdef123`, при незакоммиченных
//! правках исходников `abcdef123-dirty`). Без git или вне репозитория — не задан, сборка не падает.
#![forbid(unsafe_code)]

use std::path::Path;
use std::process::Command;

/// Что входит в сборку: по этим путям проверяется чистота дерева, и при их правке хеш считается заново.
const SOURCES: &[&str] =
    &["crates", "third_party", "Cargo.toml", "Cargo.lock", ".cargo", "rust-toolchain.toml", "versions.toml", "env.sh"];

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git").arg("--no-optional-locks").arg("-C").arg(root).args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    // Одинаковые функции, чей адрес не сравнивается, — одной копией. Флаг знает LLD: rustc берёт его сам только на x86_64 linux-gnu.
    let target = |k: &str| std::env::var(format!("CARGO_CFG_TARGET_{k}")).unwrap_or_default();
    if target("OS") == "linux" && target("ENV") == "gnu" && target("ARCH") == "x86_64" {
        println!("cargo::rustc-link-arg-bins=-Wl,--icf=safe");
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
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
