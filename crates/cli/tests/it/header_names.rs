//! Написание имён заголовков на проводе HTTP/1.1 от настоящей страницы и воркера до сокета: имя, которое ставит Blink, —
//! в его написании, имя страницы — в её. Сервер — свой, на 127.0.0.1.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// Одни и те же запросы из страницы (`/p-…`) и воркера (`/w-…`); `EventSource` получает 204 и больше не соединяется.
const ASK: &str = "const ask = async at => {
    const xhr = (path, set) => new Promise(done => {
        const x = new XMLHttpRequest();
        x.open('POST', at + path);
        set(x);
        x.onloadend = done;
        x.send('a');
    });
    await fetch(at + 'body', { method: 'POST', body: 'a' });
    await fetch(at + 'lower', { method: 'POST', body: 'a', headers: { 'content-type': 'text/plain' } });
    await fetch(at + 'upper', { method: 'POST', body: 'a', headers: { 'CONTENT-TYPE': 'text/plain' } });
    await xhr('xhr', () => {});
    await xhr('xhr-lower', x => x.setRequestHeader('content-type', 'text/plain'));
    await new Promise(done => new EventSource(at + 'events').onerror = done);
};";

type Seen = Arc<Mutex<Vec<(String, Vec<String>)>>>;

fn serve(mut s: TcpStream, seen: &Seen) -> Option<()> {
    loop {
        let (mut head, mut b) = (Vec::new(), [0u8; 1]);
        while !head.ends_with(b"\r\n\r\n") {
            s.read_exact(&mut b).ok()?;
            head.push(b[0]);
        }
        let head = String::from_utf8(head).ok()?;
        let path = head.split(' ').nth(1)?.to_string();
        let value = |name: &str| head.lines().filter_map(|l| l.split_once(": ")).find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v);
        let mut body = vec![0; value("content-length").map_or(0, |v| v.parse().unwrap())];
        s.read_exact(&mut body).ok()?;
        let of = if path.ends_with("events") { "accept" } else { "content-type" };
        let lines = head.lines().filter(|l| l.split_once(':').is_some_and(|(n, _)| n.eq_ignore_ascii_case(of)));
        seen.lock().unwrap().push((path.clone(), lines.map(String::from).collect()));
        let (status, kind, body) = match path.as_str() {
            "/" => ("200 OK", "text/html", format!("<!DOCTYPE html><title>start</title><script>{ASK}
                (async () => {{
                    await ask('/p-');
                    navigator.sendBeacon('/p-beacon', 'a');
                    const w = new Worker('/w.js');
                    await new Promise(done => w.onmessage = done);
                    document.title = 'asked';
                }})()</script>")),
            "/w.js" => ("200 OK", "text/javascript", format!("{ASK} ask('/w-').then(() => postMessage(0))")),
            p if p.ends_with("events") => ("204 No Content", "text/plain", String::new()),
            _ => ("200 OK", "text/plain", String::new()),
        };
        write!(s, "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\r\n{body}", body.len()).ok()?;
    }
}

/// Съёмка Chrome for Testing 157 (Linux) `ncx/fhc`: `post-body`, `post-ct`, `post-CT`, `xhr-post`, `xhr-post-ct`; `Accept` —
/// `event_source.cc:153`, имя у `sendBeacon` — `http_names::kContentType`, оба по исходнику. Порядок имён воркера —
/// съёмка в `net`, `session_order::worker_requests_order`.
#[test]
fn names_on_the_wire_are_those_of_chrome() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = l.local_addr().unwrap();
    let seen = Seen::default();
    let to = seen.clone();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let to = to.clone();
            std::thread::spawn(move || serve(s, &to));
        }
    });
    let out = Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", "1")
        .env_remove("UNTRA_PROFILE")
        .args(["run", &format!("http://{host}/"), "--profile", PROFILE, "--allow-private", "--idle-ms", "1500", "--eval", "document.title"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success() && said.contains("asked"), "{said}");
    let seen = seen.lock().unwrap();
    let typed = "Content-Type: text/plain;charset=UTF-8";
    let common = [
        ("body", typed),
        ("lower", "content-type: text/plain"),
        ("upper", "CONTENT-TYPE: text/plain"),
        ("xhr", typed),
        ("xhr-lower", "content-type: text/plain"),
        ("events", "Accept: text/event-stream"),
    ];
    let of = |at: &'static str| common.iter().map(move |(p, want)| (format!("/{at}-{p}"), *want));
    for (path, want) in of("p").chain(of("w")).chain([("/p-beacon".to_string(), typed)]) {
        let got: Vec<&Vec<String>> = seen.iter().filter(|(p, _)| *p == path).map(|(_, names)| names).collect();
        assert_eq!(got, [&vec![want.to_string()]], "{path}");
    }
}
