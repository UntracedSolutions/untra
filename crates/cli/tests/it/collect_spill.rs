//! Файлы тел больше предела памяти: в них чужие куки и ответы, и после выхода остаётся только названное в журнале.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
/// Больше предела памяти журнала (8 МиБ).
const BIG: usize = 9 << 20;

/// `/` — страница со стилем `/big.css`; `/hang` — ещё и с недосланным `/part` и скриптом без ответа: страница ждёт его.
fn server() -> String {
    Server::start(Duration::ZERO).base
}

/// Сервер и его журнал: принятые запросы и отданные тела, с временем от старта.
struct Server {
    base: String,
    seen: Arc<Mutex<Vec<String>>>,
}

impl Server {
    /// `style` — задержка ответа `/big.css`.
    fn start(style: Duration) -> Server {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (log, began) = (seen.clone(), Instant::now());
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let log = log.clone();
                std::thread::spawn(move || serve(s, style, &|what| log.lock().unwrap().push(format!("{:.2} с {what}", began.elapsed().as_secs_f32()))));
            }
        });
        Server { base, seen }
    }
}

fn serve(mut s: TcpStream, style_delay: Duration, seen: &dyn Fn(String)) {
    let mut lines = BufReader::new(s.try_clone().unwrap()).lines().map_while(Result::ok);
    let first = lines.next().unwrap_or_default();
    seen(format!("принят «{first}»"));
    let _ = lines.by_ref().take_while(|l| !l.is_empty()).count();
    if first.starts_with("GET /silent ") {
        let _ = lines.next();
        return;
    }
    let style = "<!DOCTYPE html><link rel=stylesheet href=/big.css><p>x</p>";
    let (mime, body, more) = match first.split(' ').nth(1).unwrap_or("") {
        "/" => ("text/html", style.to_string(), 0),
        "/hang" => ("text/html", format!("{style}<script>fetch('/part').then(r => r.text())</script><script src=/silent></script>"), 0),
        "/big.css" => ("text/css", format!("/*{}*/", "a".repeat(BIG)), 0),
        "/part" => ("text/plain", "b".repeat(BIG), 1000),
        _ => ("text/plain", String::new(), 0),
    };
    if mime == "text/css" {
        std::thread::sleep(style_delay);
    }
    let sent = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len() + more);
    seen(format!("отдан «{first}», {} байт: {sent:?}", body.len()));
    if more > 0 {
        // Остатка нет: соединение рвёт клиент.
        let _ = lines.next();
    }
}

pub(crate) fn untra(dir: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_untra"));
    c.env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" });
    c.env_remove("UNTRA_PROFILE").current_dir(dir).args(args).args(["--profile", PROFILE, "--allow-private"]);
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    c
}

pub(crate) fn names(dir: &Path) -> Vec<String> {
    let mut all: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    all.sort();
    all
}

/// Дождались ли `f` за 60 с.
#[cfg(unix)]
fn until(f: &dyn Fn() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(60);
    while !f() {
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

/// На чём встала загрузка: файлы тел, процесс и его потоки, запросы у сервера, stderr.
#[cfg(unix)]
fn stuck(mut c: Child, spill: &Path, server: &Server) -> String {
    let files = std::fs::read_dir(spill).map(|d| d.flatten().map(|e| format!("{:?} {:?}", e.file_name(), e.metadata().map(|m| m.len()))).collect::<Vec<_>>());
    let exit = c.try_wait();
    let read = |p: PathBuf| std::fs::read_to_string(p).unwrap_or_default().trim().to_string();
    let threads: Vec<String> = std::fs::read_dir(format!("/proc/{}/task", c.id())).into_iter().flatten().flatten().map(|t| {
        let stat = read(t.path().join("stat"));
        format!("{} {} {}", read(t.path().join("comm")), stat.rsplit(") ").next().unwrap_or("").chars().take(1).collect::<String>(), read(t.path().join("wchan")))
    }).collect();
    let seen = server.seen.lock().unwrap().join("\n  ");
    // Живой процесс держит stderr открытым: дочитать можно только после его конца.
    let _ = c.kill();
    let err = c.wait_with_output().map(|o| String::from_utf8_lossy(&o.stderr).into_owned());
    format!("файлы: {files:?}\nвышел: {exit:?}\nпотоки: {threads:?}\nсервер:\n  {seen}\nstderr: {err:?}")
}

fn log(dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join("n")).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

fn record<'a>(all: &'a [Value], path: &str) -> &'a Value {
    all.iter().find(|v| v["url"].as_str().is_some_and(|u| u.ends_with(path))).unwrap_or_else(|| panic!("нет {path}"))
}

fn har_style(dir: &Path) -> usize {
    let har: Value = serde_json::from_slice(&std::fs::read(dir.join("h")).unwrap()).unwrap();
    let all = har["log"]["entries"].as_array().unwrap();
    let e = all.iter().find(|e| e["request"]["url"].as_str().unwrap().ends_with("/big.css")).unwrap();
    e["response"]["content"]["text"].as_str().unwrap().len()
}

/// `cmd` со страницей `url`; у `fetch` — до конца её запросов.
pub(crate) fn load<'a>(cmd: &'a str, url: &'a str, more: &[&'a str]) -> Vec<&'a str> {
    let wait = if cmd == "fetch" { ["--wait-until", "networkidle0"].as_slice() } else { &[] };
    [&[cmd, url], wait, more].concat()
}

/// Архив и сохранённая страница вобрали тело: файлов рядом нет. Названное в журнале остаётся.
fn only_named_body_files_stay(cmd: &str) {
    let base = server();
    let page = format!("{base}/");
    {
        let go = |dir: &Path, more: &[&str]| {
            let out = untra(dir, &load(cmd, &page, more)).output().unwrap();
            assert!(out.status.success(), "{cmd}: {}", String::from_utf8_lossy(&out.stderr));
        };
        let dir = tempfile::tempdir().unwrap();
        go(dir.path(), &["--har", "h", "--net-bodies"]);
        assert_eq!((names(dir.path()), har_style(dir.path())), (vec!["h".to_string()], BIG + 4), "{cmd}");

        let dir = tempfile::tempdir().unwrap();
        go(dir.path(), &["--net-log", "n", "--save-page", "s"]);
        assert_eq!(names(dir.path()), ["n", "s"], "{cmd}");
        let manifest: Value = serde_json::from_slice(&std::fs::read(dir.path().join("s/manifest.json")).unwrap()).unwrap();
        let file = record(manifest["resources"].as_array().unwrap(), "/big.css")["file"].as_str().unwrap();
        assert_eq!(std::fs::metadata(dir.path().join("s").join(file)).unwrap().len(), BIG as u64 + 4);

        let dir = tempfile::tempdir().unwrap();
        go(dir.path(), &["--net-log", "n", "--net-bodies", "--har", "h", "--save-page", "s"]);
        assert_eq!(names(dir.path()), ["h", "n", "n.bodies", "s"], "{cmd}");
        let log = log(dir.path());
        let file = Path::new(record(&log, "/big.css")["response"]["content"]["file"].as_str().unwrap());
        assert_eq!(std::fs::metadata(file).unwrap().len(), BIG as u64 + 4);
        assert_eq!(names(&dir.path().join("n.bodies")), [file.file_name().unwrap().to_str().unwrap()]);
    }
}

/// `--net-log -`: файлу тела негде лежать, и большое тело — целиком в строке.
#[test]
fn stdout_has_the_whole_body() {
    let page = format!("{}/", server());
    for cmd in ["run", "fetch"] {
        let dir = tempfile::tempdir().unwrap();
        let mut args = load(cmd, &page, &["--net-log", "-", "--net-bodies"]);
        if cmd == "fetch" {
            args.extend(["-o", "page"]);
        }
        let out = untra(dir.path(), &args).stdout(Stdio::piped()).output().unwrap();
        assert!(out.status.success(), "{cmd}: {}", String::from_utf8_lossy(&out.stderr));
        let log: Vec<Value> = std::str::from_utf8(&out.stdout).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        let body = &record(&log, "/big.css")["response"]["content"];
        assert_eq!((body["text"].as_str().unwrap().len(), body.get("truncated"), &body["size"]), (BIG + 4, None, &Value::from(BIG + 4)), "{cmd}");
        assert!(names(dir.path()).iter().all(|n| n == "page"), "{cmd}: {:?}", names(dir.path()));
    }
}

#[test]
fn run_only_named_body_files_stay() {
    only_named_body_files_stay("run");
}

#[test]
fn fetch_only_named_body_files_stay() {
    only_named_body_files_stay("fetch");
}

/// Каталог с таким именем уже был: чужое содержимое цело, даже с именами наших файлов.
#[test]
fn what_was_in_the_directory_stays() {
    let (base, dir) = (server(), tempfile::tempdir().unwrap());
    let old = dir.path().join("h.bodies");
    std::fs::create_dir(&old).unwrap();
    for n in 1..5 {
        std::fs::write(old.join(format!("net-{n}-response.body")), "mine").unwrap();
    }
    let before = names(&old);
    let out = untra(dir.path(), &["run", &format!("{base}/"), "--har", "h", "--net-bodies"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(har_style(dir.path()), BIG + 4);
    assert_eq!(names(&old), before);
    assert!(before.iter().all(|n| std::fs::read(old.join(n)).unwrap() == b"mine"));

    // Пустой каталог пользователя тоже не наш.
    std::fs::create_dir(dir.path().join("e.bodies")).unwrap();
    assert!(untra(dir.path(), &["run", &format!("{base}/"), "--har", "e", "--net-bodies"]).output().unwrap().status.success());
    assert_eq!(names(&dir.path().join("e.bodies")), Vec::<String>::new());
}

/// Ctrl-C и SIGTERM посреди загрузки: вывод дописан, файлов без имени в журнале нет — ни целых, ни недокачанных.
#[cfg(unix)]
fn signals_finish_the_capture(cmd: &str) {
    let stop = |dir: &Path, more: &[&str], spill: &str, sig: &str, code: i32| {
        // Дольше окна `run` по умолчанию (1 с): загрузку кончает сигнал, а не окно.
        let server = Server::start(Duration::from_millis(1500));
        let window = if cmd == "run" { ["--idle-ms", "60000"].as_slice() } else { &[] };
        let c = untra(dir, &load(cmd, &format!("{}/hang", server.base), &[more, window].concat())).spawn().unwrap();
        let spill = dir.join(spill);
        let two = || spill.is_dir() && names(&spill).len() == 2;
        if !until(&two) {
            panic!("{cmd} {sig}, два больших тела: {}", stuck(c, &spill, &server));
        }
        let whole = || std::fs::read_dir(&spill).unwrap().any(|e| e.unwrap().metadata().unwrap().len() == BIG as u64 + 4);
        if !until(&whole) {
            panic!("{cmd} {sig}, стиль дочитан: {}", stuck(c, &spill, &server));
        }
        signal(c, sig, code);
    };
    for (sig, code) in SIGNALS {
        let dir = tempfile::tempdir().unwrap();
        stop(dir.path(), &["--har", "h", "--net-bodies"], "h.bodies", sig, code);
        assert_eq!((names(dir.path()), har_style(dir.path())), (vec!["h".to_string()], BIG + 4), "{cmd} {sig}");

        let dir = tempfile::tempdir().unwrap();
        stop(dir.path(), &["--net-log", "n", "--net-bodies"], "n.bodies", sig, code);
        let log = log(dir.path());
        assert_eq!(record(&log, "/part")["error"], "net::ERR_ABORTED", "{cmd} {sig}");
        let file = Path::new(record(&log, "/big.css")["response"]["content"]["file"].as_str().unwrap());
        assert_eq!(names(&dir.path().join("n.bodies")), [file.file_name().unwrap().to_str().unwrap()], "{cmd} {sig}: {}", record(&log, "/part"));
    }
}

#[cfg(unix)]
const SIGNALS: [(&str, i32); 2] = [("-TERM", 143), ("-INT", 130)];

/// Сигнал своему процессу `c`: выход с кодом `code`.
#[cfg(unix)]
fn signal(mut c: Child, sig: &str, code: i32) {
    assert!(Command::new("kill").args([sig, &c.id().to_string()]).status().unwrap().success());
    assert_eq!(c.wait().unwrap().code(), Some(code), "{sig}");
}

#[cfg(unix)]
#[test]
fn run_signals_finish_the_capture() {
    signals_finish_the_capture("run");
}

#[cfg(unix)]
#[test]
fn fetch_signals_finish_the_capture() {
    signals_finish_the_capture("fetch");
}

/// Сигнал до первого ответа: архив всё равно целый, каталога тел нет.
#[cfg(unix)]
#[test]
fn signals_before_the_answer_leave_a_whole_archive() {
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let page = format!("http://{}/", silent.local_addr().unwrap());
    for cmd in ["fetch", "run"] {
        for (sig, code) in SIGNALS {
            let dir = tempfile::tempdir().unwrap();
            let c = untra(dir.path(), &load(cmd, &page, &["--har", "h", "--net-bodies"])).spawn().unwrap();
            let _held = silent.accept().unwrap();
            assert!(dir.path().join("h.bodies").is_dir());
            signal(c, sig, code);
            assert_eq!(names(dir.path()), ["h"], "{cmd} {sig}");
            let har: Value = serde_json::from_slice(&std::fs::read(dir.path().join("h")).unwrap()).unwrap();
            assert!(har["log"]["entries"].is_array(), "{cmd} {sig}");
        }
    }
}
