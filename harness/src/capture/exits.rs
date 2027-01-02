//! Разбор выходов по договору форматов №160: запись `--net-log`, HAR, `--console-log`, ответы MCP.

use crate::winexe::from_program;
use std::path::Path;

use serde_json::Value;

use crate::sites::b64_decode;

use super::check::{Entry, Got, Seen, Size};
use super::truth::{Frame, Headers, kind_name};

fn text(v: &Value, k: &str) -> Got<String> {
    v[k].as_str()
        .map(String::from)
        .ok_or(format!("нет поля {k}"))
}

fn number(v: &Value, k: &str) -> Got<u64> {
    v[k].as_u64().ok_or(format!("нет поля {k}"))
}

/// Размер как записан; можно ли такому быть, решают правила формата (`Rules::no_size`).
fn size(v: &Value, k: &str) -> Size {
    match v.get(k) {
        None => Ok(None),
        Some(n) => n.as_i64().map(Some).ok_or(format!("{k}: {n}")),
    }
}

pub fn headers(v: &Value) -> Got<Headers> {
    let list = v.as_array().ok_or("нет списка заголовков")?;
    list.iter()
        .map(|h| {
            Some((
                h["name"].as_str()?.to_string(),
                h["value"].as_str()?.to_string(),
            ))
        })
        .collect::<Option<_>>()
        .ok_or("заголовок без name или value".into())
}

/// Тело по договору: текст, base64 или файл; усечённое — не тело.
pub fn body(v: &Value, base: &Path) -> Got<Vec<u8>> {
    if !v.is_object() {
        return Err("тела нет в записи".into());
    }
    if v["truncated"] == Value::Bool(true) {
        return Err("усечено".into());
    }
    if let Some(f) = v["file"].as_str() {
        return from_program(base, f).and_then(|p| std::fs::read(p).map_err(|e| format!("файл тела: {e}")));
    }
    match (v["text"].as_str(), v["encoding"].as_str()) {
        (Some(t), Some("base64")) => Ok(b64_decode(t)),
        (Some(t), None) => Ok(t.as_bytes().to_vec()),
        (Some(_), Some(e)) => Err(format!("неизвестная кодировка {e}")),
        (None, _) => Err(format!("нет text, size {}", v["size"])),
    }
}

pub fn frame(v: &Value, socket: bool) -> Got<Frame> {
    let data = text(v, "data")?;
    let kind = match &v["opcode"] {
        _ if !socket => v["event"].as_str().unwrap_or("message").to_string(),
        Value::Number(n) => kind_name(n.as_u64().unwrap_or(0) as u8).to_string(),
        Value::String(s) => s.clone(),
        _ => return Err("кадр без opcode".into()),
    };
    // HAR не помечает base64: там двоичное видно по opcode 2
    let packed = v["encoding"] == "base64" || (v.get("dir").is_none() && kind == "binary");
    let sent = match v["dir"].as_str().or(v["type"].as_str()) {
        Some("send") => true,
        Some("receive") => false,
        _ => return Err("кадр без направления".into()),
    };
    Ok(Frame {
        sent,
        kind,
        data: if packed {
            b64_decode(&data)
        } else {
            data.into_bytes()
        },
    })
}

/// Ответ MCP `network_request` part=all: договор знает одну форму записи — ту же, что у `--net-log`;
/// кадры — в `frames`, в форме строк `websocket` и `eventsource`.
pub fn mcp_record(v: &Value, base: &Path) -> Seen {
    let mut s = record(v, base);
    if let Some(l) = v["frames"].as_array() {
        s.frames = if l.iter().any(|f| f["truncated"] == true) {
            whole_frames(l, &v["framesFile"], base)
        } else {
            l.iter().map(mcp_frame).collect()
        };
    }
    s
}

fn mcp_frame(f: &Value) -> Got<Frame> {
    frame(f, f["type"] != "eventsource")
}

/// Усечённые кадры — целиком из файла, который назвал сам ответ (`framesFile`). Показанное в ответе обязано с ним
/// сходиться: целый кадр равен строке файла, усечённый — её начало, а `size` — её длина.
fn whole_frames(shown: &[Value], file: &Value, base: &Path) -> Got<Vec<Frame>> {
    let file = file
        .as_str()
        .ok_or("кадр усечён, а framesFile в ответе нет")?;
    let src = std::fs::read_to_string(from_program(base, file)?).map_err(|e| format!("framesFile: {e}"))?;
    let lines: Vec<Value> = src
        .lines()
        .map(|l| serde_json::from_str(l).map_err(|e| format!("framesFile не NDJSON: {e}")))
        .collect::<Got<_>>()?;
    if lines.len() != shown.len() {
        return Err(format!("в ответе кадров {}, в framesFile {}", shown.len(), lines.len()));
    }
    let mut out = Vec::new();
    for (i, (part, line)) in shown.iter().zip(&lines).enumerate() {
        let (p, w) = (mcp_frame(part)?, mcp_frame(line)?);
        let same = if part["truncated"] == true {
            (p.sent, &p.kind) == (w.sent, &w.kind)
                && w.data.starts_with(&p.data)
                && p.data.len() < w.data.len()
                && part["size"].as_u64() == Some(w.data.len() as u64)
        } else {
            p == w
        };
        if !same || line["truncated"] == true {
            return Err(format!("кадр {}: ответ расходится с framesFile", i + 1));
        }
        out.push(w);
    }
    Ok(out)
}

/// Запись `type: request` из `--net-log`.
pub fn record(v: &Value, base: &Path) -> Seen {
    let (q, a) = (&v["request"], &v["response"]);
    let mut s = Seen::new(
        v["method"].as_str().unwrap_or(""),
        v["url"].as_str().unwrap_or(""),
        "",
    );
    s.id = v["id"].as_u64();
    s.headers = headers(&q["headers"]);
    s.body = body(&q["postData"], base);
    s.status = a["status"].as_u64().map(|n| n as u16).filter(|n| *n != 0);
    s.resp_headers = headers(&a["headers"]);
    s.resp_body = body(&a["content"], base);
    s.frames = Err("кадров нет".into());
    s.error = v["error"].as_str().map(String::from);
    s.encoded = Some(size(v, "encodedSize"));
    s.decoded = Some(size(v, "decodedSize"));
    s.from = Some(if v.get("redirectFrom").is_some() {
        Ok(v["redirectFrom"].as_u64())
    } else {
        Err("нет поля redirectFrom".into())
    });
    s
}

pub struct NetLog {
    pub seen: Vec<Seen>,
    /// Строки, которые договору не отвечают.
    pub bad: Vec<String>,
}

pub fn net_log(src: &str, base: &Path) -> NetLog {
    let mut out = NetLog {
        seen: Vec::new(),
        bad: Vec::new(),
    };
    let mut frames: Vec<(u64, Got<Frame>)> = Vec::new();
    for (i, l) in src.lines().enumerate().filter(|x| !x.1.trim().is_empty()) {
        let v: Value = serde_json::from_str(l).unwrap_or(Value::Null);
        match (v["type"].as_str(), v["id"].as_u64()) {
            (Some("request"), Some(_)) => out.seen.push(record(&v, base)),
            (Some(t @ ("websocket" | "eventsource")), Some(id)) => {
                frames.push((id, frame(&v, t == "websocket")))
            }
            _ => out
                .bad
                .push(format!("строка {}: не запись договора", i + 1)),
        }
    }
    for (id, f) in frames {
        match (out.seen.iter_mut().find(|s| s.id == Some(id)), f) {
            (Some(s), Ok(f)) => match &mut s.frames {
                Ok(v) => v.push(f),
                e => *e = Ok(vec![f]),
            },
            (Some(s), Err(e)) => out.bad.push(format!("кадр запроса {}: {e}", s.url)),
            (None, _) => out.bad.push(format!("кадр неизвестного запроса {id}")),
        }
    }
    let ids: Vec<u64> = out.seen.iter().filter_map(|s| s.id).collect();
    let mut uniq = ids.clone();
    uniq.sort_unstable();
    uniq.dedup();
    if uniq.len() != ids.len() || uniq.first() != Some(&1) {
        out.bad.push("номера записей не с 1 или повторяются".into());
    }
    out
}

pub fn har(src: &str, base: &Path) -> Got<Vec<Seen>> {
    let v: Value = serde_json::from_str(src).map_err(|e| format!("HAR не JSON: {e}"))?;
    let list = v["log"]["entries"]
        .as_array()
        .ok_or("в HAR нет log.entries")?;
    Ok(list
        .iter()
        .map(|e| {
            let (q, a) = (&e["request"], &e["response"]);
            let mut s = Seen::new(
                q["method"].as_str().unwrap_or(""),
                q["url"].as_str().unwrap_or(""),
                "",
            );
            s.id = e["_id"].as_u64();
            s.headers = headers(&q["headers"]);
            s.body = body(&q["postData"], base);
            s.status = a["status"].as_u64().map(|n| n as u16).filter(|n| *n != 0);
            s.resp_headers = headers(&a["headers"]);
            s.resp_body = body(&a["content"], base);
            s.error = [e, a]
                .iter()
                .find_map(|x| x["_error"].as_str())
                .map(String::from);
            s.encoded = Some(size(a, "bodySize"));
            s.decoded = Some(size(&a["content"], "size"));
            let (ws, sse) = (
                e["_webSocketMessages"].as_array(),
                e["_eventSourceMessages"].as_array(),
            );
            s.frames = match (ws, sse) {
                (Some(l), _) => l.iter().map(|f| frame(f, true)).collect(),
                (_, Some(l)) => l.iter().map(|f| frame(f, false)).collect(),
                _ => Err("нет _webSocketMessages и _eventSourceMessages".into()),
            };
            s
        })
        .collect())
}

/// Записи консоли: строка `--console-log` или элемент `messages` у MCP `console_messages`.
pub fn console(v: &Value) -> Entry {
    // старый ответ MCP: только ошибки скриптов, одной строкой
    if let Some(t) = v.as_str() {
        let kind = if t.contains("(in promise)") {
            "unhandledrejection"
        } else {
            "exception"
        };
        let no = || "в записи только текст".to_string();
        return Entry {
            kind: kind.into(),
            text: t.into(),
            url: Err(no()),
            line: Err(no()),
            column: Some(Err(no())),
            stack: Err(no()),
        };
    }
    let kind = match v["type"].as_str() {
        Some(t @ ("exception" | "unhandledrejection")) => t,
        _ => v["level"].as_str().unwrap_or(""),
    };
    Entry {
        kind: kind.into(),
        text: v["text"].as_str().unwrap_or("").into(),
        url: text(v, "url"),
        line: number(v, "line"),
        column: Some(number(v, "column")),
        stack: stack(&v["stack"]),
    }
}

/// Кадры стека: список с `url`, `line`, `column` или текст Chrome — строки «at имя (адрес:строка:столбец)».
fn stack(v: &Value) -> Got<Vec<(String, u64, u64)>> {
    if let Some(l) = v.as_array() {
        return l
            .iter()
            .map(|f| Ok((text(f, "url")?, number(f, "line")?, number(f, "column")?)))
            .collect();
    }
    let t = v.as_str().ok_or("нет поля stack")?;
    t.lines()
        .filter_map(|l| l.trim().strip_prefix("at "))
        .map(|l| {
            let at = l
                .rsplit(['(', ' '])
                .next()
                .unwrap_or(l)
                .trim_end_matches(')');
            let mut p = at.rsplitn(3, ':');
            let mut n = || p.next().and_then(|n| n.parse().ok());
            let (column, line) = (n(), n());
            match (p.next(), line, column) {
                (Some(u), Some(l), Some(c)) => Ok((u.to_string(), l, c)),
                _ => Err(format!("непонятный кадр стека: {l}")),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn line() -> Value {
        json!({"type": "request", "id": 1, "method": "POST", "url": "http://h/a", "redirectFrom": null, "error": null,
            "request": {"headers": [{"name": "Host", "value": "h"}, {"name": "X", "value": "1"}, {"name": "X", "value": "2"}],
                "postData": {"size": 2, "mimeType": "", "text": "AP8=", "encoding": "base64"}},
            "response": {"status": 200, "headers": [], "content": {"size": 4, "mimeType": "text/plain", "text": "да"}},
            "encodedSize": 60, "decodedSize": 4})
    }

    #[test]
    fn net_log_record_and_frames_are_read() {
        let src = format!(
            "{}\n{}\n{}\n",
            line(),
            json!({"type": "websocket", "id": 1, "dir": "send", "opcode": 1, "data": "hi"}),
            json!({"type": "websocket", "id": 1, "dir": "receive", "opcode": 2, "data": "AP8=", "encoding": "base64"})
        );
        let l = net_log(&src, Path::new("/"));
        assert_eq!(l.bad, Vec::<String>::new());
        let s = &l.seen[0];
        assert_eq!(
            (s.body.clone(), s.resp_body.clone()),
            (Ok(vec![0, 255]), Ok("да".as_bytes().to_vec()))
        );
        assert_eq!(s.headers.as_ref().unwrap().len(), 3, "повторы не сливаются");
        assert_eq!(
            (s.from.clone(), s.encoded.clone()),
            (Some(Ok(None)), Some(Ok(Some(60))))
        );
        let f = s.frames.as_ref().unwrap();
        assert_eq!(
            (f[0].sent, f[0].kind.as_str(), f[1].sent, &f[1].data[..]),
            (true, "text", false, &[0u8, 255][..])
        );
    }

    #[test]
    fn truncated_frames_are_read_from_the_named_file() {
        let dir = std::env::temp_dir().join(format!("untra-frames-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = |dir: &str, data: &str| json!({"type": "websocket", "dir": dir, "opcode": 1, "data": data});
        let lines = [f("send", "abcdef"), f("receive", "ok")];
        let write = |l: &[Value]| {
            let s: String = l.iter().map(|v| format!("{v}\n")).collect();
            std::fs::write(dir.join("f.ndjson"), s).unwrap();
        };
        write(&lines);
        let cut = |data: &str, size: u64| {
            let mut v = f("send", data);
            (v["truncated"], v["size"]) = (json!(true), json!(size));
            v
        };
        let read = |frames: Vec<Value>, file: Value| {
            mcp_record(&json!({"frames": frames, "framesFile": file}), &dir).frames
        };
        let named = || json!("f.ndjson");
        let got = read(vec![cut("abc", 6), lines[1].clone()], named()).unwrap();
        assert_eq!(got[0].data, b"abcdef");
        assert_eq!(got.len(), 2);
        assert!(read(vec![cut("abc", 6), lines[1].clone()], Value::Null).is_err());
        assert!(read(vec![cut("abc", 6), lines[1].clone()], json!("none")).is_err());
        assert!(read(vec![cut("abX", 6), lines[1].clone()], named()).is_err());
        assert!(read(vec![cut("abc", 7), lines[1].clone()], named()).is_err());
        assert!(read(vec![cut("abc", 6), f("receive", "no")], named()).is_err());
        assert!(read(vec![cut("abc", 6), f("send", "ok")], named()).is_err());
        assert!(read(vec![cut("abc", 6)], named()).is_err());
        write(&[cut("abcdef", 9), lines[1].clone()]);
        assert!(read(vec![cut("abc", 6), lines[1].clone()], named()).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn mcp_record_is_the_net_log_record_with_frames() {
        let mut v = line();
        v["frames"] = json!([
            {"type": "websocket", "dir": "send", "opcode": 2, "data": "AP8=", "encoding": "base64"},
            {"type": "eventsource", "dir": "receive", "event": "tick", "data": "1"}
        ]);
        let s = mcp_record(&v, Path::new("/"));
        assert_eq!(
            (s.headers.unwrap().len(), s.encoded),
            (3, Some(Ok(Some(60))))
        );
        let f = s.frames.unwrap();
        assert_eq!(
            (f[0].sent, &f[0].data[..], f[1].kind.as_str()),
            (true, &[0u8, 255][..], "tick")
        );
        assert!(mcp_record(&json!({}), Path::new("/")).headers.is_err());
    }

    #[test]
    fn missing_size_differs_from_a_wrong_one() {
        let v = json!({"a": -1, "b": "7", "c": null, "d": 1.5});
        assert_eq!((size(&v, "a"), size(&v, "нет")), (Ok(Some(-1)), Ok(None)));
        for k in ["b", "c", "d"] {
            assert!(size(&v, k).is_err(), "{k}");
        }
    }

    #[test]
    fn broken_net_log_is_named() {
        let bad = |s: &str| net_log(s, Path::new("/")).bad.len();
        assert_eq!(bad("мусор"), 2, "и строка, и нет номеров с 1");
        assert_eq!(bad(&format!("{}\n{}", line(), line())), 1, "номер повторён");
        assert_eq!(
            bad(&format!(
                "{}\n{}",
                line(),
                json!({"type": "websocket", "id": 5, "dir": "send", "opcode": 1, "data": ""})
            )),
            1
        );
    }

    #[test]
    fn incomplete_body_is_not_a_body() {
        let b = |v: Value| body(&v, Path::new("/nonexistent"));
        assert_eq!(
            b(json!({"size": 9, "text": "ab", "truncated": true})),
            Err("усечено".into())
        );
        assert!(
            b(json!({"size": 9, "mimeType": "x"}))
                .unwrap_err()
                .contains("size 9"),
            "без --net-bodies — только размер"
        );
        assert!(
            b(json!({"size": 9, "file": "x"}))
                .unwrap_err()
                .contains("файл тела")
        );
        assert!(b(Value::Null).is_err());
    }

    #[test]
    fn har_entry_is_read() {
        let src = json!({"log": {"entries": [{"_id": 4, "request": {"method": "GET", "url": "ws://h/ws", "headers": []},
            "response": {"status": 0, "_error": "net::ERR_ABORTED", "headers": [], "bodySize": -1, "content": {"size": 0}},
            "_webSocketMessages": [{"type": "send", "opcode": 2, "data": "AP8="}]}]}});
        let s = &har(&src.to_string(), Path::new("/")).unwrap()[0];
        assert_eq!(
            (s.id, s.status, s.error.as_deref()),
            (Some(4), None, Some("net::ERR_ABORTED"))
        );
        assert_eq!(
            (s.encoded.clone(), s.decoded.clone()),
            (Some(Ok(Some(-1))), Some(Ok(Some(0))))
        );
        assert_eq!(s.frames.as_ref().unwrap()[0].data, [0, 255]);
        assert!(har("{}", Path::new("/")).is_err());
    }

    #[test]
    fn console_kind_prefers_the_exception_type() {
        let e = console(
            &json!({"type": "unhandledrejection", "level": "error", "text": "x", "url": "u", "line": 3, "column": 1, "stack": "Error: x\n    at f (http://h/a.js:3:1)\n    at http://h/a.js:9:2"}),
        );
        assert_eq!(
            (e.kind.as_str(), e.line, e.url),
            ("unhandledrejection", Ok(3), Ok("u".into()))
        );
        let at = |l, c| ("http://h/a.js".to_string(), l, c);
        assert_eq!(e.stack, Ok(vec![at(3, 1), at(9, 2)]));
        let list = json!([{"url": "http://h/a.js", "line": 3, "column": 1}]);
        assert_eq!(stack(&list), Ok(vec![at(3, 1)]));
        assert!(stack(&Value::Null).is_err() && stack(&json!("at f")).is_err());
        assert!(console(&json!({"level": "log", "text": "x"})).line.is_err());
    }
}
