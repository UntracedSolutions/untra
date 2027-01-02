//! Потери сбора не молчат: файл тела, названный в `--net-log`, на месте и после вытеснения, а чего в выводе нет, названо числом.
//! Сервер — свой, на 127.0.0.1.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Stdio;

use serde_json::{Value, json};

use crate::collect_spill::{load, untra};

/// Больше предела памяти журнала (8 МиБ): тело — файлом.
const BIG: usize = 9 << 20;
/// Вместе — больше предела сессии (256 МиБ).
const COUNT: usize = 32;
/// Заголовок ответа: четыреста таких больше предела журнала (`NET_JOURNAL_HEADS`, 64 МиБ).
const HEAD: usize = 200_000;

fn serve(mut s: TcpStream) -> Option<()> {
    let mut lines = BufReader::new(s.try_clone().ok()?).lines().map_while(Result::ok);
    loop {
        let first = lines.next()?;
        let _ = lines.by_ref().take_while(|l| !l.is_empty()).count();
        let path = first.split(' ').nth(1)?.to_string();
        let bulk = format!("<!DOCTYPE html><link rel=icon href='data:,'><script>(async () => {{ for (let i = 0; i < {COUNT}; i++) await (await fetch('/big' + i)).arrayBuffer(); }})()</script>");
        let (mime, body) = match path.as_str() {
            "/bulk" => ("text/html", bulk),
            "/" => ("text/html", "<!DOCTYPE html><title>start</title><link rel=icon href='data:,'>".to_string()),
            "/reject" => ("text/html", "<!DOCTYPE html><link rel=icon href='data:,'><script>Promise.reject(1)</script>".into()),
            p if p.starts_with("/head") => ("text/plain", "h".into()),
            _ => ("text/plain", "b".repeat(BIG)),
        };
        let head = if path.starts_with("/head") { format!("X-Head: {}\r\n", "h".repeat(HEAD)) } else { String::new() };
        write!(s, "HTTP/1.1 200 OK\r\n{head}Content-Type: {mime}\r\nContent-Length: {}\r\n\r\n{body}", body.len()).ok()?;
    }
}

fn server() -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || l.incoming().flatten().for_each(|s| _ = std::thread::spawn(move || serve(s))));
    base
}

/// `cmd` со страницей `url`: код 0, stdout и stderr.
fn go(dir: &std::path::Path, cmd: &str, url: &str, more: &[&str]) -> (String, String) {
    let out = untra(dir, &load(cmd, url, more)).stdout(Stdio::piped()).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{cmd}: {err}");
    (String::from_utf8(out.stdout).unwrap(), err)
}

fn parsed(text: &str) -> Vec<Value> {
    text.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

fn named_files_outlive_the_journal(cmd: &str) {
    let dir = tempfile::tempdir().unwrap();
    // Окно `run` по умолчанию — 1 с; тихая страница кончает его раньше.
    let window = if cmd == "run" { ["--idle-ms", "60000"].as_slice() } else { &[] };
    let (_, err) = go(dir.path(), cmd, &format!("{}/bulk", server()), &[&["--net-log", "n", "--net-bodies"], window].concat());
    let log = parsed(&std::fs::read_to_string(dir.path().join("n")).unwrap());
    let big: Vec<&Value> = log.iter().filter(|v| v["url"].as_str().is_some_and(|u| u.contains("/big"))).collect();
    assert_eq!(big.len(), COUNT);
    for v in big {
        let c = &v["response"]["content"];
        let file = c["file"].as_str().unwrap_or_else(|| panic!("{v}"));
        let len = std::fs::metadata(dir.path().join(file)).map(|m| m.len());
        assert!(len.as_ref().is_ok_and(|n| *n == BIG as u64) && c["truncated"] == false, "{file}: {len:?}");
    }
    assert!(!err.contains("bodies"), "{err}");
}

#[test]
fn run_named_files_outlive_the_journal() {
    named_files_outlive_the_journal("run");
}

#[test]
fn fetch_named_files_outlive_the_journal() {
    named_files_outlive_the_journal("fetch");
}

/// Запросы, не уместившиеся в журнале, в ответе `--json` названы числом, код прежний.
#[test]
fn fetch_json_counts_the_requests_it_lacks() {
    let dir = tempfile::tempdir().unwrap();
    let script = "(async () => { for (let i = 0; i < 400; i++) await (await fetch('/head' + i)).text(); return 1; })()";
    let (out, err) = go(dir.path(), "fetch", &format!("{}/", server()), &["--json", "--eval", script]);
    let v = parsed(&out).remove(0);
    let (kept, lost) = (v["requests"].as_array().unwrap().len() as u64, v["requests_dropped"].as_u64().unwrap_or(0));
    // Ещё один запрос — документ.
    assert!(kept > 0 && lost > 0 && kept + lost == 401, "{kept} и {lost}: {err}");
    assert!(err.contains(&format!("untra: {lost} requests are missing from the JSON")), "{err}");
}

/// У страницы тысяча последних записей, остальные до чтения не дожили.
#[test]
fn fetch_json_counts_the_console_it_lacks() {
    let dir = tempfile::tempdir().unwrap();
    let (out, err) = go(dir.path(), "fetch", &format!("{}/", server()), &["--json", "--eval", "for (let i = 0; i < 1500; i++) console.log(i); 1"]);
    let v = parsed(&out).remove(0);
    assert_eq!((v["console"].as_array().unwrap().len(), &v["console_dropped"]), (1000, &json!(500)), "{err}");
    assert!(err.contains("untra: 500 console messages are missing from the JSON"), "{err}");
}

/// У отклонения без кадров стека места нет: `null`, а не строка 1 пустого адреса.
#[test]
fn a_rejection_without_frames_has_no_place() {
    let dir = tempfile::tempdir().unwrap();
    go(dir.path(), "run", &format!("{}/reject", server()), &["--console-log", "c"]);
    let all = parsed(&std::fs::read_to_string(dir.path().join("c")).unwrap());
    let v = all.iter().find(|v| v["type"] == "unhandledrejection").unwrap_or_else(|| panic!("{all:?}"));
    assert_eq!((&v["url"], &v["line"], &v["column"], &v["stack"]), (&Value::Null, &Value::Null, &Value::Null, &json!([])), "{v}");
}
