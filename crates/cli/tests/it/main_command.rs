//! `untra <url|file>`: the main command (the same as `untra fetch`), JS by default and `--no-js`,
//! the output format by the `-o` extension, short parse errors.

use crate::common;

use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener},
    path::Path,
    process::{Command, Output},
    sync::{Arc, Mutex},
};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json");

fn untra() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_untra"));
    c.env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" });
    c
}

fn run(dir: &Path, args: &[&str]) -> Output {
    untra().current_dir(dir).args(args).output().unwrap()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn ok(o: Output) -> String {
    assert!(o.status.success(), "{}", err(&o));
    String::from_utf8(o.stdout).unwrap()
}

const PAGE: &str = "<!doctype html><title>T</title><body><p>static</p><script src=\"/app.js\"></script>\
    <script>document.body.append(Object.assign(document.createElement('h1'),{textContent:'by script'}))</script>";

/// Every path answers with [`PAGE`] (`/app.js` with an empty script); the paths asked are recorded.
fn server() -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(Mutex::new(Vec::new()));
    let seen = hits.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let seen = seen.clone();
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 1024];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut chunk) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let path = String::from_utf8_lossy(&buf).split_whitespace().nth(1).unwrap_or("/").to_string();
                let (ct, body) = if path == "/app.js" { ("text/javascript", "") } else { ("text/html; charset=utf-8", PAGE) };
                seen.lock().unwrap().push(path);
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    (addr, hits)
}

fn net(extra: &[&str]) -> Vec<String> {
    ["--allow-private", "--profile", PROFILE].iter().chain(extra).map(|s| s.to_string()).collect()
}

fn fetch(dir: &Path, head: &[&str], extra: &[&str]) -> Output {
    untra().current_dir(dir).args(head).args(net(extra)).output().unwrap()
}

#[test]
fn bare_url_is_fetch_and_scripts_run_by_default() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let (addr, _) = server();
    let url = format!("http://{addr}/");
    let bare = ok(fetch(d, &[&url], &["--dump", "text"]));
    assert!(bare.contains("by script"), "{bare}");
    assert_eq!(bare, ok(fetch(d, &["fetch", &url], &["--dump", "text"])));
    // Keys of fetch may come before the address.
    assert_eq!(bare, ok(fetch(d, &["--dump", "text", &url], &[])));
    assert_eq!(ok(fetch(d, &[&url], &["--no-js"])), PAGE);
    assert_eq!(ok(fetch(d, &[&url], &["--mode", "request"])), PAGE);
    assert!(ok(fetch(d, &[&url], &["--mode", "page"])).contains("<h1>by script</h1>"));
}

#[test]
fn headers_and_original_need_no_engine() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let (addr, hits) = server();
    let url = format!("http://{addr}/");
    let out = fetch(d, &[&url], &["--headers"]);
    assert!(err(&out).contains("HTTP/1.1 200\n"), "{}", err(&out));
    assert_eq!(ok(out), PAGE);
    assert_eq!(ok(fetch(d, &[&url], &["--dump", "original"])), PAGE);
    // Neither asked for the script: the page was not loaded by the engine.
    assert_eq!(*hits.lock().unwrap(), ["/", "/"]);
    // With a conversion of the content the headers come with the loaded page.
    assert!(ok(fetch(d, &[&url], &["--headers", "--dump", "text"])).contains("by script"));
    // A list follows the same rule as one URL.
    std::fs::write(d.join("list.txt"), format!("{url}\n")).unwrap();
    let line: serde_json::Value = serde_json::from_str(&ok(fetch(d, &["fetch", "--file", "list.txt"], &[]))).unwrap();
    assert_eq!(line["mode"], "page");
    assert!(line["body"].as_str().unwrap().contains("<h1>by script</h1>"), "{line}");
    let line: serde_json::Value = serde_json::from_str(&ok(fetch(d, &["fetch", "--file", "list.txt"], &["--no-js"]))).unwrap();
    assert_eq!((line["mode"].as_str(), line["body"].as_str()), (Some("request"), Some(PAGE)));
}

#[test]
fn an_address_without_a_scheme_is_https() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let tls = common::tls();
    let addr = rt.block_on(common::https_server(tls.acceptor));
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::fs::write(d.join("ca.pem"), &tls.ca_pem).unwrap();
    std::fs::write(d.join("p.json"), common::PROFILE).unwrap();
    let port = addr.port();
    let resolve = format!("target.test:{port}:127.0.0.1");
    let target = format!("target.test:{port}/echo");
    let args = ["--profile", "p.json", "--ca-file", "ca.pem", "--resolve", &resolve, "--allow-private", "--no-js", "--json"];
    for head in [&[target.as_str()][..], &["fetch", target.as_str()]] {
        let v: serde_json::Value = serde_json::from_str(&ok(untra().current_dir(d).args(head).args(args).output().unwrap())).unwrap();
        assert_eq!(v["url"], format!("https://{target}"), "{v}");
        assert_eq!(v["status"], 200);
    }
    std::fs::write(d.join("list.txt"), format!("{target}\n")).unwrap();
    let v: serde_json::Value = serde_json::from_str(&ok(untra().current_dir(d).args(["fetch", "--file", "list.txt"]).args(args).output().unwrap())).unwrap();
    assert_eq!((v["input"].as_str(), v["url"].as_str()), (Some(target.as_str()), Some(format!("https://{target}").as_str())), "{v}");
}

fn png_size(path: &Path) -> (u32, u32) {
    let png = std::fs::read(path).unwrap();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    (u32::from_be_bytes(png[16..20].try_into().unwrap()), u32::from_be_bytes(png[20..24].try_into().unwrap()))
}

#[test]
fn a_file_does_what_a_url_does() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::fs::write(d.join("page.html"), "<!doctype html><meta charset=utf-8><title>F</title><body><p>static</p><script>document.body.append(' by script')</script>").unwrap();
    let text = ok(fetch(d, &["page.html"], &["--dump", "text"]));
    assert!(text.contains("static") && text.contains("by script"), "{text}");
    assert_eq!(text, ok(fetch(d, &["fetch", "./page.html"], &["--dump", "text"])));
    assert!(!ok(fetch(d, &["page.html"], &["--no-js", "--dump", "text"])).contains("by script"));
    assert_eq!(ok(fetch(d, &["page.html"], &["--eval", "[document.title, location.protocol]"])), "[\"F\",\"file:\"]\n");
    assert_eq!(ok(fetch(d, &["page.html"], &["--dump", "original"])), std::fs::read_to_string(d.join("page.html")).unwrap());
    assert_eq!(ok(fetch(d, &["page.html"], &["--screenshot", "a.png"])), "");
    assert_eq!(ok(fetch(d, &["page.html"], &["-o", "b.png"])), "");
    assert_eq!(png_size(&d.join("a.png")), png_size(&d.join("b.png")));
    assert_eq!(ok(fetch(d, &["page.html"], &["-o", "out.txt"])), "");
    assert!(std::fs::read_to_string(d.join("out.txt")).unwrap().contains("by script"));
    let v: serde_json::Value = serde_json::from_str(&ok(fetch(d, &["page.html"], &["--json"]))).unwrap();
    assert_eq!((v["status"].as_u64(), v["mode"].as_str()), (Some(200), Some("page")), "{v}");
    assert!(v["url"].as_str().unwrap().starts_with("file://") && v["url"].as_str().unwrap().ends_with("/page.html"), "{v}");
    // A missing file written as a path is not taken for a host name.
    for missing in ["./missing", "../missing.html", "/nonexistent/x", "docs/page.html", "dir\\page", "C:\\x\\page.html"] {
        let out = fetch(d, &[missing], &[]);
        assert_eq!(out.status.code(), Some(2), "{missing}: {}", err(&out));
        assert!(err(&out).contains("no such file"), "{missing}: {}", err(&out));
    }
}

#[test]
fn an_existing_file_wins_over_the_address_of_the_same_name() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::fs::write(d.join("example.test"), "<p>from the file</p>").unwrap();
    for head in [&["example.test"][..], &["fetch", "example.test"]] {
        assert_eq!(ok(fetch(d, head, &["--dump", "text"])).trim(), "from the file");
    }
    // A name without a dot is a file too, and a subcommand's name stays the subcommand.
    std::fs::write(d.join("notes"), "<p>notes</p>").unwrap();
    assert_eq!(ok(fetch(d, &["notes"], &["--dump", "text"])).trim(), "notes");
    std::fs::write(d.join("features"), "<p>file</p>").unwrap();
    assert!(ok(run(d, &["features"])).starts_with('{'));
}

#[test]
fn the_extension_of_o_picks_the_format() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let (addr, _) = server();
    let url = format!("http://{addr}/");
    let read = |f: &str| std::fs::read(d.join(f)).unwrap();
    let save = |args: &[&str]| assert_eq!(ok(fetch(d, &[&url], args)), "", "{args:?}");
    save(&["-o", "s.png"]);
    png_size(&d.join("s.png"));
    save(&["-o", "s.jpg"]);
    assert_eq!(&read("s.jpg")[..3], b"\xff\xd8\xff");
    for (file, dump) in [("a.md", "markdown"), ("a.txt", "text"), ("a.html", "html"), ("a.HTM", "html")] {
        save(&["-o", file]);
        let printed = ok(fetch(d, &[&url], &["--dump", dump]));
        assert_eq!(String::from_utf8(read(file)).unwrap().trim_end(), printed.trim_end(), "{file}");
    }
    assert!(String::from_utf8(read("a.md")).unwrap().contains("# by script"));
    // An explicit --dump or --format is stronger than the extension.
    save(&["-o", "b.txt", "--dump", "markdown"]);
    assert!(String::from_utf8(read("b.txt")).unwrap().contains("# by script"));
    save(&["-o", "picture.bin", "--format", "jpeg"]);
    assert_eq!(&read("picture.bin")[..3], b"\xff\xd8\xff");
    save(&["-o", "raw.png", "--dump", "original"]);
    assert_eq!(read("raw.png"), PAGE.as_bytes());
    // Other extensions keep the body.
    save(&["-o", "body.out", "--no-js"]);
    assert_eq!(read("body.out"), PAGE.as_bytes());
    for args in [
        &["-o", "x.png", "--dump", "text"][..],
        &["-o", "x.png", "--format", "jpeg"],
        &["-o", "x.png", "--screenshot", "y.png"],
        &["-o", "x.md", "--format", "png"],
        &["-o", "x.pdf", "--dump", "text"],
        &["-o", "x.pdf", "--format", "png"],
    ] {
        let out = fetch(d, &[&url], args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", err(&out));
    }
    assert!(!d.join("x.png").exists() && !d.join("x.md").exists() && !d.join("x.pdf").exists());
    // Without the engine the body is saved as received, whatever the name says; text and markdown convert.
    for file in ["r.html", "r.pdf", "r.png", "r.jpg", "r.bin"] {
        for mode in [&["--no-js"][..], &["--mode", "request"]] {
            save(&[&["-o", file][..], mode].concat());
            assert_eq!(read(file), PAGE.as_bytes(), "{file}");
        }
    }
    for (file, dump) in [("r.txt", "text"), ("r.md", "markdown")] {
        save(&["-o", file, "--no-js"]);
        let printed = ok(fetch(d, &[&url], &["--no-js", "--dump", dump]));
        assert_eq!(String::from_utf8(read(file)).unwrap().trim_end(), printed.trim_end(), "{file}");
    }
}

#[test]
fn parse_errors_name_the_argument_and_stay_short() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    for (args, parts) in [
        (&["fetch", "http://a.test/", "--dmp", "text"][..], &["'--dmp'", "did you mean '--dump'", "untra fetch --help"][..]),
        (&["http://a.test/", "--dmp"], &["'--dmp'", "'--dump'", "untra fetch --help"]),
        (&["--dmp", "text", "a.test"], &["'--dmp'", "'--dump'", "untra fetch --help"]),
        (&["fetch", "http://a.test/", "bogus"], &["unexpected argument 'bogus'", "untra fetch --help"]),
        (&["fetch", "http://a.test/", "--dump"], &["--dump needs a value"]),
        (&["fetch"], &["no URL or file", "untra fetch --help"]),
        (&["bogus"], &["unknown command 'bogus'", "untra --help"]),
        (&["fecth", "a.test"], &["unknown command 'fecth'", "did you mean 'fetch'"]),
        (&["run", "a.html", "--evl", "1"], &["'--evl'", "'--eval'", "untra run --help"]),
        (&["run", "a.html", "--eval"], &["--eval needs a value", "untra run --help"]),
        (&["mcp", "--prox", "x"], &["'--prox'", "'--proxy'", "untra mcp --help"]),
        (&["cdp", "--prot", "1"], &["'--prot'", "'--port'", "untra cdp --help"]),
        (&[], &["untra --help"]),
    ] {
        let out = run(d, args);
        let e = err(&out);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {e}");
        assert!(out.stdout.is_empty(), "{args:?}");
        for p in parts {
            assert!(e.contains(p), "{args:?}: no {p:?} in {e}");
        }
        assert!(e.lines().count() <= 3 && !e.contains("usage:"), "{args:?}: {e}");
    }
}

#[test]
fn the_input_file_is_not_overwritten_and_keeps_the_body_limit() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let text = "<p>keep me</p>";
    std::fs::write(d.join("page.html"), text).unwrap();
    #[cfg(unix)]
    {
        std::fs::hard_link(d.join("page.html"), d.join("other.name")).unwrap();
        let out = fetch(d, &["page.html"], &["-o", "other.name", "--no-js"]);
        assert_eq!(out.status.code(), Some(2), "{}", err(&out));
    }
    for args in [&["-o", "page.html"][..], &["-o", "./page.html", "--no-js"], &["--screenshot", "page.html"]] {
        let out = fetch(d, &["page.html"], args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", err(&out));
        assert!(err(&out).contains("is the input file"), "{}", err(&out));
    }
    assert_eq!(std::fs::read_to_string(d.join("page.html")).unwrap(), text);
    for args in [&["--max-body-bytes", "3"][..], &["--max-body-bytes", "3", "--no-js"]] {
        let out = fetch(d, &["page.html"], args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(out.stdout.is_empty() && err(&out).contains("larger than 3 bytes"), "{}", err(&out));
    }
}

#[test]
fn a_file_loads_no_local_subresources_as_in_run() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::fs::write(d.join("a.js"), "document.body.append(' from a.js')").unwrap();
    std::fs::write(d.join("page.html"), "<body>page<script src=\"a.js\"></script>").unwrap();
    assert_eq!(ok(fetch(d, &["page.html"], &["--eval", "document.body.textContent"])), "\"page\"\n");
    let run = ok(run(d, &["run", "page.html", "--eval", "document.body.textContent"]));
    assert!(run.contains("page") && !run.contains("a.js"), "{run}");
}

#[test]
fn a_bare_file_name_that_is_missing_is_an_address_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let out = fetch(dir.path(), &["missing.html"], &["--resolve", "missing.html:443:127.0.0.1", "--no-js", "--timeout", "5"]);
    assert_eq!(out.status.code(), Some(1), "{}", err(&out));
    assert!(err(&out).contains("there is no file 'missing.html' either"), "{}", err(&out));
}

#[test]
fn help_after_the_address() {
    let dir = tempfile::tempdir().unwrap();
    for args in [&["a.test", "--help"][..], &["a.test", "-h"], &["fetch", "a.test", "-h"], &["--dump", "text", "a.test", "--help"]] {
        assert!(ok(run(dir.path(), args)).starts_with("usage: untra fetch"), "{args:?}");
    }
}

#[test]
fn parse_errors_print_no_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let secret = "http://bob:hunter2@h.test:1";
    let glued = "--proxyy=http://bob:hunter2@h.test:1";
    let known = "--proxy=http://bob:hunter2@h.test:1";
    for args in [
        &["fetch", "a.test", glued][..],
        &["fetch", "a.test", known],
        &["a.test", secret],
        &[glued, "a.test"],
        &[known, "a.test"],
        &["fetch", "a.test", "--timeout", secret],
        &["fetch", "a.test", "--resolve", secret],
        &["fetch", "ftp://bob:hunter2@h.test/"],
        &["fetch", "./bob:hunter2@h.test"],
        &["fetch", "a.test", "--identity", secret],
        &["run", "a.html", glued],
        &["run", "a.html", secret],
        &["mcp", glued],
        &["mcp", secret],
        &["cdp", glued],
        &["cdp", secret],
        &["features", secret],
        &["identity", secret],
        &["identity", "add", secret],
        &["profile", "check", "p.json", glued],
        &["profile", "set", "p.json", glued],
    ] {
        let out = run(d, args);
        let e = err(&out);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {e}");
        assert!(!e.contains("hunter2") && out.stdout.is_empty(), "{args:?}: {e}");
    }
}

#[test]
fn identity_and_profile_errors_are_short() {
    let dir = tempfile::tempdir().unwrap();
    for args in [&["identity"][..], &["identity", "bogus"], &["identity", "list", "x"], &["profile"], &["profile", "bogus", "p.json"], &["profile", "new", "--sed", "1"]] {
        let out = run(dir.path(), args);
        let e = err(&out);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {e}");
        assert!(e.lines().count() <= 3 && !e.contains("usage:") && e.contains(&format!("untra {} --help", args[0])), "{args:?}: {e}");
    }
    for cmd in ["identity", "profile"] {
        assert!(ok(run(dir.path(), &[cmd, "--help"])).starts_with(&format!("usage: untra {cmd}")));
    }
}

#[test]
fn a_response_that_is_not_a_page_is_named_and_not_saved() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(Mutex::new(0));
    let seen = hits.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let mut chunk = [0u8; 4096];
            let n = s.read(&mut chunk).unwrap_or(0);
            let head = String::from_utf8_lossy(&chunk[..n]).into_owned();
            *seen.lock().unwrap() += 1;
            let extra = match head.split_whitespace().nth(1).unwrap_or("/") {
                "/a.zip" => "Content-Type: application/zip",
                "/get" => "Content-Type: text/html\r\nContent-Disposition: attachment; filename=\"-re port;$x\x01.txt\"",
                _ => "Content-Type: image/png",
            };
            let _ = write!(s, "HTTP/1.1 200 OK\r\n{extra}\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbody");
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::fs::write(d.join("kept.bin"), "old").unwrap();
    for (path, out, parts) in [
        ("a.zip", None, &["application/zip", "--no-js -o a.zip"][..]),
        ("a.zip", Some("kept.bin"), &["application/zip", "--no-js -o kept.bin"]),
        ("get", None, &["text/html, an attachment, file name '", "--no-js --dump original -o _-re_port__x_.txt"]),
        ("get", Some("new.bin"), &["an attachment", "--no-js -o new.bin"]),
        ("p.png", Some("pic.dat"), &["image/png", "--no-js -o pic.dat"]),
    ] {
        let url = format!("http://bob:hunter2@{addr}/{path}");
        let mut extra = vec![];
        if let Some(o) = out {
            extra.extend(["-o", o]);
        }
        let before = *hits.lock().unwrap();
        let o = fetch(d, &[&url], &extra);
        let e = err(&o);
        assert_eq!(o.status.code(), Some(1), "{path}: {e}");
        assert!(o.stdout.is_empty() && !e.contains("hunter2"), "{path}: {e}");
        assert!(e.lines().count() <= 3 && !e.chars().any(|c| c.is_control() && c != '\n'), "{path}: {e:?}");
        for p in parts {
            assert!(e.contains(p), "{path}: no {p:?} in {e}");
        }
        assert_eq!(*hits.lock().unwrap(), before + 1, "{path}: asked once");
    }
    assert_eq!(std::fs::read_to_string(d.join("kept.bin")).unwrap(), "old");
    for f in ["a.zip", "new.bin", "pic.dat"] {
        assert!(!d.join(f).exists(), "{f}");
    }
    // The advice works.
    assert_eq!(ok(fetch(d, &[&format!("http://{addr}/a.zip")], &["--no-js", "-o", "a.zip"])), "");
    assert_eq!(std::fs::read_to_string(d.join("a.zip")).unwrap(), "body");
}

#[test]
fn no_error_repeats_a_password_of_a_url() {
    // Neither the name nor the password may be seen, in any case of letters (a host is lowercased).
    const NAME: &str = "Zq7name";
    const PW: &str = "Zq7Secret";
    // Refuses connections once dropped; the silent one accepts and never answers.
    let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let quiet = silent.local_addr().unwrap().port();
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let refused = format!("http://{NAME}:{PW}@127.0.0.1:{closed}/");
    let timeout = format!("http://{NAME}:{PW}@127.0.0.1:{quiet}/");
    let dns = format!("http://{NAME}:{PW}@nowhere.invalid/");
    let mistyped = format!("http://{NAME}:{PW}%40127.0.0.1/");
    let bare = format!("{NAME}:{PW}@h");
    let glued = format!("--proxy http://{NAME}:{PW}@h");
    let short = format!("-x{NAME}:{PW}@h");
    let spaced = format!("http://{NAME}:Zq7 Secret@127.0.0.1:{closed}/");
    let token = format!("http://{PW}@127.0.0.1:{closed}/");
    let slash = format!("http://{NAME}:12/{PW}@h.invalid/");
    let list = d.join("urls");
    std::fs::write(&list, format!("{refused}\n{dns}\n{NAME}:{PW}@127.0.0.1:{closed}\n{mistyped}\n{spaced}\n{token}\n{slash}\n")).unwrap();
    let list = list.to_str().unwrap();
    let proxy = format!("http://{NAME}:{PW}@127.0.0.1:{closed}");
    let fetches: &[&[&str]] = &[
        &[&refused],
        &[&refused, "--no-js"],
        &[&refused, "--json"],
        &[&timeout, "--timeout-ms", "500"],
        &[&timeout, "--timeout-ms", "500", "--no-js"],
        &[&dns],
        &[&dns, "--no-js"],
        &[&mistyped],
        &[&bare],
        &[&spaced],
        &[&spaced, "--no-js"],
        &[&spaced, "--json"],
        &[&token],
        &[&token, "--no-js"],
        &[&slash],
        &["--file", list],
        &["--file", list, "--no-js"],
        &["http://127.0.0.1:1/", "--proxy", &proxy],
        &[&refused, "--proxy", &proxy, "--no-js"],
        &["http://127.0.0.1/", &glued],
        &["http://127.0.0.1/", &short],
    ];
    let outputs = fetches.iter().map(|a| (format!("fetch {a:?}"), fetch(d, a, &[])));
    let others: &[&[&str]] = &[&["identity", "remove", &bare], &["identity", "remove", &refused], &["run", &bare], &[&glued], &[&short], &[&bare], &[&spaced], &["identity", "remove", &spaced], &["identity", "remove", &token], &["mcp", &glued], &["cdp", &short]];
    let outputs = outputs.chain(others.iter().map(|a| (format!("{a:?}"), run(d, a))));
    for (what, o) in outputs {
        let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), err(&o));
        assert!(!o.status.success() && !text.is_empty(), "{what}: {text}");
        let low = text.to_lowercase();
        assert!(!low.contains("zq7") && !low.contains("secret"), "{what}: {text}");
    }
    drop(silent);
}

/// What the page itself reports (scripts, modules, workers, frames, exceptions) names its URLs
/// without the name and the password; the page still sees them.
#[test]
fn page_messages_do_not_repeat_the_userinfo() {
    const BODY: &str = "<!doctype html><title>T</title><body><a id=a href=/file.bin download>x</a><iframe src=/plain></iframe><iframe src=/deny></iframe>\
        <script src=/missing.js></script><script type=module src=/missing.mjs></script>\
        <script>new Worker('/module.js', {type: 'module'})</script><script>new Worker('/import.js')</script>\
        <script>import('/gone.mjs')</script><script>document.getElementById('a').click()</script>\
        <script>addEventListener('load', () => { frames[0].location.reload(); document.body.append('at ' + location.href) })</script>\
        <script>history.pushState(null, '', 'http://other.test/')</script>";
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            std::thread::spawn(move || {
                let mut chunk = [0u8; 4096];
                let n = s.read(&mut chunk).unwrap_or(0);
                let head = String::from_utf8_lossy(&chunk[..n]).into_owned();
                let (answer, body) = match head.split_whitespace().nth(1).unwrap_or("/") {
                    "/" => ("200 OK\r\nContent-Type: text/html", BODY),
                    "/plain" => ("200 OK\r\nContent-Type: text/html", "<p>frame"),
                    "/deny" => ("200 OK\r\nContent-Type: text/html\r\nX-Frame-Options: DENY", ""),
                    "/import.js" => ("200 OK\r\nContent-Type: text/javascript", "importScripts('/gone.js')"),
                    _ => ("404 Not Found", ""),
                };
                let _ = write!(s, "HTTP/1.1 {answer}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    let dir = tempfile::tempdir().unwrap();
    for userinfo in ["", "Zq7name:Zq7Secret@", "Zq7token@"] {
        // The load event does not wait for `import()` and `importScripts`.
        let o = fetch(dir.path(), &[&format!("http://{userinfo}{addr}/")], &["--dump", "text", "--wait-until", "networkidle0"]);
        let e = err(&o);
        assert!(!e.to_lowercase().contains("zq7"), "{userinfo}: {e}");
        for part in [
            format!("script http://{addr}/missing.js: "),
            format!("module http://{addr}/missing.mjs: "),
            format!("worker script http://{addr}/module.js: status 404"),
            format!("The script at 'http://{addr}/gone.js' failed to load."),
            format!("Refused to display 'http://{addr}/deny' in a frame"),
            format!("dynamically imported module: http://{addr}/gone.mjs"),
            format!("downloads are not supported: http://{addr}/file.bin"),
            format!("frame reload is not supported: http://{addr}/plain"),
            format!("and URL 'http://{addr}/'."),
        ] {
            assert!(e.contains(&part), "{userinfo}: no {part:?} in {e}");
        }
        let text = ok(o);
        assert!(text.contains(&format!("at http://{userinfo}{addr}/")), "{userinfo}: {text}");
    }
}

#[test]
fn headers_are_printed_without_userinfo() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let mut chunk = [0u8; 4096];
            let n = s.read(&mut chunk).unwrap_or(0);
            let head = String::from_utf8_lossy(&chunk[..n]).into_owned();
            let path = head.split_whitespace().nth(1).unwrap_or("/");
            // Сырой пробел в пароле: адрес длится и за ним.
            let space = if path.ends_with("-spaced") { " " } else { "" };
            let secret = format!("http://Zq7name:Pa{space}Zq7Secret@{addr}/end");
            let answer = match path {
                "/moved" | "/moved-spaced" => format!("302 Found\r\nLocation: {secret}"),
                _ => format!("200 OK\r\nContent-Location: {secret}\r\nX-Token: http://Zq7Secret@h.test/\r\nContent-Type: text/plain"),
            };
            let _ = write!(s, "HTTP/1.1 {answer}\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbody");
        }
    });
    let dir = tempfile::tempdir().unwrap();
    for path in ["end", "moved", "end-spaced", "moved-spaced"] {
        let o = fetch(dir.path(), &[&format!("http://{addr}/{path}")], &["--headers", "--no-js", "--dump", "original"]);
        let e = err(&o);
        assert!(!e.to_lowercase().contains("zq7"), "{path}: {e}");
        assert!(e.contains("http://***@"), "{path}: {e}");
    }
}
