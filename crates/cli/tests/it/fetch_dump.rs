//! `untra fetch --dump html|text|links|markdown` против своего HTTP-сервера на 127.0.0.1:
//! пять страниц разных видов (как набор `./x live`: энциклопедия, документация, новости, форум, каталог).

use crate::common;

use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener},
    process::{Command, Output},
};

fn untra() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_untra"));
    c.env("UNTRA_ALLOW_ARCH_MISMATCH", "1");
    c
}

/// Путь → (Content-Type, тело).
fn page(path: &str) -> (&'static str, Vec<u8>) {
    let html = |s: &str| ("text/html; charset=utf-8", s.as_bytes().to_vec());
    match path {
        "/wiki/Rust" => html(
            "<!doctype html><html><head><title>Rust (language)</title></head><body><h1>Rust</h1>\
             <p>Rust is a <a href=\"/wiki/Language\">language</a>, see <a href=\"//other.test/x\">other</a> \
             and <a href=\"#cite\">cite</a>.</p><ul><li><a href=\"Rust_(2)\">two</a></li></ul></body></html>",
        ),
        "/docs/tutorial/" => html(
            "<!doctype html><html><head><title>Tutorial</title><base href=\"https://cdn.test/dir/\"></head><body>\
             <h2>Intro</h2><p><a href=\"a.html\">A</a> <a href=\"javascript:void(0)\">js</a> <a href=\"\">empty</a> \
             <a href=\"a.html\">again</a></p></body></html>",
        ),
        "/news" => html(
            "<!doctype html><title>News</title><h1>Top</h1><div hidden>secret</div><script>x()</script>\
             <p>Story <a href=\"/news/1?a=1&amp;b=2\">one</a></p><p><a href=\"https://abs.test/p\">abs</a></p>",
        ),
        "/forum" => (
            "text/html",
            // windows-1251 по <meta>: «Привет»
            [&b"<!doctype html><html><head><meta charset=windows-1251><title>Forum</title></head><body><h1>"[..], &[0xCF, 0xF0, 0xE8, 0xE2, 0xE5, 0xF2], b"</h1><p><a href=\"/t/1\">t</a></p></body></html>"].concat(),
        ),
        "/shop" => html(
            "<html><head><title>Shop</title></head><body><h1>Items</h1><table><tr><th>Name</th></tr>\
             <tr><td><a href=\"item/7\">Seven</a></td></tr></table></body></html>",
        ),
        "/plain" => ("text/plain; charset=utf-8", "просто текст <a href=\"/x\">x</a>".as_bytes().to_vec()),
        "/deep" => html(&format!("<title>Deep</title><p>top</p>{}<a href=\"/x\">bottom</a>{}<p>end</p>", "<i>".repeat(20_000), "</i>".repeat(20_000))),
        "/bin" => ("image/png", vec![0x89, b'P', b'N', b'G', 0, 1, 2]),
        _ => ("text/plain", b"nf".to_vec()),
    }
}

fn server() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 1024];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut chunk) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&buf).into_owned();
                let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                let (ct, body) = page(&path);
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(&body);
            });
        }
    });
    addr
}

fn fetch(addr: SocketAddr, path: &str, extra: &[&str]) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile.json");
    std::fs::write(&profile, common::PROFILE).unwrap();
    untra()
        .args(["fetch", &format!("http://{addr}{path}"), "--allow-private", "--mode", "request", "--profile"])
        .arg(&profile)
        .args(extra)
        .output()
        .unwrap()
}

fn dump(addr: SocketAddr, path: &str, fmt: &str) -> String {
    let out = fetch(addr, path, &["--dump", fmt]);
    assert!(out.status.success(), "{path} {fmt}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn four_formats_five_pages() {
    let addr = server();
    let h = format!("http://{addr}");
    for path in ["/wiki/Rust", "/docs/tutorial/", "/news", "/forum", "/shop"] {
        for fmt in ["html", "text", "markdown", "links"] {
            let out = dump(addr, path, fmt);
            assert!(!out.trim().is_empty(), "{path} {fmt}: пусто");
            match fmt {
                "html" => assert!(out.contains("<title>"), "{path}: {out}"),
                "text" => assert!(!out.contains('<') && !out.contains("]("), "{path}: {out}"),
                "markdown" => assert!(out.contains("# "), "{path}: {out}"),
                _ => {
                    for l in out.lines() {
                        assert!(l.starts_with("http://") || l.starts_with("https://"), "{path}: {l}");
                        assert!(l.contains('\t'), "{path}: нет TAB: {l}");
                    }
                }
            }
        }
    }
    let md = dump(addr, "/wiki/Rust", "markdown");
    assert!(md.contains(&format!("# Rust\n\nRust is a [language]({h}/wiki/Language)")), "{md}");
    assert_eq!(
        dump(addr, "/wiki/Rust", "links"),
        format!("{h}/wiki/Language\tlanguage\nhttp://other.test/x\tother\n{h}/wiki/Rust_(2)\ttwo\n")
    );
    let news = dump(addr, "/news", "text");
    assert!(news.contains("Top") && !news.contains("secret") && !news.contains("x()"), "{news}");
    assert_eq!(dump(addr, "/news", "links"), format!("{h}/news/1?a=1&b=2\tone\nhttps://abs.test/p\tabs\n"));
    // Без дублей не сворачиваем: порядок и повторы документа сохраняются.
    assert_eq!(dump(addr, "/shop", "links"), format!("{h}/item/7\tSeven\n"));
}

#[test]
fn base_href_and_charset_meta() {
    let addr = server();
    assert_eq!(
        dump(addr, "/docs/tutorial/", "links"),
        "https://cdn.test/dir/a.html\tA\nhttps://cdn.test/dir/a.html\tagain\n"
    );
    let md = dump(addr, "/docs/tutorial/", "markdown");
    assert!(md.contains("[A](https://cdn.test/dir/a.html)"), "{md}");
    // Content-Type без charset: кодировка из <meta>.
    assert!(dump(addr, "/forum", "text").contains("Привет"));
    assert!(dump(addr, "/forum", "html").contains("Привет"));
    assert!(dump(addr, "/forum", "markdown").contains("# Привет"));
}

/// Глубину разметки задаёт сайт: процесс на ней не падает и текст со дна выводит.
#[test]
fn fetch_dumps_deep_markup() {
    let addr = server();
    assert_eq!(dump(addr, "/deep", "text").trim_end(), "top\n\nbottom\n\nend");
    assert_eq!(dump(addr, "/deep", "markdown").trim_end(), format!("top\n\n[bottom](http://{addr}/x)\n\nend"));
    assert_eq!(dump(addr, "/deep", "links"), format!("http://{addr}/x\tbottom\n"));
}

#[test]
fn json_field_and_non_html() {
    let addr = server();
    let out = fetch(addr, "/shop", &["--json", "--dump", "links"]);
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["dump"], format!("http://{addr}/item/7\tSeven"));
    assert!(v["body"].as_str().unwrap().contains("<table>"));
    // Текстовый не-HTML: html/text/markdown — декодированное тело, links — пусто.
    assert_eq!(dump(addr, "/plain", "markdown").trim_end(), "просто текст <a href=\"/x\">x</a>");
    assert_eq!(dump(addr, "/plain", "links"), "");
    // Бинарное: ошибка, код 1; с --json — dump_error и dump null.
    let out = fetch(addr, "/bin", &["--dump", "html"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("body is not text (image/png)"));
    let out = fetch(addr, "/bin", &["--json", "--dump", "text"]);
    assert_eq!(out.status.code(), Some(1));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v["dump"].is_null() && v["dump_error"].as_str().unwrap().contains("image/png"));
    // Неверный формат — ошибка использования.
    assert_eq!(fetch(addr, "/shop", &["--dump", "pdf"]).status.code(), Some(2));
}

#[test]
fn subcommand_help_is_its_own() {
    for (cmd, flag) in [("fetch", "--dump"), ("mcp", "--proxy"), ("run", "--idle-ms"), ("cdp", "--human-input")] {
        let out = untra().args([cmd, "--help"]).output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{cmd}");
        let s = String::from_utf8(out.stdout).unwrap();
        assert!(s.starts_with(&format!("usage: untra {cmd}")), "{cmd}: {s}");
        assert!(s.contains(flag), "{cmd}: нет {flag}");
        for other in ["untra profile", "untra features", "untra --help"] {
            assert!(!s.contains(other), "{cmd}: общий список ({other})");
        }
        for other in ["run", "fetch", "mcp", "cdp"].into_iter().filter(|o| *o != cmd) {
            assert!(!s.contains(&format!("untra {other} ")), "{cmd}: раздел {other}");
        }
    }
}
