//! Таймер страницы чаще цены съёма кончается сам, без нового изменения картинки, ввода и команд: последнюю картинку
//! окно получает у каждой команды с `--show`.

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::json;

use crate::cdp::{connect, eval, navigate_wait, open_page, start_args};
use crate::mcp_pages::Mcp;
use crate::show_dump::{DUMP, pictures, png, serve};
use crate::show_unseen::profile_60hz;

/// Раз в 4 мс — чаще цены первых съёмов (8 мс), от скорости машины отказ не зависит. Картинка меняется однажды, потом
/// таймер живёт 8 секунд: свои три просьбы о ней окно за это время тратит.
const HTML: &str = "<!DOCTYPE html><title>Timer</title><style>html{background:#c83030}</style><script>\
    ticks = 0; began = performance.now();\
    id = setInterval(() => { if (++ticks == 2) document.documentElement.style.background = '#3060c0'; if (performance.now() - began > 8000) clearInterval(id) }, 4)</script>";

fn url() -> String {
    let (port, _) = serve(|path| (path == "/").then_some(("text/html", HTML.as_bytes())));
    format!("http://127.0.0.1:{port}/")
}

/// Последняя картинка окна — вся страница после изменения.
fn comes(dir: &Path) -> bool {
    pictures(dir).pop().map(|p| png(&std::fs::read(p).unwrap())).is_some_and(|p| p.page() == Some((0, 0, p.width, p.height)))
}

fn the_last_picture_comes(dir: &Path) {
    let end = Instant::now() + Duration::from_secs(30);
    while !comes(dir) {
        assert!(Instant::now() < end, "кадра после таймера нет, картинок {}", pictures(dir).len());
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Разовая команда: живёт, пока открыто окно.
struct Once(Child);

impl Drop for Once {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn once(command: &str) {
    let dir = tempfile::tempdir().unwrap();
    let shots = dir.path().join("shots");
    std::fs::create_dir(&shots).unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_untra"))
        .args([command, &url(), "--allow-private", "--profile", &profile_60hz(), "--show"])
        .env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" })
        .env_remove("UNTRA_PROXY_PASSWORD")
        .env_remove("WAYLAND_SOCKET")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path().join("xdg"))
        .env(DUMP, &shots)
        // Каталог без срока показа команда не ждёт.
        .env("UNTRA_SHOW_EXIT_MS", "60000")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _child = Once(child);
    the_last_picture_comes(&shots);
}

#[test]
fn over_cdp() {
    let dir = tempfile::tempdir().unwrap();
    let cdp = start_args(&profile_60hz(), "thread", &["--show"], &[(DUMP, dir.path().to_str().unwrap())]);
    let mut s = connect(&cdp);
    let (_, sid) = open_page(&mut s, 1);
    navigate_wait(&mut s, 10, &sid, &url());
    the_last_picture_comes(dir.path());
}

/// Таймер без конца снимает клиент: ни картинки, ни ввода команда не касается.
#[test]
fn over_cdp_after_a_command() {
    let dir = tempfile::tempdir().unwrap();
    let cdp = start_args(&profile_60hz(), "thread", &["--show"], &[(DUMP, dir.path().to_str().unwrap())]);
    let mut s = connect(&cdp);
    let (_, sid) = open_page(&mut s, 1);
    navigate_wait(&mut s, 10, &sid, &url());
    eval(&mut s, 11, &sid, "began = Infinity");
    // Три просьбы окна, через секунду каждая.
    std::thread::sleep(Duration::from_secs(5));
    assert!(!comes(dir.path()), "кадр при живом таймере");
    eval(&mut s, 12, &sid, "clearInterval(id)");
    the_last_picture_comes(dir.path());
}

#[test]
fn over_mcp() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = Mcp::start_env("thread", &profile_60hz(), &["--allow-private", "--show"], &[(DUMP, dir.path().to_str().unwrap())]);
    let (failed, text, _) = m.call("navigate", json!({"url": url()}));
    assert!(!failed, "{text}");
    the_last_picture_comes(dir.path());
}

#[test]
fn in_fetch() {
    once("fetch");
}

#[test]
fn in_run() {
    once("run");
}
