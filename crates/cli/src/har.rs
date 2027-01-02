//! `--har`: HTTP Archive 1.2. Записи уходят во временный файл рядом по мере завершения запросов, на выходе он получает конец и
//! имя: по указанному пути лежит только целый архив.

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use untra_page::{Body, NetRecord, WsFrame};

use crate::capture::unread_download;
use crate::collect::{content_json, direction, error, headers_json, initiator_json, post_json, private_new, put_data, timings_json};
use crate::when::iso;

pub(crate) struct Har {
    path: PathBuf,
    part: PathBuf,
    out: BufWriter<File>,
    entries: u64,
    /// Страница — документ сеанса.
    pages: Vec<((u64, u64), Value)>,
    /// Запись не удалась: архив не целый и имени не получит.
    broken: bool,
}

impl Drop for Har {
    fn drop(&mut self) {
        // После переименования файла с таким именем нет.
        let _ = std::fs::remove_file(&self.part);
    }
}

/// Новый временный файл рядом с `path`: имя — с номером процесса, занятые пропускаются.
fn part_file(path: &Path) -> Result<(PathBuf, File), String> {
    for n in 0u32.. {
        let mut name = path.as_os_str().to_owned();
        name.push(format!(".{}-{n}.part", std::process::id()));
        let part = PathBuf::from(name);
        match private_new(&part) {
            Ok(f) => return Ok((part, f)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("{}: {e}", part.display())),
        }
    }
    Err(format!("{}: no free name for a temporary file", path.display()))
}

impl Har {
    pub fn create(path: &Path) -> Result<Har, String> {
        if path.is_dir() {
            return Err(format!("{}: a file name is required, this is a directory", path.display()));
        }
        let (part, file) = part_file(path)?;
        let mut h = Har { path: path.to_path_buf(), part, out: BufWriter::new(file), entries: 0, pages: Vec::new(), broken: false };
        let creator = json!({"name": "Untra", "version": env!("CARGO_PKG_VERSION")});
        write!(h.out, "{{\"log\":{{\"version\":\"1.2\",\"creator\":{creator},\"entries\":[").map_err(|e| format!("{}: {e}", h.part.display()))?;
        Ok(h)
    }

    /// Временный файл архива.
    pub fn part(&self) -> &Path {
        &self.part
    }

    pub fn entry(&mut self, r: &NetRecord, session: u64, bodies: bool, frames: &[(u64, WsFrame)]) -> io::Result<()> {
        let key = (session, r.document);
        let own = r.resource_type == "document" && r.source == untra_page::NetSource::Page;
        let known = self.pages.iter_mut().find(|p| p.0 == key);
        // Записи приходят по концу запроса: документ бывает не первым, а у перенаправленного их несколько.
        if let Some((_, page)) = known {
            if own {
                page["title"] = json!(r.url);
            }
            if iso(r.started).as_str() < page["startedDateTime"].as_str().unwrap_or_default() {
                page["startedDateTime"] = json!(iso(r.started));
            }
        } else {
            self.pages.push((key, json!({"id": page_id(session, r.document), "title": r.url, "startedDateTime": iso(r.started), "pageTimings": {}})));
        }
        let done = write!(self.out, "{}\n{}", if self.entries == 0 { "" } else { "," }, entry_json(r, session, bodies, frames));
        self.broken |= done.is_err();
        self.entries += 1;
        done
    }

    /// `lost` — запросов, которых в архиве нет: журнал вытеснил их раньше записи. После неудавшейся записи файла под своим
    /// именем не будет; ошибку уже вернул [`Har::entry`].
    pub fn finish(mut self, lost: u64) -> io::Result<()> {
        if self.broken {
            return Ok(());
        }
        let pages: Value = self.pages.iter().map(|p| p.1.clone()).collect();
        let comment = match lost {
            0 => String::new(),
            n => format!(",\"comment\":{}", json!(format!("{n} requests are missing: they were dropped from the network journal before they were written"))),
        };
        write!(self.out, "\n],\"pages\":{pages}{comment}}}}}\n")?;
        self.out.flush()?;
        std::fs::rename(&self.part, &self.path)
    }
}

fn page_id(session: u64, document: u64) -> String {
    format!("page_{session}_{document}")
}

fn cookie(pair: &str) -> Value {
    let (name, value) = pair.split_once('=').unwrap_or(("", pair));
    json!({"name": name.trim(), "value": value.trim()})
}

fn request_cookies(r: &NetRecord) -> Value {
    let all = r.request_headers.iter().filter(|(n, _)| n.eq_ignore_ascii_case("cookie"));
    all.flat_map(|(_, v)| v.split(';')).filter(|p| !p.trim().is_empty()).map(cookie).collect()
}

fn response_cookies(headers: &[(String, String)]) -> Value {
    let set = headers.iter().filter(|(n, _)| n.eq_ignore_ascii_case("set-cookie"));
    set.map(|(_, v)| {
        let mut parts = v.split(';');
        let mut c = cookie(parts.next().unwrap_or(""));
        (c["httpOnly"], c["secure"]) = (json!(false), json!(false));
        for a in parts {
            let (name, value) = a.split_once('=').unwrap_or((a, ""));
            match name.trim().to_ascii_lowercase().as_str() {
                "path" => c["path"] = json!(value.trim()),
                "domain" => c["domain"] = json!(value.trim()),
                "httponly" => c["httpOnly"] = json!(true),
                "secure" => c["secure"] = json!(true),
                _ => {}
            }
        }
        c
    })
    .collect()
}

/// Этапы HAR 1.2: `-1` разрешён только `blocked`, `dns`, `connect`, `ssl`; незамеренные `send`, `wait`, `receive` — `0`
/// и перечислены в `comment`.
fn timings(t: &untra_page::NetTimings) -> Value {
    let mut v = timings_json(t);
    let missing: Vec<_> = [("send", t.send), ("wait", t.wait), ("receive", t.receive)].into_iter().filter(|x| x.1.is_none()).map(|x| x.0).collect();
    for name in &missing {
        v[*name] = json!(0);
    }
    if !missing.is_empty() {
        v["comment"] = json!(format!("not measured: {}", missing.join(", ")));
    }
    v
}

/// Поля вне HAR 1.2 начинаются с подчёркивания.
fn own(mut v: Value, names: &[&str]) -> Value {
    for name in names {
        if let Some(x) = v.as_object_mut().and_then(|o| o.remove(*name)) {
            v[format!("_{name}")] = x;
        }
    }
    v
}

/// Имя типа, как в архиве DevTools (`ResourceType.name()`): строчными, неизвестное им — `other`.
fn devtools_type(t: &str) -> &str {
    match t {
        "document" | "stylesheet" | "image" | "media" | "font" | "script" | "texttrack" | "xhr" | "fetch" | "eventsource" | "websocket" | "manifest" | "ping" | "preflight" => t,
        _ => "other",
    }
}

pub(crate) fn entry_json(r: &NetRecord, session: u64, bodies: bool, frames: &[(u64, WsFrame)]) -> Value {
    let version = r.protocol.as_deref().unwrap_or("");
    let cut = crate::collect::cut_url(&r.url);
    let query: Value = untra_page::Url::parse(&r.url).ok().filter(|_| cut.is_none()).map(|u| u.query_pairs().map(|(k, v)| json!({"name": k, "value": v})).collect()).unwrap_or_else(|| json!([]));
    let mut request = json!({
        "method": r.method,
        "url": r.url,
        "httpVersion": version,
        "cookies": request_cookies(r),
        "headers": headers_json(&r.request_headers),
        "queryString": query,
        "headersSize": -1,
        "bodySize": if r.request_body == Body::None { json!(0) } else { json!(-1) },
    });
    if let Some(n) = cut {
        request["_urlSize"] = json!(n);
        request["comment"] = json!(format!("the URL is cut: it is {n} bytes, its content is the response body"));
    }
    if let Some(p) = post_json(r, bodies, true) {
        if let Some(n) = p["size"].as_u64() {
            request["bodySize"] = json!(n);
        }
        request["postData"] = own(p, &["size", "truncated"]);
    }
    // Ответ в HAR обязателен: у запроса без ответа — пустой, со статусом 0.
    let none = untra_page::NetReply::default();
    let a = r.response.as_ref().unwrap_or(&none);
    let mut content = content_json(r, &a.headers, bodies && r.response.is_some(), true);
    if content["truncated"] == true && content.get("comment").is_none() {
        content["comment"] = json!("the body is incomplete");
    }
    if let Some(why) = unread_download(r) {
        // Число HAR требует; неизвестное — как у `bodySize`.
        (content["size"], content["comment"]) = (json!(-1), json!(why));
    }
    content = own(content, &["truncated"]);
    let location = crate::cdpnet::header(&a.headers, "location").filter(|_| (300..400).contains(&a.status)).unwrap_or("");
    let mut e = json!({
        "pageref": page_id(session, r.document),
        "startedDateTime": iso(r.started),
        "time": r.time_ms.unwrap_or(0.0),
        "request": request,
        "response": {
            "status": a.status,
            "statusText": a.status_text,
            "httpVersion": version,
            "cookies": response_cookies(&a.headers),
            "headers": headers_json(&a.headers),
            "content": content,
            "redirectURL": crate::proxy::scrub_header("location", location),
            "headersSize": -1,
            "bodySize": crate::collect::encoded_size(r).map_or(json!(-1), |n| json!(n)),
        },
        "cache": {},
        "timings": timings(&r.timings),
        "_id": r.id,
        "_redirectFrom": r.redirect_from,
        "_resourceType": devtools_type(r.resource_type),
        "_initiator": initiator_json(&r.initiator),
        "_fromCache": r.from_cache,
    });
    if let Some(ip) = r.remote.as_deref().and_then(|a| a.parse::<std::net::SocketAddr>().ok()) {
        e["serverIPAddress"] = json!(ip.ip().to_string());
    }
    if let Some(t) = error(r) {
        e["_error"] = json!(t);
    }
    let list = match r.resource_type {
        "websocket" => "_webSocketMessages",
        "eventsource" => "_eventSourceMessages",
        _ => return e,
    };
    let lost = r.frames.saturating_sub(frames.len() as u64);
    if lost > 0 {
        e["comment"] = json!(format!("{lost} messages are missing: they were dropped from the network journal before they were written"));
    }
    // DevTools знает только сообщения: управляющих кадров (`Close`, RFC 6455, 5.5) в архиве нет.
    e[list] = frames
        .iter()
        .filter(|(_, f)| f.opcode < 8)
        .map(|(_, f)| {
            let time = f.time.duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
            let mut v = json!({"type": direction(f.direction), "time": time, "opcode": f.opcode});
            put_data(&mut v, f, bodies, true);
            v
        })
        .collect();
    e
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::tests::{frame, record};
    use std::sync::Arc;
    use untra_page::NetState;

    #[test]
    fn an_archive_is_whole_and_follows_har_1_2() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.har");
        let mut h = Har::create(&path).unwrap();
        h.entry(&record(), 1, true, &[]).unwrap();
        let ws = NetRecord { id: 4, resource_type: "websocket", ..record() };
        h.entry(&ws, 1, true, &[(0, frame(1, b"hi")), (1, frame(8, &[3, 232]))]).unwrap();
        assert!(!path.exists(), "недописанного архива под своим именем нет");
        h.finish(0).unwrap();
        let v: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let log = &v["log"];
        assert_eq!((&log["version"], &log["creator"]["name"]), (&json!("1.2"), &json!("Untra")));
        assert_eq!((log["pages"].as_array().unwrap().len(), &log["pages"][0]["id"]), (1, &log["entries"][0]["pageref"]));
        let e = &log["entries"][0];
        assert_eq!((&e["_id"], &e["_redirectFrom"], &e["time"], &e["serverIPAddress"]), (&json!(3), &json!(2), &json!(12.5), &json!("::1")));
        let q = &e["request"];
        assert_eq!(q["queryString"], json!([{"name": "q", "value": "1"}, {"name": "r", "value": "a b"}]));
        assert_eq!(q["cookies"], json!([{"name": "a", "value": "1"}, {"name": "b", "value": "x=y"}]));
        assert_eq!((&q["bodySize"], &q["postData"]["text"]), (&json!(7), &json!("{\"n\":1}")));
        let r = &e["response"];
        assert_eq!((&r["status"], &r["bodySize"], &r["content"]["text"], &r["redirectURL"]), (&json!(404), &json!(40), &json!("нет"), &json!("")));
        assert_eq!(r["cookies"][0], json!({"name": "s", "value": "1", "path": "/", "httpOnly": true, "secure": true}));
        assert_eq!(r["cookies"][1]["name"], "t");
        assert_eq!(log["entries"][1]["_webSocketMessages"], json!([{"type": "receive", "time": 0.0, "opcode": 1, "data": "hi"}]));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "временного файла нет");
        // Своё поле — с подчёркиванием.
        assert_eq!((&q["postData"]["_size"], q["postData"].get("size")), (&json!(7), None));
        assert_eq!((&e["_resourceType"], &log["entries"][1]["_resourceType"]), (&json!("fetch"), &json!("websocket")));
        let cut = NetRecord { response_body: Body::Truncated { kept: Arc::new(b"ab".to_vec()), total: 5 }, resource_type: "worker", ..record() };
        let e = entry_json(&cut, 1, true, &[]);
        let c = &e["response"]["content"];
        assert_eq!((&c["_truncated"], c.get("truncated"), &c["comment"], &e["_resourceType"]), (&json!(true), None, &json!("the body is incomplete"), &json!("other")));
    }

    /// Два архива с одним именем пишутся в разные временные файлы, чужой файл с похожим именем цел.
    #[test]
    fn a_part_is_always_a_new_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.har");
        let taken = dir.path().join(format!("a.har.{}-0.part", std::process::id()));
        std::fs::write(&taken, "mine").unwrap();
        let (a, b) = (Har::create(&path).unwrap(), Har::create(&path).unwrap());
        assert!(a.part() != b.part() && a.part() != taken && b.part() != taken);
        drop(a);
        b.finish(0).unwrap();
        let mut left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().path()).collect();
        left.sort();
        assert_eq!((left, std::fs::read(&taken).unwrap()), (vec![path, taken.clone()], b"mine".to_vec()));
    }

    /// Запись не удалась, а потом место нашлось: архив без середины имени не получает, прежний файл цел.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_broken_archive_does_not_get_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.har");
        std::fs::write(&path, "before").unwrap();
        let mut h = Har::create(&path).unwrap();
        h.entry(&record(), 1, true, &[]).unwrap();
        let full = BufWriter::with_capacity(16, File::options().write(true).open("/dev/full").unwrap());
        let good = std::mem::replace(&mut h.out, full);
        assert!(h.entry(&record(), 1, true, &[]).is_err());
        h.out = good;
        h.entry(&record(), 1, true, &[]).unwrap();
        h.finish(0).unwrap();
        assert_eq!((std::fs::read(&path).unwrap(), std::fs::read_dir(dir.path()).unwrap().count()), (b"before".to_vec(), 1));
    }

    /// Страница архива — документ: свой адрес и начало у каждого, сокет и preflight — у своего.
    #[test]
    fn a_page_is_a_document_of_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.har");
        let mut h = Har::create(&path).unwrap();
        let at = |document, resource_type, url: &str, ms| NetRecord { document, resource_type, url: url.into(), started: record().started + std::time::Duration::from_millis(ms), ..record() };
        let all = [
            at(1, "preflight", "https://o/p", 5),
            at(1, "document", "https://h/a", 0),
            at(2, "websocket", "wss://h/ws", 90),
            at(2, "document", "https://h/b", 50),
        ];
        for r in &all {
            h.entry(r, 1, true, &[]).unwrap();
        }
        h.entry(&at(1, "document", "https://z/", 99), 2, true, &[]).unwrap();
        h.finish(0).unwrap();
        let v: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let pages: Vec<_> = v["log"]["pages"].as_array().unwrap().iter().map(|p| (p["title"].as_str().unwrap(), p["startedDateTime"].as_str().unwrap().to_string(), p["id"].clone())).collect();
        assert_eq!(pages.iter().map(|p| p.0).collect::<Vec<_>>(), ["https://h/a", "https://h/b", "https://z/"]);
        assert_eq!((&pages[0].1, &pages[1].1), (&iso(all[1].started), &iso(all[3].started)));
        let refs: Vec<_> = v["log"]["entries"].as_array().unwrap().iter().map(|e| pages.iter().position(|p| p.2 == e["pageref"]).unwrap()).collect();
        assert_eq!(refs, [0, 0, 1, 1, 2]);
    }

    #[test]
    fn a_request_without_an_answer_still_has_a_response() {
        let r = NetRecord { response: None, response_body: Body::None, state: NetState::Cancelled, time_ms: None, ..record() };
        let e = entry_json(&r, 1, true, &[]);
        assert_eq!((&e["response"]["status"], &e["time"], &e["_error"]), (&json!(0), &json!(0.0), &json!("net::ERR_ABORTED")));
        assert!(e["response"]["content"]["text"].is_null());
    }

    #[test]
    fn a_phase_not_measured_is_zero_and_named() {
        let t = untra_page::NetTimings { wait: Some(3.0), ..Default::default() };
        let want = json!({"blocked": -1, "dns": -1, "connect": -1, "ssl": -1, "send": 0, "wait": 3.0, "receive": 0, "comment": "not measured: send, receive"});
        assert_eq!(timings(&t), want);
        assert!(timings(&untra_page::NetTimings { send: Some(0.0), receive: Some(0.0), ..t }).get("comment").is_none());
    }
}
