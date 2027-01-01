//! Инструмент `upload` сервера MCP: файлы видит страница, чужие файлы — нет.

use serde_json::{Value, json};

use super::mcp_actions::server;
use super::mcp_pages::{Mcp, PROFILE, aria, eval, ref_of};

const PAGE: &[(&str, &str)] = &[(
    "/f",
    "<title>files</title><script>seen = [];\
     function pick(many) { const i = document.createElement('input'); i.type = 'file'; i.multiple = many; i.onchange = () => note(i); i.click(); }\
     async function note(i) { for (const f of i.files) seen.push(f.name + '=' + await f.text()); }</script>\
     <input type=file aria-label=single onchange=note(this)><input type=file multiple aria-label=several onchange=note(this)>\
     <input type=file disabled aria-label=off><input type=file webkitdirectory aria-label=folder>\
     <label>styled<input type=file style='display:none' onchange=note(this)></label>\
     <button onclick=pick(true)>attach</button><button>idle</button><button onclick=\"location = '/gone'\">leave</button>",
)];

/// Каталог файлов теста; удаляется с концом теста.
struct Dir(std::path::PathBuf);
impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("untra-mcp-upload-{name}-{}", std::process::id()));
        std::fs::create_dir_all(d.join("in/session")).unwrap();
        for (f, text) in [("out.txt", "OUT"), ("in/a.txt", "AA"), ("in/b.txt", "BB"), ("in/.env", "ENV"), ("in/session/c", "COOKIE")] {
            std::fs::write(d.join(f), text).unwrap();
        }
        Dir(d)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn upload(m: &mut Mcp, label: &str, paths: &[&str]) -> (bool, String) {
    let snap = aria(m);
    let (err, text, _) = m.call("upload", json!({"ref": ref_of(&snap, label), "paths": paths, "mode": "fast"}));
    (err, text)
}

/// Что прочитала страница с прошлого вопроса.
fn seen(m: &mut Mcp) -> Value {
    let (err, text, _) = m.call("evaluate", json!({"expression": "new Promise(r => setTimeout(() => r(seen.splice(0).join()), 50))", "await_promise": true}));
    assert!(!err, "{text}");
    serde_json::from_str(text.lines().next().unwrap()).unwrap()
}

fn page_reads_the_chosen_files(engine: &str) {
    let base = server(PAGE);
    let d = Dir::new(&format!("read-{engine}"));
    let (dir, session) = (d.0.join("in"), d.0.join("in/session"));
    let (dir, session) = (dir.to_str().unwrap(), session.to_str().unwrap());
    let mut m = Mcp::start_in(engine, PROFILE, &["--allow-private", "--upload-dir", dir, "--session", session]);
    let (err, text, _) = m.call("navigate", json!({"url": format!("{base}/f")}));
    assert!(!err, "{text}");

    for (label, files, want) in [
        ("single", &["a.txt"][..], "a.txt=AA"),
        ("several", &["a.txt", "b.txt"][..], "a.txt=AA,b.txt=BB"),
        // Поля нет в снимке: оно скрыто в `label` или создаётся щелчком и в документ не вставлено.
        ("styled", &["b.txt"][..], "b.txt=BB"),
        ("attach", &["a.txt", "b.txt"][..], "a.txt=AA,b.txt=BB"),
    ] {
        let (err, text) = upload(&mut m, label, files);
        assert!(!err && text.starts_with(&format!("chosen: {}; no navigation", files.join(", "))), "{label}: {text}");
        assert_eq!(seen(&mut m), want, "{label}");
    }

    // `fill` по такому полю называет нужный инструмент.
    let field = ref_of(&aria(&mut m), "single");
    let (err, text, _) = m.call("fill", json!({"ref": field, "text": "a.txt", "mode": "fast"}));
    assert!(err && text.contains("call upload with this ref"), "{text}");

    let outside = d.0.join("out.txt");
    for (label, files, want) in [
        ("single", &["a.txt", "b.txt"][..], "takes one file, 2 given"),
        ("off", &["a.txt"][..], "disabled"),
        ("folder", &["a.txt"][..], "takes a directory"),
        ("idle", &["a.txt"][..], "no file chooser opened"),
        ("single", &["../out.txt"][..], "no such file in"),
        ("single", &[outside.to_str().unwrap()][..], "no such file in"),
        ("single", &[".env"][..], "hidden"),
        ("single", &["session/c"][..], "session and password"),
        ("single", &[][..], "at least one"),
    ] {
        let (err, text) = upload(&mut m, label, files);
        assert!(err && text.contains(want), "{label} {files:?}: {text}");
        assert_eq!(seen(&mut m), "", "{label} {files:?}");
    }

    // После отказа окно выбора снова ничьё: обычный щелчок файлов не ждёт и не приносит.
    let (err, text) = upload(&mut m, "leave", &["a.txt"]);
    assert!(err && text.contains("files not chosen") && text.contains("/gone"), "{text}");
    assert_eq!(eval(&mut m, "location.pathname"), "\"/gone\"");
}

#[test]
fn thread_page_reads_the_chosen_files() {
    page_reads_the_chosen_files("thread");
}

#[cfg(unix)]
#[test]
fn process_page_reads_the_chosen_files() {
    page_reads_the_chosen_files("process");
}

/// Каталог, который не назвали и который не годится по умолчанию, — ошибка с советом; неверный ключ — код 2.
#[test]
fn home_is_not_an_upload_directory_unless_named() {
    let base = server(PAGE);
    let d = Dir::new("home");
    let cwd = std::env::current_dir().unwrap();
    let mut m = Mcp::start_env("thread", PROFILE, &["--allow-private"], &[("HOME", cwd.to_str().unwrap()), ("USERPROFILE", cwd.to_str().unwrap())]);
    m.call("navigate", json!({"url": format!("{base}/f")}));
    let (err, text) = upload(&mut m, "single", &["Cargo.toml"]);
    assert!(err && text.contains("--upload-dir <dir>"), "{text}");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_untra"))
        .args(["mcp", "--profile", PROFILE, "--upload-dir"])
        .arg(d.0.join("none"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--upload-dir"));
}
