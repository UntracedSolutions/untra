//! `Page.printToPDF` и домен `IO` (`IO.read`, `IO.close`). Chrome: `headless::PageHandler::PrintToPDF`
//! (`headless/lib/browser/protocol/page_handler.cc`), `print_to_pdf::GetPrintPagesParams`, `IOHandler` и
//! `DevToolsIOContext`. См. `SPEC.md` `cli`, раздел «Печать».

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};
use untra_cdp::{CdpError, PageReply};
use untra_page::{PrintError, PrintParams};

use super::{CdpBackend, EVAL_WAIT, de_error, int32, op, unsupported};

/// Кусок `IO.read` по умолчанию (`IOHandler::Read`, `kDefaultChunkSize`).
const DEFAULT_CHUNK: usize = 10 * 1024 * 1024;
/// Предел памяти потоков цели (не из Chromium: у Chrome потоки — временные файлы на диске).
pub(super) const TARGET_STREAM_LIMIT: usize = 512 * 1024 * 1024;

/// Поток `IO`: данные, позиция чтения и цель (у Chrome — `DevToolsIOContext` хоста цели: поток видят все
/// её сессии, но не сессия браузера).
struct Stream {
    target: String,
    data: Vec<u8>,
    pos: usize,
}

/// Потоки `IO`, сессии целей и цели, что печатаются сейчас. Порядок замков: `sessions`, затем `streams`.
#[derive(Default)]
pub(super) struct Prints {
    streams: Mutex<HashMap<String, Stream>>,
    sessions: Mutex<HashMap<String, HashSet<String>>>,
    printing: Mutex<HashSet<String>>,
}

/// Номер потока (`DevToolsIOContext`: счётчик на процесс, строкой).
static LAST_HANDLE: AtomicU64 = AtomicU64::new(0);

impl Prints {
    fn streams(&self) -> std::sync::MutexGuard<'_, HashMap<String, Stream>> {
        self.streams.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn sessions(&self) -> std::sync::MutexGuard<'_, HashMap<String, HashSet<String>>> {
        self.sessions.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Сессия цели открыта.
    pub(super) fn open(&self, session: &str, target: &str) {
        self.sessions().entry(target.to_owned()).or_default().insert(session.to_owned());
    }

    pub(super) fn is_open(&self, session: &str, target: &str) -> bool {
        self.sessions().get(target).is_some_and(|s| s.contains(session))
    }

    /// Сессия закрыта; последняя сессия цели уносит её потоки (`DevToolsAgentHostImpl::DetachInternal`:
    /// `io_context_.DiscardAllStreams()`).
    pub(super) fn close(&self, session: &str, target: &str) {
        let mut all = self.sessions();
        let last = all.get_mut(target).is_none_or(|s| {
            s.remove(session);
            s.is_empty()
        });
        if last {
            all.remove(target);
            self.streams().retain(|_, s| s.target != target);
        }
    }

    /// Новый поток цели с данными `data`, созданный сессией `session`; сверх предела памяти потоков цели — ошибка.
    /// Сессия уже отсоединилась — потока нет, есть у цели другие или нет: `PageHandler::PDFCreated` привязан к
    /// `weak_factory_` обработчика этой сессии.
    fn add(&self, session: &str, target: &str, data: Vec<u8>) -> Result<String, CdpError> {
        let sessions = self.sessions();
        if !sessions.get(target).is_some_and(|s| s.contains(session)) {
            return Err(CdpError::server("session closed"));
        }
        let mut all = self.streams();
        let used: usize = all.values().filter(|s| s.target == target).map(|s| s.data.len()).sum();
        if used.saturating_add(data.len()) > TARGET_STREAM_LIMIT {
            return Err(CdpError::server("Stream memory limit of the target exceeded"));
        }
        let handle = (LAST_HANDLE.fetch_add(1, Ordering::Relaxed) + 1).to_string();
        all.insert(handle.clone(), Stream { target: target.to_owned(), data, pos: 0 });
        Ok(handle)
    }
}

/// Необязательное логическое: нет — `false`.
fn flag(p: &Value, k: &str) -> Result<bool, CdpError> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(false),
        Some(v) => v.as_bool().ok_or_else(|| de_error(k, "bool value expected")),
    }
}

/// Необязательное число.
fn number(p: &Value, k: &str) -> Result<Option<f64>, CdpError> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_f64().map(Some).ok_or_else(|| de_error(k, "double value expected")),
    }
}

/// Обязательный `handle` потока.
fn handle(p: &Value) -> Result<&str, CdpError> {
    string(p, "handle")?.ok_or_else(|| de_error("handle", "mandatory field missing"))
}

/// Необязательная строка.
fn string<'a>(p: &'a Value, k: &str) -> Result<Option<&'a str>, CdpError> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_str().map(Some).ok_or_else(|| de_error(k, "string value expected")),
    }
}

/// Параметры `Page.printToPDF`: типы — как у диспетчера Chrome; несделанное (колонтитулы, теги,
/// оглавление) — ошибка, а не молчание.
fn print_params(p: &Value) -> Result<(PrintParams, bool), CdpError> {
    let d = PrintParams::default();
    let landscape = flag(p, "landscape")?;
    let header_footer = flag(p, "displayHeaderFooter")?;
    let print_background = flag(p, "printBackground")?;
    let scale = number(p, "scale")?;
    let paper_width = number(p, "paperWidth")?;
    let paper_height = number(p, "paperHeight")?;
    let margin_top = number(p, "marginTop")?;
    let margin_bottom = number(p, "marginBottom")?;
    let margin_left = number(p, "marginLeft")?;
    let margin_right = number(p, "marginRight")?;
    let page_ranges = string(p, "pageRanges")?;
    string(p, "headerTemplate")?;
    string(p, "footerTemplate")?;
    let prefer_css_page_size = flag(p, "preferCSSPageSize")?;
    let stream = string(p, "transferMode")? == Some("ReturnAsStream");
    let tagged = flag(p, "generateTaggedPDF")?;
    let outline = flag(p, "generateDocumentOutline")?;
    if header_footer {
        return Err(unsupported("Page.printToPDF displayHeaderFooter"));
    }
    if tagged {
        return Err(unsupported("Page.printToPDF generateTaggedPDF"));
    }
    // `@page` (размер, поля, именованные страницы) не сделан: просьба взять размер из CSS —
    // ошибка, а не молчаливый лист из параметров.
    if prefer_css_page_size {
        return Err(unsupported("Page.printToPDF preferCSSPageSize"));
    }
    if outline {
        return Err(unsupported("Page.printToPDF generateDocumentOutline"));
    }
    Ok((
        PrintParams {
            landscape,
            print_background,
            scale: scale.unwrap_or(d.scale),
            paper_width: paper_width.unwrap_or(d.paper_width),
            paper_height: paper_height.unwrap_or(d.paper_height),
            margin_top: margin_top.unwrap_or(d.margin_top),
            margin_bottom: margin_bottom.unwrap_or(d.margin_bottom),
            margin_left: margin_left.unwrap_or(d.margin_left),
            margin_right: margin_right.unwrap_or(d.margin_right),
            page_ranges: page_ranges.unwrap_or_default().to_owned(),
        },
        stream,
    ))
}

/// Ошибка параметров от обработчика: свой текст в `message`, без `data` (у диспетчера — «Invalid parameters»).
fn invalid(message: impl Into<String>) -> CdpError {
    CdpError::new(-32602, message)
}

fn print_error(e: PrintError) -> CdpError {
    if e.is_params() { invalid(e.to_string()) } else { CdpError::server(e.to_string()) }
}

impl CdpBackend {
    /// `Page.printToPDF`, `IO.read`, `IO.close`; прочее — `None`.
    pub(super) fn print_command(&self, session: &str, target: &str, method: &str, p: &Value) -> Option<Result<PageReply, CdpError>> {
        let reply = |result| PageReply { result, ..Default::default() };
        Some(match method {
            "Page.printToPDF" => self.print_pdf(session, target, p).map(reply),
            "IO.read" => self.io_read(Some(target), p).map(reply),
            "IO.close" => self.io_close(Some(target), p).map(reply),
            _ => return None,
        })
    }

    fn print_pdf(&self, session: &str, target: &str, p: &Value) -> Result<Value, CdpError> {
        let (params, stream) = print_params(p)?;
        if !self.prints.printing.lock().unwrap_or_else(|e| e.into_inner()).insert(target.to_owned()) {
            return Err(CdpError::server("Page is already being printed"));
        }
        let out = self.call(target, EVAL_WAIT, op::PrintPdf { params });
        self.prints.printing.lock().unwrap_or_else(|e| e.into_inner()).remove(target);
        let out = out?;
        // Слушатели печати — код страницы: его события и ответы завершённых им обещаний — раньше ответа, и при её ошибке.
        self.after_script(target);
        let bytes = out.map_err(print_error)?.0;
        if stream {
            let handle = self.prints.add(session, target, bytes)?;
            Ok(json!({"data": "", "stream": handle}))
        } else {
            Ok(json!({"data": crate::cdpnet::base64(&bytes)}))
        }
    }

    /// Команды `IO` сессии браузера: своих потоков у неё нет; прочее — `None`.
    pub(super) fn browser_io(&self, method: &str, p: &Value) -> Option<Result<Value, CdpError>> {
        Some(match method {
            "IO.read" => self.io_read(None, p),
            "IO.close" => self.io_close(None, p),
            _ => return None,
        })
    }

    /// `IO.read` потока цели `target` (`None` — сессия браузера).
    fn io_read(&self, target: Option<&str>, p: &Value) -> Result<Value, CdpError> {
        let handle = handle(p)?;
        let offset = int32(p.get("offset"), "offset")?;
        let size = int32(p.get("size"), "size")?;
        let mut all = self.prints.streams();
        let Some(s) = all.get_mut(handle).filter(|s| Some(s.target.as_str()) == target) else {
            // `blob:<uuid>` Chrome читает из хранилища блобов (`IOHandler::Read`): потоков блобов
            // у нас нет, ответ — как у Chrome на неизвестный блоб.
            return Err(if handle.starts_with("blob:") { CdpError::server("Read failed") } else { invalid("Invalid stream handle") });
        };
        let size = match size {
            Some(n) if n <= 0 => return Err(invalid("Invalid max read size")),
            Some(n) => n as usize,
            None => DEFAULT_CHUNK,
        };
        // `DevToolsStreamFile::InnerReadOnFileSequence`: отрицательная позиция — с последнего чтения;
        // за концом записанного — EOF, позиция чтения не меняется.
        let from = offset.filter(|&o| o >= 0).map_or(s.pos, |o| o as usize);
        if from >= s.data.len() {
            return Ok(json!({"base64Encoded": true, "data": "", "eof": true}));
        }
        let to = from.saturating_add(size).min(s.data.len());
        s.pos = to;
        Ok(json!({"base64Encoded": true, "data": crate::cdpnet::base64(&s.data[from..to]), "eof": false}))
    }

    fn io_close(&self, target: Option<&str>, p: &Value) -> Result<Value, CdpError> {
        let handle = handle(p)?;
        let mut all = self.prints.streams();
        match all.get(handle) {
            Some(s) if Some(s.target.as_str()) == target => {
                all.remove(handle);
                Ok(json!({}))
            }
            _ => Err(invalid("Invalid stream handle")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Prints;

    /// Поток создаёт только открытая сессия, последняя сессия цели уносит потоки.
    #[test]
    fn stream_needs_its_session() {
        let p = Prints::default();
        p.open("a", "t");
        p.open("b", "t");
        let kept = p.add("a", "t", vec![1]).unwrap();
        p.close("a", "t");
        assert!(p.add("a", "t", vec![2]).is_err());
        assert!(p.add("b", "other", vec![2]).is_err());
        assert_eq!(p.streams().keys().collect::<Vec<_>>(), [&kept]);
        p.close("b", "t");
        assert!(p.add("b", "t", vec![3]).is_err());
        assert!(p.streams().is_empty());
    }
}
