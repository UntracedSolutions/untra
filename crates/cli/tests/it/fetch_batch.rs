//! `untra fetch --file`: batch run against a local HTTP server on 127.0.0.1.

use crate::common;

use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener},
    process::{Command, Output, Stdio},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

fn untra() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_untra"));
    c.env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" });
    c
}

struct Server {
    addr: SocketAddr,
    max_inflight: Arc<AtomicUsize>,
    total: Arc<AtomicUsize>,
    hits: Arc<Mutex<Vec<String>>>,
    /// Request heads as sent, in arrival order.
    heads: Arc<Mutex<Vec<String>>>,
}

/// `/slow/<ms>` answers after the pause; `/status/<n>`; `/set` sets a cookie; `/need` is 200 only
/// with it; `/page` is a small HTML document; `/pageslow/<ms>` the same after a pause; `/empty` has
/// no text without scripts, `/emptycached` the same with `max-age`. The server counts requests in flight.
fn server() -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let inflight = Arc::new(AtomicUsize::new(0));
    let max_inflight = Arc::new(AtomicUsize::new(0));
    let total = Arc::new(AtomicUsize::new(0));
    let hits = Arc::new(Mutex::new(Vec::new()));
    let heads = Arc::new(Mutex::new(Vec::new()));
    let (i2, m2, t2, h2, r2) = (inflight.clone(), max_inflight.clone(), total.clone(), hits.clone(), heads.clone());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let (inflight, max, total, hits, heads) = (i2.clone(), m2.clone(), t2.clone(), h2.clone(), r2.clone());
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
                total.fetch_add(1, Ordering::SeqCst);
                hits.lock().unwrap().push(path.clone());
                heads.lock().unwrap().push(head.clone());
                let now = inflight.fetch_add(1, Ordering::SeqCst) + 1;
                max.fetch_max(now, Ordering::SeqCst);
                let (mut status, mut extra, mut ctype) = (200, String::new(), "text/plain");
                let mut body = format!("ok {path}");
                if let Some(ms) = path.strip_prefix("/slow/") {
                    std::thread::sleep(Duration::from_millis(ms.parse().unwrap()));
                } else if let Some(n) = path.strip_prefix("/status/") {
                    status = n.parse().unwrap();
                } else if path == "/set" {
                    extra = "Set-Cookie: sid=abc; Path=/\r\n".into();
                } else if path == "/need" {
                    if !head.to_ascii_lowercase().contains("cookie: sid=abc") {
                        status = 403;
                    }
                } else if path == "/empty" || path == "/emptycached" {
                    ctype = "text/html; charset=utf-8";
                    if path == "/emptycached" {
                        extra = "Cache-Control: max-age=3600\r\n".into();
                    }
                    body = "<!doctype html><div id=a></div><script>document.getElementById('a').textContent='hi'</script>".into();
                } else if let Some(ms) = path.strip_prefix("/pageslow/") {
                    std::thread::sleep(Duration::from_millis(ms.parse().unwrap()));
                    ctype = "text/html; charset=utf-8";
                    body = "<!doctype html><title>t</title><p>slow</p>".into();
                } else if path == "/page" {
                    ctype = "text/html; charset=utf-8";
                    body = "<!doctype html><title>t</title><p id=a>x</p><script>document.getElementById('a').textContent='js'</script>".into();
                }
                inflight.fetch_sub(1, Ordering::SeqCst);
                let _ = write!(s, "HTTP/1.1 {status} X\r\nContent-Type: {ctype}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    Server { addr, max_inflight, total, hits, heads }
}

fn run(list: &str, extra: &[&str], stdin: Option<&str>) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile.json");
    std::fs::write(&profile, common::PROFILE).unwrap();
    let mut cmd = untra();
    cmd.args(["fetch", "--allow-private", "--profile"]).arg(&profile);
    let file = dir.path().join("list.txt");
    match stdin {
        Some(_) => cmd.args(["--file", "-"]),
        None => {
            std::fs::write(&file, list).unwrap();
            cmd.arg("--file").arg(&file)
        }
    };
    if !extra.contains(&"--mode") {
        cmd.args(["--mode", "request"]);
    }
    cmd.args(extra).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    let mut pipe = child.stdin.take().unwrap();
    if let Some(s) = stdin {
        pipe.write_all(s.as_bytes()).unwrap();
    }
    drop(pipe);
    child.wait_with_output().unwrap()
}

fn lines(out: &Output) -> Vec<serde_json::Value> {
    String::from_utf8_lossy(&out.stdout).lines().map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{l}: {e}"))).collect()
}

fn err(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn lines_come_by_readiness_with_input_and_index() {
    let s = server();
    let a = s.addr;
    let list = format!("# comment\n\nhttp://{a}/slow/700\n  http://{a}/fast  \n");
    let out = run(&list, &["--concurrency", "2"], None);
    assert!(out.status.success(), "{}", err(&out));
    let v = lines(&out);
    assert_eq!(v.len(), 2);
    assert_eq!(v[0]["index"], 1);
    assert_eq!(v[0]["input"], format!("http://{a}/fast"));
    assert_eq!(v[1]["index"], 0);
    assert_eq!(v[1]["input"], format!("http://{a}/slow/700"));
    assert_eq!(v[1]["status"], 200);
    assert_eq!(v[1]["mode"], "request");
    assert_eq!(v[1]["body"], "ok /slow/700");
}

#[test]
fn concurrency_limits_requests_in_flight() {
    let s = server();
    let a = s.addr;
    let list: String = (0..6).map(|i| format!("http://{a}/slow/{}\n", 300 + i)).collect();
    let out = run(&list, &["--concurrency", "2"], None);
    assert!(out.status.success(), "{}", err(&out));
    assert_eq!(lines(&out).len(), 6);
    assert_eq!(s.max_inflight.load(Ordering::SeqCst), 2);
    // The default is 4.
    let s = server();
    let a = s.addr;
    let list: String = (0..8).map(|i| format!("http://{a}/slow/{}\n", 300 + i)).collect();
    let out = run(&list, &[], None);
    assert!(out.status.success(), "{}", err(&out));
    assert_eq!(s.max_inflight.load(Ordering::SeqCst), 4);
}

#[test]
fn cookies_are_shared_between_urls() {
    let s = server();
    let a = s.addr;
    let list = format!("http://{a}/set\nhttp://{a}/need\n");
    let out = run(&list, &["--concurrency", "1"], None);
    assert!(out.status.success(), "{}", err(&out));
    let v = lines(&out);
    assert_eq!(v[1]["input"], format!("http://{a}/need"));
    assert_eq!(v[1]["status"], 200);
}

#[test]
fn one_failure_does_not_stop_the_rest() {
    let s = server();
    let a = s.addr;
    let list = format!("http://127.0.0.1:1/x\nhttp://{a}/ok\nftp://{a}/x\n");
    let out = run(&list, &["--concurrency", "1", "--connect-timeout-ms", "2000"], None);
    assert_eq!(out.status.code(), Some(1), "{}", err(&out));
    let mut v = lines(&out);
    v.sort_by_key(|l| l["index"].as_u64());
    assert_eq!(v.len(), 3);
    assert!(v[0]["error"].is_string() && v[0]["body"].is_null(), "{}", v[0]);
    assert_eq!(v[1]["status"], 200);
    assert!(v[2]["error"].as_str().unwrap().contains("invalid URL"), "{}", v[2]);
}

#[test]
fn status_400_or_more_gives_exit_1() {
    let s = server();
    let a = s.addr;
    let out = run(&format!("http://{a}/ok\nhttp://{a}/status/404\n"), &[], None);
    assert_eq!(out.status.code(), Some(1), "{}", err(&out));
    let v = lines(&out);
    assert_eq!(v.len(), 2);
    assert!(v.iter().any(|l| l["status"] == 404));
}

#[test]
fn list_from_stdin() {
    let s = server();
    let a = s.addr;
    let out = run("", &[], Some(&format!("http://{a}/a\n# skip\nhttp://{a}/b\n")));
    assert!(out.status.success(), "{}", err(&out));
    let mut v = lines(&out);
    v.sort_by_key(|l| l["index"].as_u64());
    assert_eq!(v[0]["body"], "ok /a");
    assert_eq!(v[1]["index"], 1);
}

#[test]
fn page_mode_runs_every_url() {
    let s = server();
    let a = s.addr;
    let out = run(&format!("http://{a}/page\nhttp://{a}/page\n"), &["--mode", "page", "--concurrency", "2"], None);
    assert!(out.status.success(), "{}", err(&out));
    let v = lines(&out);
    assert_eq!(v.len(), 2);
    for l in v {
        assert_eq!(l["mode"], "page");
        assert!(l["body"].as_str().unwrap().contains(">js<"), "{l}");
    }
}

#[test]
fn incompatible_flags_are_usage_errors() {
    let s = server();
    let a = s.addr;
    let url = format!("http://{a}/ok");
    for extra in [
        vec!["-o", "x.out"],
        vec!["--screenshot", "x.png"],
        vec!["--concurrency", "0"],
        vec!["--concurrency", "two"],
        vec![url.as_str()],
    ] {
        let out = run(&format!("{url}\n"), &extra, None);
        assert_eq!(out.status.code(), Some(2), "{extra:?}: {}", err(&out));
        assert!(out.stdout.is_empty());
    }
    // --concurrency without --file; an empty list.
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile.json");
    std::fs::write(&profile, common::PROFILE).unwrap();
    let out = untra().args(["fetch", &url, "--concurrency", "2", "--profile"]).arg(&profile).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let out = run("# nothing\n\n", &[], None);
    assert_eq!(out.status.code(), Some(2), "{}", err(&out));
}

#[test]
fn page_mode_respects_the_concurrency_limit() {
    let s = server();
    let a = s.addr;
    let list: String = (0..6).map(|i| format!("http://{a}/pageslow/{}\n", 400 + i)).collect();
    let out = run(&list, &["--mode", "page", "--concurrency", "2"], None);
    assert!(out.status.success(), "{}", err(&out));
    assert_eq!(lines(&out).len(), 6);
    assert_eq!(s.max_inflight.load(Ordering::SeqCst), 2);
}

#[test]
fn former_auto_mode_loads_every_page() {
    let s = server();
    let a = s.addr;
    let list = format!("http://{a}/page\nhttp://{a}/emptycached\n");
    let out = run(&list, &["--mode", "auto", "--concurrency", "1"], None);
    assert!(out.status.success(), "{}", err(&out));
    let mut v = lines(&out);
    v.sort_by_key(|l| l["index"].as_u64());
    assert_eq!(v[0]["mode"], "page");
    assert_eq!(v[1]["mode"], "page");
    assert!(v[1]["body"].as_str().unwrap().contains(">hi<"), "{}", v[1]);
    // No request before the page load any more.
    let hits = s.hits.lock().unwrap().iter().filter(|p| *p == "/emptycached").count();
    assert_eq!(hits, 1);
}

/// A batch without the engine sends what a single `fetch` sends.
#[test]
fn request_headers_match_a_single_fetch() {
    let s = server();
    let url = format!("http://{}/page", s.addr);
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile.json");
    std::fs::write(&profile, common::PROFILE).unwrap();
    let single = untra().args(["fetch", "--mode", "request", "--allow-private", "--profile"]).arg(&profile).arg(&url).output().unwrap();
    assert!(single.status.success(), "{}", err(&single));
    let out = run(&format!("{url}\n"), &["--mode", "request"], None);
    assert!(out.status.success(), "{}", err(&out));
    assert_eq!(lines(&out)[0]["mode"], "request");
    let heads = s.heads.lock().unwrap();
    assert_eq!(heads.len(), 2, "{heads:#?}");
    assert_eq!(heads[1], heads[0], "--mode request");
}

#[test]
fn closed_stdout_stops_the_run() {
    let s = server();
    let a = s.addr;
    let list: String = (0..40).map(|i| format!("http://{a}/slow/{}\n", 150 + i)).collect();
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile.json");
    std::fs::write(&profile, common::PROFILE).unwrap();
    let file = dir.path().join("list.txt");
    std::fs::write(&file, list).unwrap();
    let mut child = untra()
        .args(["fetch", "--mode", "request", "--allow-private", "--concurrency", "2", "--profile"])
        .arg(&profile)
        .arg("--file")
        .arg(&file)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut first = String::new();
    std::io::BufRead::read_line(&mut std::io::BufReader::new(child.stdout.take().unwrap()), &mut first).unwrap();
    assert!(first.contains("\"index\""), "{first}");
    // The reader (and its pipe) is dropped here.
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", err(&out));
    assert!(!err(&out).contains("panicked"), "{}", err(&out));
    assert!(err(&out).contains("stdout:"), "{}", err(&out));
    let n = s.total.load(Ordering::SeqCst);
    assert!(n < 12, "{n} requests for 40 URLs");
}
