//! Сбор `untra mcp` у страницы ([`CapturePage`]): консоль с местом и стеком, запросы документа и чтение DOM из изолированного мира.
//! Страница сбора не видит: журналы читаются нативно, а мир — отдельный контекст движка, как у `Page.createIsolatedWorld`.

use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use untra_mcp::{Body, CapturePage, ConsoleItem, Evaluated, Frame, Initiator, NetRequest, Reply, RequestState, SocketFrame};
use untra_page::{ConsoleMessage, Direction, NetSource, NetState, Page, Unread, WsFrame};

use crate::capture::Marks;
use crate::collect::missed;
use crate::fullpage::{FullPage, INTERNAL_WORLD};

/// Мир агента: `evaluate` с `world=isolated` и его постоянные скрипты. Чтение самого сервера — в [`INTERNAL_WORLD`].
pub(crate) const AGENT_WORLD: &str = "untra-agent";

fn evaluate_in(page: &mut FullPage, world: &str, expression: &str, await_promise: bool) -> Result<Evaluated, String> {
    let r = page.with_page(|p| {
        let world = p.create_isolated_world(p.main_frame(), world, false)?;
        p.evaluate_json_in_world(world, expression, await_promise)
    })??;
    Ok(match r {
        untra_page::Evaluated::Json(j) => Evaluated::Json(j),
        untra_page::Evaluated::Opaque(d) => Evaluated::Opaque(d),
    })
}

fn micros(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| u64::try_from(d.as_micros()).unwrap_or(u64::MAX))
}

fn body(b: &untra_page::Body) -> Body {
    let lost = |why: &str| Body::NotCollected(why.into());
    match b {
        untra_page::Body::None => Body::None,
        untra_page::Body::Off => lost("body capture is off in this session"),
        untra_page::Body::Mem(b) => Body::Bytes(b.clone()),
        untra_page::Body::File { path, len } => Body::File { path: path.clone(), len: *len },
        untra_page::Body::Truncated { kept, total } => Body::Truncated { kept: kept.clone(), total: *total },
        untra_page::Body::Unread(Unread::Pending) => Body::Pending,
        untra_page::Body::Unread(Unread::Evicted) => lost("dropped to keep the session within its body limit; read bodies sooner"),
        untra_page::Body::Unread(Unread::Spill(e)) => Body::NotCollected(format!("its file was not written: {e}")),
        untra_page::Body::Unread(Unread::Redirect) => lost("the browser does not read the body of a redirect"),
    }
}

/// Заголовки для инструментов: в адресах нет имени и пароля.
fn headers(h: &[(String, String)]) -> Vec<(String, String)> {
    h.iter().map(|(n, v)| (n.clone(), crate::proxy::scrub_header(n, v).into_owned())).collect()
}

/// Запись журнала сессии для инструментов.
pub(crate) fn net_request(r: &untra_page::NetRecord) -> NetRequest {
    let i = &r.initiator;
    let t = &r.timings;
    NetRequest {
        id: r.id,
        redirect_from: r.redirect_from,
        source: match r.source {
            NetSource::Page => "page".into(),
            NetSource::Frame(n) => format!("frame {n}"),
            NetSource::Worker(n) => format!("worker {n}"),
        },
        frame: match r.source {
            NetSource::Page => Some(untra_page::FrameId::MAIN.get()),
            NetSource::Frame(n) => Some(n),
            NetSource::Worker(_) => None,
        },
        worker: if let NetSource::Worker(n) = r.source { Some(n) } else { None },
        initiator: Initiator { kind: i.kind.into(), url: i.url.clone(), line: i.line, column: i.column },
        method: r.method.clone(),
        url: r.url.clone(),
        resource_type: r.resource_type.into(),
        request_headers: headers(&r.request_headers),
        headers_sent: r.headers_sent,
        request_body: body(&r.request_body),
        response: r.response.as_ref().map(|a| Reply { status: a.status, status_text: a.status_text.clone(), headers: headers(&a.headers) }),
        // Тело ответа на preflight браузер не читает: журнал пишет «нет», хотя сервер мог его послать.
        response_body: match &r.response_body {
            untra_page::Body::None if r.resource_type == "preflight" && r.response.as_ref().is_some_and(|a| a.status != 204) => {
                Body::NotCollected("the browser does not read the body of a preflight".into())
            }
            b => crate::capture::unread_download(r).map_or_else(|| body(b), |why| Body::NotCollected(why.into())),
        },
        started_us: micros(r.started),
        time_ms: r.time_ms,
        timings: vec![
            ("blocked", t.blocked),
            ("dns", t.dns),
            ("connect", t.connect),
            ("ssl", t.ssl),
            ("send", t.send),
            ("wait", t.wait),
            ("receive", t.receive),
        ],
        from_cache: r.from_cache,
        protocol: r.protocol.clone(),
        remote: r.remote.clone(),
        encoded_size: r.encoded_size,
        decoded_size: r.decoded_size,
        state: match &r.state {
            NetState::Pending => RequestState::Pending,
            NetState::Finished => RequestState::Finished,
            NetState::Cancelled => RequestState::Cancelled,
            NetState::Failed(e) => RequestState::Failed(e.clone()),
        },
        frames: r.frames,
    }
}

pub(crate) fn socket_frame((index, f): (u64, WsFrame)) -> SocketFrame {
    SocketFrame { index, sent: f.direction == Direction::Send, opcode: f.opcode, event: f.event, time_us: micros(f.time), data: body(&f.data) }
}

/// Чтение консоли страниц вкладки: каждая запись — один раз, у ушедшей страницы — до её выгрузки.
#[derive(Default)]
pub(crate) struct ConsoleTap {
    document: u64,
    read: Marks,
    /// Последние прочитанные запись и исключение по счёту: разрыв до следующего — пропавшие.
    last: (u64, u64),
    /// Учтено ошибок страницы ([`Page::errors`]).
    errors: usize,
    items: Vec<ConsoleItem>,
}

/// Важность записи для человека и фильтра `level`: V8 `ConsoleAPIType` → `MessageErrorLevel`.
fn severity(m: &ConsoleMessage) -> &'static str {
    match m.kind.unwrap_or(m.level) {
        "error" | "assert" => "error",
        "warning" | "warn" => "warn",
        "info" => "info",
        "debug" | "verbose" | "count" | "timeEnd" => "debug",
        _ => "log",
    }
}

/// Запись [`crate::capture::console_items`] для ответа MCP: поля берутся из неё же. Строка 0 — место без строки.
fn console_item(document: u64, m: Option<&ConsoleMessage>, v: &Value) -> ConsoleItem {
    let text = |v: &Value, k: &str| v[k].as_str().unwrap_or_default().to_string();
    let number = |v: &Value, k: &str| v[k].as_u64().unwrap_or(0) as u32;
    let frame = |v: &Value| Frame { function: text(v, "function"), url: text(v, "url"), line: number(v, "line"), column: number(v, "column") };
    let kind = match (m, v["type"].as_str()) {
        (Some(m), _) => if m.kind.is_some() { "console" } else { "browser" },
        (None, Some("unhandledrejection")) => "unhandledrejection",
        _ => "exception",
    };
    ConsoleItem {
        id: 0,
        tab: 0,
        document,
        kind,
        level: m.map_or("error", severity),
        method: m.and_then(|m| m.kind),
        text: text(v, "text"),
        at: Some(frame(v)).filter(|f| !f.url.is_empty() || f.line > 0),
        stack: v["stack"].as_array().into_iter().flatten().map(frame).collect(),
        time_us: None,
        missed: 0,
    }
}

impl ConsoleTap {
    /// Записи после прочитанных по порядку страницы; за ними новые ошибки страницы без своей записи (не загрузился скрипт,
    /// прерван сторожем).
    pub(crate) fn read(&mut self, page: &mut Page) {
        let document = page.document_id();
        if document != self.document {
            *self = ConsoleTap { document, items: std::mem::take(&mut self.items), ..ConsoleTap::default() };
        }
        let errors = page.errors();
        let new = errors.total.saturating_sub(self.errors).min(errors.messages.len());
        self.errors = errors.total;
        let (messages, thrown) = self.read.unread(page);
        let lost = missed(&mut self.last.0, messages.iter().map(|m| m.seq)) + missed(&mut self.last.1, thrown.iter().map(|t| t.nth));
        let first = self.items.len();
        let mut times = thrown.iter().map(|t| t.time);
        for (m, v) in crate::capture::console_items(&messages, &thrown) {
            let time = m.map(|m| m.time).or_else(|| times.next());
            self.items.push(ConsoleItem { time_us: time.map(micros), ..console_item(document, m, &v) });
        }
        if let Some(m) = self.items.get_mut(first) {
            m.missed = lost;
        }
        for text in &errors.messages[errors.messages.len() - new..] {
            // Необработанное исключение уже есть среди записей.
            if !text.starts_with("Uncaught") {
                let own = ConsoleItem { text: text.clone(), ..console_item(document, None, &Value::Null) };
                self.items.push(ConsoleItem { kind: "browser", ..own });
            }
        }
    }

    pub(crate) fn take(&mut self) -> Vec<ConsoleItem> {
        std::mem::take(&mut self.items)
    }
}

impl CapturePage for FullPage {
    fn capture_document(&mut self) -> Result<Option<u64>, String> {
        self.with_page(|p| Some(p.document_id()))
    }

    fn document_requests(&mut self) -> Result<Option<(Vec<u64>, u64)>, String> {
        if !self.has_journal() {
            return Ok(None);
        }
        let own = self.with_page(|p| {
            let watch = p.network_watch();
            let entries = watch.entries_since(0);
            let ids: Vec<u64> = entries.iter().filter_map(|e| watch.record_id(e.seq)).collect();
            // Номера записей страницы — с 0: первый оставшийся равен числу вытесненных.
            let lost = entries.first().map_or(0, |e| e.seq) + (entries.len() - ids.len()) as u64;
            Some((ids, lost))
        })?;
        Ok(own.map(|(mut ids, lost)| {
            ids.extend(ids.first().map_or_else(Vec::new, |first| self.sent_while_leaving(*first)));
            (ids, lost)
        }))
    }

    fn take_console(&mut self) -> Vec<ConsoleItem> {
        self.read_console()
    }

    fn evaluate_isolated(&mut self, expression: &str, await_promise: bool) -> Result<Evaluated, String> {
        evaluate_in(self, AGENT_WORLD, expression, await_promise)
    }

    fn read_page(&mut self, expression: &str) -> Result<Evaluated, String> {
        evaluate_in(self, INTERNAL_WORLD, expression, false)
    }

    fn add_init_script(&mut self, source: &str, isolated: bool) -> Result<u64, String> {
        self.add_script(source, isolated.then_some(AGENT_WORLD), false)
    }

    fn remove_init_script(&mut self, id: u64) -> Result<bool, String> {
        Ok(self.remove_script(id).is_ok())
    }
}
