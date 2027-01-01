//! `untra fetch --dump text|markdown` as a reader gets it: an empty page and an expired wait are
//! explained with the next step, and hidden content is not printed.

use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpListener},
    process::{Command, Output},
    time::Duration,
};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json");

/// Drawn by its own request after the load event.
const APP: &str = "<!doctype html><title>App</title><body><div id=root></div><script>addEventListener('load',()=>{\
    fetch('/data').then(r=>r.text()).then(t=>{document.getElementById('root').textContent=t})})</script>";
/// The load event waits for a picture that does not come in time.
const STUCK: &str = "<!doctype html><title>Stuck</title><body><p>article text</p><img src=/never.png>";
/// The parser itself waits for a script.
const BLOCKED: &str = "<!doctype html><title>Blocked</title><body><p>above</p><script src=/never.js></script><p>below</p>";
const PARTS: &str = "<!doctype html><title>Parts</title><style>.menu{display:none}.ghost{visibility:hidden}</style><body>\
    <p>shown</p><div class=menu><a href=/m>menu item</a></div><p class=ghost>ghost <b style=\"visibility:visible\">seen</b></p>\
    <details><summary>more</summary><p>folded</p></details>\
    <select><option>Red</option><option>Green</option><option>Blue</option></select>\
    <iframe src=/inner width=300 height=100></iframe></body>";
/// Seen on the screen, and nothing of it is text to print.
const PICTURE: &str = "<!doctype html><title>Picture</title><body><canvas width=200 height=100></canvas>\
    <canvas id=blank width=0 height=0></canvas><div style=\"opacity:0\"><svg width=50 height=50></svg></div>";
const ARIA: &str = "<!doctype html><title>Aria</title><body><p aria-hidden=true>decorated words</p>";
/// A tree deeper than a snapshot goes, with a shadow root.
const DEEP: &str = "<!doctype html><title>Deep</title><body><p>top words</p><p hidden>hidden words</p><p style=\"display:none\">styled words</p><div id=host></div><script>\
    document.getElementById('host').attachShadow({mode:'open'}).innerHTML='<p>shadow words</p>';\
    let at=document.body;for(let i=0;i<300;i++)at=at.appendChild(document.createElement('div'));at.textContent='deep words'</script>";
const SELECT: &str = "<!doctype html><title>Select</title><body><p>words</p><select style=\"visibility:hidden\"><option>Unseen</option></select>";
/// Ready, stuck on a picture and without a word.
const STUCK_EMPTY: &str = "<!doctype html><title>Stuck</title><body><div id=root></div><img src=/never.png>";
const INNER: &str = "<!doctype html><title>Inner</title><body><p>frame text <a href=\"deep\">deep link</a></p><p hidden>frame secret</p>";

/// Path → (Content-Type, body, delay before the answer in ms).
fn route(path: &str) -> (&'static str, &'static str, u64) {
    const HTML: &str = "text/html; charset=utf-8";
    match path {
        "/app" => (HTML, APP, 0),
        "/data" => ("text/plain", "drawn later", 2000),
        // `--timeout` also limits each request: asked for later, the resource outlives the wait.
        "/stuck" => (HTML, STUCK, 1000),
        "/blocked" => (HTML, BLOCKED, 1000),
        "/never.png" | "/never.js" => ("text/plain", "", 60_000),
        "/stuck-empty" => (HTML, STUCK_EMPTY, 1000),
        "/parts" => (HTML, PARTS, 0),
        "/picture" => (HTML, PICTURE, 0),
        "/aria" => (HTML, ARIA, 0),
        "/deep" => (HTML, DEEP, 0),
        "/select" => (HTML, SELECT, 0),
        "/inner" => (HTML, INNER, 0),
        _ => ("text/plain", "nf", 0),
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
                let (ct, body, delay) = route(head.split_whitespace().nth(1).unwrap_or("/"));
                std::thread::sleep(Duration::from_millis(delay));
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    addr
}

fn fetch(addr: SocketAddr, path: &str, extra: &[&str]) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_untra"));
    c.env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" });
    c.args(["fetch", &format!("http://{addr}{path}"), "--allow-private", "--profile", PROFILE]).args(extra).output().unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn json(out: &Output) -> serde_json::Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {} {}", text(&out.stdout), text(&out.stderr)))
}

#[test]
fn an_empty_page_is_explained() {
    let addr = server();
    let early = fetch(addr, "/app", &["--dump", "markdown"]);
    let said = text(&early.stderr);
    assert_eq!((early.status.code(), text(&early.stdout).trim()), (Some(0), ""), "{said}");
    assert!(said.contains("no visible text") && said.contains("--wait-until networkidle0") && said.contains("--selector"), "{said}");
    let v = json(&fetch(addr, "/app", &["--dump", "text", "--json"]));
    assert!(v["warnings"][0].as_str().is_some_and(|w| w.contains("--wait-until networkidle0")), "{v}");
    // The advice works, and a page with text is not commented on.
    let idle = fetch(addr, "/app", &["--dump", "markdown", "--wait-until", "networkidle0"]);
    assert_eq!(text(&idle.stdout).trim(), "drawn later", "{}", text(&idle.stderr));
    assert!(!text(&idle.stderr).contains("no visible text"), "{}", text(&idle.stderr));
    // One request may still run at networkidle2: the advice goes on to the stricter wait.
    let almost = fetch(addr, "/app", &["--dump", "markdown", "--wait-until", "networkidle2"]);
    assert_eq!(text(&almost.stdout).trim(), "");
    assert!(text(&almost.stderr).contains("--wait-until networkidle0"), "{}", text(&almost.stderr));
    assert!(json(&fetch(addr, "/parts", &["--dump", "text", "--json"])).get("warnings").is_none());
}

#[test]
fn an_expired_wait_gives_what_was_read() {
    let addr = server();
    let limit = ["--timeout", "4"];
    let out = fetch(addr, "/stuck", &[&limit[..], &["--dump", "text"]].concat());
    let said = text(&out.stderr);
    assert_eq!((out.status.code(), text(&out.stdout).trim()), (Some(1), "article text"), "{said}");
    assert!(said.contains("timed out") && said.contains("--wait-until domcontentloaded"), "{said}");
    let v = json(&fetch(addr, "/stuck", &[&limit[..], &["--dump", "text", "--json"]].concat()));
    assert_eq!(v["dump"].as_str().map(str::trim), Some("article text"), "{v}");
    assert!(v["error"].as_str().is_some_and(|e| e.contains("timed out")), "{v}");
    let ready = fetch(addr, "/stuck", &["--dump", "text", "--wait-until", "domcontentloaded"]);
    assert_eq!((ready.status.code(), text(&ready.stdout).trim()), (Some(0), "article text"), "{}", text(&ready.stderr));
    // A script is not run on a page that is not ready; a document still being parsed is not printed.
    for (path, extra, advised) in [("/stuck", ["--eval", "1+1"], true), ("/blocked", ["--dump", "text"], false)] {
        let out = fetch(addr, path, &[&limit[..], &extra].concat());
        let said = text(&out.stderr);
        assert_eq!((out.status.code(), text(&out.stdout).trim()), (Some(1), ""), "{path}: {said}");
        assert!(said.contains("timed out"), "{path}: {said}");
        assert_eq!(said.contains("--wait-until domcontentloaded"), advised, "{path}: {said}");
    }
}

#[test]
fn hidden_content_is_not_printed() {
    let addr = server();
    for kind in ["text", "markdown"] {
        let out = fetch(addr, "/parts", &["--dump", kind]);
        let printed = text(&out.stdout);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        for seen in ["shown", "seen", "more", "Red | Green | Blue", "frame text", "deep link"] {
            assert!(printed.contains(seen), "{kind}, {seen}: {printed}");
        }
        for hidden in ["menu item", "ghost", "folded", "frame secret"] {
            assert!(!printed.contains(hidden), "{kind}, {hidden}: {printed}");
        }
    }
    let link = format!("[deep link](http://{addr}/deep)");
    assert!(text(&fetch(addr, "/parts", &["--dump", "markdown"]).stdout).contains(&link));
    // The markup itself stays whole.
    assert!(text(&fetch(addr, "/parts", &["--dump", "html"]).stdout).contains("menu item"));
    assert!(text(&fetch(addr, "/parts", &["--dump", "links"]).stdout).contains("menu item"));
}

#[test]
fn a_select_prints_its_options_apart() {
    let one = fetch(server(), "/parts", &["--dump", "text", "--selector", "select"]);
    assert_eq!(text(&one.stdout).trim(), "Red | Green | Blue", "{}", text(&one.stderr));
}

#[test]
fn a_hidden_select_is_not_printed() {
    let out = fetch(server(), "/select", &["--dump", "text"]);
    assert_eq!(text(&out.stdout).trim(), "words", "{}", text(&out.stderr));
}

/// `path` prints nothing; the message names what is on the screen and does not send to the network.
fn seen_but_not_printed(path: &str, named: &str, not_named: &[&str]) {
    let out = fetch(server(), path, &["--dump", "markdown"]);
    let said = text(&out.stderr);
    assert_eq!((out.status.code(), text(&out.stdout).trim()), (Some(0), ""), "{said}");
    assert!(said.contains(named) && said.contains("--screenshot"), "{said}");
    for wrong in ["no visible text", "--wait-until"].iter().chain(not_named) {
        assert!(!said.contains(wrong), "{wrong}: {said}");
    }
}

#[test]
fn a_canvas_is_advised_to_be_seen() {
    seen_but_not_printed("/picture", "a canvas", &["SVG", "aria-hidden"]);
}

#[test]
fn aria_hidden_text_is_not_called_invisible() {
    seen_but_not_printed("/aria", "aria-hidden", &["canvas"]);
}

#[test]
fn a_page_over_the_snapshot_limits_names_what_is_lost() {
    let out = fetch(server(), "/deep", &["--dump", "text"]);
    let (printed, said) = (text(&out.stdout), text(&out.stderr));
    assert!(printed.contains("top words") && printed.contains("deep words") && printed.contains("styled words"), "{printed} {said}");
    assert!(!printed.contains("shadow words") && !printed.contains("hidden words"), "{printed}");
    for word in ["limits of a snapshot", "hidden by styles", "shadow DOM", "frames"] {
        assert!(said.contains(word), "{word}: {said}");
    }
}

#[test]
fn an_expired_wait_without_the_element_names_both() {
    let out = fetch(server(), "/stuck", &["--timeout", "4", "--dump", "text", "--selector", "#absent"]);
    let said = text(&out.stderr);
    assert_eq!((out.status.code(), text(&out.stdout).trim()), (Some(1), ""), "{said}");
    assert!(said.contains("timed out") && said.contains("--wait-until load") && said.contains("--selector #absent"), "{said}");
}

/// Following the advice ends: a wait that has expired or ended is not advised again.
#[test]
fn an_expired_wait_with_an_empty_page_says_both_without_a_circle() {
    let out = fetch(server(), "/stuck-empty", &["--timeout", "4", "--dump", "text", "--wait-until", "networkidle0"]);
    let said = text(&out.stderr);
    assert_eq!((out.status.code(), text(&out.stdout).trim()), (Some(1), ""), "{said}");
    assert!(said.contains("timed out") && said.contains("no visible text") && said.contains("--selector"), "{said}");
    assert!(!said.contains("domcontentloaded") && !said.contains("networkidle2"), "{said}");
}

#[test]
fn a_hidden_selector_element_is_printed_with_a_warning() {
    let addr = server();
    let hidden = fetch(addr, "/parts", &["--dump", "text", "--selector", ".menu"]);
    assert_eq!((hidden.status.code(), text(&hidden.stdout).trim()), (Some(0), "menu item"));
    assert!(text(&hidden.stderr).contains("not visible"), "{}", text(&hidden.stderr));
}
