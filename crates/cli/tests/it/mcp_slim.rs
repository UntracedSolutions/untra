//! Составные инструменты `untra mcp`: `fill` теми же путями ввода, что одиночные вызовы, номера
//! `[ref=N]` в markdown, `snapshot find`, `wait_for expression`, `cookies save_state/load_state`.

use std::io::{Read, Write};
use std::net::TcpListener;

use serde_json::{Value, json};

use super::mcp_pages::Mcp;

const PROFILE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../profile/examples/linux-x64-cft157-ref.json"
);

const PAGE: &str = "<!DOCTYPE html><title>Form</title><body>\
    <h1>Order</h1><p>Delivery takes <b>three working days</b> from the warehouse.</p><a href=\"/next\">Next page</a>\
    <form id=f><input id=n aria-label=Name><select id=s aria-label=Fruit><option value=a>Apple</option>\
    <option value=b>Banana</option></select><input id=c type=checkbox aria-label=Agree>\
    <input id=r1 type=radio name=r aria-label=Fast><input id=r2 type=radio name=r aria-label=Slow checked>\
    <input type=password aria-label=Secret value=hunter2>\
    <input type=checkbox aria-label=Locked onclick=\"event.preventDefault()\"><button id=go>Send</button></form>\
    <script>var log = [];\
    for (const t of ['pointerdown','mousedown','focus','keydown','beforeinput','input','change','keyup','pointerup','mouseup','click','submit'])\
      document.addEventListener(t, e => { log.push(e.type + ':' + (e.target.id || '') + (e.isTrusted ? '' : '!')); if (t === 'submit') e.preventDefault(); }, true);\
    </script>";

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
                let r = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{PAGE}",
                    PAGE.len()
                );
                let _ = s.write_all(r.as_bytes());
            });
        }
    });
    port
}

fn ok(m: &mut Mcp, tool: &str, args: Value) -> (String, Value) {
    let (err, text, meta) = m.call(tool, args);
    assert!(!err, "{tool}: {text}");
    (text, meta)
}

fn open(engine: &str, port: u16) -> Mcp {
    let mut m = Mcp::start_in(engine, PROFILE, &["--allow-private"]);
    ok(
        &mut m,
        "navigate",
        json!({"url": format!("http://127.0.0.1:{port}/")}),
    );
    m
}

/// Номер `[ref=N]` строки снимка с `needle`.
fn ref_in(snap: &str, needle: &str) -> u64 {
    let line = snap
        .lines()
        .find(|l| l.contains(needle))
        .unwrap_or_else(|| panic!("{needle} not in\n{snap}"));
    let at = &line[line.find(needle).unwrap()..];
    let tail = at
        .split("ref=")
        .nth(1)
        .or_else(|| line.split("ref=").nth(1))
        .unwrap_or_else(|| panic!("{line}"));
    tail.split(']').next().unwrap().parse().unwrap()
}

fn aria_ref(m: &mut Mcp, needle: &str) -> u64 {
    ref_in(&ok(m, "snapshot", json!({"format": "aria"})).0, needle)
}

fn eval(m: &mut Mcp, expr: &str) -> String {
    ok(m, "evaluate", json!({"expression": expr})).0
}

fn refs(m: &mut Mcp) -> [u64; 6] {
    ["Name", "Fruit", "Agree", "Fast", "Slow", "Send"].map(|n| aria_ref(m, n))
}

fn composite_fill_dispatches_the_same_events(engine: &str) {
    let port = server();
    let mut one = open(engine, port);
    let [name, fruit, agree, fast, _, send] = refs(&mut one);
    ok(&mut one, "fill", json!({"ref": name, "text": "Ann"}));
    ok(
        &mut one,
        "fill",
        json!({"ref": fruit, "values": ["Banana"]}),
    );
    ok(&mut one, "click", json!({"ref": agree}));
    ok(&mut one, "click", json!({"ref": fast}));
    ok(&mut one, "click", json!({"ref": send}));
    let want = eval(&mut one, "log.join()");

    let mut all = open(engine, port);
    let [name, fruit, agree, fast, slow, send] = refs(&mut all);
    let (text, meta) = ok(
        &mut all,
        "fill",
        json!({"fields": [{"ref": name, "text": "Ann"}, {"ref": fruit, "values": ["Banana"]},
            {"ref": agree, "checked": true}, {"ref": fast, "checked": true}], "submit": send}),
    );
    assert!(
        text.contains("filled 4 fields and submitted"),
        "{text} {meta}"
    );
    assert_eq!(eval(&mut all, "log.join()"), want);
    assert!(
        want.contains("submit:f") && want.contains("change:s") && !want.contains('!'),
        "{want}"
    );

    // Уже нужное состояние — без событий; ошибка называет поле и не действует на форму.
    eval(&mut all, "log.length = 0");
    ok(&mut all, "fill", json!({"ref": agree, "checked": true}));
    let (err, text, _) = all.call("fill", json!({"ref": fast, "checked": false}));
    assert!(err && text.contains("radio"), "{text}");
    let (err, text, _) = all.call(
        "fill",
        json!({"fields": [{"ref": agree, "checked": false}, {"ref": 9999, "text": "x"}]}),
    );
    assert!(err && text.contains("field 2 (ref 9999)"), "{text}");
    let (err, text, _) = all.call(
        "fill",
        json!({"fields": [{"ref": slow, "checked": true}, {"ref": name, "checked": true}]}),
    );
    assert!(
        err && text.contains(&format!("field 2 (ref {name})"))
            && text.contains("1 field(s) filled"),
        "{text}"
    );
    assert!(eval(&mut all, "c.checked && r2.checked && n.value === 'Ann'").contains("true"));
    let locked = aria_ref(&mut all, "Locked");
    let (err, text, _) = all.call("fill", json!({"ref": locked, "checked": true}));
    assert!(err && text.contains("still unchecked"), "{text}");
}

fn markdown_refs_find_and_wait_expression(engine: &str) {
    let port = server();
    let mut m = open(engine, port);
    let md = ok(&mut m, "snapshot", json!({})).0;
    assert!(!md.contains("hunter2"), "{md}");
    let (link, send) = (ref_in(&md, "[Next page]"), ref_in(&md, "[button"));
    // Те же номера, что в aria, и они годятся для ввода.
    assert_eq!(aria_ref(&mut m, "Next page"), link);
    assert_eq!(aria_ref(&mut m, "Send"), send);
    let name = ref_in(&ok(&mut m, "snapshot", json!({})).0, "[input type=text");
    ok(&mut m, "fill", json!({"ref": name, "text": "Bo"}));
    assert!(
        !ok(&mut m, "snapshot", json!({"format": "text"}))
            .0
            .contains("[ref=")
    );

    let (found, meta) = ok(&mut m, "snapshot", json!({"find": "Working Days"}));
    assert_eq!(meta["matches"], 1, "{found}");
    let line = found
        .lines()
        .find(|l| l.starts_with("[ref="))
        .unwrap_or_else(|| panic!("{found}"));
    assert!(line.contains("three working days from"), "{found}");
    assert_eq!(
        ok(&mut m, "snapshot", json!({"find": "hunter2"})).1["matches"],
        0
    );

    eval(&mut m, "setTimeout(() => window.ready = 1, 100)");
    assert_eq!(
        ok(
            &mut m,
            "wait_for",
            json!({"expression": "window.ready // позже"})
        )
        .1["found"],
        true
    );
    assert_eq!(
        ok(
            &mut m,
            "wait_for",
            json!({"expression": "window.never", "timeout_ms": 100})
        )
        .1["found"],
        false
    );
    let (err, text, _) = m.call("wait_for", json!({"expression": "missing.x"}));
    assert!(err && text.contains("missing"), "{text}");

    // Промис ждётся в пределах `timeout_ms`, а не истинен сам по себе.
    let wait = |m: &mut Mcp, e: &str, ms: u64| m.call("wait_for", json!({"expression": e, "timeout_ms": ms}));
    let later = "new Promise(r => setTimeout(r, 100, 1));";
    assert_eq!(wait(&mut m, later, 5000).2["found"], true);
    assert_eq!(wait(&mut m, "Promise.resolve(0)", 100).2["found"], false);
    let started = std::time::Instant::now();
    assert_eq!(wait(&mut m, "new Promise(() => {})", 300).2["found"], false);
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    let (err, text, _) = wait(&mut m, "Promise.reject(new Error('nope'))", 5000);
    assert!(err && text.contains("nope"), "{text}");
    assert_eq!(wait(&mut m, "window.ready;", 100).2["found"], true);
}

fn storage_state_round_trip_keeps_values_out_of_replies(engine: &str) {
    let port = server();
    let dir = std::env::temp_dir().join(format!("untra-state-{}-{engine}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("state.json");
    let file = path.to_str().unwrap().to_string();
    let mut m = open(engine, port);
    eval(
        &mut m,
        "document.cookie = 'sid=cookie-secret; max-age=3600'; localStorage.setItem('token', 'storage-secret')",
    );
    let (text, meta) = ok(&mut m, "cookies", json!({"save_state": file}));
    assert!(!format!("{text}{meta}").contains("secret"), "{text} {meta}");
    let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["cookies"][0]["value"], "cookie-secret", "{saved}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    // `--engine process`: `localStorage` — в процессе движка, переносятся только cookies.
    let storage = engine == "thread";
    assert_eq!(meta["origins"], u64::from(storage), "{text}");

    let mut other = Mcp::start_in(engine, PROFILE, &["--allow-private"]);
    let (text, meta) = ok(&mut other, "cookies", json!({"load_state": file}));
    assert!(!format!("{text}{meta}").contains("secret"), "{text} {meta}");
    ok(
        &mut other,
        "navigate",
        json!({"url": format!("http://127.0.0.1:{port}/")}),
    );
    assert!(eval(&mut other, "document.cookie").contains("cookie-secret"));
    if storage {
        assert!(eval(&mut other, "localStorage.getItem('token')").contains("storage-secret"));
    }
    let cookie = |name: &str, expires: i64| json!({"name": name, "value": "v", "domain": "127.0.0.1", "path": "/", "expires": expires});
    let cookies = [cookie("kept", -1), cookie("old", 1), cookie("bad=name", -1)];
    let big = "x".repeat(6_000_000);
    let state = json!({"cookies": cookies, "origins": [{"origin": format!("http://127.0.0.1:{port}"),
        "localStorage": [{"name": "big", "value": big}]}]});
    std::fs::write(&path, state.to_string()).unwrap();
    let (text, meta) = ok(&mut other, "cookies", json!({"load_state": file}));
    assert_eq!((&meta["cookies"], &meta["rejected"]), (&json!(1), &json!(2)), "{text}");
    if storage {
        // Не поместилось — прежнее на месте.
        assert!(meta["warning"].as_str().is_some_and(|w| w.contains("quota")), "{text}");
        assert!(eval(&mut other, "localStorage.getItem('token')").contains("storage-secret"));
    }
    std::fs::write(
        &path,
        r#"{"cookies": [{"name": "a", "value": "cookie-secret", "expires": "storage-secret"}]}"#,
    )
    .unwrap();
    let (err, text, meta) = other.call("cookies", json!({"load_state": file}));
    assert!(
        err && text.contains("line 1") && !format!("{text}{meta}").contains("secret"),
        "{text} {meta}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

macro_rules! both_engines {
    ($($name:ident),* $(,)?) => {
        mod thread {
            $(#[test] fn $name() { super::$name("thread") })*
        }
        mod process {
            $(#[test] fn $name() { super::$name("process") })*
        }
    };
}

both_engines!(
    composite_fill_dispatches_the_same_events,
    markdown_refs_find_and_wait_expression,
    storage_state_round_trip_keeps_values_out_of_replies
);
