//! Вывод сбора, который никто не забирает или который не пишется: страница его не ждёт, процесс по сигналу выходит в срок.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use crate::collect_spill::{load, names, untra};

/// Страница пишет в консоль и сеть много больше ёмкости канала (64 КиБ), в разных задачах, и только потом просит `/done`.
const PAGE: &str = "<!DOCTYPE html><p>x</p><script>
let n = 0;
const step = () => {
  for (let i = 0; i < 20; i++) console.log(n + ' ' + 'c'.repeat(1000));
  fetch('/r' + n);
  if (++n < 20) setTimeout(step, 5); else fetch('/done');
};
step();
</script>";

/// Адрес сервера и пути его запросов. `/hang` — та же страница со скриптом, на который ответа нет.
fn server() -> (String, Receiver<String>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let (tell, asked) = channel();
    std::thread::spawn(move || {
        for mut s in l.incoming().flatten() {
            let tell = tell.clone();
            std::thread::spawn(move || {
                let mut lines = BufReader::new(s.try_clone().unwrap()).lines().map_while(Result::ok);
                let first = lines.next().unwrap_or_default();
                let _ = lines.by_ref().take_while(|l| !l.is_empty()).count();
                let path = first.split(' ').nth(1).unwrap_or("").to_string();
                let _ = tell.send(path.clone());
                let (mime, body) = match path.as_str() {
                    "/" => ("text/html", PAGE.to_string()),
                    "/hang" => ("text/html", format!("{PAGE}<script src=/silent></script>")),
                    "/first" => ("text/html", "<!DOCTYPE html><script>for (let i = 0; i < 30; i++) console.log('first ' + i); location.href = '/flood'</script>".into()),
                    "/flood" => ("text/html", "<!DOCTYPE html><script>for (let i = 0; i < 1500; i++) console.log('second ' + i)</script>".into()),
                    "/silent" => {
                        let _ = lines.next();
                        return;
                    }
                    _ => ("text/plain", "b".repeat(5000)),
                };
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    (base, asked)
}

fn asked(paths: &Receiver<String>, want: &str) {
    let end = Instant::now() + Duration::from_secs(60);
    while paths.recv_timeout(end.saturating_duration_since(Instant::now())).unwrap_or_else(|_| panic!("{want} не запрошен: страница стоит")) != want {}
}

/// Сигнал процессу, вывод которого не читают: код выхода. Дольше 15 секунд — провал.
#[cfg(unix)]
fn terminated(mut c: Child) -> Option<i32> {
    assert!(Command::new("kill").args(["-TERM", &c.id().to_string()]).status().unwrap().success());
    let end = Instant::now() + Duration::from_secs(15);
    let status = loop {
        if let Some(s) = c.try_wait().unwrap() {
            break s;
        }
        if Instant::now() > end {
            c.kill().unwrap();
            c.wait().unwrap();
            panic!("после SIGTERM процесс не вышел");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    status.code()
}

/// stdout не читают: страница доходит до конца, SIGTERM завершает процесс в срок — и пока она грузится, и когда команда уже
/// дописывает вывод, и когда не читают ещё и stderr (`run` пишет туда консоль). Недописанного архива не остаётся.
#[cfg(unix)]
fn an_unread_pipe_holds_nobody(cmd: &str) {
    for (page, stderr_read) in [("/hang", true), ("/", true), ("/", false)] {
        let (base, paths) = server();
        let dir = tempfile::tempdir().unwrap();
        let url = format!("{base}{page}");
        let mut args = load(cmd, &url, &["--net-log", "-", "--console-log", "-", "--net-bodies", "--har", "h"]);
        if cmd == "fetch" {
            args.extend(["-o", "page"]);
        }
        let mut c = untra(dir.path(), &args).stdout(Stdio::piped()).spawn().unwrap();
        let mut stderr = c.stderr.take().unwrap();
        let read = move || {
            let mut err = String::new();
            stderr.read_to_string(&mut err).unwrap();
            err
        };
        let mut reader = Some(read);
        let reading = stderr_read.then(|| std::thread::spawn(reader.take().unwrap()));
        asked(&paths, "/done");
        if page == "/" {
            std::thread::sleep(Duration::from_secs(2));
        }
        assert_eq!(terminated(c), Some(143), "{cmd} {page}");
        if let Some(r) = reading {
            let err = r.join().unwrap();
            assert!(err.contains("the capture is incomplete: its output was not taken in time"), "{cmd} {page}: {err}");
        }
        let left: Vec<_> = names(dir.path()).into_iter().filter(|n| n != "page").collect();
        assert!(left.is_empty(), "{cmd} {page}: {left:?}");
    }
}

#[cfg(unix)]
#[test]
fn run_an_unread_pipe_holds_nobody() {
    an_unread_pipe_holds_nobody("run");
}

#[cfg(unix)]
#[test]
fn fetch_an_unread_pipe_holds_nobody() {
    an_unread_pipe_holds_nobody("fetch");
}

/// Канал читают с опозданием: вывод целый и в порядке страницы, код 0.
#[test]
fn a_late_reader_gets_everything() {
    let (base, paths) = server();
    let dir = tempfile::tempdir().unwrap();
    let url = format!("{base}/");
    let c = untra(dir.path(), &load("fetch", &url, &["--console-log", "-", "-o", "page"])).stdout(Stdio::piped()).spawn().unwrap();
    asked(&paths, "/done");
    std::thread::sleep(Duration::from_secs(1));
    let out = c.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let got: Vec<String> = String::from_utf8(out.stdout).unwrap().lines().map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()["text"].as_str().unwrap().split(' ').next().unwrap().to_string()).collect();
    let want: Vec<String> = (0..20).flat_map(|n| std::iter::repeat_n(n.to_string(), 20)).collect();
    assert_eq!(got, want);
}

/// Номера записей у каждого документа свои: оба прочитаны с начала, а вытесненное страницей сочтено по своему документу.
#[test]
fn a_flood_after_a_navigation_is_counted() {
    let (base, _paths) = server();
    let dir = tempfile::tempdir().unwrap();
    let url = format!("{base}/first");
    let out = untra(dir.path(), &load("run", &url, &["--console-log", "c"])).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(err.contains("untra: 500 console messages are missing"), "{}", err.lines().filter(|l| !l.starts_with("console.")).collect::<Vec<_>>().join("\n"));
    let text = std::fs::read_to_string(dir.path().join("c")).unwrap();
    let got: Vec<String> = text.lines().map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()["text"].as_str().unwrap().to_string()).collect();
    let want: Vec<String> = (0..30).map(|n| format!("first {n}")).chain((500..1500).map(|n| format!("second {n}"))).collect();
    assert_eq!(got, want);
}

/// Отказ записи — код 1 и причина; страница при этом отработала.
#[cfg(target_os = "linux")]
#[test]
fn a_refused_write_is_a_failure() {
    let (base, paths) = server();
    let url = format!("{base}/");
    for cmd in ["run", "fetch"] {
        for flag in ["--net-log", "--console-log"] {
            let dir = tempfile::tempdir().unwrap();
            let out = untra(dir.path(), &load(cmd, &url, &[flag, "/dev/full"])).output().unwrap();
            asked(&paths, "/done");
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(1), "{cmd} {flag}: {err}");
            assert!(err.contains("the capture is incomplete: No space left"), "{cmd} {flag}: {err}");
        }
    }
}
