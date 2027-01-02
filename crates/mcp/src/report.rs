//! Ответы инструментов о собранном: запросы, консоль, тела. Чего нет, сказано словами «not collected».

use std::path::Path;

use rmcp::model::{CallToolResult, ContentBlock};
use serde_json::{Value, json};

use crate::capture::{Body, ConsoleItem, Frame, NetRequest, RequestState, Requests, SocketFrame};
use crate::convert::{decode, media_type};
use crate::server::base64;

/// Символов адреса или сообщения в строке списка.
pub(crate) const LINE_CHARS: usize = 500;
/// Кадров стека и WebSocket в тексте ответа.
const STACK_LINES: usize = 10;
const FRAMES_SHOWN: usize = 100;
const FRAME_CHARS: usize = 500;
/// Символов всех сообщений консоли в одном структурном ответе.
const CONSOLE_TOTAL: usize = 20_000;
/// То же в тексте ответа; одному сообщению — не меньше [`LINE_CHARS`].
const CONSOLE_TEXT: usize = 10_000;
/// Номер сеанса в записях: у сервера он один.
const SESSION: u64 = 1;

pub(crate) fn cut(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &s[..at]),
        None => s.to_string(),
    }
}

/// Предел на одно значение, при котором все вместе — не длиннее `total`: короткие входят целиком, длинные делят остаток.
fn fair(lens: impl Iterator<Item = usize>, total: usize) -> usize {
    let mut lens: Vec<usize> = lens.collect();
    lens.sort_unstable();
    let (mut left, n) = (total, lens.len());
    for (i, l) in lens.into_iter().enumerate() {
        let share = left / (n - i);
        if l > share {
            return share;
        }
        left -= l;
    }
    usize::MAX
}

/// `2026-12-30T21:05:07.042Z` — время в записях; `us` — микросекунды от эпохи Unix.
fn iso(us: u64) -> String {
    let ms = us / 1000;
    let (days, rest) = (ms / 86_400_000, ms % 86_400_000);
    // Год с марта: високосный день последний, эра — 400 лет.
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    let day = doy - (153 * mp + 2) / 5 + 1;
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z", rest / 3_600_000, rest / 60_000 % 60, rest / 1000 % 60, rest % 1000)
}

/// Имя типа запроса в CDP.
fn cdp_type(t: &str) -> &'static str {
    const NAMES: [&str; 14] = [
        "Document", "Stylesheet", "Image", "Script", "Font", "Media", "TextTrack", "Fetch", "XHR", "Ping", "Manifest", "WebSocket", "EventSource", "Preflight",
    ];
    NAMES.into_iter().find(|n| n.eq_ignore_ascii_case(t)).unwrap_or("Other")
}

/// Ошибка запроса: `net::ERR_*` без пояснений; текст без имени — как есть.
fn error(r: &NetRequest) -> Option<&str> {
    match &r.state {
        RequestState::Pending | RequestState::Finished => None,
        RequestState::Cancelled => Some("net::ERR_ABORTED"),
        RequestState::Failed(e) => Some(match e.find("net::ERR_") {
            Some(at) => {
                let name = &e[at..];
                let end = name[5..].find(|c: char| !c.is_ascii_uppercase() && !c.is_ascii_digit() && c != '_').map_or(name.len(), |n| n + 5);
                &name[..end]
            }
            None => e,
        }),
    }
}

pub(crate) fn result(text: String, meta: Value) -> CallToolResult {
    let mut r = CallToolResult::success(vec![ContentBlock::text(text)]);
    r.structured_content = Some(meta);
    r
}

/// Фильтр `status`: код, класс (`4xx`), `failed` или `pending`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StatusFilter {
    Code(u16),
    Class(u16),
    Failed,
    Pending,
}

impl StatusFilter {
    pub(crate) fn parse(s: &str) -> Result<StatusFilter, String> {
        let s = s.trim().to_ascii_lowercase();
        match s.as_str() {
            "failed" => return Ok(StatusFilter::Failed),
            "pending" => return Ok(StatusFilter::Pending),
            _ => {}
        }
        if let Some(d) = s.strip_suffix("xx").and_then(|d| d.parse().ok()).filter(|d| (1..=5).contains(d)) {
            return Ok(StatusFilter::Class(d));
        }
        s.parse()
            .ok()
            .filter(|c| (100..=999).contains(c))
            .map(StatusFilter::Code)
            .ok_or_else(|| format!("unknown status {s:?}: use a code (404), a class (4xx), failed or pending"))
    }

    fn fits(self, r: &NetRequest) -> bool {
        let status = r.response.as_ref().map(|r| r.status);
        match self {
            StatusFilter::Code(c) => status == Some(c),
            StatusFilter::Class(c) => status.is_some_and(|s| s / 100 == c),
            StatusFilter::Failed => matches!(r.state, RequestState::Failed(_) | RequestState::Cancelled),
            StatusFilter::Pending => r.state == RequestState::Pending,
        }
    }
}

/// Отбор `network_requests`.
#[derive(Default)]
pub(crate) struct RequestFilter {
    pub text: Option<String>,
    pub resource_type: Option<String>,
    pub method: Option<String>,
    pub status: Option<StatusFilter>,
}

impl RequestFilter {
    fn fits(&self, r: &NetRequest) -> bool {
        let same = |want: &Option<String>, have: &str| want.as_ref().is_none_or(|w| have.eq_ignore_ascii_case(w));
        same(&self.resource_type, &r.resource_type)
            && same(&self.method, &r.method)
            && self.status.is_none_or(|s| s.fits(r))
            && self.text.as_ref().is_none_or(|t| {
                let t = t.to_lowercase();
                r.url.to_lowercase().contains(&t) || r.method.to_lowercase().contains(&t)
            })
    }
}

fn outcome(r: &NetRequest) -> String {
    match (&r.state, &r.response) {
        (RequestState::Failed(_), _) => "failed".into(),
        (RequestState::Cancelled, _) => "cancelled".into(),
        (_, Some(a)) => a.status.to_string(),
        (RequestState::Pending, None) => "pending".into(),
        (RequestState::Finished, None) => "no response".into(),
    }
}

/// Адрес для чтения: у обрезанного журналом — что это не весь адрес и где содержимое.
pub(crate) fn shown_url(url: &str) -> String {
    match crate::capture::cut_url(url) {
        Some(n) => format!("{url} (cut: the URL is {n} bytes, its content is the response body)"),
        None => url.to_string(),
    }
}

/// Поле `urlSize` рядом с обрезанным адресом: его полная длина.
pub(crate) fn put_url_size(v: &mut Value, url: Option<&str>) {
    if let Some(n) = url.and_then(crate::capture::cut_url) {
        v["urlSize"] = json!(n);
    }
}

/// Строка запроса; без номера — запись бэкенда, который их не ведёт.
pub(crate) fn request_line(r: &NetRequest) -> String {
    let mut l = if r.id > 0 { format!("#{} ", r.id) } else { String::new() };
    l.push_str(&format!("{} {} {} {}B", r.method, outcome(r), r.resource_type, r.decoded_size));
    if let Some(t) = r.time_ms {
        l.push_str(&format!(" {t:.0}ms"));
    }
    l.push_str(&format!(" {}", cut(&r.url, LINE_CHARS / 2)));
    if let RequestState::Failed(e) = &r.state {
        l.push_str(&format!(" ({e})"));
    }
    if let Some(from) = r.redirect_from {
        l.push_str(&format!(" (redirected from #{from})"));
    }
    l
}

fn request_json(r: &NetRequest) -> Value {
    let mut v = json!({
        "id": (r.id > 0).then_some(r.id), "method": r.method, "url": r.url, "status": r.response.as_ref().map(|r| r.status), "type": r.resource_type,
        "failed": error(r), "bytes": r.decoded_size, "duration_ms": r.time_ms.map(|t| t.round() as u64), "redirected_from": r.redirect_from,
    });
    put_url_size(&mut v, Some(&r.url));
    v
}

/// Список запросов: отбор и страница `[from, from + limit)` подошедших. `numbered` — бэкенд ведёт журнал сессии.
pub(crate) fn requests(all: &Requests, f: &RequestFilter, limit: usize, from: usize, numbered: bool) -> CallToolResult {
    let hits: Vec<&NetRequest> = all.list.iter().filter(|r| f.fits(r)).collect();
    let from = from.min(hits.len());
    let end = (from + limit).min(hits.len());
    let mut text = format!("requests: {} of {}", hits.len(), all.list.len());
    let mut meta = json!({
        "total": all.list.len(), "matching": hits.len(),
        "requests": hits[from..end].iter().map(|r| request_json(r)).collect::<Vec<_>>(),
    });
    if numbered {
        text.push_str(&format!("; next since: {}", all.mark));
        meta["next_since"] = json!(all.mark);
    }
    if all.dropped > 0 {
        text.push_str(&format!("\n[{} older requests are no longer kept]", all.dropped));
        meta["dropped"] = json!(all.dropped);
    }
    if all.others > 0 {
        text.push_str(&format!("\n[{} other requests of the session (other tabs, earlier documents) are not in this list: use since=0]", all.others));
        meta["others"] = json!(all.others);
    }
    for r in &hits[from..end] {
        text.push('\n');
        text.push_str(&request_line(r));
    }
    if end < hits.len() {
        text.push_str(&format!("\n[{} more; next_cursor: {end}]", hits.len() - end));
        meta["next_cursor"] = json!(end);
    }
    if !numbered {
        text.push_str("\n[request numbers, headers and bodies are not collected]");
    }
    result(text, meta)
}

/// Значение первого заголовка `name`.
pub(crate) fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|h| h.0.eq_ignore_ascii_case(name)).map(|h| h.1.as_str())
}

/// Байты тела текстом; двоичное — `None`.
pub(crate) fn body_text(data: &[u8], content_type: Option<&str>) -> Option<String> {
    let media = content_type.map(media_type).unwrap_or_default();
    let textual = media.starts_with("text/")
        || media.ends_with("+json")
        || media.ends_with("+xml")
        || ["application/json", "application/javascript", "application/x-javascript", "application/xml", "application/x-www-form-urlencoded", "application/x-ndjson"]
            .contains(&media.as_str());
    match textual {
        true => Some(decode(data, content_type, media == "text/html")),
        // Тип молчит или соврал: текст — это UTF-8 без управляющих нулей.
        false => std::str::from_utf8(data).ok().filter(|s| !s.contains('\0')).map(str::to_string),
    }
}

/// Расширение файла по типу тела.
pub(crate) fn extension(content_type: Option<&str>) -> &'static str {
    match content_type.map(media_type).unwrap_or_default().as_str() {
        "text/html" => "html",
        "text/css" => "css",
        "text/javascript" | "application/javascript" | "application/x-javascript" => "js",
        "application/json" => "json",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        "application/pdf" => "pdf",
        t if t.starts_with("text/") => "txt",
        t if t.ends_with("+json") => "json",
        _ => "bin",
    }
}

/// Тело, которого нет: что с ним; `None` — байты или файл.
pub(crate) fn absent(body: &Body) -> Option<String> {
    match body {
        Body::None => Some("none (there was no body)".into()),
        Body::Pending => Some("still loading: call wait_for with response_url or network_idle, then retry".into()),
        Body::NotCollected(why) => Some(format!("not collected: {why}")),
        _ => None,
    }
}

fn header_lines(headers: &[(String, String)]) -> String {
    headers.iter().map(|(n, v)| format!("\n  {n}: {v}")).collect()
}

fn headers_json(headers: &[(String, String)]) -> Value {
    headers.iter().map(|(n, v)| json!({"name": n, "value": v})).collect()
}

pub(crate) fn request_headers(r: &NetRequest) -> String {
    let known = if r.headers_sent { "" } else { " (only those set by the page; the headers sent are not collected)" };
    format!("request headers{known}:{}", header_lines(&r.request_headers))
}

pub(crate) fn response_headers(r: &NetRequest) -> String {
    match &r.response {
        Some(a) => format!("response headers:{}", header_lines(&a.headers)),
        None => format!("response headers: none ({})", outcome(r)),
    }
}

/// Сведения о запросе без заголовков и тел.
pub(crate) fn summary(r: &NetRequest) -> String {
    let mut t = format!("#{} {} {}", r.id, r.method, shown_url(&r.url));
    t.push_str(&match &r.response {
        Some(a) => format!("\nstatus: {} {}", a.status, a.status_text).trim_end().to_string(),
        None => format!("\nstatus: {}", outcome(r)),
    });
    if let RequestState::Failed(e) = &r.state {
        t.push_str(&format!("\nerror: {e}"));
    }
    if let Some(from) = r.redirect_from {
        t.push_str(&format!("\nredirected from: #{from}"));
    }
    let or = |v: &Option<String>| v.clone().unwrap_or_else(|| "not collected".into());
    t.push_str(&format!("\ntype: {}, from: {}, initiator: {}", r.resource_type, r.source, r.initiator.kind));
    if let Some(url) = &r.initiator.url {
        t.push_str(&format!(" {}", shown_url(url)));
        for n in [r.initiator.line, r.initiator.column].into_iter().map_while(|n| n) {
            t.push_str(&format!(":{n}"));
        }
    }
    if r.from_cache {
        t.push_str("\nfrom cache: yes");
    }
    t.push_str(&format!("\nprotocol: {}, server: {}", or(&r.protocol), or(&r.remote)));
    let wire = r.encoded_size.map_or("not collected".into(), |n| format!("{n} bytes"));
    t.push_str(&format!("\nsize: {} bytes, on the wire: {wire}", r.decoded_size));
    if let Some(ms) = r.time_ms {
        t.push_str(&format!("\ntime: {ms:.0} ms"));
        let stages: Vec<String> = r.timings.iter().filter_map(|(n, v)| v.map(|v| format!("{n} {v:.1}"))).collect();
        let unknown: Vec<&str> = r.timings.iter().filter(|(_, v)| v.is_none()).map(|(n, _)| *n).collect();
        t.push_str(&match (stages.is_empty(), unknown.is_empty()) {
            (true, _) => " (stages not collected)".to_string(),
            (_, true) => format!(" ({})", stages.join(", ")),
            _ => format!(" ({}; absent or not measured: {})", stages.join(", "), unknown.join(", ")),
        });
    }
    t
}

/// Запись запроса в форме договора «СБОР»; тела — только размер и тип, содержимое кладёт [`put_body`].
pub(crate) fn record(r: &NetRequest) -> Value {
    let mut request = json!({"httpVersion": r.protocol, "headers": headers_json(&r.request_headers)});
    if r.request_body != Body::None {
        request["postData"] = json!({"size": body_size(r, true), "mimeType": mime(r, true)});
    }
    let response = r.response.as_ref().map(|a| {
        json!({
            "status": a.status, "statusText": a.status_text, "httpVersion": r.protocol, "headers": headers_json(&a.headers),
            "content": {"size": body_size(r, false), "mimeType": mime(r, false)},
        })
    });
    // Этап, которого не было или который не замерен, в HAR — `-1`.
    let timings: serde_json::Map<_, _> = r.timings.iter().map(|(n, v)| (n.to_string(), v.map_or(json!(-1), |v| json!(v)))).collect();
    let mut v = json!({
        "type": "request", "id": r.id, "session": SESSION, "frame": r.frame, "worker": r.worker, "startedDateTime": iso(r.started_us), "time": r.time_ms,
        "method": r.method, "url": r.url, "resourceType": cdp_type(&r.resource_type),
        "initiator": {"type": r.initiator.kind, "url": r.initiator.url, "line": r.initiator.line, "column": r.initiator.column},
        "redirectFrom": r.redirect_from, "request": request, "response": response, "fromCache": r.from_cache, "error": error(r), "timings": timings,
        "encodedSize": r.encoded_size.or_else(|| promised(r).filter(|n| *n == 0)), "decodedSize": r.decoded_size,
        "state": match r.state {
            RequestState::Pending => "pending",
            RequestState::Finished => "finished",
            RequestState::Cancelled => "cancelled",
            RequestState::Failed(_) => "failed",
        },
        "headersSent": r.headers_sent, "remote": r.remote,
    });
    put_url_size(&mut v, Some(&r.url));
    put_url_size(&mut v["initiator"], r.initiator.url.as_deref());
    // Не замерен — поля нет.
    if v["encodedSize"].is_null()
        && let Some(o) = v.as_object_mut()
    {
        o.remove("encodedSize");
    }
    v
}

/// Тип тела — `Content-Type` запроса (`sent`) или ответа; нет — пусто.
pub(crate) fn mime(r: &NetRequest, sent: bool) -> &str {
    let headers = if sent { Some(&r.request_headers) } else { r.response.as_ref().map(|a| &a.headers) };
    headers.and_then(|h| header(h, "content-type")).unwrap_or("")
}

/// `Content-Length` ответа.
fn promised(r: &NetRequest) -> Option<u64> {
    header(&r.response.as_ref()?.headers, "content-length")?.trim().parse().ok()
}

/// Размер тела целиком; `None` — тела нет в записи и заголовки его не называют.
fn body_size(r: &NetRequest, sent: bool) -> Option<u64> {
    match if sent { &r.request_body } else { &r.response_body } {
        Body::Bytes(b) => Some(b.len() as u64),
        Body::File { len, .. } => Some(*len),
        Body::Truncated { total, .. } => Some(*total),
        // Непрочитанное: сколько пришло — не размер тела; его называет сервер.
        Body::NotCollected(_) if !sent && r.decoded_size == 0 => promised(r),
        _ if sent => header(&r.request_headers, "content-length").and_then(|v| v.trim().parse().ok()),
        _ => Some(r.decoded_size),
    }
}

/// Кладёт содержимое тела `more` в запись `v`: у запроса — `request.postData`, у ответа — `response.content`.
/// Без тела запроса нет `postData`, без ответа — `content`.
pub(crate) fn put_body(v: &mut Value, sent: bool, more: Value) {
    let at = if sent { v.pointer_mut("/request/postData") } else { v.pointer_mut("/response/content") };
    if let (Some(Value::Object(at)), Value::Object(more)) = (at, more) {
        at.extend(more);
        // Тело в 0 байт потерять нельзя (ответ перенаправления без тела).
        if at.get("size") == Some(&json!(0)) {
            at.remove("truncated");
            at.entry("text").or_insert_with(|| json!(""));
        }
    }
}

/// Байты полями `text` и `encoding`: текст — если это UTF-8, иначе base64.
pub(crate) fn put_text(data: &[u8]) -> Value {
    match std::str::from_utf8(data) {
        Ok(t) => json!({"text": t}),
        Err(_) => json!({"text": base64(data), "encoding": "base64"}),
    }
}

/// Имя управляющего кадра WebSocket (RFC 6455, 5.5), у `Close` — код и причина; у кадра с данными — ничего.
fn put_control(v: &mut Value, opcode: u8, data: &[u8]) {
    let Some(name) = control(opcode) else { return };
    v["control"] = json!(name);
    if let (8, [a, b, reason @ ..]) = (opcode, data) {
        v["code"] = json!(u16::from_be_bytes([*a, *b]));
        v["reason"] = json!(String::from_utf8_lossy(reason));
    }
}

fn control(opcode: u8) -> Option<&'static str> {
    match opcode {
        8 => Some("close"),
        9 => Some("ping"),
        10 => Some("pong"),
        _ => None,
    }
}

/// Кадр WebSocket или событие EventSource в форме договора «СБОР». `max` — символов данных; `None` — целиком, с чтением файла.
pub(crate) fn frame_json(r: &NetRequest, f: &SocketFrame, max: Option<usize>) -> Result<Value, String> {
    let socket = !r.resource_type.eq_ignore_ascii_case("eventsource");
    let mut v = json!({
        "type": if socket { "websocket" } else { "eventsource" }, "id": r.id, "session": SESSION, "index": f.index,
        "dir": if f.sent { "send" } else { "receive" }, "opcode": f.opcode, "data": null, "time": iso(f.time_us),
    });
    if !socket {
        v["event"] = json!(f.event);
    }
    let from_file;
    let (data, total): (&[u8], u64) = match &f.data {
        Body::Bytes(b) => (b, b.len() as u64),
        Body::Truncated { kept, total } => (kept, *total),
        Body::None => (&[], 0),
        Body::File { path, len } if max.is_some() => {
            v["file"] = json!(path);
            v["size"] = json!(len);
            return Ok(v);
        }
        Body::File { path, len } => {
            from_file = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            (&from_file, *len)
        }
        lost @ (Body::Pending | Body::NotCollected(_)) => {
            v["truncated"] = json!(true);
            v["note"] = json!(absent(lost));
            return Ok(v);
        }
    };
    if socket {
        put_control(&mut v, f.opcode, data);
    }
    let max = max.unwrap_or(usize::MAX);
    let shown = match std::str::from_utf8(data).ok().filter(|_| f.opcode != 2) {
        Some(t) => {
            let end = t.char_indices().nth(max).map_or(t.len(), |(at, _)| at);
            v["data"] = json!(&t[..end]);
            end
        }
        None => {
            let end = data.len().min(max / 4 * 3);
            v["data"] = json!(base64(&data[..end]));
            v["encoding"] = json!("base64");
            end
        }
    };
    if (shown as u64) < total {
        v["truncated"] = json!(true);
        v["size"] = json!(total);
    }
    Ok(v)
}

/// Символов, которые кадр занимает в ответе.
fn frame_len(f: &SocketFrame) -> usize {
    match &f.data {
        Body::Bytes(b) | Body::Truncated { kept: b, .. } => match std::str::from_utf8(b).ok().filter(|_| f.opcode != 2) {
            Some(t) => t.chars().count(),
            None => b.len().div_ceil(3) * 4,
        },
        _ => 0,
    }
}

/// Кадры WebSocket и события EventSource запроса `r`: `max` символов данных на все в структуре.
pub(crate) fn frames(r: &NetRequest, list: &[SocketFrame], max: usize) -> (String, Value) {
    let total = r.frames;
    if total == 0 {
        return ("frames: none".into(), json!([]));
    }
    let mut text = format!("frames: {total}");
    if (list.len() as u64) < total {
        text.push_str(&format!(" ({} are no longer kept)", total - list.len() as u64));
    }
    let skipped = list.len().saturating_sub(FRAMES_SHOWN);
    if skipped > 0 {
        text.push_str(&format!("\n[the last {FRAMES_SHOWN} of {} kept; save_to with part=frames writes all]", list.len()));
    }
    let mut meta = Vec::new();
    let mut shortened = false;
    let max = fair(list[skipped..].iter().map(frame_len), max);
    for f in &list[skipped..] {
        let dir = if f.sent { "sent" } else { "received" };
        let data = match &f.data {
            Body::Bytes(b) if control(f.opcode).is_some() => match (f.opcode, b.as_slice()) {
                (8, [a, b, reason @ ..]) => format!("close {} {}", u16::from_be_bytes([*a, *b]), String::from_utf8_lossy(reason)).trim_end().to_string(),
                (op, b) => format!("{} ({} bytes)", control(op).unwrap_or_default(), b.len()),
            },
            Body::Bytes(b) | Body::Truncated { kept: b, .. } => match body_text(b, None).filter(|_| f.opcode != 2) {
                Some(t) => {
                    shortened |= t.chars().nth(FRAME_CHARS).is_some();
                    cut(&t, FRAME_CHARS)
                }
                None => format!("(binary, {} bytes)", b.len()),
            },
            Body::File { path, len } => format!("({len} bytes in {})", path.display()),
            b => absent(b).unwrap_or_default(),
        };
        text.push_str(&format!("\n{} {dir} {data}", f.index));
        // Файл здесь не читается: ошибки быть не может.
        meta.extend(frame_json(r, f, Some(max)));
    }
    if shortened || meta.iter().any(|f| f["truncated"] == true) {
        text.push_str("\n[some frames are cut; call part=frames with save_to to get them whole]");
    }
    (text, json!(meta))
}

/// Тело, выложенное в файл.
pub(crate) fn saved(what: &str, len: u64, content_type: Option<&str>, path: &Path) -> String {
    format!("{what}: {len} bytes, {}, saved to {}", content_type.unwrap_or("type unknown"), path.display())
}

fn place(f: &Frame) -> String {
    let url = if f.url.is_empty() { "<unknown>" } else { &f.url };
    if f.line == 0 { url.to_string() } else { format!("{url}:{}:{}", f.line, f.column) }
}

/// Имя уровня в ответе: `warn` страницы — `warning`, как в CDP.
pub(crate) fn level_name(l: &str) -> &str {
    if l == "warn" { "warning" } else { l }
}

/// `mark` — `next_since` пустого списка.
/// Консоль: `#номер [уровень] текст (место)`, у ошибок и предупреждений — стек.
pub(crate) fn console((all, lost): (&[ConsoleItem], u64), filter: Option<&str>, level: Option<&str>, limit: usize, from: usize, mark: u64) -> CallToolResult {
    let needle = filter.map(str::to_lowercase);
    let hits: Vec<&ConsoleItem> = all
        .iter()
        .filter(|m| level.is_none_or(|l| level_name(m.level) == level_name(l)))
        .filter(|m| needle.as_ref().is_none_or(|n| m.text.to_lowercase().contains(n)))
        .collect();
    let from = from.min(hits.len());
    let end = (from + limit).min(hits.len());
    let next = all.last().map_or(mark, |last| last.id);
    let mut text = format!("messages: {}", all.len());
    if needle.is_some() || level.is_some() {
        text.push_str(&format!(", matching: {}", hits.len()));
    }
    text.push_str(&format!("; next since: {next}"));
    if lost > 0 {
        text.push_str(&format!("\n[{lost} older messages are no longer kept: the page cleared them or newer ones pushed them out]"));
    }
    let mut shown = Vec::new();
    let lens = || hits[from..end].iter().map(|m| m.text.chars().count());
    let (max, line) = (fair(lens(), CONSOLE_TOTAL), fair(lens(), CONSOLE_TEXT).max(LINE_CHARS));
    for m in &hits[from..end] {
        text.push_str(&format!("\n#{} [{}] {}", m.id, level_name(m.level), cut(&m.text, line)));
        if let Some(at) = &m.at {
            // Место без строки — адрес ресурса в сообщении браузера, а не место вызова.
            text.push_str(&if at.line == 0 { format!(" {}", place(at)) } else { format!(" ({})", place(at)) });
        }
        if matches!(m.level, "error" | "warn") && m.stack.len() > 1 {
            for f in m.stack.iter().take(STACK_LINES) {
                let name = if f.function.is_empty() { "<anonymous>" } else { &f.function };
                text.push_str(&format!("\n    at {name} ({})", place(f)));
            }
            if m.stack.len() > STACK_LINES {
                text.push_str(&format!("\n    [{} more frames]", m.stack.len() - STACK_LINES));
            }
        }
        let stack: Vec<Value> = m.stack.iter().map(|f| json!({"function": f.function, "url": f.url, "line": f.line, "column": f.column})).collect();
        // Договор знает три вида; сообщение самого браузера помечено полем `source`.
        let kind = if m.kind == "browser" { "console" } else { m.kind };
        let mut v = json!({
            "id": m.id, "type": kind, "level": m.method.unwrap_or(level_name(m.level)), "text": m.text.chars().take(max).collect::<String>(), "url": m.at.as_ref().map(|f| &f.url).filter(|u| !u.is_empty()), "line": m.at.as_ref().map(|f| f.line).filter(|n| *n > 0),
            "column": m.at.as_ref().map(|f| f.column).filter(|n| *n > 0), "stack": stack, "time": m.time_us.map(iso),
        });
        if kind != m.kind {
            v["source"] = json!(m.kind);
        }
        if m.text.chars().nth(max).is_some() {
            v["truncated"] = json!(true);
            v["size"] = json!(m.text.chars().count());
        }
        shown.push(v);
    }
    let mut meta = json!({"total": all.len(), "matching": hits.len(), "messages": shown, "next_since": next});
    if lost > 0 {
        meta["dropped"] = json!(lost);
    }
    if lens().any(|n| n > line) {
        text.push_str(&format!("\n[messages longer than {line} characters are cut; a smaller limit, or filter, shows more of each]"));
    }
    if end < hits.len() {
        text.push_str(&format!("\n[{} more; next_cursor: {end}]", hits.len() - end));
        meta["next_cursor"] = json!(end);
    }
    result(text, meta)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::capture::Reply;

    /// Запись, как её отдал бы журнал: ответ 200 с телом.
    pub(crate) fn request(id: u64) -> NetRequest {
        NetRequest {
            id,
            redirect_from: None,
            source: "page".into(),
            frame: Some(0),
            worker: None,
            initiator: crate::Initiator { kind: "script".into(), url: Some("https://a.test/app.js".into()), line: Some(3), column: Some(5) },
            method: "POST".into(),
            url: "https://a.test/api".into(),
            resource_type: "fetch".into(),
            request_headers: vec![("accept".into(), "*/*".into())],
            headers_sent: true,
            request_body: Body::Bytes(Arc::new(b"{\"q\":1}".to_vec())),
            response: Some(Reply { status: 200, status_text: "OK".into(), headers: vec![("Content-Type".into(), "application/json".into()), ("Set-Cookie".into(), "a=1".into()), ("Set-Cookie".into(), "b=2".into())] }),
            response_body: Body::Bytes(Arc::new(b"{\"ok\":true}".to_vec())),
            started_us: 1,
            time_ms: Some(12.4),
            timings: vec![("dns", None), ("wait", Some(10.0))],
            from_cache: false,
            protocol: Some("HTTP/2.0".into()),
            remote: None,
            encoded_size: None,
            decoded_size: 11,
            state: RequestState::Finished,
            frames: 0,
        }
    }

    fn text(r: &CallToolResult) -> String {
        serde_json::to_value(&r.content).unwrap()[0]["text"].as_str().unwrap().to_string()
    }

    fn list() -> Requests {
        let get = |id| NetRequest { method: "GET".into(), ..request(id) };
        let status = |s| Some(Reply { status: s, status_text: String::new(), headers: Vec::new() });
        Requests {
            list: vec![
                NetRequest { response: status(302), ..get(3) },
                NetRequest { response: status(404), redirect_from: Some(3), ..get(4) },
                request(5),
                NetRequest { response: None, state: RequestState::Failed("net::ERR_FAILED".into()), ..get(6) },
                NetRequest { response: None, state: RequestState::Pending, time_ms: None, ..get(7) },
                NetRequest { response: None, state: RequestState::Cancelled, ..get(8) },
            ],
            mark: 40,
            dropped: 2,
            others: 0,
        }
    }

    #[test]
    fn lines_carry_numbers_and_the_reason() {
        let r = requests(&list(), &RequestFilter::default(), 30, 0, true);
        let t = text(&r);
        assert!(t.starts_with("requests: 6 of 6; next since: 40\n[2 older requests are no longer kept]\n#3 GET 302 fetch 11B 12ms https://a.test/api\n"), "{t}");
        for line in ["\n#4 GET 404 fetch 11B 12ms https://a.test/api (redirected from #3)", "\n#6 GET failed ", "(net::ERR_FAILED)", "\n#7 GET pending fetch 11B https://a.test/api", "\n#8 GET cancelled "] {
            assert!(t.contains(line), "{line}: {t}");
        }
        let m = r.structured_content.unwrap();
        assert_eq!((&m["requests"][1]["id"], &m["requests"][1]["redirected_from"], &m["next_since"]), (&json!(4), &json!(3), &json!(40)));
    }

    #[test]
    fn filters_by_status_method_and_text() {
        let ids = |f: RequestFilter| {
            let m = requests(&list(), &f, 30, 0, true).structured_content.unwrap();
            m["requests"].as_array().unwrap().iter().map(|r| r["id"].as_u64().unwrap()).collect::<Vec<_>>()
        };
        for (s, want) in [("404", vec![4]), ("3xx", vec![3]), ("failed", vec![6, 8]), ("pending", vec![7]), ("2XX", vec![5])] {
            assert_eq!(ids(RequestFilter { status: Some(StatusFilter::parse(s).unwrap()), ..Default::default() }), want, "{s}");
        }
        assert_eq!(ids(RequestFilter { method: Some("post".into()), ..Default::default() }), [5]);
        assert_eq!(ids(RequestFilter { text: Some("B.TEST".into()), ..Default::default() }), [0u64; 0]);
        for bad in ["9xx", "ok", "", "20"] {
            assert!(StatusFilter::parse(bad).unwrap_err().contains("4xx"), "{bad}");
        }
    }

    #[test]
    fn unnumbered_list_says_what_is_missing() {
        let all = Requests { list: vec![NetRequest { id: 0, ..request(0) }], mark: 0, dropped: 0, others: 0 };
        let r = requests(&all, &RequestFilter::default(), 30, 0, false);
        assert!(text(&r).contains("\nPOST 200 fetch") && text(&r).contains("not collected"), "{}", text(&r));
        assert_eq!(r.structured_content.unwrap()["requests"][0]["id"], Value::Null);
    }

    #[test]
    fn no_body_and_not_collected_differ() {
        assert!(absent(&Body::None).unwrap().starts_with("none"));
        assert_eq!(absent(&Body::NotCollected("evicted".into())).unwrap(), "not collected: evicted");
        assert!(absent(&Body::Pending).unwrap().contains("still loading"));
        assert_eq!(absent(&Body::Bytes(Arc::default())), None);
    }

    #[test]
    fn body_is_text_only_when_it_is() {
        assert_eq!(body_text(&[0xCF, 0xF0], Some("text/plain; charset=windows-1251")).unwrap(), "Пр");
        assert_eq!(body_text(b"{}", None).unwrap(), "{}");
        assert_eq!(body_text(&[0x89, b'P', 0xFF], Some("image/png")), None);
        assert_eq!(body_text(b"a\0b", Some("application/octet-stream")), None);
    }

    #[test]
    fn summary_names_what_is_not_collected() {
        let t = summary(&request(5));
        for part in ["#5 POST https://a.test/api\nstatus: 200 OK", "protocol: HTTP/2.0, server: not collected", "on the wire: not collected", "time: 12 ms (wait 10.0; absent or not measured: dns)", "initiator: script https://a.test/app.js:3:5"] {
            assert!(t.contains(part), "{part}: {t}");
        }
        let r = NetRequest { headers_sent: false, response: None, state: RequestState::Pending, ..request(5) };
        assert!(request_headers(&r).contains("not collected") && !request_headers(&request(5)).contains("not collected"));
        assert_eq!(response_headers(&r), "response headers: none (pending)");
        assert_eq!(response_headers(&request(5)).matches("Set-Cookie").count(), 2);
        // HTTP/2: текста статуса нет.
        let bare = Some(Reply { status: 200, status_text: String::new(), headers: Vec::new() });
        assert!(summary(&NetRequest { response: bare, ..request(5) }).contains("\nstatus: 200\n"));
    }

    #[test]
    fn frames_show_direction_and_loss() {
        let f = |index, sent, opcode, data: &[u8]| SocketFrame { index, sent, opcode, event: None, time_us: 1, data: Body::Bytes(Arc::new(data.to_vec())) };
        let r = NetRequest { resource_type: "websocket".into(), frames: 3, ..request(5) };
        let (t, m) = frames(&r, &[f(1, true, 1, b"hi"), f(2, false, 2, &[0, 255])], 100);
        assert_eq!(t, "frames: 3 (1 are no longer kept)\n1 sent hi\n2 received (binary, 2 bytes)");
        let time = "1970-01-01T00:00:00.000Z";
        let one = json!({"type": "websocket", "id": 5, "session": 1, "index": 1, "dir": "send", "opcode": 1, "data": "hi", "time": time});
        let two = json!({"type": "websocket", "id": 5, "session": 1, "index": 2, "dir": "receive", "opcode": 2, "data": "AP8=", "encoding": "base64", "time": time});
        assert_eq!(m, json!([one, two]));
        assert_eq!(frames(&NetRequest { frames: 0, ..request(5) }, &[], 100).0, "frames: none");
        // Предел общий: короткий кадр цел, длинный усечён и помечен; потерянный не выглядит пустым.
        let long = f(3, true, 1, "я".repeat(50).as_bytes());
        let lost = SocketFrame { data: Body::NotCollected("evicted".into()), ..f(4, true, 1, b"") };
        let (t, m) = frames(&r, &[f(1, true, 1, b"hi"), long.clone(), f(2, true, 2, &[7; 60]), lost], 42);
        assert_eq!((&m[0]["data"], m[0].get("truncated")), (&json!("hi"), None));
        assert_eq!((&m[1]["data"], &m[1]["size"], &m[1]["truncated"]), (&json!("я".repeat(20)), &json!(100), &json!(true)));
        assert_eq!((&m[2]["data"], &m[2]["truncated"]), (&json!(base64(&[7; 15])), &json!(true)));
        assert_eq!((&m[3]["data"], &m[3]["truncated"], &m[3]["note"]), (&Value::Null, &json!(true), &json!("not collected: evicted")));
        assert!(t.contains("save_to"), "{t}");
        // Закрытие не выдаётся за двоичные данные.
        let (t, m) = frames(&NetRequest { frames: 2, ..r.clone() }, &[f(1, true, 8, b"\x03\xe8bye"), f(2, false, 10, b"")], 100);
        assert_eq!(t, "frames: 2\n1 sent close 1000 bye\n2 received pong (0 bytes)");
        assert_eq!((&m[0]["control"], &m[0]["code"], &m[0]["reason"], &m[1]["control"]), (&json!("close"), &json!(1000), &json!("bye"), &json!("pong")));
        assert_eq!(frame_json(&r, &long, None).unwrap()["data"], "я".repeat(50));
    }

    #[test]
    fn event_name_only_at_eventsource() {
        let f = |event: Option<&str>| SocketFrame { index: 1, sent: false, opcode: 1, event: event.map(Into::into), time_us: 1, data: Body::Bytes(Arc::new(b"x".to_vec())) };
        let at = |kind: &str, event| frame_json(&NetRequest { resource_type: kind.into(), ..request(5) }, &f(event), None).unwrap().get("event").cloned();
        assert_eq!(at("eventsource", Some("tick")), Some(json!("tick")));
        assert_eq!(at("websocket", None), None);
    }

    #[test]
    fn time_is_iso() {
        for (us, want) in [(0, "1970-01-01T00:00:00.000Z"), (951_782_400_000_000, "2000-02-29T00:00:00.000Z"), (1_798_664_707_042_999, "2026-12-30T21:05:07.042Z")] {
            assert_eq!(iso(us), want);
        }
    }

    #[test]
    fn a_cut_address_is_not_given_as_whole() {
        let cut = format!("data:text/css,{}…5014", "a".repeat(1010));
        let mut r = request(5);
        (r.url, r.initiator.url) = (cut.clone(), Some(cut.clone()));
        let v = record(&r);
        assert_eq!((&v["url"], &v["urlSize"], &v["initiator"]["urlSize"], &request_json(&r)["urlSize"]), (&json!(cut), &json!(5014), &json!(5014), &json!(5014)));
        assert_eq!(summary(&r).matches("(cut: the URL is 5014 bytes, its content is the response body)").count(), 2);
        assert!(record(&request(5)).get("urlSize").is_none() && !summary(&request(5)).contains("(cut:"));
    }

    #[test]
    fn record_has_the_shape_of_the_log() {
        let v = record(&request(5));
        let headers = json!([{"name": "Content-Type", "value": "application/json"}, {"name": "Set-Cookie", "value": "a=1"}, {"name": "Set-Cookie", "value": "b=2"}]);
        let want = json!({
            "type": "request", "id": 5, "session": 1, "frame": 0, "worker": null, "startedDateTime": "1970-01-01T00:00:00.000Z", "time": 12.4,
            "method": "POST", "url": "https://a.test/api", "resourceType": "Fetch",
            "initiator": {"type": "script", "url": "https://a.test/app.js", "line": 3, "column": 5}, "redirectFrom": null,
            "request": {"httpVersion": "HTTP/2.0", "headers": [{"name": "accept", "value": "*/*"}], "postData": {"size": 7, "mimeType": ""}},
            "response": {"status": 200, "statusText": "OK", "httpVersion": "HTTP/2.0", "headers": headers, "content": {"size": 11, "mimeType": "application/json"}},
            "fromCache": false, "error": null, "timings": {"dns": -1, "wait": 10.0}, "decodedSize": 11,
            "state": "finished", "headersSent": true, "remote": null,
        });
        assert_eq!(v, want);
        let failed = |s| record(&NetRequest { response: None, state: s, ..request(5) });
        assert_eq!(failed(RequestState::Failed("GET x: net::ERR_CONNECTION_REFUSED (os error 111)".into()))["error"], "net::ERR_CONNECTION_REFUSED");
        assert_eq!((&failed(RequestState::Cancelled)["error"], &failed(RequestState::Pending)["error"]), (&json!("net::ERR_ABORTED"), &Value::Null));
        assert_eq!(failed(RequestState::Pending)["response"], Value::Null);
        for (t, want) in [("xhr", "XHR"), ("eventsource", "EventSource"), ("websocket", "WebSocket"), ("odd", "Other")] {
            assert_eq!(cdp_type(t), want);
        }
    }

    /// Не прочитанное тело не выдаётся за пустое, а пустое — за потерянное.
    #[test]
    fn size_of_a_body_that_was_not_read() {
        let lost = |len: Option<&str>| {
            let headers = len.map(|l| ("Content-Length".to_string(), l.to_string())).into_iter().collect();
            let r = NetRequest {
                response: Some(Reply { status: 302, status_text: String::new(), headers }), decoded_size: 0, response_body: Body::NotCollected("redirect".into()), ..request(5)
            };
            let mut v = record(&r);
            put_body(&mut v, false, json!({"truncated": true, "state": "not collected"}));
            v["response"]["content"].clone()
        };
        assert_eq!((&lost(None)["size"], &lost(None)["truncated"]), (&Value::Null, &json!(true)));
        assert_eq!((&lost(Some("9"))["size"], &lost(Some("9"))["truncated"]), (&json!(9), &json!(true)));
        assert_eq!((&lost(Some("0"))["text"], lost(Some("0")).get("truncated")), (&json!(""), None));
    }

    #[test]
    fn console_shows_place_and_stack() {
        let f = |n: &str, line| Frame { function: n.into(), url: "https://a.test/a.js".into(), line, column: 7 };
        let item = |id, level, stack: Vec<Frame>| ConsoleItem {
            id, tab: 0, document: 1, kind: "console", level, method: None, text: format!("m{id}"), at: stack.first().cloned(), stack, time_us: Some(5), missed: 0,
        };
        let all = [item(1, "log", vec![f("", 1)]), item(2, "error", vec![f("inner", 2), f("", 9)]), item(3, "error", Vec::new())];
        let r = console((&all, 0), None, None, 20, 0, 7);
        assert_eq!(
            text(&r),
            "messages: 3; next since: 3\n#1 [log] m1 (https://a.test/a.js:1:7)\n#2 [error] m2 (https://a.test/a.js:2:7)\n    at inner (https://a.test/a.js:2:7)\n    at <anonymous> (https://a.test/a.js:9:7)\n#3 [error] m3"
        );
        let m = r.structured_content.unwrap();
        assert_eq!((&m["messages"][1]["line"], &m["messages"][1]["stack"][1]["line"], &m["messages"][2]["url"]), (&json!(2), &json!(9), &Value::Null));
        assert_eq!((&m["next_since"], &m["messages"][0]["time"]), (&json!(3), &json!("1970-01-01T00:00:00.000Z")));
        // Уровень — именем из договора; фильтр знает оба написания, длинное не режется молча.
        let warn = ConsoleItem { text: "w".repeat(CONSOLE_TOTAL + 5), ..item(4, "warn", Vec::new()) };
        for l in ["warn", "warning"] {
            let m = console((std::slice::from_ref(&warn), 0), None, Some(l), 20, 0, 7).structured_content.unwrap();
            let m = &m["messages"][0];
            assert_eq!((&m["level"], &m["truncated"], &m["size"]), (&json!("warning"), &json!(true), &json!(CONSOLE_TOTAL + 5)), "{l}");
            assert_eq!(m["text"].as_str().unwrap().len(), CONSOLE_TOTAL);
        }
        // Пропавшее названо и там, где отбор ничего не нашёл.
        assert_eq!(m["dropped"], Value::Null);
        let r = console((&all, 9), Some("none"), None, 20, 0, 7);
        assert_eq!(text(&r), "messages: 3, matching: 0; next since: 3\n[9 older messages are no longer kept: the page cleared them or newer ones pushed them out]");
        assert_eq!(r.structured_content.unwrap()["dropped"], 9);
        assert_eq!(console((&all, 0), Some("M2"), Some("error"), 20, 0, 7).structured_content.unwrap()["matching"], 1);
        // Отметка видна в тексте и при отборе (по всем, а не по показанным), и у пустого списка.
        assert!(text(&console((&all, 0), Some("M2"), None, 20, 0, 7)).starts_with("messages: 3, matching: 1; next since: 3\n#2 "));
        assert_eq!(text(&console((&[], 0), None, None, 20, 0, 7)), "messages: 0; next since: 7");
    }

    /// Длинное сообщение видно в тексте целиком, когда их немного; обрезанное названо и достаётся меньшим `limit`.
    #[test]
    fn long_console_messages_can_be_read_whole() {
        let item = |id| ConsoleItem {
            id, tab: 0, document: 1, kind: "console", level: "error", method: None, text: format!("{}cause{id}", "x".repeat(1900)), at: None, stack: Vec::new(), time_us: None, missed: 0,
        };
        let all: Vec<ConsoleItem> = (1..=20).map(item).collect();
        let few = text(&console((&all[..3], 0), None, None, 20, 0, 0));
        assert!(few.contains("cause1") && few.contains("cause3") && !few.contains("are cut"), "{few}");
        let many = text(&console((&all, 0), None, None, 20, 0, 0));
        assert!(!many.contains("cause") && many.contains("[messages longer than 500 characters are cut; a smaller limit"), "{many}");
        assert!(text(&console((&all, 0), None, None, 1, 19, 0)).contains("cause20"));
    }
}
