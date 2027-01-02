//! `Network.eventSourceMessageReceived` и тип ресурса `EventSource` на странице потока и процесса движка. Ожидания — по
//! исходнику Chromium 157: поля и тип — `inspector_network_agent.cc:1897`, `dataReceived` куска раньше его событий —
//! `resource_loader.cc:1041` и `:1054`, исход — после них.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::cdp_net_bodies::Tab;

const ENDED: &str = "retry: 600000\nid: 1\ndata: x\n\nevent: tick\ndata: y\n\n";

/// Куски `/parts`: каждый — целое событие своей длины.
const PARTS: [&str; 3] = ["data: 1\n\n", "data: 22\n\n", "data: 333\n\n"];
/// Страница занята: куски ждут её.
const BUSY: &str = "const t = performance.now(); while (performance.now() - t < 700);";
/// Страница, не отпуская цикл, велит серверу послать куски `/held` и `/first` и ждёт, пока они уйдут.
const GO: &str = "const x = new XMLHttpRequest(); x.open('GET', '/go', false); x.send();";
/// Событий в `/many`.
const MANY: usize = 5000;

/// `/sse` шлёт два события и держит поток, `/end` — два события и конец; `/retry` кончает поток и ждёт повтора, которому
/// возвращает его `Last-Event-ID`; `/parts` — куски с паузами, `/held` и `/first` шлют их по запросу `/go` (`/first` — первый сразу) и держат поток, `/cut` обрывает тело раньше
/// обещанной длины; `/404` и `/plain` — не поток событий, тело не кончено (конец сети до отмены дал бы другой исход); `/many` — длинный поток; прочее — страница.
fn server() -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let go = Arc::new([Barrier::new(2), Barrier::new(2)]);
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let go = go.clone();
            std::thread::spawn(move || serve(s, &go));
        }
    });
    base
}

fn serve(mut s: TcpStream, [asked, sent]: &[Barrier; 2]) {
    let (mut head, mut b) = (Vec::new(), [0u8; 1]);
    while !head.ends_with(b"\r\n\r\n") {
        match s.read(&mut b) {
            Ok(0) | Err(_) => return,
            Ok(_) => head.push(b[0]),
        }
    }
    let head = String::from_utf8_lossy(&head);
    let stream = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
    match head.split(' ').nth(1) {
        Some("/sse") => {
            let _ = s.write_all(format!("{stream}data: hi\n\n").as_bytes());
            let _ = s.write_all("event: tick\nid: 7\ndata: а\ndata: б\n\n".as_bytes());
            let _ = s.read(&mut b);
        }
        Some("/end") => {
            let _ = s.write_all(format!("{stream}{ENDED}").as_bytes());
        }
        Some("/retry") => {
            let last = head.lines().find_map(|l| l.split_once(": ").filter(|h| h.0.eq_ignore_ascii_case("last-event-id"))).map(|h| h.1);
            let _ = match last {
                None => s.write_all(format!("{stream}retry: 1\nid: 5\ndata: a\n\n").as_bytes()),
                Some(id) => s.write_all(format!("{stream}data: {id}\n\n").as_bytes()).and_then(|()| s.read(&mut b).map(drop)),
            };
        }
        Some(path @ ("/parts" | "/cut")) => {
            let length = if path == "/cut" { "Content-Length: 1000\r\n" } else { "" };
            let _ = s.write_all(stream.replacen("Connection", &format!("{length}Connection"), 1).as_bytes());
            for part in PARTS {
                std::thread::sleep(Duration::from_millis(100));
                let _ = s.write_all(part.as_bytes());
            }
        }
        Some(path @ ("/held" | "/first")) => {
            let (now, later) = PARTS.split_at(usize::from(path == "/first"));
            let _ = s.write_all(format!("{stream}{}", now.concat()).as_bytes());
            asked.wait();
            let _ = s.write_all(later.concat().as_bytes());
            sent.wait();
            let _ = s.read(&mut b);
        }
        Some("/go") => {
            asked.wait();
            sent.wait();
            let _ = s.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n");
        }
        Some(path @ ("/404" | "/plain")) => {
            let (status, kind) = if path == "/404" { ("404 Not Found", "text/event-stream") } else { ("200 OK", "text/plain") };
            let _ = s.write_all(format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nConnection: close\r\n\r\n{ENDED}").as_bytes());
            let _ = s.read(&mut b);
        }
        Some("/many") => {
            let _ = s.write_all(format!("{stream}retry: 600000\n\n").as_bytes());
            (0..MANY).for_each(|i| drop(s.write_all(format!("data: {i}\n\n").as_bytes())));
        }
        Some("/w.js") => {
            let w = "const es = new EventSource('/sse'); es.addEventListener('tick', () => es.close());";
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{w}", w.len());
        }
        _ => {
            let page = "<!DOCTYPE html><title>n</title>";
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}", page.len());
        }
    }
}

/// События запроса `path` по порядку до исхода `end`, без `ExtraInfo`.
fn stream(t: &mut Tab, path: &str, url: &str, end: &str) -> Vec<(String, Value)> {
    t.eval(&format!("globalThis.es = new EventSource('{path}'); es.addEventListener('tick', () => {{ if ('{path}' === '/sse') es.close(); }}); 0"));
    of_request(t, url, end, &Value::Null)
}

/// То же об уже начатом запросе `url`, чей номер не `but`.
fn of_request(t: &mut Tab, url: &str, end: &str, but: &Value) -> Vec<(String, Value)> {
    let id = t.wait("Network.requestWillBeSent", |p| p["request"]["url"] == url && p["requestId"] != *but)["requestId"].clone();
    t.wait(end, |p| p["requestId"] == id);
    // Ответ команды идёт после всего, что о запросе уже известно: повторы попали бы сюда же.
    t.eval("0");
    let of = t.events.iter().filter(|e| e["params"]["requestId"] == id);
    of.map(|e| (e["method"].as_str().unwrap().to_string(), e["params"].clone())).filter(|(m, _)| !m.ends_with("ExtraInfo")).collect()
}

fn messages(evs: &[(String, Value)]) -> Vec<(&str, &str, &str)> {
    let of = evs.iter().filter(|(m, _)| m == "Network.eventSourceMessageReceived");
    of.map(|(_, p)| (p["eventName"].as_str().unwrap(), p["eventId"].as_str().unwrap(), p["data"].as_str().unwrap())).collect()
}

fn check(evs: &[(String, Value)], end: &str) {
    let names: Vec<&str> = evs.iter().map(|(m, _)| m.as_str()).collect();
    let at = |m: &str| names.iter().position(|n| *n == m).unwrap_or_else(|| panic!("нет {m}: {names:?}"));
    assert_eq!((at("Network.requestWillBeSent"), at("Network.responseReceived"), at("Network.dataReceived")), (0, 1, 2), "{names:?}");
    assert_eq!(at("Network.eventSourceMessageReceived"), 3, "{names:?}");
    assert_eq!(at(end), names.len() - 1, "{names:?}");
    for i in [0, 1] {
        assert_eq!(evs[i].1["type"], "EventSource", "{}", evs[i].1);
    }
    assert_eq!(evs[0].1["request"]["headers"]["Accept"], "text/event-stream", "{}", evs[0].1);
    assert_eq!(evs[0].1["initiator"]["type"], "script");
    let times: Vec<f64> = evs.iter().map(|(_, p)| p["timestamp"].as_f64().unwrap()).collect();
    assert!(times.is_sorted(), "{times:?}");
}

/// Поток `/parts`. Сколько `dataReceived` — зависит от чтения: ждавшее Chrome 157 отдаёт одним куском (съёмка: 30 байт у занятой
/// страницы, 9, 10 и 11 у свободной). Неизменно: событие — после своих байтов, следующий кусок — после всех событий прежних,
/// каждое событие один раз, сумма — всё тело.
fn in_turns(evs: &[(String, Value)]) {
    let (mut got, mut told, mut ends) = (0, 0, Vec::new());
    for p in PARTS {
        ends.push(ends.last().unwrap_or(&0) + p.len() as u64);
    }
    for (m, p) in evs {
        match m.as_str() {
            "Network.dataReceived" => {
                assert_eq!(told, ends.iter().filter(|e| **e <= got).count(), "{evs:?}");
                got += p["dataLength"].as_u64().unwrap();
            }
            "Network.eventSourceMessageReceived" => {
                assert!(ends.get(told).is_some_and(|e| *e <= got), "{evs:?}");
                told += 1;
            }
            _ => {}
        }
    }
    assert_eq!(messages(evs), [("message", "", "1"), ("message", "", "22"), ("message", "", "333")], "{evs:?}");
    assert_eq!(Some(&got), ends.last(), "{evs:?}");
}

fn events_of_stream(engine: &str) {
    let base = server();
    let mut t = Tab::at(engine, &[], &base);
    t.navigate("/page");

    let closed = stream(&mut t, "/sse", &format!("{base}/sse"), "Network.loadingFailed");
    check(&closed, "Network.loadingFailed");
    assert_eq!(messages(&closed), [("message", "", "hi"), ("tick", "7", "а\nб")]);
    let end = &closed.last().unwrap().1;
    assert_eq!((&end["type"], &end["errorText"], &end["canceled"]), (&json!("EventSource"), &json!("net::ERR_ABORTED"), &json!(true)));

    // Сервер кончил поток сразу за событиями: исход не обгоняет их.
    let ended = stream(&mut t, "/end", &format!("{base}/end"), "Network.loadingFinished");
    check(&ended, "Network.loadingFinished");
    assert_eq!(messages(&ended), [("message", "1", "x"), ("tick", "1", "y")]);
    let got: u64 = ended.iter().filter(|(m, _)| m == "Network.dataReceived").map(|(_, p)| p["dataLength"].as_u64().unwrap()).sum();
    assert_eq!(got, ENDED.len() as u64);

    // Поток кончился — подключение заново: свой запрос после исхода прежнего, с последним `id` на проводе.
    t.eval("es.close(); es = new EventSource('/retry'); es.onmessage = e => { if (e.data === '5') es.close(); }; 0");
    let url = format!("{base}/retry");
    let first = of_request(&mut t, &url, "Network.loadingFinished", &Value::Null);
    let second = of_request(&mut t, &url, "Network.loadingFailed", &first[0].1["requestId"]);
    check(&first, "Network.loadingFinished");
    assert_eq!((messages(&first), messages(&second)), (vec![("message", "5", "a")], vec![("message", "5", "5")]));
    assert_eq!((&second[0].1["type"], &second[1].1["type"]), (&json!("EventSource"), &json!("EventSource")));
    assert!(first.last().unwrap().1["timestamp"].as_f64() <= second[0].1["timestamp"].as_f64(), "{first:?} {second:?}");

    // Занятая страница получает куски позже, чем они пришли из сети.
    for open in [BUSY, ""] {
        t.events.clear();
        t.eval(&format!("es = new EventSource('/parts'); es.onopen = () => {{ {open} }}; es.onerror = () => es.close(); 0"));
        in_turns(&of_request(&mut t, &format!("{base}/parts"), "Network.loadingFinished", &Value::Null));
    }

    // `EventSource` воркера — в той же вкладке, с тем же типом и событиями.
    t.events.clear();
    t.eval("globalThis.w = new Worker('/w.js'); 0");
    let worker = of_request(&mut t, &format!("{base}/sse"), "Network.loadingFailed", &Value::Null);
    assert_eq!((&worker[0].1["type"], &worker[1].1["type"]), (&json!("EventSource"), &json!("EventSource")));
    assert_eq!(messages(&worker), [("message", "", "hi"), ("tick", "7", "а\nб")]);

    // Длинный поток: каждое событие — один раз и по порядку.
    let at = Instant::now();
    t.eval("es = new EventSource('/many'); es.onerror = () => es.close(); 0");
    let many = of_request(&mut t, &format!("{base}/many"), "Network.loadingFinished", &Value::Null);
    eprintln!("{engine}: {MANY} событий за {:?}", at.elapsed());
    assert!(messages(&many).iter().map(|m| m.2.parse::<usize>().unwrap()).eq(0..MANY));
}

/// Куски, ждавшие страницу при `close()`, сообщаются до исхода, но событий не дают; при обрыве сервером доходят и события
/// (съёмка Chrome 157).
fn unread_parts(engine: &str) {
    let base = server();
    let mut t = Tab::at(engine, &[], &base);
    t.navigate("/page");
    let mut run = |path: &str, handlers: &str| {
        t.events.clear();
        t.eval(&format!("globalThis.es = new EventSource('{path}'); {handlers}; 0"));
        of_request(&mut t, &format!("{base}{path}"), "Network.loadingFailed", &Value::Null)
    };
    let bytes = |evs: &[(String, Value)]| evs.iter().filter(|(m, _)| m == "Network.dataReceived").map(|(_, p)| p["dataLength"].as_u64().unwrap()).collect::<Vec<_>>();
    let failed = |evs: &[(String, Value)]| (evs.last().unwrap().1["errorText"].as_str().unwrap().to_string(), evs.last().unwrap().1["canceled"] == true);
    let all = PARTS.concat().len() as u64;
    let aborted = ("net::ERR_ABORTED".to_string(), true);

    let evs = run("/held", &format!("es.onopen = () => {{ {GO} {BUSY} es.close(); }}"));
    assert_eq!((bytes(&evs).iter().sum::<u64>(), messages(&evs), failed(&evs)), (all, vec![], aborted.clone()), "{evs:?}");
    let evs = run("/first", &format!("es.onmessage = () => {{ {GO} {BUSY} es.close(); }}"));
    assert_eq!((bytes(&evs).iter().sum::<u64>(), messages(&evs), failed(&evs)), (all, vec![("message", "", "1")], aborted.clone()), "{evs:?}");
    assert_eq!(bytes(&evs)[0], PARTS[0].len() as u64, "{evs:?}");

    for open in [BUSY, ""] {
        let evs = run("/cut", &format!("es.onopen = () => {{ {open} }}; es.onerror = () => es.close()"));
        in_turns(&evs);
        assert_eq!(failed(&evs), ("net::ERR_CONTENT_LENGTH_MISMATCH".to_string(), false), "{evs:?}");
    }
    rejected(&run("/404", ""));
}

/// Ответ отвергнут: отмена без событий. Тело сообщается, если пришло вместе с заголовками.
fn rejected(evs: &[(String, Value)]) {
    assert!(messages(evs).is_empty(), "{evs:?}");
    let end = &evs.last().unwrap().1;
    assert_eq!((&end["errorText"], &end["canceled"]), (&json!("net::ERR_ABORTED"), &json!(true)), "{evs:?}");
    let data: Vec<&Value> = evs.iter().filter(|(m, _)| m == "Network.dataReceived").map(|(_, p)| &p["dataLength"]).collect();
    assert!(data.is_empty() || data == [&json!(ENDED.len())], "{evs:?}");
}

/// Известное расхождение, не эталон (долг в `SPEC.md`, `cdpnet.rs`): `text/plain` без конца тела Chrome 157 держит до определения типа
/// и после `requestWillBeSent` молчит, у нас — ответ и отмена. Кто закроет долг, меняет этот тест.
fn open_plain_text(engine: &str) {
    let base = server();
    let mut t = Tab::at(engine, &[], &base);
    t.navigate("/page");
    rejected(&stream(&mut t, "/plain", &format!("{base}/plain"), "Network.loadingFailed"));
}

/// На паузе `Fetch` тип у `EventSource` — `XHR`: браузер знает о запросе только `kXhr` (`request_conversion.cc:153`).
#[test]
fn paused_event_source_is_xhr() {
    let base = server();
    let mut t = Tab::at("thread", &[], &base);
    t.navigate("/page");
    t.ok("Fetch.enable", json!({"patterns": [{"resourceType": "EventSource"}]}));
    t.eval("globalThis.es = new EventSource('/sse'); 0");
    let sent = t.wait("Network.requestWillBeSent", |p| p["request"]["url"] == format!("{base}/sse"));
    let paused = t.wait("Fetch.requestPaused", |_| true);
    assert_eq!((&sent["type"], &paused["resourceType"]), (&json!("EventSource"), &json!("XHR")));
    assert_eq!(paused["networkId"], sent["requestId"]);
    t.ok("Fetch.continueRequest", json!({"requestId": paused["requestId"]}));
    t.wait("Network.eventSourceMessageReceived", |p| p["eventName"] == "tick");
}

#[test]
fn event_source_messages_thread() {
    events_of_stream("thread");
}

#[test]
fn event_source_unread_parts_thread() {
    unread_parts("thread");
}

#[test]
fn event_source_open_plain_text_differs_thread() {
    open_plain_text("thread");
}

#[cfg(unix)]
#[test]
fn event_source_open_plain_text_differs_process() {
    open_plain_text("process");
}

#[cfg(unix)]
#[test]
fn event_source_unread_parts_process() {
    unread_parts("process");
}

#[cfg(unix)]
#[test]
fn event_source_messages_process() {
    events_of_stream("process");
}
