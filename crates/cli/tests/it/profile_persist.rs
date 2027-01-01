//! Профиль на диске (`--session <dir>`): localStorage и постоянные cookies переживают перезапуск
//! `untra mcp`, как и сессионные (при явном `--session` сеанс восстанавливается, как у Chrome); второй процесс
//! на том же каталоге файлов не портит (ADR 070 п. 6).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// `/set` ставит постоянную и сессионную cookie, `/page` — пустая страница.
fn server() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            std::thread::spawn(move || {
                let mut data = Vec::new();
                let mut b = [0u8; 1024];
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&data).to_string();
                let extra = if head.starts_with("GET /set") {
                    "Set-Cookie: keep=1; Path=/; Max-Age=3600\r\nSet-Cookie: temp=1; Path=/\r\n"
                } else {
                    ""
                };
                let body = "<title>P</title><p>page";
                let r = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(r.as_bytes());
            });
        }
    });
    port
}

struct Mcp {
    child: Child,
    stdin: Option<ChildStdin>,
    out: BufReader<ChildStdout>,
    id: u64,
}

impl Mcp {
    fn start(engine: &str, session: &Path) -> Mcp {
        let mut child = Command::new(env!("CARGO_BIN_EXE_untra"))
            .env("UNTRA_ALLOW_ARCH_MISMATCH", "1")
            .args(["mcp", "--profile", PROFILE, "--engine", engine, "--allow-private", "--session"])
            .arg(session)
            .env_remove("UNTRA_PROFILE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let out = BufReader::new(child.stdout.take().unwrap());
        let mut m = Mcp { child, stdin, out, id: 1 };
        let init = m.request("initialize", json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"0"}}));
        assert_eq!(init["result"]["serverInfo"]["name"], "untra");
        writeln!(m.stdin.as_mut().unwrap(), "{}", json!({"jsonrpc":"2.0","method":"notifications/initialized"})).unwrap();
        m
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let id = self.id;
        writeln!(self.stdin.as_mut().unwrap(), "{}", json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})).unwrap();
        let mut line = String::new();
        loop {
            line.clear();
            assert!(self.out.read_line(&mut line).unwrap() > 0, "сервер закрыл вывод");
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["id"] == id {
                return v;
            }
        }
    }

    fn call(&mut self, name: &str, args: Value) -> String {
        let r = self.request("tools/call", json!({"name": name, "arguments": args}));
        let res = &r["result"];
        assert!(res["isError"] != true, "{r}");
        res["content"][0]["text"].as_str().unwrap_or("").to_string()
    }

    fn nav(&mut self, url: String) {
        self.call("navigate", json!({"url": url}));
    }

    fn eval(&mut self, expr: &str) -> String {
        self.call("evaluate", json!({"expression": expr}))
    }

    /// Штатное завершение: ввод закрыт.
    fn finish(mut self) {
        drop(self.stdin.take());
        assert!(self.child.wait().unwrap().success());
    }

    /// SIGTERM (143) или SIGINT (130): сброс на диск и выход.
    fn terminate(mut self, sig: &str, code: i32) {
        let pid = self.child.id().to_string();
        assert!(Command::new("kill").args([sig, &pid]).status().unwrap().success());
        assert_eq!(self.child.wait().unwrap().code(), Some(code));
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn write_first_run(m: &mut Mcp, port: u16) {
    m.nav(format!("http://127.0.0.1:{port}/set"));
    m.eval("localStorage.setItem('ls', 'v1')");
    // Cookie из `document.cookie` после последнего запроса: на диск — при завершении.
    m.eval("document.cookie = 'js=1; Path=/; Max-Age=3600'");
}

fn check_second_run(m: &mut Mcp, port: u16) {
    m.nav(format!("http://127.0.0.1:{port}/page"));
    assert_eq!(m.eval("localStorage.getItem('ls')"), "\"v1\"");
    let cookies = m.eval("document.cookie");
    assert!(cookies.contains("keep=1") && cookies.contains("js=1"), "{cookies}");
    assert!(cookies.contains("temp=1"), "сессионная cookie восстанавливается вместе с сеансом: {cookies}");
}

fn restart(engine: &str, how: Option<(&str, i32)>) {
    let port = server();
    let dir = tempfile::tempdir().unwrap();
    let mut m = Mcp::start(engine, dir.path());
    write_first_run(&mut m, port);
    // Сессионная cookie в первом запуске есть.
    assert!(m.eval("document.cookie").contains("temp=1"));
    match how {
        Some((sig, code)) => m.terminate(sig, code),
        None => m.finish(),
    }
    let mut m = Mcp::start(engine, dir.path());
    check_second_run(&mut m, port);
    m.finish();
}

fn second_process_does_not_corrupt(engine: &str) {
    let port = server();
    let dir = tempfile::tempdir().unwrap();
    let mut a = Mcp::start(engine, dir.path());
    write_first_run(&mut a, port);
    // Второй процесс на занятом каталоге: пишет только в память.
    let mut b = Mcp::start(engine, dir.path());
    b.nav(format!("http://127.0.0.1:{port}/page"));
    b.eval("localStorage.setItem('ls', 'from-b'); localStorage.setItem('only_b', '1')");
    b.finish();
    a.finish();
    let mut c = Mcp::start(engine, dir.path());
    check_second_run(&mut c, port);
    assert_eq!(c.eval("localStorage.getItem('only_b')"), "null");
    c.finish();
}

/// Записи `cookieStore`, ответов которых страница не ждёт, до конца сессии применены все: последняя — на диске.
fn unawaited_cookie_store_writes_reach_disk(engine: &str) {
    let port = server();
    let dir = tempfile::tempdir().unwrap();
    let mut m = Mcp::start(engine, dir.path());
    m.nav(format!("http://127.0.0.1:{port}/page"));
    assert_eq!(m.eval("for (let i = 0; i < 3000; i++) cookieStore.set('last', String(i)); 1"), "1");
    m.finish();
    let mut m = Mcp::start(engine, dir.path());
    m.nav(format!("http://127.0.0.1:{port}/page"));
    assert_eq!(m.eval("document.cookie"), "\"last=2999\"");
    m.finish();
}

macro_rules! both_engines {
    ($($name:ident => $body:expr),* $(,)?) => {
        mod thread {
            $(#[test] fn $name() { let f: fn(&str) = $body; f("thread") })*
        }
        mod process {
            $(#[test] fn $name() { let f: fn(&str) = $body; f("process") })*
        }
    };
}

both_engines!(
    restart_keeps_local_storage_and_persistent_cookies => |e| super::restart(e, None),
    sigterm_flushes_profile => |e| super::restart(e, Some(("-TERM", 143))),
    sigint_flushes_profile => |e| super::restart(e, Some(("-INT", 130))),
    second_process_does_not_corrupt => super::second_process_does_not_corrupt,
    unawaited_cookie_store_writes_reach_disk => super::unawaited_cookie_store_writes_reach_disk,
);
