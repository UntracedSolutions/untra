//! `untra fetch` with the page engine (`--mode page`, `--wait-until`, `--selector`, `--eval`,
//! `--screenshot`, `--dump original|cookies|assets`) against a local HTTP server on 127.0.0.1.

use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener},
    process::{Command, Output},
    time::Duration,
};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json");

fn untra() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_untra"));
    c.env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" });
    c
}

const INDEX: &str = "<!doctype html><html><head><title>Index</title><link rel=stylesheet href=\"/s.css\"></head><body>\
    <p>Hello <a href=\"/next\">Next   <b>page</b></a></p><img src=\"/pic.png\" width=4 height=4>\
    <script src=\"/app.js\"></script></body></html>";

/// Not valid UTF-8, with a NUL and no final newline.
const BYTES: &[u8] = b"<!doctype html><title>B</title><p>\xcf\xf0\xe8\xe2\xe5\xf2\x00</p>\r\n<!--\xff-->";

/// Path → (Content-Type, body, extra header, delay before the answer in ms).
fn route(path: &str) -> (&'static str, Vec<u8>, &'static str, u64) {
    let html = |s: &str| ("text/html; charset=utf-8", s.as_bytes().to_vec(), "", 0);
    match path {
        "/" => ("text/html; charset=utf-8", INDEX.as_bytes().to_vec(), "Set-Cookie: sid=abc; Path=/\r\n", 0),
        "/s.css" => ("text/css", b"body{margin:0}".to_vec(), "", 0),
        "/app.js" => ("text/javascript", b"document.body.setAttribute('data-js','1')".to_vec(), "", 0),
        "/pic.png" => ("image/png", vec![0x89, b'P', b'N', b'G'], "", 0),
        "/late" => html(
            "<!doctype html><title>Late</title><body><script>setTimeout(()=>{const d=document.createElement('div');\
             d.id='late';d.textContent='hello late';document.body.append(d)},400)</script>",
        ),
        "/net" => html(
            "<!doctype html><title>Net</title><body><p>start</p><script>addEventListener('load',()=>{\
             fetch('/slow').then(r=>r.text()).then(t=>document.body.setAttribute('data-slow',t))})</script>",
        ),
        "/slow" => ("text/plain", b"done".to_vec(), "", 1500),
        "/check" => html("<!doctype html><title>Check</title><meta http-equiv=refresh content=\"5;url=/check\"><body><div id=root></div><script>document.getElementById('root').textContent='rendered by script'</script>"),
        "/bytes" => ("text/html; charset=windows-1251", BYTES.to_vec(), "", 0),
        "/anchors" => html("<!doctype html><title>A</title><body><a href=/a>Ne<b>xt</b></a><a href=/b>one<br>two</a>"),
        "/shell" => html("<!doctype html><title>Shell</title><body><div id=root></div><script>document.getElementById('root').textContent='rendered by script'</script>"),
        "/tall" => html("<!doctype html><title>Tall</title><body style=\"margin:0\"><div style=\"height:3000px;background:red\">tall</div>"),
        "/first" => html("<!doctype html><title>First</title><script>window.first = String(window.seen)</script><p>x</p>"),
        "/hanging" => html("<!doctype html><title>H</title><body><script>addEventListener('load', () => document.body.append(Object.assign(new Image(), { src: '/slow.png' })))</script>"),
        "/slow.png" => ("image/png", Vec::new(), "", 20_000),
        _ => ("text/plain", b"nf".to_vec(), "", 0),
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
                let (ct, body, extra, delay) = route(&path);
                std::thread::sleep(Duration::from_millis(delay));
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(&body);
            });
        }
    });
    addr
}

fn fetch(addr: SocketAddr, path: &str, extra: &[&str]) -> Output {
    untra().args(["fetch", &format!("http://{addr}{path}"), "--allow-private", "--profile", PROFILE]).args(extra).output().unwrap()
}

fn ok_text(out: Output) -> String {
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

fn dims(png: &[u8]) -> (u32, u32) {
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    (u32::from_be_bytes(png[16..20].try_into().unwrap()), u32::from_be_bytes(png[20..24].try_into().unwrap()))
}

#[test]
fn page_mode_renders_and_request_mode_does_not() {
    let addr = server();
    let raw = ok_text(fetch(addr, "/", &["--mode", "request"]));
    assert_eq!(raw, INDEX);
    let page = ok_text(fetch(addr, "/", &["--mode", "page"]));
    assert!(page.contains("data-js=\"1\""), "{page}");
    assert!(!ok_text(fetch(addr, "/", &["--mode", "page", "--dump", "text"])).contains("data-js"));
    let json: serde_json::Value = serde_json::from_str(&ok_text(fetch(addr, "/", &["--mode", "page", "--json"]))).unwrap();
    assert_eq!(json["mode"], "page");
    assert_eq!(json["status"], 200);
}

#[test]
fn wait_until_values() {
    let addr = server();
    for v in ["domcontentloaded", "load", "networkidle2", "networkidle0"] {
        let out = ok_text(fetch(addr, "/", &["--wait-until", v, "--dump", "html"]));
        assert!(out.contains("<title>Index</title>"), "{v}: {out}");
    }
    // `load` does not wait for the script's own request, `networkidle0` does.
    let early = ok_text(fetch(addr, "/net", &["--wait-until", "load"]));
    assert!(early.contains("<body><p>start</p>"), "{early}");
    assert!(!early.contains("data-slow=\"done\""), "{early}");
    let idle = ok_text(fetch(addr, "/net", &["--wait-until", "networkidle0"]));
    assert!(idle.contains("data-slow=\"done\""), "{idle}");
}

#[test]
fn selector_waits_and_limits_output() {
    let addr = server();
    let out = ok_text(fetch(addr, "/late", &["--selector", "#late", "--dump", "text"]));
    assert_eq!(out.trim(), "hello late");
    let html = ok_text(fetch(addr, "/late", &["--selector", "#late", "--dump", "html"]));
    assert_eq!(html, "<div id=\"late\">hello late</div>\n");
    // An element that never appears: the wait expires, exit 1.
    let out = fetch(addr, "/late", &["--selector", "#never", "--timeout-ms", "1500"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("timed out"), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn eval_prints_json_value() {
    let addr = server();
    assert_eq!(ok_text(fetch(addr, "/", &["--eval", "1+2"])), "3\n");
    assert_eq!(ok_text(fetch(addr, "/", &["--eval", "({a:[1,'x'],t:document.title})"])), "{\"a\":[1,\"x\"],\"t\":\"Index\"}\n");
    assert_eq!(ok_text(fetch(addr, "/", &["--eval", "Promise.resolve(5)"])), "5\n");
    let out = fetch(addr, "/", &["--eval", "throw new Error('boom')"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("boom"));
    let v: serde_json::Value = serde_json::from_str(&ok_text(fetch(addr, "/", &["--eval", "40+2", "--json"]))).unwrap();
    assert_eq!(v["eval"], 42);
}

#[test]
fn init_scripts_and_the_world_of_eval() {
    let addr = server();
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str, text: &str| {
        let p = dir.path().join(name);
        std::fs::write(&p, text).unwrap();
        p.to_str().unwrap().to_string()
    };
    let (a, b) = (file("a.js", "window.seen = ['a']"), file("b.js", "seen.push('b')"));
    let both = ["--init-script", &a, "--init-script", &b];
    let see = |world: &[&str], js: &str| ok_text(fetch(addr, "/first", &[&both[..], world, &["--eval", js]].concat()));
    assert_eq!(see(&[], "first"), "\"a,b\"\n");
    assert_eq!(see(&["--world", "page"], "first"), "\"a,b\"\n");
    assert_eq!(see(&["--world", "isolated"], "typeof first + typeof seen + document.title"), "\"undefinedundefinedFirst\"\n");
    // An init script alone asks for the page too: there is nothing to run it in otherwise.
    assert!(ok_text(fetch(addr, "/first", &["--init-script", &a, "--dump", "text"])).contains('x'));
    let url = format!("http://{addr}/first");
    let run = |more: &[&str]| {
        let out = untra().args(["run", &url, "--allow-private", "--profile", PROFILE]).args(both).args(more).output().unwrap();
        ok_text(out)
    };
    assert_eq!(run(&["--eval", "first"]), "a,b\n");
    assert_eq!(run(&["--world", "isolated", "--eval", "typeof first + document.title"]), "undefinedFirst\n");
    let page = file("p.html", "<!doctype html><title>F</title><script>window.first = String(window.seen)</script>");
    let out = untra().args(["run", &page]).args(both).args(["--eval", "first"]).output().unwrap();
    assert_eq!(ok_text(out), "a,b\n");
    for args in [
        &["--world", "isolated"][..],
        &["--world", "main", "--eval", "1"],
        &["--init-script", "/no/such.js"],
        &["--no-js", "--init-script", &a],
    ] {
        assert_eq!(fetch(addr, "/first", args).status.code(), Some(2), "{args:?}");
    }
    let out = untra().args(["run", &page, "--world", "isolated"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn screenshot_names_what_is_not_loaded() {
    let addr = server();
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("a.png");
    let shot = |path: &str, more: &[&str]| {
        let out = fetch(addr, path, &[&["--screenshot", png.to_str().unwrap()], more].concat());
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        (ok_text(out), err)
    };
    let (out, err) = shot("/hanging", &[]);
    assert!(out.is_empty() && err.contains(&format!("not loaded anywhere on the page, not only in this shot (1): image http://{addr}/slow.png")), "{err}");
    let json = |path: &str| serde_json::from_str::<serde_json::Value>(&shot(path, &["--json"]).0).unwrap();
    assert_eq!(json("/hanging")["unloaded"], serde_json::json!([{"kind": "image", "url": format!("http://{addr}/slow.png")}]));
    assert!(json("/tall").get("unloaded").is_none());
    assert!(!shot("/tall", &[]).1.contains("not loaded"));
}

#[test]
fn screenshots() {
    let addr = server();
    let dir = tempfile::tempdir().unwrap();
    let view = dir.path().join("view.png");
    let full = dir.path().join("full.png");
    let jpg = dir.path().join("shot.jpg");
    let forced = dir.path().join("forced.bin");
    assert_eq!(ok_text(fetch(addr, "/tall", &["--screenshot", view.to_str().unwrap()])), "");
    ok_text(fetch(addr, "/tall", &["--screenshot", full.to_str().unwrap(), "--full-page"]));
    let (vw, vh) = dims(&std::fs::read(&view).unwrap());
    let (fw, fh) = dims(&std::fs::read(&full).unwrap());
    assert_eq!(vw, fw);
    assert!(vh < 3000 && fh >= 3000, "viewport {vh}, full page {fh}");
    ok_text(fetch(addr, "/tall", &["--screenshot", jpg.to_str().unwrap()]));
    assert_eq!(&std::fs::read(&jpg).unwrap()[..3], b"\xff\xd8\xff");
    ok_text(fetch(addr, "/tall", &["--screenshot", forced.to_str().unwrap(), "--format", "jpeg"]));
    assert_eq!(&std::fs::read(&forced).unwrap()[..3], b"\xff\xd8\xff");
    let webp = dir.path().join("shot.webp");
    ok_text(fetch(addr, "/tall", &["--screenshot", webp.to_str().unwrap()]));
    ok_text(fetch(addr, "/tall", &["--screenshot", forced.to_str().unwrap(), "--format", "webp"]));
    let bytes = std::fs::read(&webp).unwrap();
    assert_eq!((&bytes[..4], &bytes[8..12]), (b"RIFF".as_slice(), b"WEBP".as_slice()));
    assert!(std::fs::read(&forced).unwrap() == bytes, "--format webp");
    let size = untra_gfx::Image::decode(&bytes).unwrap().natural();
    assert_eq!((size.width, size.height), (Some(vw as f32), Some(vh as f32)));
}

#[test]
fn dump_original_cookies_assets_links() {
    let addr = server();
    for mode in ["request", "page"] {
        let out = fetch(addr, "/", &["--mode", mode, "--dump", "original"]);
        assert!(out.status.success(), "{mode}: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(out.stdout, INDEX.as_bytes(), "{mode}");
        let cookies: serde_json::Value = serde_json::from_str(&ok_text(fetch(addr, "/", &["--mode", mode, "--dump", "cookies"]))).unwrap();
        let sid = cookies.as_array().unwrap().iter().find(|c| c["name"] == "sid").unwrap_or_else(|| panic!("{mode}: {cookies}"));
        assert_eq!(sid["value"], "abc");
    }
    let assets = ok_text(fetch(addr, "/", &["--dump", "assets"]));
    let lines: Vec<&str> = assets.lines().collect();
    for p in ["/s.css", "/app.js", "/pic.png"] {
        assert!(lines.contains(&format!("http://{addr}{p}").as_str()), "{p}: {assets}");
    }
    assert!(!lines.contains(&format!("http://{addr}/").as_str()), "{assets}");
    assert_eq!(ok_text(fetch(addr, "/", &["--mode", "page", "--dump", "links"])), format!("http://{addr}/next\tNext page\n"));
}

#[test]
fn former_auto_mode_is_the_default_one() {
    let addr = server();
    for path in ["/", "/shell", "/check"] {
        let auto: serde_json::Value = serde_json::from_str(&ok_text(fetch(addr, path, &["--mode", "auto", "--json"]))).unwrap();
        assert_eq!(auto["mode"], "page", "{path}");
    }
    let shell = ok_text(fetch(addr, "/shell", &["--mode", "auto", "--dump", "text"]));
    assert_eq!(shell.trim(), "rendered by script");
    // Like the default: the bytes as received need no engine.
    let v: serde_json::Value = serde_json::from_str(&ok_text(fetch(addr, "/", &["--mode", "auto", "--headers", "--json"]))).unwrap();
    assert_eq!(v["mode"], "request");
    assert_eq!(fetch(addr, "/", &["--mode", "auto", "--no-js"]).status.code(), Some(2));
    // The last --mode wins.
    for (first, last, mode) in [("request", "auto", "page"), ("auto", "request", "request")] {
        let out = ok_text(fetch(addr, "/shell", &["--mode", first, "--mode", last, "--json"]));
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["mode"], mode, "{first} then {last}");
    }
}

#[test]
fn dump_original_keeps_non_utf8_bytes() {
    let addr = server();
    for mode in ["request", "page"] {
        let out = fetch(addr, "/bytes", &["--mode", mode, "--dump", "original"]);
        assert!(out.status.success(), "{mode}: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(out.stdout, BYTES, "{mode}");
    }
    let out = fetch(addr, "/bytes", &["--mode", "request", "--dump", "original", "--json"]);
    assert_eq!(out.status.code(), Some(1));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v["dump"].is_null() && v["dump_error"].is_string(), "{v}");
}

#[test]
fn link_text_is_split_by_line_breaks_not_by_inline_tags() {
    let addr = server();
    let out = ok_text(fetch(addr, "/anchors", &["--mode", "request", "--dump", "links"]));
    assert_eq!(out, format!("http://{addr}/a\tNext\nhttp://{addr}/b\tone two\n"));
}

#[test]
fn eval_that_removes_the_selected_element_still_prints_its_value() {
    let addr = server();
    let out = ok_text(fetch(addr, "/", &["--selector", "p", "--eval", "document.querySelector('p').remove(),7"]));
    assert_eq!(out.trim(), "7");
}

#[test]
fn incompatible_flags_are_usage_errors() {
    let addr = server();
    for args in [
        &["--mode", "request", "--eval", "1"][..],
        &["--mode", "request", "--wait-until", "load"],
        &["--mode", "request", "--selector", "p"],
        &["--mode", "request", "--screenshot", "x.png"],
        &["--mode", "request", "--dump", "assets"],
        &["--format", "png"],
        &["--full-page"],
        &["--mode", "bogus"],
        &["--wait-until", "bogus"],
        &["--screenshot", "x.png", "--format", "gif"],
        &["--timeout-ms", "0"],
        &["--connect-timeout-ms", "x"],
    ] {
        assert_eq!(fetch(addr, "/", args).status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn timeouts_in_seconds_and_milliseconds() {
    let addr = server();
    assert_eq!(ok_text(fetch(addr, "/", &["--mode", "request", "--timeout", "5", "--connect-timeout", "5"])), INDEX);
    assert_eq!(ok_text(fetch(addr, "/", &["--mode", "request", "--timeout-ms", "5000", "--connect-timeout-ms", "5000"])), INDEX);
    // A wait that cannot finish in time is an error, not a hang.
    let out = fetch(addr, "/net", &["--wait-until", "networkidle0", "--timeout-ms", "800"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("timed out"), "{}", String::from_utf8_lossy(&out.stderr));
}
