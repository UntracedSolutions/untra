//! Перезапуск навигации по `Critical-CH` в сборе: отброшенный ответ сервер отдал, и он виден в `Network.*`.
//! Норма событий CDP — съёмка Chrome for Testing 157 (Linux) на тех же ответах.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;

use serde_json::{Value, json};

use crate::cdp_net_bodies::Tab;

/// `/a` → `/b`, у `/b` — `Critical-CH`; `/ra` → `/rb`, `Critical-CH` у самого перенаправления.
fn server() -> String {
    const CRITICAL: &str = "Accept-CH: sec-ch-ua-model\r\nCritical-CH: sec-ch-ua-model\r\n";
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || {
        for s in l.incoming() {
            let mut s = s.unwrap();
            std::thread::spawn(move || {
                let lines: Vec<String> = BufReader::new(&s).lines().map_while(Result::ok).take_while(|l| !l.is_empty()).collect();
                let path = lines.first().and_then(|l| l.split(' ').nth(1)).unwrap_or("").to_string();
                let (status, more) = match path.as_str() {
                    "/a" => ("302 Found", "Location: /b\r\n".to_string()),
                    "/ra" => ("302 Found", format!("Location: /rb\r\n{CRITICAL}")),
                    "/b" => ("200 OK", CRITICAL.to_string()),
                    "/rb" => ("200 OK", String::new()),
                    _ => ("404 Not Found", String::new()),
                };
                let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Type: text/html\r\n{more}Content-Length: 15\r\nConnection: close\r\n\r\n<!DOCTYPE html>");
            });
        }
    });
    base
}

/// Событие с адресом: путь, ответ прошлого шага (путь, статус) и признак `ExtraInfo` этого ответа.
type Step = (&'static str, Option<(&'static str, u16)>, bool);

fn events(engine: &str, path: &str, steps: &[Step], extra: &[u16]) {
    let base = server();
    let mut t = Tab::at(engine, &[], &base);
    t.navigate(path);
    let (sent, response, _) = t.request(path);
    let id = &sent[0]["requestId"];
    let of = |m: &str| -> Vec<Value> { t.events.iter().filter(|e| e["method"] == m && e["params"]["requestId"] == *id).map(|e| e["params"].clone()).collect() };
    let seen: Vec<_> = sent
        .iter()
        .map(|p| {
            let r = p.get("redirectResponse").map(|r| (r["url"].clone(), r["status"].clone()));
            (p["request"]["url"].clone(), r, p["redirectHasExtraInfo"].clone(), p["documentURL"].clone(), p["loaderId"].clone())
        })
        .collect();
    let url = |p: &str| json!(format!("{base}{p}"));
    let want: Vec<_> = steps.iter().map(|(p, r, x)| (url(p), r.map(|(p, s)| (url(p), json!(s))), json!(x), url(p), sent[0]["loaderId"].clone())).collect();
    assert_eq!(seen, want, "{path}");
    assert_eq!((&response["response"]["url"], &response["hasExtraInfo"]), (&url(steps.last().unwrap().0), &json!(false)), "{path}");
    let answered: Vec<Value> = of("Network.responseReceivedExtraInfo").iter().map(|p| p["statusCode"].clone()).collect();
    assert_eq!((answered, of("Network.requestWillBeSentExtraInfo").len()), (extra.iter().map(|s| json!(s)).collect(), extra.len()), "{path}");
    let times: Vec<f64> = sent.iter().map(|p| p["timestamp"].as_f64().unwrap()).collect();
    assert!(times.is_sorted(), "{times:?}");

    let (from, internal) = sent.iter().find_map(|p| p.get("redirectResponse").filter(|r| r["status"] == 307).map(|r| (r["url"].clone(), r))).unwrap();
    let head = format!("HTTP/1.1 307 Internal Redirect\nLocation: {base}{path}").len();
    let whole = json!({"url": from, "status": 307, "statusText": "Internal Redirect", "headers": {"Location": url(path)}, "mimeType": "", "charset": "",
        "connectionReused": false, "connectionId": 0, "remoteIPAddress": "", "remotePort": 0, "fromDiskCache": false, "encodedDataLength": head,
        "protocol": "http/1.1", "securityState": "secure"});
    assert_eq!(*internal, whole);
}

fn cdp(engine: &str) {
    events(engine, "/a", &[("/a", None, false), ("/b", Some(("/a", 302)), true), ("/a", Some(("/b", 307)), false), ("/b", Some(("/a", 302)), false)], &[302, 200]);
    events(engine, "/b", &[("/b", None, false), ("/b", Some(("/b", 307)), false)], &[200]);
    events(engine, "/ra", &[("/ra", None, false), ("/ra", Some(("/ra", 307)), false), ("/rb", Some(("/ra", 302)), false)], &[302]);
}

#[test]
fn cdp_thread() {
    cdp("thread");
}

#[test]
fn cdp_process() {
    cdp("process");
}
