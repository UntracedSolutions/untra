//! Инструмент `pdf` сервера MCP, `untra <цель> -o x.pdf` и `untra mcp --print-config`.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

use super::mcp_pages::{Mcp, fallback_fonts};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json");
const WINDOWS_PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// Два листа; `beforeprint` считается, прокрутка — не в начале.
const PAGE: &str = "<!doctype html><title>Invoice</title><body><h1>Invoice alpha</h1>\
    <p style=\"break-before:page\">Total omega</p><div style=\"height:3000px\"></div>\
    <script>var printed = 0; onbeforeprint = () => printed++; scrollTo(0, 500);</script>";
/// Тело ответа `application/pdf`: сохраняется как пришло.
const SERVER_PDF: &str = "%PDF-1.4 from the server";

/// `/doc.pdf` — [`SERVER_PDF`], остальное — [`PAGE`].
fn server() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            std::thread::spawn(move || {
                let mut data = Vec::new();
                let mut b = [0u8; 1024];
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let (ct, body) = if data.starts_with(b"GET /doc.pdf") { ("application/pdf", SERVER_PDF) } else { ("text/html", PAGE) };
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    port
}

/// Распакованные потоки PDF (Skia сжимает их `FlateDecode`).
fn streams(pdf: &[u8]) -> Vec<String> {
    let find = |from: usize, what: &[u8]| pdf[from..].windows(what.len()).position(|w| w == what).map(|i| i + from);
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(start) = find(at, b"stream\n") {
        let Some(end) = find(start + 7, b"\nendstream") else { break };
        let mut text = Vec::new();
        if flate2::read::ZlibDecoder::new(&pdf[start + 7..end]).read_to_end(&mut text).is_ok() {
            out.push(String::from_utf8_lossy(&text).into_owned());
        }
        at = end + 10;
    }
    out
}

/// Текст листов: коды глифов `<....>` операторов показа по таблицам `ToUnicode` всех шрифтов.
fn pdf_text(pdf: &[u8]) -> String {
    let streams = streams(pdf);
    let hex = |line: &str| -> Vec<u32> { line.split('<').skip(1).filter_map(|p| u32::from_str_radix(p.split('>').next()?, 16).ok()).collect() };
    let mut map = HashMap::new();
    for s in streams.iter().filter(|s| s.contains("begincmap")) {
        let mut range = false;
        for line in s.lines() {
            match line {
                l if l.ends_with("beginbfrange") => range = true,
                l if l.ends_with("endbfrange") => range = false,
                l => match (range, hex(l).as_slice()) {
                    (false, &[glyph, c]) => drop(map.insert(glyph, c)),
                    (true, &[from, to, c]) => map.extend((from..=to).zip(c..)),
                    _ => {}
                },
            }
        }
    }
    let mut text = String::new();
    for s in streams.iter().filter(|s| !s.contains("begincmap")) {
        for part in s.split('<').skip(1) {
            let Some((codes, _)) = part.split_once('>') else { continue };
            for code in codes.as_bytes().chunks(4) {
                let glyph = std::str::from_utf8(code).ok().and_then(|c| u32::from_str_radix(c, 16).ok());
                text.extend(glyph.and_then(|g| map.get(&g)).and_then(|&c| char::from_u32(c)));
            }
        }
    }
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

fn pdf(m: &mut Mcp, args: Value) -> (bool, String, Value) {
    m.call("pdf", args)
}

/// Напечатанный файл по аргументам вызова: байты и число листов из ответа.
fn print(m: &mut Mcp, path: &Path, args: Value) -> (Vec<u8>, u64) {
    let mut a = args;
    a["path"] = json!(path);
    let (err, text, meta) = pdf(m, a);
    assert!(!err, "{text}");
    let bytes = std::fs::read(path).unwrap();
    assert!(bytes.starts_with(b"%PDF-") && bytes.trim_ascii_end().ends_with(b"%%EOF"), "not a PDF");
    assert_eq!((meta["bytes"].as_u64(), meta["path"].as_str()), (Some(bytes.len() as u64), path.to_str()), "{meta}");
    let pages = meta["pages"].as_u64().unwrap();
    assert!(text.contains(&format!("{pages} page(s)")) && !text.contains("%PDF"), "{text}");
    (bytes, pages)
}

fn pdf_tool(engine: &str) {
    let port = server();
    let dir = tempfile::tempdir().unwrap();
    let mut m = Mcp::start_in(engine, PROFILE, &["--allow-private"]);
    let (err, text, _) = m.call("navigate", json!({"url": format!("http://127.0.0.1:{port}/")}));
    assert!(!err, "{text}");
    let state = json!({"expression": "[innerWidth, scrollY, matchMedia('print').matches, document.body.innerHTML.length]"});
    let before = m.call("evaluate", state.clone()).1;

    let out = dir.path().join("a.pdf");
    let (bytes, pages) = print(&mut m, &out, json!({}));
    // Сверка со счётчиком дерева страниц самого PDF.
    assert!(String::from_utf8_lossy(&bytes).contains(&format!("/Type /Pages\n/Count {pages}\n")), "{pages}");
    assert!(pages >= 2, "{pages}");
    let text = pdf_text(&bytes);
    assert!(text.contains("Invoicealpha") && text.contains("Totalomega"), "{text:?}");
    assert_eq!(m.call("evaluate", json!({"expression": "printed"})).1.trim(), "1");
    assert_eq!(m.call("evaluate", state).1, before, "the tab changed");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&out).unwrap().permissions().mode() & 0o777, 0o600);
    }

    // Диапазон, лист и ориентация — параметры `Page.printToPDF`; прежний файл заменяется.
    let (bytes, pages) = print(&mut m, &out, json!({"pageRanges": "2", "landscape": true, "paperWidth": 5, "paperHeight": 7, "scale": 0.5, "printBackground": true}));
    assert_eq!(pages, 1);
    let text = pdf_text(&bytes);
    assert!(text.contains("Totalomega") && !text.contains("Invoice"), "{text:?}");
    assert!(String::from_utf8_lossy(&bytes).contains("/MediaBox [0 0 504 360]"), "landscape 7x5 in");

    let bad = dir.path().join("bad.pdf");
    for (args, want) in [
        (json!({"path": ""}), "needs a file path"),
        (json!({"path": bad, "scale": 5}), "pdf failed: scale is outside of [0.1 - 2] range"),
        (json!({"path": bad, "paperWidth": 0}), "pdf failed: paper width is zero or negative"),
        (json!({"path": bad, "pageRanges": "x"}), "pdf failed: Page range syntax error"),
        (json!({"path": bad, "pageRanges": "99"}), "pdf failed: Page range exceeds page count"),
        (json!({"path": dir.path().join("no/such/dir.pdf")}), "cannot write"),
        (json!({"path": dir.path()}), "cannot write"),
    ] {
        let (err, text, _) = pdf(&mut m, args.clone());
        assert!(err && text.contains(want), "{args}: {text}");
    }
    let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left, ["a.pdf"], "no partial files");
    let (_, pages) = print(&mut m, &out, json!({}));
    assert!(pages >= 2, "the tab prints after errors");
}

#[test]
fn pdf_tool_prints_the_current_tab() {
    pdf_tool("thread");
}

#[cfg(unix)]
#[test]
fn pdf_tool_prints_in_the_engine_process() {
    pdf_tool("process");
}

fn untra(dir: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_untra"));
    c.current_dir(dir).env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" });
    c.envs(fallback_fonts()).env_remove("UNTRA_PROFILE").env_remove("UNTRA_PROXY_PASSWORD");
    c
}

#[test]
fn output_named_pdf_prints_the_loaded_page() {
    let port = server();
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    // Профиль под шрифты запуска (как в `cdp_print`): иначе текст остаётся без шрифта.
    let windows = cfg!(windows) || std::env::var_os("UNTRA_FONTS_DIR").is_some_and(|v| !v.is_empty());
    let profile = if windows { WINDOWS_PROFILE } else { PROFILE };
    let fetch = |target: &str, extra: &[&str]| untra(d).arg(target).args(["--allow-private", "--profile", profile]).args(extra).output().unwrap();
    let url = format!("http://127.0.0.1:{port}/");
    let read = |f: &str| std::fs::read(d.join(f)).unwrap();
    std::fs::write(d.join("local.html"), PAGE).unwrap();
    for (target, file, extra) in [(url.as_str(), "a.pdf", &[][..]), (&url, "b.pdf", &["--mode", "auto"]), ("local.html", "c.pdf", &[])] {
        let o = fetch(target, &[&["-o", file][..], extra].concat());
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        assert!(o.stdout.is_empty(), "{}", String::from_utf8_lossy(&o.stdout));
        let text = pdf_text(&read(file));
        assert!(text.contains("Invoicealpha") && text.contains("Totalomega"), "{file}: {text:?}");
    }
    // Ответ как пришёл: без движка, с `--dump original`, и PDF самого сервера.
    for (target, extra, want) in [
        (url.clone(), &["--no-js"][..], PAGE),
        (url.clone(), &["--dump", "original"], PAGE),
        (format!("{url}doc.pdf"), &["--no-js"], SERVER_PDF),
        (format!("{url}doc.pdf"), &["--dump", "original"], SERVER_PDF),
    ] {
        let o = fetch(&target, &[&["-o", "r.pdf"][..], extra].concat());
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        assert_eq!(read("r.pdf"), want.as_bytes(), "{extra:?}");
    }
    let o = fetch(&format!("{url}doc.pdf"), &["-o", "s.pdf"]);
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.code() == Some(1) && err.contains("--no-js -o s.pdf"), "{err}");
    for args in [&["-o", "x.pdf", "--dump", "text"][..], &["-o", "x.pdf", "--format", "png"]] {
        assert_eq!(fetch(&url, args).status.code(), Some(2), "{args:?}");
    }
    std::fs::write(d.join("in.pdf"), SERVER_PDF).unwrap();
    assert_eq!(fetch("in.pdf", &["-o", "in.pdf"]).status.code(), Some(2));
    assert!(!d.join("s.pdf").exists() && !d.join("x.pdf").exists());
}

/// Блок `--print-config`: команда и аргументы.
fn config(out: &[u8]) -> (String, Vec<String>) {
    let v: Value = serde_json::from_slice(out).unwrap();
    let s = &v["mcpServers"]["untra"];
    let args = s["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap().to_string()).collect();
    (s["command"].as_str().unwrap().to_string(), args)
}

#[test]
fn printed_config_starts_the_server() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::fs::copy(PROFILE, d.join("p.json")).unwrap();
    let o = untra(d).args(["mcp", "--print-config", "--profile", "p.json", "--session", "s", "--allow-private"]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(!d.join("s").exists(), "nothing is created");
    let (command, args) = config(&o.stdout);
    assert!(Path::new(&command).is_absolute() && Path::new(&command).is_file(), "{command}");
    assert_eq!((args[0].as_str(), args[5].as_str()), ("mcp", "--allow-private"), "{args:?}");
    assert!(Path::new(&args[2]).is_absolute() && Path::new(&args[4]).is_absolute(), "{args:?}");
    // Клиент запускает из своего каталога.
    let other = tempfile::tempdir().unwrap();
    let mut child = Command::new(command)
        .args(args)
        .current_dir(other.path())
        .env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" })
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let request = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"0"}}});
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, "{request}").unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    drop(stdin);
    let _ = child.wait();
    let reply: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(reply["result"]["serverInfo"]["name"], "untra", "{line}");
}

#[test]
fn printed_config_never_holds_a_proxy_password() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::fs::write(d.join("auth"), "bob:s3cret-word\n").unwrap();
    let print = |args: &[&str]| untra(d).args(["mcp", "--print-config"]).args(args).env("UNTRA_PROXY_PASSWORD", "s3cret-word").output().unwrap();
    let all = |o: &std::process::Output| format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    for args in [
        &["--proxy", "http://bob:s3cret-word@127.0.0.1:3128"][..],
        &["--proxy", "http://s3cret-word@127.0.0.1:3128"],
        &["--proxy", "bob:s3cret-word@127.0.0.1:3128"],
        &["--proxy", "127.0.0.1:3128:bob:s3cret-word"],
        &["--proxy", "http://bob:s3cret-word@127.0.0.1:3128", "--proxy", "http://127.0.0.1:3128"],
        &["--session", "http://bob:s3cret-word@127.0.0.1"],
        &["--proxy=http://bob:s3cret-word@127.0.0.1:3128"],
    ] {
        let o = print(args);
        assert_eq!(o.status.code(), Some(2), "{args:?}: {}", all(&o));
        assert!(o.stdout.is_empty() && !all(&o).contains("s3cret"), "{args:?}: {}", all(&o));
    }
    assert!(all(&print(&["--proxy", "http://bob:x@h:1"])).contains("--proxy-auth-file"));
    let o = print(&["--proxy", "socks5://127.0.0.1:1080", "--proxy-auth-file", "auth"]);
    assert!(o.status.success() && !all(&o).contains("s3cret"), "{}", all(&o));
    let (_, args) = config(&o.stdout);
    assert_eq!(&args[..4], ["mcp", "--proxy", "socks5://127.0.0.1:1080", "--proxy-auth-file"]);
    assert!(Path::new(&args[4]).is_absolute(), "{args:?}");
}

fn print_config(d: &Path, args: &[&str]) -> std::process::Output {
    untra(d).args(["mcp", "--print-config"]).args(args).output().unwrap()
}

/// Отказ: код 2, блока нет, секрета нет ни в одном потоке. Возвращает stderr.
fn refused(o: &std::process::Output, what: &[&str]) -> String {
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr).into_owned());
    assert_eq!(o.status.code(), Some(2), "{what:?}: {out}{err}");
    assert!(out.is_empty() && !out.contains("s3cret") && !err.contains("s3cret"), "{what:?}: {out}{err}");
    err
}

#[test]
fn printed_config_requires_an_existing_auth_file_and_does_not_repeat_the_value() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("auth"), "bob:pw\n").unwrap();
    std::fs::write(dir.path().join("bad"), "s3cret-word\n").unwrap();
    let ok = ["--proxy-auth-file", "auth"];
    for value in ["bob:s3cret-word", "bob:s3cret-word@host", ".", "bad"] {
        let bad = ["--proxy-auth-file", value];
        for (first, second) in [(bad, ok), (ok, bad)] {
            let args = [&["--proxy", "http://127.0.0.1:3128"][..], &first, &second].concat();
            let err = refused(&print_config(dir.path(), &args), &args);
            let text = match value {
                "bob:s3cret-word@host" => "a login or password",
                "bad" => "a single login:password line",
                _ => "an existing regular file",
            };
            assert!(err.contains(text), "{args:?}: {err}");
        }
    }
}

#[test]
fn printed_config_checks_every_repeated_proxy() {
    let dir = tempfile::tempdir().unwrap();
    let good = ["--proxy", "http://127.0.0.1:3128"];
    for value in ["bob:s3cret-word@127.0.0.1:3128", "127.0.0.1:3128:bob:s3cret-word", "http://127.0.0.1:1/bob:s3cret-word"] {
        let bad = ["--proxy", value];
        for (first, second) in [(bad, good), (good, bad)] {
            let args = [first, second].concat();
            let err = refused(&print_config(dir.path(), &args), &args);
            assert!(err.contains("socks5h://"), "{args:?}: {err}");
        }
    }
}

#[test]
fn printed_config_checks_the_other_values() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::fs::copy(PROFILE, d.join("p.json")).unwrap();
    let proxy = ["--proxy", "http://127.0.0.1:3128"];
    for bad in [
        &["--proxy-bypass", "bob:s3cret", "--proxy-bypass", "localhost"][..],
        &["--profile", "bob:s3cret", "--profile", "p.json"],
        &["--ca-file", "bob:s3cret"],
        &["--identity", "s3cret", "--profile", "p.json"],
    ] {
        let args = [&proxy[..], bad].concat();
        refused(&print_config(d, &args), &args);
    }
    for name in ["s3cret", "bob:s3cret"] {
        let args = ["--identity", name];
        assert!(refused(&print_config(d, &args), &args).contains("--identity"));
    }
    let o = print_config(d, &[&proxy[..], &["--proxy-bypass", "localhost;*.example.com,10.0.0.0/8"]].concat());
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let o = untra(d).args(["mcp", "--print-config"]).args(proxy).env("UNTRA_PROXY_PASSWORD", "s3cret").output().unwrap();
    let err = refused(&o, &proxy);
    assert!(err.contains("--proxy-auth-file") && !err.contains("there is none in the URL"), "{err}");
}

#[test]
fn printed_config_refuses_proxy_flags_without_a_proxy() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("auth"), "bob:s3cret-word\n").unwrap();
    for args in [["--proxy-auth-file", "auth"], ["--proxy-bypass", "localhost"]] {
        let o = print_config(dir.path(), &args);
        let err = String::from_utf8_lossy(&o.stderr);
        assert_eq!(o.status.code(), Some(2), "{args:?}: {err}");
        assert!(o.stdout.is_empty() && err.contains("need --proxy"), "{args:?}: {err}");
    }
}

#[test]
fn printed_config_names_a_bad_proxy_scheme_not_a_password() {
    let dir = tempfile::tempdir().unwrap();
    for value in ["127.0.0.1:3128", "ftp://127.0.0.1:3128"] {
        let o = print_config(dir.path(), &["--proxy", value]);
        let err = String::from_utf8_lossy(&o.stderr);
        assert_eq!(o.status.code(), Some(2), "{value}: {err}");
        assert!(o.stdout.is_empty() && err.contains("socks5h://"), "{value}: {err}");
        assert!(!err.contains("password") && !err.contains("login"), "{value}: {err}");
    }
}

#[test]
fn printed_config_without_a_profile_creates_none() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let o = untra(d).args(["mcp", "--print-config"]).env("HOME", d).env("XDG_CONFIG_HOME", d).env("APPDATA", d).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(config(&o.stdout).1, ["mcp"]);
    assert_eq!(std::fs::read_dir(d).unwrap().count(), 0, "nothing is created");
}

#[test]
fn printed_config_checks_a_repeated_identity_and_names_the_missing_variable() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let settings = |mut c: Command| {
        c.env("HOME", d).env("XDG_CONFIG_HOME", d.join("xdg")).env("APPDATA", d.join("appdata"));
        c
    };
    let run = |args: &[&str], password: Option<&str>| {
        let mut c = settings(untra(d));
        c.args(args).env_remove("UNTRA_TEST_PASSWORD");
        if let Some(p) = password {
            c.env("UNTRA_TEST_PASSWORD", p);
        }
        c.output().unwrap()
    };
    let ok = run(&["identity", "add", "plain", "--profile", PROFILE], None);
    assert!(ok.status.success(), "{}", String::from_utf8_lossy(&ok.stderr));
    let ok = run(&["identity", "add", "proxied", "--profile", PROFILE, "--proxy", "http://bob:${UNTRA_TEST_PASSWORD}@127.0.0.1:3128"], None);
    assert!(ok.status.success(), "{}", String::from_utf8_lossy(&ok.stderr));
    // Проверяется каждое значение повторённого ключа, не только действующее.
    for args in [&["--identity", "s3cret", "--identity", "plain"][..], &["--identity", "plain", "--identity", "s3cret"]] {
        let args = [&["mcp", "--print-config"][..], args].concat();
        refused(&run(&args, None), &args);
    }
    for args in [&["--identity", "proxied"][..], &["--identity", "proxied", "--identity", "plain"]] {
        let args = [&["mcp", "--print-config"][..], args].concat();
        let err = refused(&run(&args, None), &args);
        assert!(err.contains("UNTRA_TEST_PASSWORD") && err.contains("is not set"), "{err}");
        let o = run(&args, Some("s3cret"));
        assert!(o.status.success() && !String::from_utf8_lossy(&o.stdout).contains("s3cret"), "{args:?}");
    }
}
