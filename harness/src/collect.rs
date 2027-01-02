//! Сборщик эталонов: настоящий Chrome for Testing по CDP через pipe (fd 3/4),
//! запись в `reference/`, чтение `./x ref`, проверка целостности для ratchet.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Once, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::{Out, root};

const COLLECTOR_VERSION: u32 = 4;
const VALUES_JS: &str = include_str!("../collect/values.js");
const REFRESH_JS: &str = include_str!("../collect/refresh.js");
const WIN_OS_PS1: &str = include_str!("../collect/winos.ps1");
const FONTS_JS: &str = include_str!("../collect/fonts.js");
const ISOLATED_JS: &str = include_str!("../collect/isolated.js");

/// Хэш всех скриптов сборщика для `meta.json`.
fn scripts_sha() -> String {
    sha_hex([VALUES_JS, REFRESH_JS, FONTS_JS, ISOLATED_JS, WIN_OS_PS1].join("\u{0}").as_bytes())
}

pub const TMP_BASE: &str = "/Volumes/Untra/tmp";
/// Значения, законно меняющиеся от запуска к запуску: переносятся в раздел `volatile`.
const VOLATILE: &[&str] = &[
    "storage/estimate/quota",
    "storage/estimate/usage",
    "storage/estimate/usageDetails",
    "connection/rtt",
    "connection/downlink",
    "connection/effectiveType",
];

// ---------- платформа и конфигурация ----------

/// ADR 076: эталон Windows снимается из WSL — настоящий chrome.exe через interop.
pub const WIN_PLATFORM: &str = "windows-x64";
/// Chrome for Testing и его временные профили: диск Windows, вне тома. Рядом лежит и чужое — уборка трогает только
/// профили сборщика (`orphan_pid`).
pub const WIN_ROOT: &str = "/mnt/d/untra-win/cft";

/// Сборщик снимает эталон Windows: `UNTRA_COLLECT_PLATFORM=windows-x64` (ADR 076).
pub fn collect_windows() -> bool {
    std::env::var("UNTRA_COLLECT_PLATFORM").ok().as_deref() == Some(WIN_PLATFORM)
}

fn os_arch() -> String {
    if collect_windows() {
        return WIN_PLATFORM.to_string();
    }
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        a => a,
    };
    format!("{}-{arch}", std::env::consts::OS)
}

pub struct Cfg {
    pub version: String,
    pub dir: PathBuf,
}

pub fn cfg() -> Result<Cfg, String> {
    let text = std::fs::read_to_string(root().join("versions.toml")).map_err(|e| e.to_string())?;
    let t: toml::Table = text.parse().map_err(|e| format!("versions.toml: {e}"))?;
    let c = t
        .get("tools")
        .and_then(|v| v.get("chrome_for_testing"))
        .ok_or("versions.toml: нет tools.chrome_for_testing")?;
    let get = |k: &str| {
        c.get(k)
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .ok_or(format!("versions.toml: нет chrome_for_testing.{k}"))
    };
    Ok(Cfg {
        version: get("version")?,
        dir: PathBuf::from(get("dir")?),
    })
}

pub fn chrome_bin(c: &Cfg) -> Result<PathBuf, String> {
    chrome_bin_for(c, collect_windows())
}

/// То же, но Windows выбирается явно (`./x sites` на платформе ворот windows-x64).
pub fn chrome_bin_for(c: &Cfg, win: bool) -> Result<PathBuf, String> {
    if win {
        // версия — по манифесту рядом с chrome.exe, как каталог версии у прочих ОС
        let d = Path::new(WIN_ROOT).join("chrome-win64");
        if !d.join(format!("{}.manifest", c.version)).exists() {
            return Err(format!("в {} нет Chrome {}", d.display(), c.version));
        }
        return Ok(d.join("chrome.exe"));
    }
    let sub = match os_arch().as_str() {
        "macos-arm64" => "chrome-mac-arm64",
        "macos-x64" => "chrome-mac-x64",
        "linux-x64" => "chrome-linux64",
        o => return Err(format!("сборщик пока не поддерживает {o}")),
    };
    let p = if sub == "chrome-linux64" {
        c.dir.join(sub).join("chrome")
    } else {
        c.dir
            .join(sub)
            .join("Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing")
    };
    if p.exists() {
        Ok(p)
    } else {
        Err(format!("нет бинарника Chrome: {}", p.display()))
    }
}

/// Каталог эталона, с которым сравниваются ворота: `UNTRA_GATE_PLATFORM`
/// (ADR 044), иначе платформа хоста; на хосте macOS — `windows-x64`: профиля
/// macOS нет, Mac проверяет то же, что видит сайт (ADR 148). Сборщик пишет
/// эталон всегда для хоста (для эталона Windows — `windows-x64`, ADR 076).
pub fn gate_platform() -> String {
    // сбор эталона Windows (ADR 076) пишет только в свой каталог, что бы ни стояло в окружении
    if collect_windows() {
        return WIN_PLATFORM.to_string();
    }
    std::env::var("UNTRA_GATE_PLATFORM").ok().filter(|v| !v.is_empty()).unwrap_or_else(host_gate_platform)
}

/// Платформа ворот, когда `UNTRA_GATE_PLATFORM` не задана.
fn host_gate_platform() -> String {
    if std::env::consts::OS == "macos" {
        return WIN_PLATFORM.to_string();
    }
    os_arch()
}

/// Профиль, построенный из эталона платформы ворот (`<платформа>-cft157-ref.json`):
/// ворота, сверяющие с `ref_dir`, запускают untra с профилем той же платформы.
pub fn ref_profile() -> PathBuf {
    root()
        .join("crates/profile/examples")
        .join(format!("{}-cft157-ref.json", gate_platform()))
}

pub fn ref_dir(version: &str) -> PathBuf {
    root()
        .join("reference")
        .join(gate_platform())
        .join(format!("chrome-{version}"))
}

// ---------- CDP через pipe ----------

pub(crate) struct Chrome {
    child: Child,
    /// `None` только в `Drop`: закрытый stdin — сигнал мосту Windows закрыть Chrome.
    stdin: Option<ChildStdin>,
    rx: Receiver<Value>,
    next: u64,
    dir: PathBuf,
    /// События CDP, пришедшие во время `call`/`pump`; копятся только при `keep_events`.
    pub(crate) events: Vec<Value>,
    pub(crate) keep_events: bool,
    /// Воркеры, подключённые `Target.setAutoAttach` с `waitForDebuggerOnStart`: включить им `Network` и отпустить.
    pub(crate) attach_workers: bool,
    /// chrome.exe через мост Windows (ADR 076).
    win: bool,
    /// Последний кадр моста: закрыты ли все процессы Chrome этого запуска.
    ended: Arc<OnceLock<Result<(), String>>>,
    /// Почему мост завершился сам (кадр `untra.error`).
    why: Arc<OnceLock<String>>,
}

/// Ожидание первого ответа CDP: под нагрузкой хоста запуск Chrome занимает десятки секунд.
pub(crate) const START_SECS: u64 = 90;

/// Сколько ждать последнего кадра моста: само завершение под чужой записью на E: занимало 96 с, и до 90 с после него мост
/// ждёт выхода завершённых (`Stop-Chrome` в `winbridge.ps1`). Погибший мост обнаруживается сразу, без этого срока.
const BRIDGE_LIMIT: Duration = Duration::from_secs(240);
/// Сколько ждать ответа отдельной проверки процессов, когда мост погиб или молчит.
const CLOSE_LIMIT: Duration = Duration::from_secs(15);

/// Последний кадр моста: `untra.closed` — процессов этого запуска больше нет, дальше мост только удаляет профиль;
/// `untra.notClosed` — за все попытки не вышли процессы `params.pids`; `params.why` — состояние каждого.
fn bridge_end(frame: &Value) -> Option<Result<(), String>> {
    match frame["method"].as_str()? {
        "untra.closed" => Some(Ok(())),
        "untra.notClosed" => {
            let p = &frame["params"];
            Some(Err(format!("мост Windows не закрыл chrome.exe этого запуска, pid {}: {}", p["pids"], p["why"])))
        }
        _ => None,
    }
}

/// stderr моста: его читать некому (мост переживает сборщик), строки копятся в файле.
fn bridge_log() -> Stdio {
    let p = Path::new(TMP_BASE).join("winbridge.log");
    match std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        Ok(f) => f.into(),
        Err(e) => {
            eprintln!("{}: {e}", p.display());
            Stdio::null()
        }
    }
}

impl Chrome {
    pub(crate) fn start(bin: &Path) -> Result<Chrome, String> {
        Chrome::start_args(bin, &[])
    }

    /// `extra` — дополнительные ключи командной строки (например `--headless=new`).
    pub(crate) fn start_args(bin: &Path, extra: &[&str]) -> Result<Chrome, String> {
        Chrome::start_args_for(bin, extra, collect_windows())
    }

    /// То же, но Chrome Windows выбирается явно, а не окружением сборщика.
    pub(crate) fn start_args_for(bin: &Path, extra: &[&str], win: bool) -> Result<Chrome, String> {
        Chrome::start_args_env(bin, extra, win, &[])
    }

    /// То же, с переменными окружения процесса Chrome (в Windows они доходят через `WSLENV`).
    pub(crate) fn start_args_env(bin: &Path, extra: &[&str], win: bool, env: &[(&str, &str)]) -> Result<Chrome, String> {
        let base = if win {
            win_orphans();
            WIN_ROOT
        } else {
            TMP_BASE
        };
        std::fs::create_dir_all(base).map_err(|e| e.to_string())?;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = Path::new(base).join(format!("ref-chrome-{}-{nanos}", std::process::id()));
        std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
        let mut cmd = if win {
            // ADR 076: мост на стороне Windows запускает chrome.exe с портом на 127.0.0.1
            // Windows и переносит те же кадры CDP (через NUL) между своим stdin/stdout и WebSocket.
            match win_bridge(bin, &dir) {
                Ok(c) => c,
                Err(e) => {
                    let _ = std::fs::remove_dir_all(&dir);
                    return Err(e);
                }
            }
        } else {
            // sh переносит stdin/stdout на fd 3/4, которые Chrome читает и пишет при
            // --remote-debugging-pipe; так обходимся без unsafe.
            let mut c = Command::new("/bin/sh");
            c.arg("-c")
                .arg(r#"exec "$0" "$@" 3<&0 4>&1"#)
                .arg(bin)
                .arg("--remote-debugging-pipe")
                .arg(format!("--user-data-dir={}", dir.display()));
            chrome_libs(&mut c);
            c
        };
        if !env.is_empty() {
            cmd.envs(env.iter().copied());
            if win {
                let names: Vec<String> = env.iter().map(|(k, _)| format!("{k}/u")).collect();
                cmd.env("WSLENV", names.join(":"));
            }
        }
        cmd.args([
                "--no-first-run",
                "--no-default-browser-check",
                "--use-mock-keychain",
                "--disable-blink-features=AutomationControlled",
            ])
            .args(extra)
            .arg("about:blank")
            .stderr(if win { bridge_log() } else { Stdio::null() });
        Chrome::attach(cmd, dir, win)
    }

    /// Запускает `cmd` (Chrome или мост) и читает его кадры; `dir` — профиль этого запуска.
    pub(crate) fn attach(mut cmd: Command, dir: PathBuf, win: bool) -> Result<Chrome, String> {
        let mut child = match cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(format!("запуск Chrome: {e}"));
            }
        };
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let (tx, rx) = mpsc::channel();
        let ended = Arc::new(OnceLock::new());
        let end = ended.clone();
        let why = Arc::new(OnceLock::new());
        let error = why.clone();
        std::thread::spawn(move || {
            let mut r = BufReader::new(stdout);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match r.read_until(0, &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if buf.last() == Some(&0) {
                            buf.pop();
                        }
                        let Ok(v) = serde_json::from_slice::<Value>(&buf) else {
                            continue;
                        };
                        if win && v["method"] == "untra.error" {
                            let _ = error.set(v["params"]["why"].as_str().unwrap_or("причина не названа").to_string());
                            continue;
                        }
                        if win && let Some(r) = bridge_end(&v) {
                            let _ = end.set(r);
                            break;
                        }
                        if tx.send(v).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        Ok(Chrome {
            child,
            stdin: Some(stdin),
            rx,
            next: 0,
            dir,
            events: Vec::new(),
            keep_events: false,
            attach_workers: false,
            win,
            ended,
            why,
        })
    }

    /// Отправляет команду, не дожидаясь ответа (ответ ляжет в `events` как сообщение без `method`).
    fn send(&mut self, method: &str, params: Value, session: &str) {
        self.next += 1;
        let msg = json!({"id": self.next, "method": method, "params": params, "sessionId": session});
        let Some(stdin) = self.stdin.as_mut() else {
            eprintln!("Chrome закрыт: {method} (сессия {session}) не отправлена");
            return;
        };
        let mut bytes = msg.to_string().into_bytes();
        bytes.push(0);
        if let Err(e) = stdin.write_all(&bytes).and_then(|_| stdin.flush()) {
            eprintln!("запись в Chrome ({method}, сессия {session}): {e}");
        }
    }

    fn on_event(&mut self, v: Value) {
        if self.attach_workers
            && v["method"] == "Target.attachedToTarget"
            && let Some(s) = v["params"]["sessionId"].as_str().map(str::to_string)
        {
            if v["params"]["targetInfo"]["type"].as_str().is_some_and(|t| t.ends_with("worker")) {
                self.send("Network.enable", json!({"maxTotalBufferSize": 200_000_000, "maxResourceBufferSize": 50_000_000}), &s);
            }
            // всё подключённое ждёт отладчика — отпустить, иначе цель висит
            self.send("Runtime.runIfWaitingForDebugger", json!({}), &s);
        }
        if self.keep_events {
            self.events.push(v);
        }
    }

    /// Причина, которую назвал мост Windows, — продолжение текста ошибки; пусто, если моста нет или он молчит.
    fn bridge_why(&self) -> String {
        self.why.get().map(|w| format!("; мост Windows: {w}")).unwrap_or_default()
    }

    pub(crate) fn call(
        &mut self,
        method: &str,
        params: Value,
        session: Option<&str>,
        secs: u64,
    ) -> Result<Value, String> {
        self.next += 1;
        let id = self.next;
        let mut msg = json!({"id": id, "method": method, "params": params});
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        let mut bytes = serde_json::to_vec(&msg).map_err(|e| e.to_string())?;
        bytes.push(0);
        let stdin = self.stdin.as_mut().ok_or("Chrome закрыт")?;
        stdin
            .write_all(&bytes)
            .and_then(|_| stdin.flush())
            .map_err(|e| format!("запись в Chrome ({method}): {e}"))?;
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let v = match self.rx.recv_timeout(left) {
                Ok(v) => v,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    return Err(format!("{method}: нет ответа за {secs} с{}", self.bridge_why()));
                }
                // канал закрыт: Chrome (или мост Windows) завершился, ждать нечего
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let st = match self.child.try_wait() {
                        Ok(Some(s)) => s.to_string(),
                        _ => "процесс ещё жив".to_string(),
                    };
                    return Err(format!("{method}: Chrome закрыл канал CDP ({st}){}", self.bridge_why()));
                }
            };
            if v.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(e) = v.get("error") {
                    return Err(format!("{method}: {e}"));
                }
                return Ok(v.get("result").cloned().unwrap_or(Value::Null));
            }
            self.on_event(v);
        }
    }

    /// Ждёт `dur`, складывая приходящие события в `events` (нужен `keep_events`).
    pub(crate) fn pump(&mut self, dur: Duration) {
        let end = Instant::now() + dur;
        while let Ok(v) = self.rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            self.on_event(v);
        }
    }

    pub(crate) fn pid(&self) -> u32 {
        self.child.id()
    }

    pub(crate) fn shutdown(&mut self) {
        let _ = self.call("Browser.close", json!({}), None, 5);
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            if self.ended.get().is_some() || matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Drop for Chrome {
    fn drop(&mut self) {
        // мост Windows по концу stdin закрывает chrome.exe этого запуска, сообщает об этом и сам удаляет профиль
        self.stdin = None;
        if self.win {
            let end = Instant::now() + BRIDGE_LIMIT;
            while Instant::now() < end {
                if self.ended.get().is_some() {
                    break;
                }
                if matches!(self.child.try_wait(), Ok(Some(_))) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            // Drop не возвращает ошибку, а живой Chrome делит E: и процессор со следующей записью: это отказ, не предупреждение
            match closed(&self.ended, || sweep_command(&self.dir), CLOSE_LIMIT) {
                Ok(()) => {}
                Err(e) if !std::thread::panicking() => panic!("{e}; профиль {}", self.dir.display()),
                Err(e) => eprintln!("{e}; профиль {}", self.dir.display()),
            }
            return;
        }
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        // только каталог, созданный в Chrome::start, по точному пути
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Библиотеки Chrome for Testing на Linux без системных пакетов (`UNTRA_CHROME_LIBS` из env.sh):
/// только процессу Chrome. Без них он выходит сразу (код 127, нет libnspr4.so).
pub(crate) fn chrome_libs(cmd: &mut Command) {
    let Some(libs) = std::env::var_os("UNTRA_CHROME_LIBS").filter(|v| !v.is_empty()) else {
        return;
    };
    let mut paths = vec![PathBuf::from(libs)];
    if let Some(old) = std::env::var_os("LD_LIBRARY_PATH") {
        paths.extend(std::env::split_paths(&old));
    }
    if let Ok(v) = std::env::join_paths(paths) {
        cmd.env("LD_LIBRARY_PATH", v);
    }
}

/// Команда моста Windows (`harness/collect/winbridge.ps1`) для chrome.exe `bin`
/// с профилем `dir`; пути переводятся в вид Windows через `wslpath -w`.
pub(crate) fn win_bridge(bin: &Path, dir: &Path) -> Result<Command, String> {
    let script = root().join("harness/collect/winbridge.ps1");
    let mut c = Command::new("powershell.exe");
    c.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(wslpath_w(&script)?)
        .arg(wslpath_w(bin)?)
        .arg(wslpath_w(dir)?);
    Ok(c)
}

/// Страховка уборки Windows (ADR 076): мост закрывает свой Chrome сам, но убитый извне мост
/// оставил бы chrome.exe жить. Тот же скрипт в режиме `-Sweep` закрывает только процессы
/// этого запуска (наш chrome.exe и профиль `dir` в командной строке), затем `dir` удаляется:
/// файлы профиля освобождаются не сразу после выхода процессов.
pub(crate) fn win_cleanup(dir: &Path) {
    let bin = Path::new(WIN_ROOT).join("chrome-win64/chrome.exe");
    if let Ok(mut c) = win_bridge(&bin, dir) {
        let _ = c
            .arg("-Sweep")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(bridge_log())
            .status();
    }
    for _ in 0..40 {
        if std::fs::remove_dir_all(dir).is_ok() || !dir.exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Та же уборка без ожидания: процессы и профиль убирает сам скрипт на стороне Windows. Из WSL файлы на E:
/// удаляются по одному через 9p и под чужой записью держали вызывающего до 130 с (docs/adr/076).
fn win_sweep(dir: &Path) {
    if let Ok(mut c) = sweep_command(dir) {
        let _ = c.stdout(Stdio::null()).spawn();
    }
}

fn sweep_command(dir: &Path) -> Result<Command, String> {
    let bin = Path::new(WIN_ROOT).join("chrome-win64/chrome.exe");
    let mut c = win_bridge(&bin, dir).map_err(|e| format!("процессы chrome.exe этого запуска не проверены: {e}"))?;
    c.arg("-Sweep").stdin(Stdio::null()).stderr(bridge_log());
    Ok(c)
}

/// Закрыт ли Chrome этого запуска. Без кадра мост погиб или ждёт (его не убиваем): решает первый кадр `sweep` — кто жив
/// на входе, до уборки, — или опоздавший кадр самого моста. Ответа нет и за `limit` — отказ: непроверенное закрытым не считается.
/// Процесс `sweep` и после срока намеренно не обрывается и не ждётся: он закрывает Chrome и удаляет профиль.
fn closed(ended: &OnceLock<Result<(), String>>, sweep: impl FnOnce() -> Result<Command, String>, limit: Duration) -> Result<(), String> {
    if let Some(r) = ended.get() {
        return r.clone();
    }
    let mut child = sweep()?.stdout(Stdio::piped()).spawn().map_err(|e| format!("процессы chrome.exe этого запуска не проверены: {e}"))?;
    let stdout = child.stdout.take().expect("stdout");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = BufReader::new(stdout).read_until(0, &mut buf);
        buf.pop();
        let _ = tx.send(serde_json::from_slice::<Value>(&buf).ok().as_ref().and_then(bridge_end));
    });
    let end = Instant::now() + limit;
    loop {
        if let Some(r) = ended.get() {
            return r.clone();
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(Some(r)) => return r,
            Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() < end => {}
            Err(mpsc::RecvTimeoutError::Timeout) => return Err(format!("процессы chrome.exe этого запуска не проверены: нет ответа за {} с", limit.as_secs())),
            Ok(None) | Err(_) => return Err("процессы chrome.exe этого запуска не проверены: проверка вышла без ответа".into()),
        }
    }
}

/// ADR 076: слушатель WSL на 127.0.0.1 chrome.exe видит, только когда WSL пробросит порт
/// на 127.0.0.1 Windows (опрос раз в ~1 с). Ждём, пока порт не станет слушаться на стороне
/// Windows, не подключаясь к нему: подключение было бы лишним запросом к слушателю.
/// Вне сбора эталона Windows ничего не делает.
pub(crate) fn win_wait_listen(port: u16) -> Result<(), String> {
    win_wait_listen_for(port, collect_windows())
}

pub(crate) fn win_wait_listen_for(port: u16, win: bool) -> Result<(), String> {
    if !win {
        return Ok(());
    }
    let script = format!(
        "$g = [Net.NetworkInformation.IPGlobalProperties]::GetIPGlobalProperties(); \
         $d = (Get-Date).AddSeconds(30); while ((Get-Date) -lt $d) {{ \
         if ($g.GetActiveTcpListeners() | Where-Object {{ $_.Port -eq {port} -and \
         $_.Address -eq [Net.IPAddress]::Loopback }}) {{ exit 0 }}; Start-Sleep -Milliseconds 100 }}; exit 1"
    );
    let ok = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if ok {
        Ok(())
    } else {
        Err(format!("порт {port} не проброшен на 127.0.0.1 Windows за 30 с"))
    }
}

/// Остатки прошлых запусков, чей процесс сборщика умер (убит снаружи): профили
/// `ref-chrome-<pid>-…` и `ref-net-chrome-<pid>-…` в `WIN_ROOT` с несуществующим pid.
/// Один раз на процесс и без ожидания: профиль только что вышедшего сборщика мост ещё может удалять сам.
pub(crate) fn win_orphans() {
    static ONCE: Once = Once::new();
    ONCE.call_once(sweep_orphans);
}

fn sweep_orphans() {
    let Ok(rd) = std::fs::read_dir(WIN_ROOT) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if orphan_pid(&name).is_some_and(|pid| !Path::new("/proc").join(pid.to_string()).exists()) {
            win_sweep(&e.path());
        }
    }
}

/// Номер процесса сборщика из имени профиля `ref-chrome-<pid>-<нс>` или `ref-net-chrome-<pid>-<нс>`; другое имя — не наш каталог.
fn orphan_pid(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("ref-chrome-").or_else(|| name.strip_prefix("ref-net-chrome-"))?;
    let (pid, nanos) = rest.split_once('-')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if digits(pid) && digits(nanos) { pid.parse().ok() } else { None }
}

/// Путь на диске Windows переводится без `wslpath`: тот обращается к самому файлу и на занятом E: ждёт вместе с диском.
fn drive_path_w(p: &Path) -> Option<String> {
    let (drive, rest) = p.to_str()?.strip_prefix("/mnt/")?.split_once('/')?;
    let plain = drive.len() == 1 && drive.as_bytes()[0].is_ascii_lowercase() && !rest.split('/').any(|c| matches!(c, "" | "." | ".."));
    plain.then(|| format!("{}:\\{}", drive.to_ascii_uppercase(), rest.replace('/', "\\")))
}

fn wslpath_w(p: &Path) -> Result<String, String> {
    if let Some(w) = drive_path_w(p) {
        return Ok(w);
    }
    let o = Command::new("wslpath")
        .arg("-w")
        .arg(p)
        .output()
        .map_err(|e| format!("wslpath: {e}"))?;
    if !o.status.success() {
        return Err(format!("wslpath -w {}: ошибка", p.display()));
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// Локальный слушатель: отдаёт страницу `/` и возвращает заголовки её запроса.
/// Каждое соединение — в своём потоке (Chrome открывает предварительные сокеты).
fn header_listener() -> Result<(u16, Receiver<Value>), String> {
    let l = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let port = l.local_addr().map_err(|e| e.to_string())?.port();
    win_wait_listen(port)?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let tx = tx.clone();
            std::thread::spawn(move || {
                s.set_read_timeout(Some(Duration::from_secs(30))).ok();
                let mut data = Vec::new();
                let mut b = [0u8; 1024];
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let text = String::from_utf8_lossy(&data).to_string();
                let mut lines = text.split("\r\n");
                let request_line = lines.next().unwrap_or("").to_string();
                let is_root = request_line.starts_with("GET / ");
                // страница с COOP/COEP: нужна только для шага performance.now в изолированном контексте
                let is_isolated = request_line.starts_with("GET /isolated ");
                let (status, body) = if is_root || is_isolated {
                    ("200 OK", "<!doctype html><title>ref</title>")
                } else {
                    ("404 Not Found", "")
                };
                let isolation = if is_isolated {
                    "Cross-Origin-Opener-Policy: same-origin\r\nCross-Origin-Embedder-Policy: require-corp\r\n"
                } else {
                    ""
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/html\r\n{isolation}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes());
                if is_root {
                    let mut headers = Vec::new();
                    for l in lines.take_while(|l| !l.is_empty()) {
                        if let Some((k, v)) = l.split_once(':') {
                            let v = v.trim();
                            let v = if k.eq_ignore_ascii_case("host") {
                                "<host>"
                            } else {
                                v
                            };
                            headers.push(json!([k, v]));
                        }
                    }
                    let _ = tx.send(json!({"request_line": request_line, "headers": headers}));
                }
            });
        }
    });
    Ok((port, rx))
}

// ---------- сбор ----------

struct Snapshot {
    values: Value,
    chrome_product: String,
}

struct PageSession {
    product: String,
    target: String,
    sid: String,
    port: u16,
    hdr: Value,
}

/// Проверяет версию Chrome и открывает страницу локального слушателя (secure context).
fn open_page(ch: &mut Chrome, c: &Cfg) -> Result<PageSession, String> {
    let ver = ch.call("Browser.getVersion", json!({}), None, START_SECS)?;
    let product = ver["product"].as_str().unwrap_or("").to_string();
    if product != format!("Chrome/{}", c.version) {
        return Err(format!("версия Chrome {product}, ожидалась {}", c.version));
    }
    // стартовая страница about:blank должна существовать
    let mut ready = false;
    for _ in 0..40 {
        let t = ch.call("Target.getTargets", json!({}), None, 10)?;
        ready = t["targetInfos"]
            .as_array()
            .is_some_and(|a| a.iter().any(|i| i["type"] == "page"));
        if ready {
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    if !ready {
        return Err("нет страницы about:blank".into());
    }
    // страница с локального слушателя: secure context, заодно снимаются заголовки навигации
    let (port, rx) = header_listener()?;
    let t2 = ch.call(
        "Target.createTarget",
        json!({"url": format!("http://127.0.0.1:{port}/")}),
        None,
        10,
    )?;
    let target = t2["targetId"].as_str().ok_or("нет targetId")?.to_string();
    let hdr = rx
        .recv_timeout(Duration::from_secs(20))
        .map_err(|_| "Chrome не пришёл на слушатель")?;
    let a = ch.call(
        "Target.attachToTarget",
        json!({"targetId": target, "flatten": true}),
        None,
        10,
    )?;
    let sid = a["sessionId"].as_str().ok_or("нет sessionId")?.to_string();
    let mut loaded = false;
    for _ in 0..80 {
        let r = ch.call(
            "Runtime.evaluate",
            json!({"expression": "document.readyState === 'complete' && location.protocol === 'http:'", "returnByValue": true}),
            Some(&sid),
            10,
        )?;
        if r["result"]["value"] == json!(true) {
            loaded = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    if !loaded {
        return Err("страница слушателя не загрузилась".into());
    }
    Ok(PageSession {
        product,
        target,
        sid,
        port,
        hdr,
    })
}

fn collect_once(c: &Cfg, flags: &[&str]) -> Result<Snapshot, String> {
    let bin = chrome_bin(c)?;
    let mut ch = Chrome::start_args(&bin, flags)?;
    let r = (|| -> Result<Snapshot, String> {
        let PageSession {
            product,
            target,
            sid,
            port,
            hdr,
        } = open_page(&mut ch, c)?;
        let ev = ch.call(
            "Runtime.evaluate",
            json!({"expression": VALUES_JS, "awaitPromise": true, "returnByValue": true}),
            Some(&sid),
            150,
        )?;
        if let Some(e) = ev.get("exceptionDetails") {
            return Err(format!("скрипт сбора: {}", e["exception"]["description"]));
        }
        let mut values = ev["result"]["value"].clone();
        if !values.is_object() {
            return Err("скрипт сбора вернул не объект".into());
        }
        if values["screen"].get("error").is_none() {
            values["screen"]["refreshRate"] = collect_refresh(&mut ch, &sid)?;
        }
        values["fonts"] = collect_fonts(&mut ch, &sid, port)?;
        values["timing"]["isolated"] = collect_isolated(&mut ch, &sid, port)?;
        let _ = ch.call("Target.closeTarget", json!({"targetId": target}), None, 10);
        values["request_headers"] = hdr;
        if collect_windows() {
            let os = win_os(&ch.dir)?;
            // `--disable-gpu`: без DComp viz берёт не vsync дисплея (`ExternalBeginFrameSourceWin`), а
            // `DelayBasedBeginFrameSource` с `BeginFrameArgs::DefaultInterval()` = 1/60 с
            // (root_compositor_frame_sink_impl.cc, begin_frame_args.h) — сверка с этим периодом.
            let expect = if flags.contains(&"--disable-gpu") { json!(60) } else { os["primaryDisplay"]["frequencyHz"].clone() };
            check_frequency(&values["screen"]["refreshRate"], &expect)?;
            values["os"] = os;
        }
        Ok(Snapshot {
            values,
            chrome_product: product,
        })
    })();
    ch.shutdown();
    r
}

/// Исполняет выражение на странице локального слушателя в свежем Chrome; результат — строка.
/// Возвращает (строка, продукт Chrome).
pub fn eval_in_chrome(c: &Cfg, expr: &str, secs: u64) -> Result<(String, String), String> {
    eval_in_chrome_args(c, expr, secs, &[])
}

/// То же, с дополнительными ключами командной строки Chrome (пробы; эталоны так не снимаются).
pub fn eval_in_chrome_args(c: &Cfg, expr: &str, secs: u64, extra: &[&str]) -> Result<(String, String), String> {
    let bin = chrome_bin(c)?;
    let mut ch = Chrome::start_args(&bin, extra)?;
    let r = (|| -> Result<(String, String), String> {
        let page = open_page(&mut ch, c)?;
        let ev = ch.call(
            "Runtime.evaluate",
            json!({"expression": expr, "awaitPromise": true, "returnByValue": true}),
            Some(&page.sid),
            secs,
        )?;
        if let Some(e) = ev.get("exceptionDetails") {
            return Err(format!("скрипт сбора: {}", e["exception"]["description"]));
        }
        let s = ev["result"]["value"]
            .as_str()
            .ok_or("скрипт сбора вернул не строку")?
            .to_string();
        let _ = ch.call("Target.closeTarget", json!({"targetId": page.target}), None, 10);
        Ok((s, page.product))
    })();
    ch.shutdown();
    r
}

/// `./x chrome <expr>`: run an expression (must yield a string; promises are awaited) on the local
/// listener page in the reference Chrome. For checking behaviour the references do not record.
pub fn chrome_eval(out: &mut Out, args: &[String]) -> bool {
    let Some(expr) = args.first() else {
        out.line("chrome <JS expression yielding a string>");
        return false;
    };
    let c = match cfg() {
        Ok(c) => c,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    // UNTRA_CHROME_FLAGS — ключи командной строки для пробы (через пробел); эталонов эта команда не пишет
    let flags = std::env::var("UNTRA_CHROME_FLAGS").unwrap_or_default();
    let extra: Vec<&str> = flags.split_whitespace().collect();
    match eval_in_chrome_args(&c, expr, 120, &extra) {
        Ok((s, product)) => {
            out.line(format!("{product}: {s}"));
            true
        }
        Err(e) => {
            out.line(e);
            false
        }
    }
}

/// Настройки Windows, которых страница не сообщает (`winos.ps1`, ADR 083): только чтение.
/// `tmp` — каталог этого запуска в `WIN_ROOT`, его удалит `Chrome::drop`.
fn win_os(tmp: &Path) -> Result<Value, String> {
    let dir = tmp.join("untra-os");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let o = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(wslpath_w(&root().join("harness/collect/winos.ps1"))?)
        .arg(wslpath_w(&dir)?)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("winos.ps1: {e}"))?;
    if !o.status.success() {
        return Err(format!("winos.ps1: {}", String::from_utf8_lossy(&o.stderr).trim()));
    }
    serde_json::from_slice(&o.stdout).map_err(|e| format!("winos.ps1: не JSON: {e}"))
}

/// Замер по кадрам обязан сойтись с режимом основного дисплея: ровная потеря каждого второго
/// кадра по меткам не видна. Расхождение — ошибка сбора, число из ОС в эталон не подставляется.
fn check_frequency(measured: &Value, mode: &Value) -> Result<(), String> {
    match (measured.as_f64(), mode.as_f64()) {
        (Some(m), Some(os)) if (m - os).abs() > 1.0 => {
            Err(format!("screen/refreshRate {m} Гц, а режим основного дисплея {os} Гц"))
        }
        _ => Ok(()),
    }
}

/// Меток кадров в одном замере частоты экрана.
const REFRESH_MARKS: usize = 121;
/// Замеров подряд, пока один не выйдет без заметных пропусков.
const REFRESH_TRIES: usize = 5;

/// Частота экрана по меткам rAF (ADR 083). Длительность делится на число прошедших периодов
/// Σ round(Δi / медиана Δ), поэтому пропущенный кадр результат не сдвигает. Если пропусков и
/// интервалов, не кратных медиане, больше 10 % периодов, медиана сама под сомнением — отказ.
/// Менее 121 метки за 10 с (окно свёрнуто или перекрыто) — `None`.
fn refresh_rate(ts: &[f64]) -> Result<Option<f64>, String> {
    if ts.len() < REFRESH_MARKS {
        return Ok(None);
    }
    let d: Vec<f64> = ts.windows(2).map(|w| w[1] - w[0]).collect();
    let mut sorted = d.clone();
    sorted.sort_by(f64::total_cmp);
    let median = sorted[sorted.len() / 2];
    if median <= 0.0 {
        return Err("метки кадров не растут".into());
    }
    let (mut periods, mut bad) = (0.0, 0.0);
    for x in &d {
        let r = x / median;
        let n = r.round();
        periods += n;
        if n < 1.0 || (r - n).abs() > 0.25 {
            bad += 1.0;
        } else {
            bad += n - 1.0;
        }
    }
    if bad > periods * 0.1 {
        return Err(format!("пропущено или сбито кадров {bad} из {periods}"));
    }
    let hz = 1000.0 * periods / (ts[ts.len() - 1] - ts[0]);
    let whole = hz.round();
    Ok(Some(if (hz - whole).abs() < 0.2 { whole } else { (hz * 100.0).round() / 100.0 }))
}

/// Замер частоты экрана: повтор, пока `refresh_rate` отказывает (нагрузка хоста), не больше
/// `REFRESH_TRIES` раз; дальше — ошибка сбора, а не сомнительное число в эталоне.
fn collect_refresh(ch: &mut Chrome, sid: &str) -> Result<Value, String> {
    let mut last = String::new();
    for _ in 0..REFRESH_TRIES {
        let ev = ch.call(
            "Runtime.evaluate",
            json!({"expression": REFRESH_JS, "awaitPromise": true, "returnByValue": true}),
            Some(sid),
            30,
        )?;
        if let Some(e) = ev.get("exceptionDetails") {
            return Err(format!("скрипт частоты: {}", e["exception"]["description"]));
        }
        let ts: Vec<f64> = ev["result"]["value"]
            .as_array()
            .ok_or("скрипт частоты вернул не массив")?
            .iter()
            .filter_map(Value::as_f64)
            .collect();
        match refresh_rate(&ts) {
            Ok(None) => return Ok(Value::Null),
            // целое пишется целым, как его записал бы JSON.stringify
            #[allow(clippy::cast_possible_truncation)]
            Ok(Some(hz)) if hz.fract() == 0.0 => return Ok(json!(hz as i64)),
            Ok(Some(hz)) => return Ok(json!(hz)),
            Err(e) => last = e,
        }
    }
    Err(format!("screen/refreshRate: {REFRESH_TRIES} замеров подряд негодны: {last}"))
}

/// Локальные шрифты (разрешение `localFonts` выдаётся через CDP уже после снимка `permissions`)
/// и шрифты, которые Chrome подставляет на тестовые узлы (`CSS.getPlatformFontsForNode`).
fn collect_fonts(ch: &mut Chrome, sid: &str, port: u16) -> Result<Value, String> {
    ch.call(
        "Browser.grantPermissions",
        json!({"permissions": ["localFonts"], "origin": format!("http://127.0.0.1:{port}")}),
        None,
        10,
    )?;
    let ev = ch.call(
        "Runtime.evaluate",
        json!({"expression": FONTS_JS, "awaitPromise": true, "returnByValue": true, "userGesture": true}),
        Some(sid),
        60,
    )?;
    if let Some(e) = ev.get("exceptionDetails") {
        return Err(format!("скрипт шрифтов: {}", e["exception"]["description"]));
    }
    let r = ev["result"]["value"].clone();
    let probes = r["probes"].as_array().ok_or("скрипт шрифтов: нет probes")?.clone();
    ch.call("DOM.enable", json!({}), Some(sid), 10)?;
    ch.call("CSS.enable", json!({}), Some(sid), 10)?;
    let doc = ch.call("DOM.getDocument", json!({"depth": 0}), Some(sid), 10)?;
    let root_id = doc["root"]["nodeId"].clone();
    let mut platform = Value::Object(Map::new());
    for p in &probes {
        let id = p["id"].as_str().unwrap_or("");
        let q = ch.call(
            "DOM.querySelector",
            json!({"nodeId": root_id, "selector": format!("#{id}")}),
            Some(sid),
            10,
        )?;
        let fonts = ch.call(
            "CSS.getPlatformFontsForNode",
            json!({"nodeId": q["nodeId"]}),
            Some(sid),
            10,
        )?;
        let list: Vec<Value> = fonts["fonts"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|f| {
                        json!({
                            "familyName": f["familyName"],
                            "postScriptName": f["postScriptName"],
                            "isCustomFont": f["isCustomFont"],
                            "glyphCount": f["glyphCount"],
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let (fam, sample) = (p["family"].as_str().unwrap_or(""), p["sample"].as_str().unwrap_or(""));
        put(&mut platform, &[fam, sample], Value::Array(list));
    }
    Ok(json!({"local": r["local"], "platform": platform, "lineGap": r["lineGap"], "system": r["system"], "defaultSizes": r["defaultSizes"], "defaultFamilies": r["defaultFamilies"]}))
}

/// Шаг `performance.now` на странице с COOP/COEP.
fn collect_isolated(ch: &mut Chrome, sid: &str, port: u16) -> Result<Value, String> {
    ch.call("Page.navigate", json!({"url": format!("http://127.0.0.1:{port}/isolated")}), Some(sid), 10)?;
    for _ in 0..80 {
        let r = ch.call(
            "Runtime.evaluate",
            json!({"expression": "document.readyState === 'complete' && location.pathname === '/isolated'", "returnByValue": true}),
            Some(sid),
            10,
        )?;
        if r["result"]["value"] == json!(true) {
            let ev = ch.call("Runtime.evaluate", json!({"expression": ISOLATED_JS, "returnByValue": true}), Some(sid), 30)?;
            if let Some(e) = ev.get("exceptionDetails") {
                return Err(format!("скрипт isolated: {}", e["exception"]["description"]));
            }
            return Ok(ev["result"]["value"].clone());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err("страница /isolated не загрузилась".into())
}

pub fn canon(v: Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut e: Vec<(String, Value)> = m.into_iter().collect();
            e.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(
                e.into_iter()
                    .map(|(k, v)| (k, canon(v)))
                    .collect::<Map<_, _>>(),
            )
        }
        Value::Array(a) => Value::Array(a.into_iter().map(canon).collect()),
        o => o,
    }
}

fn take(v: &mut Value, path: &[&str]) -> Option<Value> {
    let (first, rest) = path.split_first()?;
    let m = v.as_object_mut()?;
    if rest.is_empty() {
        m.remove(*first)
    } else {
        take(m.get_mut(*first)?, rest)
    }
}

pub fn put(v: &mut Value, path: &[&str], val: Value) {
    let mut cur = v;
    for k in path {
        if !cur.is_object() {
            *cur = Value::Object(Map::new());
        }
        cur = cur
            .as_object_mut()
            .expect("объект")
            .entry(k.to_string())
            .or_insert(Value::Null);
    }
    *cur = val;
}

/// Разделяет снимок на (стабильная часть, volatile).
fn split_volatile(mut values: Value) -> (Value, Value) {
    let mut vol = Value::Object(Map::new());
    for p in VOLATILE {
        let path: Vec<&str> = p.split('/').collect();
        if let Some(x) = take(&mut values, &path) {
            put(&mut vol, &path, x);
        }
    }
    (values, vol)
}

pub(crate) fn diff(a: &Value, b: &Value, path: &str, acc: &mut Vec<String>) {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            let mut keys: Vec<&String> = x.keys().chain(y.keys()).collect();
            keys.sort();
            keys.dedup();
            for k in keys {
                let p = format!("{path}/{k}");
                match (x.get(k), y.get(k)) {
                    (Some(l), Some(r)) => diff(l, r, &p, acc),
                    _ => acc.push(p),
                }
            }
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            for (i, (l, r)) in x.iter().zip(y).enumerate() {
                diff(l, r, &format!("{path}/{i}"), acc);
            }
        }
        _ => {
            if a != b {
                acc.push(path.to_string());
            }
        }
    }
}

pub fn pretty(v: &Value) -> String {
    let mut s = serde_json::to_string_pretty(&canon(v.clone())).expect("json");
    s.push('\n');
    s
}

pub fn sha_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn os_version() -> String {
    if collect_windows() {
        // «Microsoft Windows [Version 10.0.26100.4652]» → 10.0.26100.4652
        return Command::new("cmd.exe")
            .args(["/c", "ver"])
            .output()
            .ok()
            .map(|o| {
                let t = String::from_utf8_lossy(&o.stdout).to_string();
                t.split_whitespace()
                    .find(|w| w.chars().next().is_some_and(|c| c.is_ascii_digit()))
                    .unwrap_or("")
                    .trim_end_matches(']')
                    .to_string()
            })
            .unwrap_or_default();
    }
    Command::new("sw_vers")
        .arg("-productVersion")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

fn snapshot(c: &Cfg, flags: &[&str]) -> Result<(Value, Value, String), String> {
    let s = collect_once(c, flags)?;
    let (stable, vol) = split_volatile(s.values);
    Ok((stable, vol, s.chrome_product))
}

/// Аргументы `collect values`: (--verify, --out, класс GPU; по умолчанию основной).
fn parse_values_args(args: &[String]) -> Result<(bool, Option<&str>, &str), String> {
    let verify = args.iter().any(|a| a == "--verify");
    let to = args.iter().position(|a| a == "--out").and_then(|i| args.get(i + 1)).map(String::as_str);
    let class = match args.iter().position(|a| a == "--class") {
        None => crate::fpcol::CLASSES[0].0,
        Some(i) => args.get(i + 1).map(String::as_str).ok_or("--class требует имя класса")?,
    };
    if !crate::fpcol::is_class(class) {
        return Err(format!("collect values: нет класса GPU «{class}»"));
    }
    Ok((verify, to, class))
}

/// Поля sha256 скриптов прочих сборщиков переносятся из прежнего `meta.json`: `collect values` их не снимает.
fn keep_script_sha(old: &Value, meta: &mut Value) {
    for k in [
        "shape_script_sha256",
        "shape_worker_script_sha256",
        "geom_script_sha256",
        "fp_script_sha256",
        "input_page_sha256",
    ] {
        if let Some(x) = old.get(k) {
            meta[k] = x.clone();
        }
    }
}

pub fn collect(out: &mut Out, args: &[String]) -> bool {
    // Сборщик снимает Chrome хоста и пишет в каталог эталона платформы ворот. Когда эта платформа —
    // умолчание, не равное хосту (Mac → `windows-x64`, ADR 148), запись испортила бы чужой эталон.
    // Сверка (`--verify`) и вывод в файл (`--out`) в эталон не пишут.
    let writes = !args.iter().any(|a| a == "--verify" || a == "--out");
    let explicit = std::env::var("UNTRA_GATE_PLATFORM").is_ok_and(|v| !v.is_empty());
    if writes && !explicit && !collect_windows() && gate_platform() != os_arch() {
        out.line(format!(
            "collect: платформа ворот {} не равна хосту {}; эталон на этом хосте не снимается (ADR 148)",
            gate_platform(),
            os_arch()
        ));
        return false;
    }
    if args.first().map(String::as_str) == Some("net") {
        return crate::net::collect_net(out, &args[1..]);
    }
    if args.first().map(String::as_str) == Some("shape") {
        return crate::shape::collect_shape(out, &args[1..]);
    }
    if args.first().map(String::as_str) == Some("geom") {
        return crate::geom::collect_geom(out, &args[1..]);
    }
    if args.first().map(String::as_str) == Some("fp") {
        return crate::fp::collect_fp(out, &args[1..]);
    }
    if args.first().map(String::as_str) == Some("input") {
        return crate::input::collect_input(out, &args[1..]);
    }
    if args.first().map(String::as_str) == Some("features") {
        return crate::features::collect(out, &args[1..]);
    }
    if args.first().map(String::as_str) == Some("fonts") {
        return collect_fonts_merge(out, "platform");
    }
    if args.first().map(String::as_str) == Some("linegap") {
        return collect_fonts_merge(out, "lineGap");
    }
    if args.first().map(String::as_str) == Some("sysfonts") {
        return collect_fonts_merge(out, "system");
    }
    if args.first().map(String::as_str) == Some("webgl") {
        return match webgl_merge(out) {
            Ok(()) => true,
            Err(e) => {
                out.line(format!("collect webgl: {e}"));
                false
            }
        };
    }
    if args.first().map(String::as_str) == Some("media") {
        return match media_merge(out, args) {
            Ok(()) => true,
            Err(e) => {
                out.line(format!("collect media: {e}"));
                false
            }
        };
    }
    if args.first().map(String::as_str) != Some("values") {
        out.line("collect values|fonts|linegap|sysfonts|webgl|media|net|shape|features|geom|fp|input [--verify] | collect values --out <файл>");
        return false;
    }
    let (verify, to, class) = match parse_values_args(args) {
        Ok(x) => x,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    let primary = class == crate::fpcol::CLASSES[0].0;
    if !primary && !collect_windows() {
        out.line("collect values: классы GPU, кроме нынешнего, снимаются только для windows-x64");
        return false;
    }
    let flags = crate::fp::class_flags(class);
    let c = match cfg() {
        Ok(c) => c,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    let first = match snapshot(&c, &flags) {
        Ok(s) => s,
        Err(e) => {
            out.line(format!("сбор: {e}"));
            return false;
        }
    };
    if verify {
        let second = match snapshot(&c, &flags) {
            Ok(s) => s,
            Err(e) => {
                out.line(format!("сбор (второй): {e}"));
                return false;
            }
        };
        let mut d = Vec::new();
        diff(&canon(first.0), &canon(second.0), "", &mut d);
        if d.is_empty() {
            out.line("collect values --verify: два снимка совпадают (volatile не сравнивается)");
            return true;
        }
        out.line(format!("расхождения между снимками: {}", d.len()));
        for p in d.iter().take(40) {
            out.line(format!("  {p}"));
        }
        return false;
    }
    let mut doc = first.0;
    doc["volatile"] = first.1;
    let gl = gl_meta(&doc);
    let values_txt = pretty(&doc);
    if let Some(f) = to {
        if let Err(e) = std::fs::write(f, &values_txt) {
            out.line(format!("{f}: {e}"));
            return false;
        }
        out.line(format!("записано: {f} (эталон не тронут)"));
        return true;
    }
    if !primary {
        return write_class_values(out, &c, class, &values_txt);
    }
    let dir = ref_dir(&c.version);
    // sha256 файлов, которые снимает не эта команда (net.json), переносятся из прежнего meta.json
    let old_meta = std::fs::read_to_string(dir.join("meta.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .unwrap_or(Value::Null);
    let mut files = old_meta["files"].as_object().cloned().unwrap_or_default();
    files.insert("values.json".into(), json!(sha_hex(values_txt.as_bytes())));
    let meta = json!({
        "arch": os_arch().split('-').nth(1).unwrap_or(""),
        "chrome_product": first.2,
        "chrome_version": c.version,
        "collector_version": COLLECTOR_VERSION,
        "collector_script_sha256": scripts_sha(),
        "files": files,
        "gl": gl,
        "os": os_arch().split('-').next().unwrap_or(""),
        "os_version": os_version(),
    });
    let mut meta = meta;
    keep_script_sha(&old_meta, &mut meta);
    if let Err(e) = std::fs::create_dir_all(&dir)
        .and_then(|_| std::fs::write(dir.join("values.json"), &values_txt))
        .and_then(|_| std::fs::write(dir.join("meta.json"), pretty(&meta)))
    {
        out.line(format!("запись эталона: {e}"));
        return false;
    }
    out.line(format!("записано: {}", dir.display()));
    out.line(format!("values.json: {} байт", values_txt.len()));
    true
}

/// Неосновной класс GPU: `<ref_dir>/gpu/<класс>/values.json`, sha256 — в meta.json класса.
fn write_class_values(out: &mut Out, c: &Cfg, class: &str, values_txt: &str) -> bool {
    let dir = crate::fpcol::class_dir(&ref_dir(&c.version), class);
    let meta_path = dir.join("meta.json");
    let Ok(mut meta) = std::fs::read_to_string(&meta_path)
        .map_err(|e| e.to_string())
        .and_then(|t| serde_json::from_str::<Value>(&t).map_err(|e| e.to_string()))
    else {
        out.line(format!("нет {}: сначала ./x collect fp {class}", meta_path.display()));
        return false;
    };
    meta["files"]["values.json"] = json!(sha_hex(values_txt.as_bytes()));
    if let Err(e) = std::fs::write(dir.join("values.json"), values_txt).and_then(|()| std::fs::write(&meta_path, pretty(&meta))) {
        out.line(format!("запись values.json/meta.json класса: {e}"));
        return false;
    }
    out.line(format!("записано: {}", dir.display()));
    out.line(format!("values.json: {} байт", values_txt.len()));
    true
}

/// Бэкенд ANGLE из строки UNMASKED_RENDERER_WEBGL «ANGLE (<вендор>, <устройство>, <бэкенд>)».
pub(crate) fn angle_backend(renderer: &str) -> Option<String> {
    let inner = renderer.strip_prefix("ANGLE (")?.strip_suffix(')')?;
    inner.rsplit(", ").next().map(str::to_string)
}

/// Что отдавал GPU-стек при съёмке: реальные GL_VENDOR/GL_RENDERER (UNMASKED_*), бэкенд ANGLE и
/// маскированные VENDOR/RENDERER/VERSION — по webgl и webgl2; нужно, чтобы отличать эталон с
/// аппаратным GPU от SwiftShader/WARP.
fn gl_meta(values: &Value) -> Value {
    let mut m = serde_json::Map::new();
    for key in ["webgl", "webgl2"] {
        let g = &values[key];
        if g["available"] != json!(true) {
            m.insert(key.into(), json!({"available": false}));
            continue;
        }
        let renderer = g["unmasked"]["renderer"].as_str();
        m.insert(
            key.into(),
            json!({
                "available": true,
                "GL_VENDOR": g["unmasked"]["vendor"],
                "GL_RENDERER": g["unmasked"]["renderer"],
                "angle_backend": renderer.and_then(angle_backend),
                "VENDOR": g["params"]["VENDOR"],
                "RENDERER": g["params"]["RENDERER"],
                "VERSION": g["params"]["VERSION"],
            }),
        );
    }
    Value::Object(m)
}

/// Число листовых значений (не объектов) в поддереве.
fn leaves(v: &Value) -> usize {
    match v {
        Value::Object(m) => m.values().map(leaves).sum(),
        _ => 1,
    }
}

/// Прежнее поддерево должно целиком совпасть с новым; возвращает число сохранённых значений.
fn check_kept(old: &Value, new: &Value, path: &str) -> Result<usize, String> {
    match old {
        Value::Object(m) => {
            let mut n = 0;
            for (k, v) in m {
                let sub = new.get(k).ok_or_else(|| format!("прежняя проба изменилась или пропала: {path}/{k}; эталон не тронут"))?;
                n += check_kept(v, sub, &format!("{path}/{k}"))?;
            }
            Ok(n)
        }
        _ if old == new => Ok(1),
        _ => Err(format!("прежняя проба изменилась или пропала: {path}; эталон не тронут")),
    }
}

fn fonts_cmd(sub: &str) -> &'static str {
    match sub {
        "lineGap" => "linegap",
        "system" => "sysfonts",
        _ => "fonts",
    }
}

/// `collect fonts` / `collect linegap`: снимает `fonts.js` тем же Chrome и вносит в существующий `values.json`
/// платформы только раздел `fonts/<sub>` (`platform` или `lineGap`). Остальные поля файла не меняются; если
/// значение прежней пробы изменилось — ошибка, ничего не записывается. В `meta.json` — запись в `edits`,
/// хеш `values.json` и хеш скриптов.
fn collect_fonts_merge(out: &mut Out, sub: &str) -> bool {
    match fonts_merge(out, sub) {
        Ok(()) => true,
        Err(e) => {
            out.line(format!("collect {}: {e}", fonts_cmd(sub)));
            false
        }
    }
}

fn fonts_merge(out: &mut Out, sub: &str) -> Result<(), String> {
    let c = cfg()?;
    let dir = ref_dir(&c.version);
    let vpath = dir.join("values.json");
    let mpath = dir.join("meta.json");
    let read = |p: &Path| -> Result<Value, String> {
        let t = std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
        serde_json::from_str(&t).map_err(|e| format!("{}: {e}", p.display()))
    };
    let mut values = read(&vpath)?;
    let mut meta = read(&mpath)?;
    let bin = chrome_bin(&c)?;
    let mut ch = Chrome::start(&bin)?;
    let r = (|| -> Result<Value, String> {
        let page = open_page(&mut ch, &c)?;
        if json!(page.product) != meta["chrome_product"] {
            return Err(format!("Chrome {} не совпадает с эталоном {}", page.product, meta["chrome_product"]));
        }
        let f = collect_fonts(&mut ch, &page.sid, page.port)?;
        let _ = ch.call("Target.closeTarget", json!({"targetId": page.target}), None, 10);
        Ok(f)
    })();
    ch.shutdown();
    let fresh = r?;
    let new = fresh.get(sub).filter(|v| v.is_object()).ok_or_else(|| format!("нет fonts/{sub} в новом снимке"))?;
    let empty = Value::Object(Map::new());
    let old = values["fonts"].get(sub).unwrap_or(&empty).clone();
    if sub == "platform" && !old.is_object() {
        return Err("нет fonts/platform в эталоне".into());
    }
    let kept = check_kept(&old, new, sub)?;
    let added = leaves(new) - kept;
    values["fonts"][sub] = new.clone();
    let txt = pretty(&values);
    meta["files"]["values.json"] = json!(sha_hex(txt.as_bytes()));
    meta["collector_script_sha256"] = json!(scripts_sha());
    let what = if sub == "system" {
        "значений системных шрифтов CSS (font: caption|icon|menu|message-box|small-caption|status-bar, вычисленные font-family, font-size, font-weight, font-style, font-stretch, line-height, font-variant-caps)"
    } else if sub == "lineGap" {
        "проб lineGap (блок с line-height: normal и span внутри, семейство × размер; значений)"
    } else {
        "проб запасных шрифтов (блоки Юникода, письменности, lang для han/kana/hangul)"
    };
    let note = format!(
        "values.json fonts/{sub} — добавлено {added} {what}, снято CfT {} сборщиком `collect {}` (fonts.js); {kept} прежних значений без изменений, остальной values.json не менялся",
        c.version,
        fonts_cmd(sub)
    );
    let mut edits = meta["edits"].as_array().cloned().unwrap_or_default();
    edits.push(json!(note));
    meta["edits"] = Value::Array(edits);
    std::fs::write(&vpath, &txt).map_err(|e| format!("{}: {e}", vpath.display()))?;
    std::fs::write(&mpath, pretty(&meta)).map_err(|e| format!("{}: {e}", mpath.display()))?;
    out.line(format!("fonts/{sub}: прежних {kept}, новых {added}; {}", dir.display()));
    Ok(())
}

/// `collect webgl`: снимает `values.js` тем же Chrome и вносит в существующий `values.json` платформы только
/// `webgl` и `webgl2`. Прежние значения должны совпасть; допустимо одно изменение — параметр `params/*`, который
/// был `null` (фильтр `params` в `values.js` отбрасывал обычные массивы), а теперь массив. Иначе (например другой режим GPU) — ошибка без записи.
fn webgl_merge(out: &mut Out) -> Result<(), String> {
    let c = cfg()?;
    let dir = ref_dir(&c.version);
    let vpath = dir.join("values.json");
    let mpath = dir.join("meta.json");
    let read = |p: &Path| -> Result<Value, String> {
        let t = std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
        serde_json::from_str(&t).map_err(|e| format!("{}: {e}", p.display()))
    };
    let mut values = read(&vpath)?;
    let mut meta = read(&mpath)?;
    let bin = chrome_bin(&c)?;
    let mut ch = Chrome::start(&bin)?;
    let r = (|| -> Result<Value, String> {
        let page = open_page(&mut ch, &c)?;
        if json!(page.product) != meta["chrome_product"] {
            return Err(format!("Chrome {} не совпадает с эталоном {}", page.product, meta["chrome_product"]));
        }
        let ev = ch.call(
            "Runtime.evaluate",
            json!({"expression": VALUES_JS, "awaitPromise": true, "returnByValue": true}),
            Some(&page.sid),
            150,
        )?;
        if let Some(e) = ev.get("exceptionDetails") {
            return Err(format!("скрипт сбора: {}", e["exception"]["description"]));
        }
        let _ = ch.call("Target.closeTarget", json!({"targetId": page.target}), None, 10);
        Ok(ev["result"]["value"].clone())
    })();
    ch.shutdown();
    let fresh = r?;
    let (mut kept, mut added, mut fixed) = (0usize, 0usize, Vec::new());
    for key in ["webgl", "webgl2"] {
        let (old, new) = (values[key].clone(), fresh[key].clone());
        if !new.is_object() || new.get("error").is_some() {
            return Err(format!("нет {key} в новом снимке"));
        }
        kept += check_kept_null_fix(&old, &new, key, &mut fixed)?;
        added += leaves(&new);
        values[key] = new;
    }
    added = added.saturating_sub(kept);
    let txt = pretty(&values);
    meta["files"]["values.json"] = json!(sha_hex(txt.as_bytes()));
    meta["collector_script_sha256"] = json!(scripts_sha());
    let note = format!(
        "values.json webgl, webgl2 — исправлен фильтр params в values.js (строка 186, обнулял обычные Array; ser() массивы умеет): {} параметров null → массив ({}); новых значений {added}; снято CfT {} сборщиком `collect webgl` (values.js); {kept} прежних значений без изменений, остальной values.json не менялся",
        fixed.len(),
        fixed.join(", "),
        c.version
    );
    let mut edits = meta["edits"].as_array().cloned().unwrap_or_default();
    edits.push(json!(note));
    meta["edits"] = Value::Array(edits);
    std::fs::write(&vpath, &txt).map_err(|e| format!("{}: {e}", vpath.display()))?;
    std::fs::write(&mpath, pretty(&meta)).map_err(|e| format!("{}: {e}", mpath.display()))?;
    out.line(format!("webgl/webgl2: прежних {kept}, исправлено {}, новых {added}; {}", fixed.len(), dir.display()));
    Ok(())
}

/// Разделы, которые вносит `collect media`.
const MEDIA_SECTIONS: [&str; 2] = ["permissions", "mediaSupport"];

/// `collect media [--class <класс>]`: снимает `values.js` тем же Chrome и вносит в существующий `values.json`
/// класса GPU только `permissions` и `mediaSupport`. Частота экрана не снимается и не меняется. Без записи —
/// ошибка, если два снимка разошлись, класс GPU не тот (`webgl/unmasked`) или прежнее значение изменилось.
fn media_merge(out: &mut Out, args: &[String]) -> Result<(), String> {
    let (verify, to, class) = parse_values_args(args)?;
    if verify || to.is_some() {
        return Err("--verify и --out не поддержаны".into());
    }
    let primary = class == crate::fpcol::CLASSES[0].0;
    if !primary && !collect_windows() {
        return Err("классы GPU, кроме нынешнего, снимаются только для windows-x64".into());
    }
    let c = cfg()?;
    let root_dir = ref_dir(&c.version);
    let dir = crate::fpcol::class_dir(&root_dir, class);
    let vpath = dir.join("values.json");
    let mpath = dir.join("meta.json");
    let read = |p: &Path| -> Result<Value, String> {
        let t = std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
        serde_json::from_str(&t).map_err(|e| format!("{}: {e}", p.display()))
    };
    let mut values = read(&vpath)?;
    let mut meta = read(&mpath)?;
    let bin = chrome_bin(&c)?;
    let shot = || -> Result<Value, String> {
        let mut ch = Chrome::start_args(&bin, &crate::fp::class_flags(class))?;
        let r = (|| -> Result<Value, String> {
            let page = open_page(&mut ch, &c)?;
            if json!(page.product) != meta["chrome_product"] {
                return Err(format!("Chrome {} не совпадает с эталоном {}", page.product, meta["chrome_product"]));
            }
            let ev = ch.call(
                "Runtime.evaluate",
                json!({"expression": VALUES_JS, "awaitPromise": true, "returnByValue": true}),
                Some(&page.sid),
                150,
            )?;
            if let Some(e) = ev.get("exceptionDetails") {
                return Err(format!("скрипт сбора: {}", e["exception"]["description"]));
            }
            let _ = ch.call("Target.closeTarget", json!({"targetId": page.target}), None, 10);
            Ok(canon(ev["result"]["value"].clone()))
        })();
        ch.shutdown();
        r
    };
    let (first, second) = (shot()?, shot()?);
    let (kept, added, requeried) = merge_media_sections(&mut values, &first, &second)?;
    let txt = pretty(&values);
    meta["files"]["values.json"] = json!(sha_hex(txt.as_bytes()));
    // хеш скриптов хранит только meta.json платформы, у классов GPU его нет
    if primary {
        meta["collector_script_sha256"] = json!(scripts_sha());
    }
    let changed = if requeried {
        "; permissions/top-level-storage-access снято заново: запрос теперь с requestedOrigin (было error:TypeError)"
    } else {
        ""
    };
    let note = format!(
        "values.json permissions, mediaSupport — добавлено {added} значений, снято CfT {} сборщиком `collect media` (values.js), два снимка совпали; {kept} прежних значений без изменений{changed}; остальной values.json не менялся",
        c.version
    );
    let mut edits = meta["edits"].as_array().cloned().unwrap_or_default();
    edits.push(json!(note));
    meta["edits"] = Value::Array(edits);
    std::fs::write(&vpath, &txt).map_err(|e| format!("{}: {e}", vpath.display()))?;
    std::fs::write(&mpath, pretty(&meta)).map_err(|e| format!("{}: {e}", mpath.display()))?;
    out.line(format!("permissions/mediaSupport ({class}): прежних {kept}, новых {added}; {}", dir.display()));
    Ok(())
}

/// Вносит `MEDIA_SECTIONS` из двух совпавших снимков в `values`; при ошибке `values` не тронут.
/// Возвращает (прежних без изменений, новых, переснят ли `top-level-storage-access`). Он единственный
/// может измениться, и только с `error:TypeError`: прежний сборщик не передавал `requestedOrigin`.
fn merge_media_sections(values: &mut Value, first: &Value, second: &Value) -> Result<(usize, usize, bool), String> {
    const REQUERIED: &str = "top-level-storage-access";
    if first["webgl"]["unmasked"] != values["webgl"]["unmasked"] {
        return Err(format!(
            "webgl/unmasked {} не совпадает с эталоном {}: другой класс GPU",
            first["webgl"]["unmasked"], values["webgl"]["unmasked"]
        ));
    }
    let (mut kept, mut total, mut requeried) = (0, 0, false);
    for key in MEDIA_SECTIONS {
        let new = &first[key];
        if !new.is_object() || new.get("error").is_some() {
            return Err(format!("нет {key} в новом снимке"));
        }
        let mut d = Vec::new();
        diff(new, &second[key], key, &mut d);
        if !d.is_empty() {
            return Err(format!("два снимка разошлись: {}", d.join(", ")));
        }
        if has_timeout(new) {
            return Err(format!("{key}: Chrome не ответил в срок"));
        }
        let mut old = values[key].clone();
        if key == "permissions" && old[REQUERIED] == json!("error:TypeError") && new[REQUERIED] != old[REQUERIED] {
            requeried = new.get(REQUERIED).is_some();
            if let Some(m) = old.as_object_mut().filter(|_| requeried) {
                m.remove(REQUERIED);
            }
        }
        kept += check_kept(&old, new, key)?;
        total += leaves(new);
    }
    for key in MEDIA_SECTIONS {
        values[key] = first[key].clone();
    }
    Ok((kept, total - kept - usize::from(requeried), requeried))
}

/// Есть ли в значении ответ `timeout` (`withTimeout` в `values.js`).
fn has_timeout(v: &Value) -> bool {
    match v {
        Value::Object(m) => m.values().any(has_timeout),
        Value::Array(a) => a.iter().any(has_timeout),
        _ => v == "timeout",
    }
}

/// Как `check_kept`, но прежний `null` может стать массивом (его имя пишется в `fixed`).
fn check_kept_null_fix(old: &Value, new: &Value, path: &str, fixed: &mut Vec<String>) -> Result<usize, String> {
    match old {
        Value::Object(m) => {
            let mut n = 0;
            for (k, v) in m {
                let sub = new.get(k).ok_or_else(|| format!("прежнее значение пропало: {path}/{k}; эталон не тронут"))?;
                n += check_kept_null_fix(v, sub, &format!("{path}/{k}"), fixed)?;
            }
            Ok(n)
        }
        Value::Null if new.is_array() && path.contains("/params/") => {
            fixed.push(path.to_string());
            Ok(1)
        }
        _ if old == new => Ok(1),
        _ => Err(format!("прежнее значение изменилось: {path}; эталон не тронут")),
    }
}

// ---------- ./x ref ----------

fn list_refs(out: &mut Out) -> bool {
    let base = root().join("reference");
    let mut found = Vec::new();
    for a in std::fs::read_dir(&base).into_iter().flatten().flatten() {
        for v in std::fs::read_dir(a.path()).into_iter().flatten().flatten() {
            if v.path().join("meta.json").exists() {
                found.push(format!(
                    "{}/{}",
                    a.file_name().to_string_lossy(),
                    v.file_name().to_string_lossy()
                ));
            }
        }
    }
    found.sort();
    if found.is_empty() {
        out.line("эталонов нет: ./x collect values");
        return false;
    }
    out.line("доступные эталоны (путь: <эталон>/values/... или <эталон>/meta/...):");
    for f in found {
        out.line(format!("  {f}"));
    }
    true
}

fn keys_hint(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            let ks: Vec<&str> = m.keys().map(String::as_str).take(12).collect();
            format!(
                "доступно: {}{}",
                ks.join(", "),
                if m.len() > 12 { ", …" } else { "" }
            )
        }
        Value::Array(a) => format!("массив длины {}", a.len()),
        _ => "значение не контейнер".into(),
    }
}

pub fn refcmd(out: &mut Out, args: &[String]) -> bool {
    match args.first().map(String::as_str) {
        None => list_refs(out),
        Some("--check") => ref_check(out),
        Some(p) => {
            let segs: Vec<&str> = p.split('/').filter(|s| !s.is_empty()).collect();
            if segs
                .iter()
                .any(|s| *s == "." || *s == ".." || s.contains('\\'))
            {
                out.line("недопустимый путь");
                return false;
            }
            if segs.len() < 2 {
                return list_refs(out);
            }
            let dir = root().join("reference").join(segs[0]).join(segs[1]);
            if segs.len() == 2 {
                out.line(format!("{}/{}: values, net, shape, meta", segs[0], segs[1]));
                return dir.join("meta.json").exists();
            }
            if !matches!(segs[2], "values" | "meta" | "net" | "shape" | "subresources") {
                out.line("третий сегмент: values, meta, net или shape");
                return false;
            }
            let file = dir.join(format!("{}.json", segs[2]));
            let Ok(text) = std::fs::read_to_string(&file) else {
                out.line(format!("нет эталона: {}/{}/{}", segs[0], segs[1], segs[2]));
                return false;
            };
            let Ok(mut cur) = serde_json::from_str::<Value>(&text) else {
                out.line("эталон не разбирается как JSON");
                return false;
            };
            for s in &segs[3..] {
                let next = match &cur {
                    Value::Object(m) => m.get(*s).cloned(),
                    Value::Array(a) => s.parse::<usize>().ok().and_then(|n| a.get(n).cloned()),
                    _ => None,
                };
                match next {
                    Some(n) => cur = n,
                    None => {
                        out.line(format!("нет ключа {s}: {}", keys_hint(&cur)));
                        return false;
                    }
                }
            }
            let text = match &cur {
                Value::String(s) => s.clone(),
                v => serde_json::to_string_pretty(v).unwrap_or_default(),
            };
            let lines: Vec<&str> = text.lines().collect();
            if lines.len() > 50 {
                for l in &lines[..49] {
                    out.line(*l);
                }
                out.line(format!("… скрыто строк: {}", lines.len() - 49));
            } else {
                for l in lines {
                    out.line(l);
                }
            }
            true
        }
    }
}

// ---------- проверка целостности (ratchet) ----------

pub fn ref_check(out: &mut Out) -> bool {
    let c = match cfg() {
        Ok(c) => c,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    let dir = ref_dir(&c.version);
    let name = format!("{}/chrome-{}", gate_platform(), c.version);
    let Ok(meta_txt) = std::fs::read_to_string(dir.join("meta.json")) else {
        out.line(format!("нет эталона для {name}: ./x collect values"));
        return false;
    };
    let Ok(meta) = serde_json::from_str::<Value>(&meta_txt) else {
        out.line(format!("{name}: meta.json не разбирается"));
        return false;
    };
    let mut ok = true;
    if meta["chrome_version"] != json!(c.version) {
        out.line(format!(
            "{name}: версия в meta.json не совпадает с versions.toml"
        ));
        ok = false;
    }
    // прежние снимки остаются со своей версией сборщика; та же версия — те же скрипты
    if meta["collector_version"] == json!(COLLECTOR_VERSION)
        && meta["collector_script_sha256"] != json!(scripts_sha())
    {
        out.line(format!("{name}: скрипты сборщика v{COLLECTOR_VERSION} изменились после съёмки values.json"));
        ok = false;
    }
    let Some(files) = meta["files"].as_object() else {
        out.line(format!("{name}: в meta.json нет files"));
        return false;
    };
    for f in ["values.json", "net.json", "shape.json"] {
        if !files.contains_key(f) {
            out.line(format!("{name}: в meta.json нет sha256 {f}"));
            ok = false;
        }
    }
    for (f, want) in files {
        match std::fs::read(dir.join(f)) {
            Ok(b) if json!(sha_hex(&b)) == *want => {}
            Ok(_) => {
                out.line(format!("{name}/{f}: sha256 не совпадает с meta.json"));
                ok = false;
            }
            Err(e) => {
                out.line(format!("{name}/{f}: {e}"));
                ok = false;
            }
        }
    }
    if ok {
        out.line(format!("эталон {name}: sha256 совпадают"));
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::{angle_backend, check_frequency, gl_meta, refresh_rate};
    use serde_json::json;

    #[test]
    fn only_own_profiles_are_swept() {
        assert_eq!(super::orphan_pid("ref-chrome-41-1798"), Some(41));
        assert_eq!(super::orphan_pid("ref-net-chrome-42-1798"), Some(42));
        for other in ["chrome-win64", "prof", "ref-chrome-", "ref-chrome-41", "ref-chrome-41-", "ref-chrome-41-x", "ref-chrome-+41-1", "ref-chrome-41-1-2", "d-pt2.0Io7", "my-ref-chrome-41-1"] {
            assert_eq!(super::orphan_pid(other), None, "{other}");
        }
    }

    #[test]
    fn drive_path_is_translated_without_touching_the_disk() {
        let w = |p: &str| super::drive_path_w(std::path::Path::new(p));
        assert_eq!(w("/mnt/d/untra-win/cft/ref-chrome-1-2").as_deref(), Some(r"D:\untra-win\cft\ref-chrome-1-2"));
        for p in ["/mnt/wslg/x", "/Volumes/Untra/x", "/mnt/e", "/mnt/e/../x", "/mnt/e//x", "/mnt/E/x"] {
            assert_eq!(w(p), None, "{p}");
        }
    }

    fn sh(script: &str, arg: &str) -> std::process::Command {
        let mut c = std::process::Command::new("/bin/sh");
        c.args(["-c", script, arg]);
        c
    }

    /// Сборщик против заглушки моста: по концу stdin она пишет последний кадр `frame`. Возвращает текст отказа.
    fn close_with(frame: &str) -> Option<String> {
        let c = sh(r#"cat >/dev/null; printf '%s\0' "$0""#, frame);
        let ch = super::Chrome::attach(c, "/nonexistent/ref-chrome-1-2".into(), true).unwrap();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(ch)));
        r.err().map(|e| e.downcast_ref::<String>().cloned().unwrap_or_default())
    }

    #[test]
    fn bridge_that_left_chrome_running_is_refused() {
        assert_eq!(close_with(r#"{"method":"untra.closed"}"#), None);
        let e = close_with(r#"{"method":"untra.notClosed","params":{"pids":[41,42],"why":["41 gpu-process: завершение: принято"]}}"#).expect("отказ");
        assert!(e.contains("pid [41,42]") && e.contains("41 gpu-process: завершение: принято") && e.contains("ref-chrome-1-2"), "{e}");
    }

    /// Мост завершился с ошибкой: текст сбоя вызова называет её, а не только закрытый канал.
    #[test]
    fn bridge_error_is_named_in_the_call_error() {
        let c = sh(
            r#"head -c 1 >/dev/null; printf '%s\0' "$0" '{"method":"untra.closed"}'; cat >/dev/null"#,
            r#"{"method":"untra.error","params":{"why":"нет DevToolsActivePort за 60 с"}}"#,
        );
        let mut ch = super::Chrome::attach(c, "/nonexistent/ref-chrome-1-2".into(), true).unwrap();
        let e = ch.call("Browser.getVersion", json!({}), None, 10).unwrap_err();
        assert!(e.contains("Chrome закрыл канал CDP") && e.ends_with("; мост Windows: нет DevToolsActivePort за 60 с"), "{e}");
        // мост назвал причину, но ещё убирает процессы: канал открыт, вызов кончается по сроку
        let c = sh(
            r#"printf '%s\0' "$0"; cat >/dev/null; printf '%s\0' '{"method":"untra.closed"}'"#,
            r#"{"method":"untra.error","params":{"why":"нет DevToolsActivePort за 60 с"}}"#,
        );
        let mut ch = super::Chrome::attach(c, "/nonexistent/ref-chrome-1-2".into(), true).unwrap();
        let e = ch.call("Browser.getVersion", json!({}), None, 2).unwrap_err();
        assert!(e.ends_with("нет ответа за 2 с; мост Windows: нет DevToolsActivePort за 60 с"), "{e}");
    }

    /// Последнего кадра нет: молчание моста само по себе ни успех, ни отказ — решает отдельная проверка процессов.
    #[cfg(unix)]
    #[test]
    fn silent_bridge_is_judged_by_a_separate_check() {
        use std::io::{BufRead, BufReader};
        use std::os::unix::process::CommandExt;
        use std::sync::{OnceLock, mpsc};
        use std::time::{Duration, Instant};
        // stderr заглушек — общий канал: первой строкой номер группы, конец — когда вышли все они и их потомки
        let (alive, held) = std::io::pipe().unwrap();
        let stub = |script: &str, frame: &str| {
            let mut c = sh(&format!("echo $$ >&2; {script}"), frame);
            c.process_group(0).stderr(held.try_clone().unwrap());
            c
        };
        let say = r#"printf '%s\0' "$0"; sleep 5"#;
        let limit = Duration::from_secs(2);
        let run = |script: &str, frame: &str| super::closed(&OnceLock::new(), || Ok(stub(script, frame)), limit);
        assert_eq!(run(say, r#"{"method":"untra.closed"}"#), Ok(()));
        let e = run(say, r#"{"method":"untra.notClosed","params":{"pids":[7],"why":["7 browser"]}}"#).unwrap_err();
        assert!(e.contains("pid [7]") && e.contains("7 browser"), "{e}");
        assert!(run("exit 0", "").unwrap_err().contains("вышла без ответа"));
        assert!(run("sleep 5", "").unwrap_err().contains("нет ответа за 2 с"));
        assert_eq!(super::closed(&OnceLock::new(), || Err("нет пути".into()), limit), Err("нет пути".into()));
        // опоздавший кадр самого моста — тоже ответ
        let late = OnceLock::new();
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(500));
                late.set(Ok(())).unwrap();
            });
            assert_eq!(super::closed(&late, || Ok(stub("sleep 5", "")), limit), Ok(()));
        });
        // `closed` их не обрывает: тест дожидается сам, а не вышедших за срок завершает группами (номер занят, пока мы не забрали код)
        drop(held);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || BufReader::new(alive).lines().map_while(Result::ok).try_for_each(|l| tx.send(l)));
        let (end, mut groups) = (Instant::now() + Duration::from_secs(20), Vec::new());
        let out = loop {
            match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(l) => groups.push(l.parse::<u32>().unwrap()),
                Err(e) => break e == mpsc::RecvTimeoutError::Disconnected,
            }
        };
        if !out {
            for g in &groups {
                let _ = std::process::Command::new("kill").args(["-KILL", "--", &format!("-{g}")]).status();
            }
        }
        assert!(out, "заглушки не вышли за 20 с, завершены: {groups:?}");
        assert_eq!(groups.len(), 5, "{groups:?}");
    }

    /// Уборка `winbridge.ps1` на безвредных процессах вместо Chrome: сценарии и ожидания — в самом скрипте.
    #[test]
    fn bridge_closes_by_exit_event_not_by_list() {
        if super::gate_platform() != super::WIN_PLATFORM {
            return;
        }
        let w = |f: &str| super::wslpath_w(&super::root().join("harness/collect").join(f)).unwrap();
        let o = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", &w("winbridge-test.ps1"), &w("winbridge.ps1")])
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    }

    #[test]
    fn values_keep_other_scripts_sha() {
        let old = json!({"shape_script_sha256": "a", "shape_worker_script_sha256": "b", "os": "old"});
        let mut meta = json!({"os": "new"});
        super::keep_script_sha(&old, &mut meta);
        assert_eq!(meta, json!({"os": "new", "shape_script_sha256": "a", "shape_worker_script_sha256": "b"}));
    }

    #[test]
    fn media_merge_keeps_old_values_and_other_sections() {
        let old = json!({
            "screen": {"refreshRate": 165},
            "webgl": {"unmasked": {"renderer": "A"}},
            "permissions": {"camera": "prompt", "top-level-storage-access": "error:TypeError"},
            "mediaSupport": {"canPlayType": {"a": "probably"}},
        });
        let new = json!({
            "webgl": {"unmasked": {"renderer": "A"}},
            "permissions": {"camera": "prompt", "top-level-storage-access": "prompt", "pointer-lock": "granted"},
            "mediaSupport": {"canPlayType": {"a": "probably", "b": ""}},
        });
        let mut v = old.clone();
        assert_eq!(super::merge_media_sections(&mut v, &new, &new).unwrap(), (2, 2, true));
        assert_eq!(v["screen"], old["screen"]);
        assert_eq!(v["permissions"], new["permissions"]);
        assert_eq!(v["mediaSupport"], new["mediaSupport"]);
        // повтор ничего не меняет
        assert_eq!(super::merge_media_sections(&mut v, &new, &new).unwrap(), (5, 0, false));

        // отказ без записи: (путь, значение в снимке, менять ли оба снимка)
        for (path, bad, both) in [
            ("/webgl/unmasked/renderer", json!("B"), true),
            ("/permissions/camera", json!("denied"), true),
            ("/permissions/pointer-lock", json!("timeout"), true),
            ("/mediaSupport/canPlayType/b", json!("maybe"), false),
            ("/mediaSupport", json!({"error": "TypeError"}), true),
        ] {
            let mut first = new.clone();
            *first.pointer_mut(path).unwrap() = bad;
            let second = if both { first.clone() } else { new.clone() };
            let mut v = old.clone();
            assert!(super::merge_media_sections(&mut v, &first, &second).is_err(), "{path}");
            assert_eq!(v, old, "{path}");
        }
    }

    #[test]
    fn values_args_parse_class() {
        let a = |v: &[&str]| v.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        assert_eq!(super::parse_values_args(&a(&["values"])).unwrap(), (false, None, "nvidia-graphite"));
        let x = a(&["values", "--class", "nogpu", "--verify", "--out", "f.json"]);
        assert_eq!(super::parse_values_args(&x).unwrap(), (true, Some("f.json"), "nogpu"));
        assert!(super::parse_values_args(&a(&["values", "--class", "zzz"])).is_err());
        assert!(super::parse_values_args(&a(&["values", "--class"])).is_err());
    }

    #[test]
    fn gl_meta_records_unmasked_and_backend() {
        let r = "ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (Subzero) (0x0000C0DE)), SwiftShader driver)";
        assert_eq!(angle_backend(r).as_deref(), Some("SwiftShader driver"));
        assert_eq!(angle_backend("ANGLE (NVIDIA, GeForce, D3D11)").as_deref(), Some("D3D11"));
        assert_eq!(angle_backend("Mesa"), None);
        let v = json!({
            "webgl": {"available": true, "unmasked": {"vendor": "Google Inc. (Google)", "renderer": r},
                      "params": {"VENDOR": "WebKit", "RENDERER": "WebKit WebGL", "VERSION": "WebGL 1.0"}},
            "webgl2": {"available": false}
        });
        let m = gl_meta(&v);
        assert_eq!(m["webgl"]["GL_VENDOR"], "Google Inc. (Google)");
        assert_eq!(m["webgl"]["angle_backend"], "SwiftShader driver");
        assert_eq!(m["webgl2"]["available"], false);
    }

    #[test]
    fn frequency_must_match_display_mode() {
        // EnumDisplaySettings сообщает целое: 59 при 59,94
        assert!(check_frequency(&json!(59.94), &json!(59)).is_ok());
        assert!(check_frequency(&json!(82.5), &json!(165)).is_err());
        assert!(check_frequency(&json!(null), &json!(165)).is_ok());
    }

    /// Метки с шагом `ms` (точность 0,1 мс, как у страницы); `periods[i]` — периодов до следующей.
    fn marks(ms: f64, periods: impl Iterator<Item = u32>) -> Vec<f64> {
        let mut t = 1000.0;
        let mut v = vec![t];
        for n in periods.take(120) {
            t += ms * f64::from(n);
            v.push(t);
        }
        v.iter().map(|t| (t * 10.0).round() / 10.0).collect()
    }

    #[test]
    fn refresh_rate_survives_missed_frames() {
        for hz in [60.0, 120.0, 144.0, 165.0, 240.0] {
            let ms = 1000.0 / hz;
            assert_eq!(refresh_rate(&marks(ms, std::iter::repeat(1))), Ok(Some(hz)));
            // каждый 20-й кадр пропущен: среднее по меткам дало бы 5 % ошибки
            assert_eq!(refresh_rate(&marks(ms, (0..).map(|i| if i % 20 == 7 { 2 } else { 1 }))), Ok(Some(hz)));
        }
        let hz = refresh_rate(&marks(1000.0 / 59.5, std::iter::repeat(1))).unwrap().unwrap();
        assert!((hz - 59.5).abs() < 0.05, "{hz}");
    }

    #[test]
    fn refresh_rate_refuses_doubtful_series() {
        let ms = 1000.0 / 165.0;
        // 165 Гц, измеренные сборщиком v3 как 101
        assert!(refresh_rate(&marks(ms, (0..).map(|i| if i % 5 < 3 { 2 } else { 1 }))).is_err());
        assert!(refresh_rate(&marks(ms, (0..).map(|i| if i % 4 == 0 { 3 } else { 1 }))).is_err());
        assert!(refresh_rate(&vec![5.0; 121]).is_err());
        assert_eq!(refresh_rate(&marks(ms, std::iter::repeat(1))[..50]), Ok(None));
    }
}
