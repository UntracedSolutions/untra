//! События доменов `Log` и `Runtime` режима `untra cdp`, собираемые из журналов страницы. Чистые функции без страницы.

use std::time::UNIX_EPOCH;

use serde_json::{Value, json};
use untra_page::CallFrame;

use crate::pageop::{BindingRec, LogRec, ThrownRec};

/// Уровень журнала страницы → `Log.LogEntry.level` (`verbose`, `info`, `warning`, `error`).
fn log_level(level: &str) -> &'static str {
    match level {
        "error" | "assert" => "error",
        "warn" | "warning" => "warning",
        "debug" | "trace" => "verbose",
        _ => "info",
    }
}

/// `Log.entryAdded` для сообщения браузера (Blink `InspectorLogAgent::ConsoleMessageAdded`): источник, уровень, текст,
/// время в миллисекундах и URL — если он есть у сообщения.
/// `requested` — [`crate::cdpnet::NetScope::requested`] загрузки `loader_id`.
pub(crate) fn log_entry_event(r: &LogRec, loader_id: &str, requested: bool) -> (String, Value) {
    let ms = r.time.duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64() * 1000.0);
    let mut entry = json!({"source": r.source, "level": log_level(&r.level), "text": r.text, "timestamp": ms});
    if let Some(url) = &r.url {
        entry["url"] = json!(url);
    }
    if let Some(seq) = r.request {
        entry["networkRequestId"] = json!(crate::cdpnet::id_of(loader_id, seq, requested));
    }
    ("Log.entryAdded".to_string(), json!({"entry": entry}))
}

/// `Runtime.bindingCalled` (V8 `V8RuntimeAgentImpl::bindingCalled`): имя, строка и контекст вызванной функции —
/// по событию на каждую сессию, добавившую привязку (`untraSession`, `cdp/SPEC.md`).
pub(crate) fn binding_called_events(c: &BindingRec) -> impl Iterator<Item = (String, Value)> {
    c.sessions.iter().map(|s| ("Runtime.bindingCalled".to_string(), json!({"name": c.name, "payload": c.payload, "executionContextId": c.context, "untraSession": s})))
}

/// `Runtime.exceptionThrown` (V8 `V8ConsoleMessage::reportToFrontend`, ветка исключения); `args` — готовый
/// `RemoteObject` брошенного значения, `context` — контекст исключения. Место — верхний кадр стека, если он из того же
/// скрипта, что и сообщение (Blink `capture_source_location.cc`).
pub(crate) fn exception_thrown_event(t: &ThrownRec, id: u64, context: Option<u64>, exception: Option<Value>) -> (String, Value) {
    let ms = t.time.duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64() * 1000.0);
    let (line, column) = t.stack.first().filter(|f| f.url == t.url).map_or((t.line, t.column), |f| (f.line, f.column));
    let mut d = json!({"exceptionId": id, "text": t.text, "lineNumber": line, "columnNumber": column});
    if let Some(f) = t.stack.first() {
        d["scriptId"] = json!(f.script_id);
    }
    if !t.url.is_empty() {
        d["url"] = json!(t.url);
    }
    if !t.stack.is_empty() {
        d["stackTrace"] = stack_trace(&t.stack);
    }
    if let Some(c) = context {
        d["executionContextId"] = json!(c);
    }
    if let Some(v) = exception {
        d["exception"] = v;
    }
    ("Runtime.exceptionThrown".to_string(), json!({"timestamp": ms, "exceptionDetails": d}))
}

/// `Runtime.StackTrace`.
pub(crate) fn stack_trace(stack: &[CallFrame]) -> Value {
    let frames: Vec<Value> = stack
        .iter()
        .map(|f| json!({"functionName": f.function_name, "scriptId": f.script_id, "url": f.url, "lineNumber": f.line, "columnNumber": f.column}))
        .collect();
    json!({"callFrames": frames})
}
