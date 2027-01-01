//! Малые находки аудита: `--help`/`--version`, код ошибки URL у `fetch`, код `run` при ответе ≥ 400,
//! консоль страницы в stderr, умолчания пределов `fetch`.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Output};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

fn untra(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", "1")
        .args(args)
        .output()
        .unwrap()
}

fn server(handler: fn(&mut TcpStream)) -> u16 {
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
                handler(&mut s);
            });
        }
    });
    port
}

fn not_found(s: &mut TcpStream) {
    let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Type: text/html\r\nContent-Length: 5\r\nConnection: close\r\n\r\n<b>x<");
}

fn bomb(s: &mut TcpStream) {
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Encoding: gzip\r\nTransfer-Encoding: chunked\r\n\r\n";
    if s.write_all(head.as_bytes()).is_err() {
        return;
    }
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    let zeros = vec![0u8; 1 << 20];
    loop {
        enc.write_all(&zeros).unwrap();
        enc.flush().unwrap();
        let data = std::mem::take(enc.get_mut());
        let mut chunk = format!("{:x}\r\n", data.len()).into_bytes();
        chunk.extend(data);
        chunk.extend(b"\r\n");
        if s.write_all(&chunk).is_err() {
            return;
        }
    }
}

#[test]
fn help_and_version() {
    for args in [&["--help"][..], &["-h"], &["run", "--help"], &["fetch", "-h"]] {
        let out = untra(args);
        assert_eq!(out.status.code(), Some(0), "{args:?}");
        assert!(String::from_utf8_lossy(&out.stdout).contains("usage: untra"), "{args:?}");
    }
    let out = untra(&["--version"]);
    assert_eq!(out.status.code(), Some(0));
    // Хеш сборки за номером зависит от git при сборке (`cli_help.rs`).
    let version = String::from_utf8_lossy(&out.stdout);
    assert!(version.starts_with(concat!("untra ", env!("CARGO_PKG_VERSION"))), "{version}");
    assert_eq!(untra(&["-V"]).status.code(), Some(0));
    assert_eq!(untra(&["--bogus"]).status.code(), Some(2));
}

#[test]
fn fetch_bad_url_is_usage_error() {
    for u in ["./missing.html", "ftp://example.com/", "http://", "mailto:a@example.com"] {
        let out = untra(&["fetch", u, "--profile", PROFILE]);
        assert_eq!(out.status.code(), Some(2), "{u}: {}", String::from_utf8_lossy(&out.stderr));
    }
}

#[test]
fn run_status_404_is_nonzero_but_page_runs() {
    let port = server(not_found);
    let out = untra(&["run", &format!("http://127.0.0.1:{port}/"), "--profile", PROFILE, "--allow-private", "--eval", "1+1"]);
    assert_eq!(out.status.code(), Some(1), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim_end(), "2");
    assert!(String::from_utf8_lossy(&out.stderr).contains("document status 404"));
}

#[test]
fn run_prints_console_to_stderr() {
    let dir = std::env::temp_dir().join(format!("untra-console-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("p.html");
    std::fs::write(&f, "<script>console.log('privet', 42); console.error('oops')</script>").unwrap();
    let out = untra(&["run", f.to_str().unwrap(), "--eval", "'done'"]);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim_end(), "done");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("console.log: privet 42"), "{err}");
    assert!(err.contains("console.error: oops"), "{err}");
}

#[test]
fn run_prints_browser_messages_apart_from_console() {
    let dir = std::env::temp_dir().join(format!("untra-browser-log-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("p.html");
    std::fs::write(&f, "<script>location.href = 'data:text/html,x'</script>").unwrap();
    let out = untra(&["run", f.to_str().unwrap(), "--eval", "'done'"]);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("browser.error: Not allowed to navigate top frame to data URL"), "{err}");
    assert!(!err.contains("console.error: Not allowed"), "{err}");
}

#[test]
fn fetch_has_default_body_limit_and_flag() {
    let port = server(bomb);
    let url = format!("http://127.0.0.1:{port}/");
    // Без флагов действует умолчание (64 МиБ): бесконечная бомба — ошибка, а не рост памяти.
    let out = untra(&["fetch", &url, "--mode", "request", "--profile", PROFILE, "--allow-private"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("larger than"), "{}", String::from_utf8_lossy(&out.stderr));
    let out = untra(&["fetch", &url, "--mode", "request", "--profile", PROFILE, "--allow-private", "--max-body-bytes", "1000"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(untra(&["fetch", &url, "--mode", "request", "--profile", PROFILE, "--max-body-bytes", "0"]).status.code(), Some(2));
}
