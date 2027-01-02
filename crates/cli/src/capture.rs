//! Консоль и загрузки страницы для сбора `untra mcp`: порядок записей, место и стек. Места в консоли — с 1.

use serde_json::{Value, json};
use untra_page::{Body, CallFrame, ConsoleMessage, LoggedException, NetRecord, NetState, Page};

/// Номера последних прочитанных записи консоли и исключения; 0 — ничего не прочитано. Номера документа растут и не повторяются,
/// даже когда запись стёрта (`console.clear()`) или вытеснена, а новый документ начинает с новых меток (`ConsoleTap::read`).
#[derive(Default)]
pub(crate) struct Marks {
    message: u64,
    exception: u64,
}

impl Marks {
    /// Записи после прочитанных.
    pub fn unread(&mut self, page: &Page) -> (Vec<ConsoleMessage>, Vec<LoggedException>) {
        let messages = page.console_log_after(self.message);
        let thrown = page.exception_log_after(self.exception);
        self.message = messages.last().map_or(self.message, |m| m.seq);
        self.exception = thrown.last().map_or(self.exception, |t| t.order);
        (messages, thrown)
    }
}

/// Записи консоли и исключения по порядку: все вызовы, о которых Chrome шлёт `Runtime.consoleAPICalled`.
/// `None` — исключение, иначе сама запись.
pub(crate) fn console_items<'a>(messages: &'a [ConsoleMessage], thrown: &'a [LoggedException]) -> Vec<(Option<&'a ConsoleMessage>, Value)> {
    let mut thrown = thrown.iter().peekable();
    let mut out = Vec::new();
    for m in messages {
        while let Some(t) = thrown.next_if(|t| t.after < m.seq) {
            out.push((None, thrown_json(t)));
        }
        out.push((Some(m), message_json(m)));
    }
    out.extend(thrown.map(|t| (None, thrown_json(t))));
    out
}

fn stack_json(stack: &[CallFrame]) -> Value {
    stack.iter().map(|f| json!({"function": f.function_name, "url": f.url, "line": f.line + 1, "column": f.column + 1})).collect()
}

fn message_json(m: &ConsoleMessage) -> Value {
    let top = m.stack.first();
    json!({
        "type": "console",
        "text": m.object.as_ref().unwrap_or(&m.text),
        "url": top.map(|f| &f.url).or(m.url.as_ref()),
        "line": top.map(|f| f.line + 1),
        "column": top.map(|f| f.column + 1),
        "stack": stack_json(&m.stack),
    })
}

/// Место — верхний кадр, если он из того же скрипта, что и сообщение (Blink `capture_source_location.cc`); у отклонения
/// своего места нет.
fn exception_json(t: &LoggedException) -> Value {
    let top = t.stack.first().filter(|f| t.url.is_empty() || f.url == t.url);
    let (url, line, column) = top.map_or((&t.url, t.line, t.column), |f| (&f.url, f.line, f.column));
    json!({
        "type": if t.rejection { "unhandledrejection" } else { "exception" },
        "text": t.text,
        "url": url,
        "line": line + 1,
        "column": column + 1,
        "stack": stack_json(&t.stack),
    })
}

/// [`exception_json`]; у отклонения без кадров (`Promise.reject(1)` из скрипта без стека) места нет вовсе, и оно `null`, а не
/// строка 1 пустого адреса.
fn thrown_json(t: &LoggedException) -> Value {
    let mut v = exception_json(t);
    if t.rejection && t.stack.is_empty() && t.url.is_empty() {
        (v["url"], v["line"], v["column"]) = (Value::Null, Value::Null, Value::Null);
    }
    v
}

/// Почему тела загрузки (`Content-Disposition: attachment`) нет: загрузки не разрешены, и загрузчик его не читал. Журнал пишет такой
/// ответ как ответ без тела; отличает их размер на проводе — у прочитанного он есть всегда.
pub(crate) fn unread_download(r: &NetRecord) -> Option<&'static str> {
    let skipped = r.state == NetState::Finished && r.response_body == Body::None && r.encoded_size.is_none();
    let attachment = r.response.as_ref().is_some_and(|a| crate::netloader::attachment(&a.headers).is_some());
    (skipped && attachment).then_some("the browser does not read the body of a download that is not allowed")
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use super::*;

    #[test]
    fn messages_and_exceptions_keep_the_order_of_the_page() {
        let time = SystemTime::UNIX_EPOCH;
        let at = CallFrame { function_name: "f".into(), script_id: "1".into(), url: "http://h/a.js".into(), line: 1, column: 4 };
        let message = |seq, text: &str, kind| ConsoleMessage {
            seq,
            level: "log",
            kind,
            text: text.into(),
            object: None,
            time,
            context: None,
            stack: vec![at.clone()],
            console_context: None,
            worker: None,
            source: None,
            url: None,
            request: None,
        };
        let thrown = |after, order, text: &str| LoggedException {
            text: text.into(),
            rejection: text.contains("in promise"),
            line: 6,
            column: 0,
            url: "http://h/b.js".into(),
            time,
            stack: Vec::new(),
            after,
            order,
            nth: order,
        };
        let out = console_items(&[message(1, "one", None), message(2, "console.groupEnd", Some("endGroup")), message(3, "two", None)], &[thrown(1, 1, "Uncaught"), thrown(3, 2, "Uncaught (in promise)")]).into_iter().map(|i| i.1).collect::<Vec<_>>();
        let seen: Vec<_> = out.iter().map(|v| (v["type"].as_str().unwrap(), v["text"].as_str().unwrap())).collect();
        assert_eq!(seen, [("console", "one"), ("exception", "Uncaught"), ("console", "console.groupEnd"), ("console", "two"), ("unhandledrejection", "Uncaught (in promise)")]);
        assert_eq!((&out[0]["url"], &out[0]["line"], &out[0]["column"]), (&json!("http://h/a.js"), &json!(2), &json!(5)), "места с 1");
        assert_eq!(out[0]["stack"], json!([{"function": "f", "url": "http://h/a.js", "line": 2, "column": 5}]));
        assert_eq!((&out[1]["line"], &out[1]["column"]), (&json!(7), &json!(1)));

        let place = |t: LoggedException| { let v = exception_json(&t); (v["url"].clone(), v["line"].clone(), v["column"].clone()) };
        let own = CallFrame { url: "http://h/b.js".into(), ..at.clone() };
        assert_eq!(place(LoggedException { stack: vec![own], ..thrown(1, 1, "Uncaught") }), (json!("http://h/b.js"), json!(2), json!(5)), "верхний кадр");
        assert_eq!(place(LoggedException { stack: vec![at.clone()], ..thrown(1, 1, "Uncaught") }), (json!("http://h/b.js"), json!(7), json!(1)), "кадр чужого скрипта");
        assert_eq!(place(LoggedException { stack: vec![at.clone()], url: String::new(), line: 0, ..thrown(1, 1, "Uncaught (in promise)") }), (json!("http://h/a.js"), json!(2), json!(5)), "отклонение");

        // Без кадров места нет только у отклонения: безымянный скрипт с известной строкой её сохраняет.
        let bare = |text: &str, line| console_items(&[], &[LoggedException { url: String::new(), line, ..thrown(1, 1, text) }]).remove(0).1;
        let v = bare("Uncaught (in promise) 1", 0);
        assert_eq!((&v["url"], &v["line"], &v["column"], &v["stack"]), (&Value::Null, &Value::Null, &Value::Null, &json!([])));
        let v = bare("Uncaught 1", 6);
        assert_eq!((&v["url"], &v["line"], &v["column"]), (&json!(""), &json!(7), &json!(1)));
    }
}
