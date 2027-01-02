//! `./x capture [cdp|mcp|net-log|har|cli…] [--chrome]` — ворота «СБОР» (№160): свой сервер записывает, что на самом деле
//! получил и отдал, и сверяет с этим четыре выхода журнала — CDP, MCP, `--net-log`, `--har` — и `--console-log`.
//! Бинарник — `UNTRA_BIN`, как у соседних ворот. Чего продукт не умеет — красное «выхода нет», а не пропуск.
//! `--chrome` поверяет сами ожидания: тот же клиент CDP против Chrome for Testing.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::course::Mcp;
use crate::sites::b64_decode;
use crate::winexe::{self, native_arg, native_path};
use crate::{Out, collect, root, target_dir, untra_bin};

pub(crate) mod cdp;
mod check;
mod exits;
mod truth;

use cdp::Cdp;
use check::{
    CONSOLE, Entry, Got, Item, Miss, NET, OTHER, Rules, SHOT, STREAMS, Seen, Source, short,
};
use truth::{Server, Truth};

/// Каталоги прогонов `<worktree>-<pid>` в `TMPDIR` (без него — в каталоге сборки): ворота идут из нескольких worktree сразу.
const BASE: &str = "capture";
const EXITS: [&str; 5] = ["cdp", "mcp", "net-log", "har", "cli"];
/// Весь сценарий: отмена и паузы страницы — около двух секунд, остальное — запас на загруженную машину.
const LIMIT: Duration = Duration::from_secs(60);
/// Групп несовпадений одного выхода на экране.
const SHOWN: usize = 7;

/// Всё, что сценарий обязан запросить. Случай, не дошедший до сервера, — красное.
const CASES: &[(&str, &str)] = &[
    ("GET", "/"),
    ("GET", "/s.css"),
    ("GET", "/a.js"),
    ("GET", "/con.js"),
    ("GET", "/run.js"),
    ("GET", "/img.png"),
    ("GET", "/frame.html"),
    ("POST", "/frame-data"),
    ("GET", "/xhr"),
    ("POST", "/echo"),
    ("GET", "/missing"),
    ("GET", "/unread"),
    ("POST", "/bin"),
    ("GET", "/gzip"),
    ("GET", "/br"),
    ("GET", "/zstd"),
    ("POST", "/r302"),
    ("GET", "/after302"),
    ("POST", "/r307"),
    ("POST", "/after307"),
    ("GET", "/w.js"),
    ("POST", "/worker-data"),
    ("GET", "/ws"),
    ("GET", "/sse"),
    ("GET", "/hang"),
    ("POST", "/beacon-now"),
    ("POST", "/keepalive-now"),
    ("GET", "/big"),
    ("POST", "/beacon"),
    ("POST", "/keepalive"),
    ("GET", "/bye"),
    ("GET", "/end"),
];

/// CDP отдаёт заголовки объектом JSON и считает размер вместе с головой ответа.
/// Что Chrome 157 не показывает ни в сессии страницы, ни в сессиях автоподключения браузера и вкладки
/// (`Network.enable` у сессии браузера нет): отправленное в `pagehide`. Устарел ли список, следит `--chrome`.
const HIDDEN: &[(&str, &str)] = &[("POST", "/beacon"), ("POST", "/keepalive")];
/// Сценарий воркера: `encodedDataLength` у Chrome 157 — одна голова ответа, тело не посчитано (86 из 252 байт).
const HEAD_ONLY: &[(&str, &str)] = &[("GET", "/w.js")];

const CDP: Rules = Rules {
    head_only: HEAD_ONLY,
    no_size: &[],
    hidden: HIDDEN,
    listed: false,
    head_in_size: true,
    late: cdp::late,
    closing: false,
};
/// MCP и `--net-log`: без тела размер — 0 или поля нет.
const LISTED: Rules = Rules {
    head_only: &[],
    no_size: &[None],
    hidden: &[],
    listed: true,
    head_in_size: false,
    late: |_, _| false,
    closing: true,
};
/// HAR 1.2: без тела размер — 0 или -1 («нет сведений»).
const HAR: Rules = Rules {
    no_size: &[Some(-1)],
    closing: false,
    ..LISTED
};

/// Ответов с ошибкой в сценарии (`/missing`): Chrome пишет о каждом в консоль сам.
const FAILED: usize = 1;

const INIT: &str = "window.__init = 'i1';";
/// Высота всего документа и плотность пикселей.
const SIZE: &str = "[document.documentElement.scrollHeight, devicePixelRatio].join()";

struct Ctx {
    bin: PathBuf,
    dir: PathBuf,
    chrome: bool,
    /// `untra.exe` из WSL: пути переводятся, порт сервера ждётся.
    foreign: bool,
    runs: RefCell<usize>,
    /// Строки отчёта вне счёта.
    notes: RefCell<Vec<String>>,
}

type Probe = Vec<(String, String)>;

impl Ctx {
    /// Каждый запуск — со своим каталогом сессии.
    fn fresh(&self) -> Result<PathBuf, String> {
        *self.runs.borrow_mut() += 1;
        let d = self.dir.join(format!("run{}", self.runs.borrow()));
        std::fs::create_dir_all(&d).map_err(|e| format!("{}: {e}", d.display()))?;
        Ok(d)
    }

    /// Свой сервер, уже видимый программе.
    fn server(&self) -> Result<Server, String> {
        let s = Server::start()?;
        wait_relay(s.port, self.foreign)?;
        Ok(s)
    }

    fn native(&self, args: &[String]) -> Result<Vec<String>, String> {
        args.iter().map(|a| native_arg(a, self.foreign)).collect()
    }

    fn common(&self) -> Vec<String> {
        vec![
            "--profile".into(),
            self.profile().display().to_string(),
            "--allow-private".into(),
        ]
    }

    /// У программы Windows профиль — копия в каталоге прогона: по нему в командной строке любого запуска
    /// узнаются свои процессы.
    fn profile(&self) -> PathBuf {
        if self.foreign { self.dir.join("profile.json") } else { collect::ref_profile() }
    }

    fn server_args(&self, dir: &Path) -> Vec<String> {
        let mut a = self.common();
        a.extend([
            "--session".into(),
            dir.join("session").display().to_string(),
        ]);
        a
    }

    fn cdp(&self) -> Result<(cdp::Kid, Cdp), String> {
        let d = self.fresh()?;
        if self.chrome {
            cdp::start_chrome(&self.bin, &d)
        } else {
            cdp::start_untra(&self.bin, &self.native(&self.server_args(&d))?, &d)
        }
    }

    /// `untra run` или `untra fetch`: stdout. Неизвестный аргумент — «выхода нет».
    fn cli(&self, sub: &str, url: &str, extra: &[String]) -> Result<String, String> {
        let d = self.fresh()?;
        let (o, e) = (d.join("out"), d.join("err"));
        let file = |p: &Path| std::fs::File::create(p).map_err(|e| format!("{}: {e}", p.display()));
        let kid = Command::new(&self.bin)
            .arg(sub)
            .arg(url)
            .args(self.native(&self.common())?)
            .args(self.native(extra)?)
            .env_remove("UNTRA_PROFILE")
            .stdin(Stdio::null())
            .stdout(file(&o)?)
            .stderr(file(&e)?)
            .spawn()
            .map_err(|e| format!("запуск: {e}"))?;
        let mut kid = cdp::Kid(kid);
        let end = Instant::now() + LIMIT;
        let code = loop {
            match kid.0.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
                _ => return Err(format!("untra {sub}: не вышел за {} с", LIMIT.as_secs())),
            }
        };
        let err = String::from_utf8_lossy(&std::fs::read(&e).unwrap_or_default()).into_owned();
        if code.success() {
            return Ok(
                String::from_utf8_lossy(&std::fs::read(&o).unwrap_or_default()).into_owned(),
            );
        }
        let first = short(
            err.lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("без сообщения"),
        );
        Err(if code.code() == Some(2) {
            format!("выхода нет: {first}")
        } else {
            format!("untra {sub}: {code}: {first}")
        })
    }
}

fn want_console() -> Vec<check::Call> {
    check::expected(truth::CON_JS)
}

/// Каталог сессий прогона. Программа Windows не берёт замки файлов на диске WSL, поэтому ей он заводится
/// рядом с ней самой; отчёт остаётся в `keep`.
fn run_dir(bin: &Path, foreign: bool, keep: &Path, name: &str) -> PathBuf {
    match bin.parent().filter(|_| foreign) {
        Some(d) => d.join("untra-capture").join(name),
        None => keep.to_path_buf(),
    }
}

/// Остатки двух поисков; неудача одного не прячет найденного другим.
fn both(a: Result<Vec<String>, String>, b: Result<Vec<String>, String>) -> Result<Vec<String>, String> {
    match (a, b) {
        (Ok(mut a), Ok(b)) => {
            a.extend(b);
            Ok(a)
        }
        (Err(a), Err(b)) => Err(format!("{a}; {b}")),
        (Err(e), Ok(v)) | (Ok(v), Err(e)) if v.is_empty() => Err(e),
        (Err(e), Ok(v)) | (Ok(v), Err(e)) => Err(format!("{e}; остались: {}", v.join(", "))),
    }
}

/// Найденные остатки или почему их не проверить.
type Left = Result<Vec<String>, String>;

/// Остатки прогона программы Windows: она сама — по каталогу прогона `dir`, потом мосты, если запускались, — по метке.
/// Поиски идут подряд, каждый со своим сроком; неудача первого второго не отменяет.
fn windows_left(
    exe: &str,
    dir: Result<String, String>,
    bridged: bool,
    find: &dyn Fn(&str, &str, Duration) -> Left,
) -> Left {
    let wait = Duration::from_secs(10);
    let programs = dir.and_then(|d| find(exe, &format!("{d}\\"), wait));
    let bridges = if bridged { find("powershell.exe", &winexe::bridge_mark(), wait) } else { Ok(Vec::new()) };
    both(programs, bridges)
}

/// Итог уборки: `false`, если процесс прогона остался, проверить это не вышло или каталог не удалён.
fn tidy(lines: &mut Vec<String>, left: Result<Vec<String>, String>, removed: Result<(), String>) -> bool {
    let left = match left {
        Ok(p) if p.is_empty() => None,
        Ok(p) => Some(format!("процессы прогона остались после срока: {}", p.join(", "))),
        Err(e) => Some(format!("процессы прогона не проверены: {e}")),
    };
    let mut clean = true;
    for why in left.into_iter().chain(removed.err()) {
        lines.push(format!("  {why}"));
        clean = false;
    }
    clean
}

/// Зелёный — только все выходы и все совпали.
fn green(whole: bool, (ok, n): (usize, usize)) -> bool {
    whole && ok == n && n > 0
}

/// Выход, которого нет, не совпал ни в одном случае: N у всех выходов одно и то же.
/// `console` — сколько записей о неудачной загрузке должно быть в консоли этого выхода.
fn absent(net: &[(&str, &str)], console: Option<usize>, why: &str) -> Vec<Item> {
    let m = || {
        vec![Miss {
            field: "выход".into(),
            want: "есть".into(),
            got: why.into(),
        }]
    };
    let mut v = Vec::new();
    v.extend(
        net.iter()
            .map(|c| Item::new(NET, format!("{} {}", c.0, c.1), m())),
    );
    if let Some(failed) = console {
        v.extend((0..failed).map(|_| Item::new(CONSOLE, "error Failed to load resource", m())));
        v.extend(
            want_console()
                .iter()
                .map(|c| Item::new(CONSOLE, format!("{} {}:{}", c.kind, c.text, c.line), m())),
        );
        v.push(Item::new(CONSOLE, "порядок вызовов", m()));
    }
    v
}

/// Ждёт конца сценария по записи сервера: последний запрос страницы и оба запроса ухода.
fn left(s: &Server) -> bool {
    ["/end", "/beacon", "/keepalive"]
        .iter()
        .all(|p| s.wait(p, Duration::from_secs(10)))
}

/// То, что страница и сервер увидели на пробе: отчёт страницы и запросы сервера без адреса.
fn probe(s: &Server) -> Probe {
    s.wait("/report", Duration::from_secs(20));
    let log = s.log();
    let Some(r) = log.iter().find(|t| t.path() == "/report") else {
        return Vec::new();
    };
    let page: BTreeMap<String, String> = serde_json::from_slice(&r.body).unwrap_or_default();
    if page.is_empty() {
        return Vec::new();
    }
    let host = format!("127.0.0.1:{}", s.port);
    let line = |t: &Truth| {
        // ключ веб-сокета случаен по RFC, длина отчёта — от самого отчёта
        let fixed = |n: &str| {
            !n.eq_ignore_ascii_case("sec-websocket-key")
                && !(t.path() == "/report" && n.eq_ignore_ascii_case("content-length"))
        };
        let h: Vec<String> = t
            .headers
            .iter()
            .filter(|h| fixed(&h.0))
            .map(|h| format!("{}: {}", h.0, h.1))
            .collect();
        format!("{} {} [{}]", t.method, t.url, h.join("; ")).replace(&host, "HOST")
    };
    let mut sent: Vec<String> = log.iter().map(line).collect();
    sent.sort();
    page.into_iter()
        .chain([("запросы на сервере".to_string(), sent.join(", "))])
        .collect()
}

/// Проба без сбора дважды и со сбором.
fn stealth(c: &Ctx, run: impl Fn(&Server, bool) -> Result<(), String>) -> Item {
    let one = |collect| {
        let s = c.server()?;
        run(&s, collect)?;
        Ok::<Probe, String>(probe(&s))
    };
    let r = (|| Ok::<_, String>((one(false)?, one(false)?, one(true)?)))();
    let m = match r {
        Ok((a, b, c)) => check::stealth([&a, &b], &c),
        Err(e) => vec![Miss {
            field: "проба".into(),
            want: "страница открыта".into(),
            got: e,
        }],
    };
    Item::new(OTHER, "страница не видит сбора", m)
}

// ---------- CDP ----------

fn via_cdp(c: &Ctx) -> Result<Vec<Item>, String> {
    let s = c.server()?;
    let (_kid, mut b) = c.cdp()?;
    let sid = b.open(true)?;
    b.call("Page.navigate", json!({"url": s.url("/")}), &sid)?;
    ready(STARTED, |e| b.eval(e, &sid, None));
    let done = b.eval("window.__done", &sid, None);
    b.pump(Duration::from_secs(10), Cdp::idle)?;
    b.eval("setTimeout(leave, 0)", &sid, None)?;
    // уход виден по серверу, события о нём догоняют
    let end = Instant::now() + Duration::from_secs(15);
    while Instant::now() < end && !s.wait("/end", Duration::ZERO) {
        b.pump(Duration::from_millis(100), |_| false)?;
    }
    left(&s);
    b.pump(Duration::from_millis(1000), |_| false)?;
    b.pump(Duration::from_secs(10), Cdp::idle)?;
    let seen = b.seen();
    let log = s.log();
    let mut v = check::requests(&log, &seen, CASES, CDP);
    v.push(check::streams(&log));
    let shown = check::shown(&seen, HIDDEN).join(", ");
    if c.chrome {
        v.push(Item::eq(
            OTHER,
            "список «Chrome не показывает» не устарел",
            "",
            Ok(shown.clone()),
        ));
    }
    let list: Vec<String> = HIDDEN.iter().map(|h| format!("{} {}", h.0, h.1)).collect();
    c.notes.borrow_mut().push(format!(
        "  вне счёта, Chrome в сессии страницы не показывает: {}; в этом прогоне показаны: {}",
        list.join(", "),
        if shown.is_empty() { "нет" } else { &shown }
    ));
    v.extend(check::console(
        &want_console(),
        &check::failed_loads_with(&log, &s.url("/missing")),
        &b.console,
        &s.url("/con.js"),
        true,
    ));
    v.push(check::steps(&log, done));

    let w = |b: &mut Cdp| -> Result<Vec<Item>, String> {
        let sid = b.open(true)?;
        let init = b.call(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({"source": INIT}),
            &sid,
        );
        b.call("Page.navigate", json!({"url": s.url("/world")}), &sid)?;
        ready(WORLD, |e| b.eval(e, &sid, None));
        let first = init
            .and_then(|_| b.eval("String(window.__first)", &sid, None))
            .map(|v| v.as_str().unwrap_or("").to_string());
        let tree = b.call("Page.getFrameTree", json!({}), &sid)?;
        let iso = b.call(
            "Page.createIsolatedWorld",
            json!({"frameId": tree["frameTree"]["frame"]["id"], "worldName": "agent"}),
            &sid,
        );
        let (inside, outside) = worlds(|e| match &iso {
            Ok(i) => b.eval(e, &sid, Some(&i["executionContextId"])),
            Err(e) => Err(e.clone()),
        });
        let outside = outside
            .and_then(|()| b.eval(OUTSIDE, &sid, None))
            .map(|v| v.as_str().unwrap_or("").to_string());
        let size = b.eval(SIZE, &sid, None).map(text);
        let shot = b.call(
            "Page.captureScreenshot",
            json!({"format": "png", "captureBeyondViewport": true}),
            &sid,
        );
        let shot = shot.map(|r| b64_decode(r["data"].as_str().unwrap_or("")));
        Ok(world(first, inside, outside, size, shot))
    };
    v.extend(w(&mut b).unwrap_or_else(|e| world_failed(&e)));
    v.push(idle_leave(c, |s| {
        let sid = b.open(false)?;
        b.call("Page.navigate", json!({"url": s.url("/world")}), &sid)?;
        ready(WORLD, |e| b.eval(e, &sid, None));
        b.eval(LEAVE, &sid, None).map(|_| ())
    }));
    if !c.chrome {
        v.push(stealth(c, |s, on| {
            let (_kid, mut b) = c.cdp()?;
            let sid = b.open(on)?;
            b.call("Page.navigate", json!({"url": s.url("/probe")}), &sid)?;
            let end = Instant::now() + Duration::from_secs(20);
            while Instant::now() < end && !s.wait("/report", Duration::ZERO) {
                b.pump(Duration::from_millis(100), |_| false)?;
            }
            Ok(())
        }));
    }
    Ok(v)
}

/// Ждёт, пока `expr` не станет истиной, у любого исполнителя выражений: `Page.navigate` отвечает раньше скриптов.
fn ready(expr: &str, mut eval: impl FnMut(&str) -> Result<Value, String>) {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end && !eval(expr).is_ok_and(|v| v == json!(true)) {
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Страница уходит сама, пока клиент молчит: у Chrome переход не ждёт следующего вызова агента.
const LEAVE: &str = "setTimeout(() => { location.href = '/bye' }, 0); 1";
const IDLE: &str = "переход без вызовов агента";
const IDLE_WAIT: Duration = Duration::from_secs(10);

/// `start` открывает `/world` и выполняет `LEAVE`; дальше — ни одного вызова, только запись сервера.
fn idle_leave(c: &Ctx, start: impl FnOnce(&Server) -> Result<(), String>) -> Item {
    let got = c.server().and_then(|s| {
        start(&s)?;
        Ok(if s.wait("/bye", IDLE_WAIT) {
            "запрос у сервера".into()
        } else {
            format!("за {} с запроса нет", IDLE_WAIT.as_secs())
        })
    });
    Item::eq(OTHER, IDLE, "запрос у сервера", got)
}

const STARTED: &str = "typeof leave === 'function' && !!window.__done";
const WORLD: &str = "document.readyState === 'complete' && window.pageVar === 7";

fn text(v: Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), String::from)
}

const INSIDE: &str =
    "globalThis.__agent = 1; [typeof pageVar, typeof __first, document.title].join()";
const OUTSIDE: &str = "[typeof __agent, typeof pageVar].join()";

/// Что видит isolated-мир; второе — выполнился ли он вообще.
fn worlds(mut eval: impl FnMut(&str) -> Result<Value, String>) -> (Got<String>, Got<()>) {
    let r = eval(INSIDE).map(|v| v.as_str().unwrap_or("").to_string());
    let ran = r.as_ref().map(|_| ()).map_err(Clone::clone);
    (r, ran)
}

fn world(
    first: Got<String>,
    inside: Got<String>,
    outside: Got<String>,
    size: Got<String>,
    shot: Got<Vec<u8>>,
) -> Vec<Item> {
    vec![
        Item::eq(
            OTHER,
            "постоянный скрипт виден первому скрипту страницы",
            "string:i1",
            first,
        ),
        Item::eq(
            OTHER,
            "isolated-мир не видит переменных страницы",
            "undefined,undefined,world",
            inside,
        ),
        Item::eq(
            OTHER,
            "странице не видны переменные isolated-мира",
            "undefined,number",
            outside,
        ),
        check::shot(size, shot),
    ]
}

fn world_failed(e: &str) -> Vec<Item> {
    world(
        Err(e.into()),
        Err(e.into()),
        Err(e.into()),
        Err(e.into()),
        Err(e.into()),
    )
}

// ---------- MCP ----------

/// Страницы списка `key`: `next` — ответ инструмента `name` на курсор. Курсор, который не растёт, и список,
/// который не кончается за `limit`, — ошибка с причиной, а не вечное ожидание.
fn pages(
    name: &str,
    key: &str,
    limit: Duration,
    mut next: impl FnMut(u64) -> Result<Value, String>,
) -> Result<Vec<Value>, String> {
    let (mut out, mut at) = (Vec::new(), 0);
    let end = Instant::now() + limit;
    loop {
        let r = next(at)?;
        let s = crate::course::fields(&r);
        let list = s[key].as_array().ok_or(format!("{name}: нет {key}"))?;
        out.extend(list.iter().cloned());
        at = match &s["next_cursor"] {
            Value::Null => return Ok(out),
            n => n
                .as_u64()
                .filter(|n| *n > at)
                .ok_or(format!("{name}: next_cursor не растёт: после {at} — {n}"))?,
        };
        if Instant::now() > end {
            return Err(format!(
                "{name}: список не кончился за {} с",
                limit.as_secs()
            ));
        }
    }
}

/// Запись запроса из трёх мест: `list` — строка `network_requests`, `full` — `network_request`, `files` — тела из
/// `save_to`. Каждое сверяется само; пара сервера ищется по методу и адресу из списка.
fn joined(list: &Value, mut full: Seen, files: Option<[Got<Vec<u8>>; 2]>) -> Seen {
    let id = list["id"].as_u64();
    let t = |k: &str| list[k].as_str().unwrap_or("").to_string();
    let who = if full.id == id {
        Ok((full.method.clone(), full.url.clone()))
    } else {
        Err(format!("запись с id {:?} вместо {id:?}", full.id))
    };
    (full.id, full.method, full.url) = (id, t("method"), t("url"));
    full.also = vec![
        Source {
            name: "network_request",
            who: Some(who),
            ..Source::default()
        },
        Source {
            name: "network_requests",
            status: Some(
                list["status"]
                    .as_u64()
                    .map(|n| n as u16)
                    .filter(|n| *n != 0),
            ),
            failed: Some(match &list["failed"] {
                Value::Null | Value::Bool(false) => None,
                v => Some(text(v.clone())),
            }),
            ..Source::default()
        },
    ];
    if let Some([body, resp_body]) = files {
        full.also.push(Source {
            name: "save_to",
            body: Some(body),
            resp_body: Some(resp_body),
            ..Source::default()
        });
    }
    full
}

struct Agent {
    m: Option<Mcp>,
    /// Инструмент → его параметры.
    tools: BTreeMap<String, BTreeSet<String>>,
    foreign: bool,
}

impl Drop for Agent {
    fn drop(&mut self) {
        if let Some(m) = self.m.take() {
            let _ = m.finish();
        }
    }
}

impl Agent {
    fn start(c: &Ctx) -> Result<Agent, String> {
        let mut m = Mcp::spawn(&c.native(&c.server_args(&c.fresh()?))?, None)?;
        m.timeout = LIMIT;
        let mut a = Agent {
            m: None,
            tools: BTreeMap::new(),
            foreign: c.foreign,
        };
        let list = m.init().and_then(|_| m.rpc("tools/list", json!({})));
        a.m = Some(m);
        for t in list?["tools"].as_array().into_iter().flatten() {
            let props = t["inputSchema"]["properties"]
                .as_object()
                .map(|p| p.keys().cloned().collect())
                .unwrap_or_default();
            a.tools
                .insert(t["name"].as_str().unwrap_or("").into(), props);
        }
        Ok(a)
    }

    /// Параметра в схеме нет — выхода нет: сервер молча пропустил бы незнакомое имя.
    fn has(&self, tool: &str, param: &str) -> Got<()> {
        match self.tools.get(tool) {
            None => Err(format!("выхода нет: в MCP нет {tool}")),
            Some(p) if !param.is_empty() && !p.contains(param) => {
                Err(format!("выхода нет: у {tool} нет параметра {param}"))
            }
            Some(_) => Ok(()),
        }
    }

    fn tool(&mut self, name: &str, args: Value) -> Result<Value, String> {
        for k in args.as_object().into_iter().flat_map(|o| o.keys()) {
            self.has(name, k)?;
        }
        let m = self.m.as_mut().ok_or("MCP закрыт")?;
        let r = m.rpc("tools/call", json!({"name": name, "arguments": args}))?;
        if r["isError"] == json!(true) {
            return Err(format!(
                "{name}: {}",
                short(r["content"][0]["text"].as_str().unwrap_or("isError"))
            ));
        }
        Ok(r)
    }

    fn eval(&mut self, expr: &str, extra: Value) -> Result<Value, String> {
        let mut a = json!({"expression": expr});
        for (k, v) in extra.as_object().into_iter().flatten() {
            a[k] = v.clone();
        }
        let r = self.tool("evaluate", a)?;
        let t = r["content"][0]["text"].as_str().unwrap_or("");
        Ok(serde_json::from_str(t).unwrap_or(Value::String(t.into())))
    }

    /// Все страницы списка `key` инструмента `name`.
    fn list(&mut self, name: &str, key: &str) -> Result<Vec<Value>, String> {
        pages(name, key, LIMIT, |at| {
            self.tool(name, json!({"limit": 200, "cursor": at}))
        })
    }

    /// Один ответ списка и его `next_since`; `since` — значение из прошлого ответа как есть.
    fn changes(
        &mut self,
        name: &str,
        key: &str,
        since: Option<&Value>,
    ) -> Result<(Vec<Value>, Value), String> {
        let mut args = json!({"limit": 200});
        if let Some(n) = since {
            args["since"] = n.clone();
        }
        let r = self.tool(name, args)?;
        let s = crate::course::fields(&r);
        let list = s[key].as_array().ok_or(format!("{name}: нет {key}"))?;
        match &s["next_since"] {
            Value::Null => Err(format!("выхода нет: в ответе {name} нет next_since")),
            n => Ok((list.clone(), n.clone())),
        }
    }

    /// Новое в журнале с прошлого вызова: запись, снятая раньше, не переспрашивается.
    fn requests(&mut self, dir: &Path, have: &mut Vec<Seen>) -> Result<(), String> {
        let known: Vec<(Option<u64>, String, String)> = have
            .iter()
            .map(|s| (s.id, s.method.clone(), s.url.clone()))
            .collect();
        for v in self.list("network_requests", "requests")? {
            let t = |k: &str| v[k].as_str().unwrap_or("").to_string();
            let id = v["id"].as_u64();
            if known.contains(&(id, t("method"), t("url"))) {
                continue;
            }
            let got = self
                .has("network_request", "")
                .and_then(|()| id.ok_or("в network_requests нет id".into()));
            have.push(match got {
                Ok(id) => {
                    let (full, files) = self.request(id, dir);
                    joined(&v, full, Some(files))
                }
                Err(e) => joined(&v, Seen::new("", "", &e), None),
            });
        }
        Ok(())
    }

    /// `network_request`: запись целиком и отдельно тела файлами через `save_to`.
    fn request(&mut self, id: u64, dir: &Path) -> (Seen, [Got<Vec<u8>>; 2]) {
        let s = match self.tool("network_request", json!({"id": id, "part": "all"})) {
            Ok(r) => exits::mcp_record(crate::course::fields(&r), dir),
            Err(e) => Seen::new("", "", &e),
        };
        let files = ["request_body", "response_body"].map(|part| {
            let f = dir.join(format!("{id}-{part}"));
            native_path(&f, self.foreign)
                .and_then(|to| self.tool("network_request", json!({"id": id, "part": part, "save_to": to})))
                .and_then(|_| std::fs::read(&f).map_err(|e| format!("{part}: save_to не записан: {e}")))
        });
        (s, files)
    }

    fn console(&mut self) -> Result<Vec<Entry>, String> {
        let v = self.list("console_messages", "messages")?;
        Ok(v.iter().map(exits::console).collect())
    }
}

const SINCE_NET: &str = "network_requests since: завершённый и новый запрос";
const SINCE_SAME: &str = "network_requests since: без изменений";
const SINCE_CON: &str = "console_messages since";

/// Ответ с `since` одной строкой: «путь статус» по порядку путей; повтор записи виден повтором.
fn changed(list: &[Value]) -> String {
    let mut v: Vec<String> = list
        .iter()
        .map(|r| {
            let path = truth::path_of(r["url"].as_str().unwrap_or("?"));
            format!("{path} {}", r["status"])
        })
        .collect();
    v.sort();
    if v.is_empty() {
        "пусто".into()
    } else {
        v.join(", ")
    }
}

/// Ждёт, пока порт сервера ворот станет виден программе Windows. В режиме mirrored слушателя-пробросчика
/// на стороне Windows нет: ждать нечего.
fn wait_relay(port: u16, foreign: bool) -> Result<(), String> {
    collect::win_wait_listen_for(port, foreign && !matches!(winexe::windows_loopback_reachable(), Ok(true)))
}

/// `since` — курсор изменений, а не номер записи: `/slow` при первом вызове ещё идёт, ко второму
/// завершён и обязан прийти с итоговым статусом; не менявшиеся записи не повторяются.
fn since(a: &mut Agent) -> Vec<Item> {
    let limit = Duration::from_secs(10);
    let mut net = || -> Result<(String, String), String> {
        a.has("network_requests", "since")?;
        let s = Server::start()?;
        wait_relay(s.port, a.foreign)?;
        a.tool("navigate", json!({"url": s.url("/world")}))?;
        ready(WORLD, |e| a.eval(e, json!({})));
        a.eval(
            "fetch('/slow').then(r => r.text()).then(t => { window.__slow = t; }); 1",
            json!({}),
        )?;
        if !s.arrived("/slow", limit) {
            return Err("/slow не дошёл до сервера".into());
        }
        let (first, at) = a.changes("network_requests", "requests", None)?;
        let early = first.iter().find(|v| {
            truth::path_of(v["url"].as_str().unwrap_or("")) == "/slow"
                && v["status"].as_u64().is_some_and(|n| n > 0)
        });
        if let Some(v) = early {
            return Err(format!("/slow ещё идёт, а статус уже {}", v["status"]));
        }
        s.release();
        a.eval(
            "fetch('/a.js').then(r => r.text()).then(t => { window.__new = t; }); 1",
            json!({}),
        )?;
        ready("!!window.__slow && !!window.__new", |e| {
            a.eval(e, json!({}))
        });
        std::thread::sleep(Duration::from_millis(500));
        let (second, at) = a.changes("network_requests", "requests", Some(&at))?;
        let (third, _) = a.changes("network_requests", "requests", Some(&at))?;
        Ok((changed(&second), changed(&third)))
    };
    let (second, third) = match net() {
        Ok((x, y)) => (Ok(x), Ok(y)),
        Err(e) => (Err(e.clone()), Err(e)),
    };
    let mut con = || -> Result<String, String> {
        a.has("console_messages", "since")?;
        a.eval("console.log('до'); 1", json!({}))?;
        let (_, at) = a.changes("console_messages", "messages", None)?;
        a.eval("console.log('после'); 1", json!({}))?;
        let (second, at) = a.changes("console_messages", "messages", Some(&at))?;
        let (third, _) = a.changes("console_messages", "messages", Some(&at))?;
        let texts: Vec<String> = second.iter().map(|v| exits::console(v).text).collect();
        Ok(format!("{}; затем {}", texts.join(", "), third.len()))
    };
    let con = con();
    vec![
        Item::eq(OTHER, SINCE_NET, "/a.js 200, /slow 200", second),
        Item::eq(OTHER, SINCE_SAME, "пусто", third),
        Item::eq(OTHER, SINCE_CON, "после; затем 0", con),
    ]
}

fn via_mcp(c: &Ctx) -> Result<Vec<Item>, String> {
    let s = c.server()?;
    let dir = c.fresh()?;
    let mut a = Agent::start(c)?;
    a.tool("navigate", json!({"url": s.url("/")}))?;
    ready(STARTED, |e| a.eval(e, json!({})));
    let done = a.eval("window.__done", json!({"await_promise": true}));
    let mut seen = Vec::new();
    a.requests(&dir, &mut seen)?;
    // страница больше не пишет в консоль: после ухода её записи не нужны
    let console = a.console()?;
    a.eval("setTimeout(leave, 0)", json!({}))?;
    // Скриптовый переход MCP держит до действия ввода (это краснеет строкой IDLE); здесь подталкиваем,
    // чтобы сверить запросы ухода.
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end && !s.wait("/end", Duration::from_millis(100)) {
        let _ = a.tool("press_key", json!({"key": "Tab"}));
    }
    left(&s);
    std::thread::sleep(Duration::from_millis(500));
    a.requests(&dir, &mut seen)?;
    let log = s.log();
    let mut v = check::requests(&log, &seen, CASES, LISTED);
    v.push(check::streams(&log));
    v.extend(check::console(
        &want_console(),
        &check::failed_loads(&log),
        &console,
        &s.url("/con.js"),
        false,
    ));
    v.push(check::steps(&log, done));
    v.extend(since(&mut a));

    let mut w = || -> Result<Vec<Item>, String> {
        let init = a.eval(INIT, json!({"persist": true}));
        a.tool("navigate", json!({"url": s.url("/world")}))?;
        ready(WORLD, |e| a.eval(e, json!({})));
        let first = init
            .and_then(|_| a.eval("String(window.__first)", json!({})))
            .map(|v| v.as_str().unwrap_or("").to_string());
        let (inside, outside) = worlds(|e| a.eval(e, json!({"world": "isolated"})));
        let outside = outside
            .and_then(|()| a.eval(OUTSIDE, json!({})))
            .map(|v| v.as_str().unwrap_or("").to_string());
        let size = a.eval(SIZE, json!({})).map(text);
        let shot = a.tool("screenshot", json!({"full_page": true})).map(|r| {
            let img = r["content"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|c| c["type"] == "image")
                .cloned()
                .unwrap_or_default();
            b64_decode(img["data"].as_str().unwrap_or(""))
        });
        Ok(world(first, inside, outside, size, shot))
    };
    v.extend(w().unwrap_or_else(|e| world_failed(&e)));
    v.push(idle_leave(c, |s| {
        a.tool("navigate", json!({"url": s.url("/world")}))?;
        ready(WORLD, |e| a.eval(e, json!({})));
        a.eval(LEAVE, json!({})).map(|_| ())
    }));
    v.push(stealth(c, |s, on| {
        let dir = c.fresh()?;
        let mut a = Agent::start(c)?;
        a.tool("navigate", json!({"url": s.url("/probe")}))?;
        // без сбора агент журнал не читает, со сбором — читает, пока страница работает
        let end = Instant::now() + Duration::from_secs(20);
        while on && !s.wait("/report", Duration::ZERO) {
            if Instant::now() > end {
                return Err("страница не прислала отчёт за 20 с".into());
            }
            a.requests(&dir, &mut Vec::new())?;
            a.console()?;
            std::thread::sleep(Duration::from_millis(100));
        }
        s.wait("/report", Duration::from_secs(20));
        Ok(())
    }));
    Ok(v)
}

// ---------- командная строка ----------

/// Сценарий под `untra run`: страница уходит сама; `flags` — опции выхода с файлом `f`.
fn run_auto(
    c: &Ctx,
    flags: &dyn Fn(&str) -> Vec<String>,
    name: &str,
) -> Result<(Server, PathBuf, String), String> {
    let s = c.server()?;
    let d = c.fresh()?;
    let f = d.join(name);
    let mut a = flags(&f.display().to_string());
    a.extend(["--idle-ms".into(), "30000".into()]);
    c.cli("run", &s.url("/?auto"), &a)?;
    let src = std::fs::read_to_string(&f).map_err(|e| format!("{name} не записан: {e}"))?;
    Ok((s, d, src))
}

fn cli_stealth(c: &Ctx, flags: &dyn Fn(&str) -> Vec<String>) -> Item {
    stealth(c, |s, on| {
        let f = c.fresh()?.join("log").display().to_string();
        let mut a = if on { flags(&f) } else { vec![] };
        a.extend(["--idle-ms".into(), "20000".into()]);
        c.cli("run", &s.url("/probe"), &a).map(|_| ())
    })
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn via_net_log(c: &Ctx) -> Result<Vec<Item>, String> {
    let flags = |f: &str| strings(&["--net-log", f, "--net-bodies"]);
    let (s, d, src) = run_auto(c, &flags, "net.ndjson")?;
    let log = exits::net_log(&src, &d);
    let truth = s.log();
    let mut v = check::requests(&truth, &log.seen, CASES, LISTED);
    v.push(check::streams(&truth));
    v.push(Item::eq(
        OTHER,
        "все строки по договору",
        "",
        Ok(log.bad.join("; ")),
    ));
    v.push(cli_stealth(c, &flags));
    Ok(v)
}

fn via_har(c: &Ctx) -> Result<Vec<Item>, String> {
    let flags = |f: &str| strings(&["--har", f, "--net-bodies"]);
    let (s, d, src) = run_auto(c, &flags, "out.har")?;
    let truth = s.log();
    let mut v = check::requests(&truth, &exits::har(&src, &d)?, CASES, HAR);
    v.push(check::streams(&truth));
    v.push(cli_stealth(c, &flags));
    Ok(v)
}

fn via_cli(c: &Ctx) -> Result<Vec<Item>, String> {
    let flags = |f: &str| strings(&["--console-log", f]);
    let mut v = match run_auto(c, &flags, "console.ndjson") {
        Ok((s, _, src)) => {
            let got: Vec<Entry> = src
                .lines()
                .map(|l| exits::console(&serde_json::from_str(l).unwrap_or(Value::Null)))
                .collect();
            check::console(
                &want_console(),
                &check::failed_loads(&s.log()),
                &got,
                &s.url("/con.js"),
                false,
            )
        }
        Err(e) => absent(&[], Some(FAILED), &e),
    };
    v.push(cli_stealth(c, &flags));
    let s = c.server()?;
    let f = c.fresh()?.join("full.png");
    let size = c.cli("fetch", &s.url("/world"), &strings(&["--eval", SIZE]));
    let shot = c
        .cli(
            "fetch",
            &s.url("/world"),
            &strings(&["--screenshot", &f.display().to_string(), "--full-page"]),
        )
        .and_then(|_| std::fs::read(&f).map_err(|e| format!("снимок: {e}")));
    v.push(check::shot(size, shot));
    Ok(v)
}

// ---------- отчёт ----------

/// Прочие проверки выхода: сколько их, чтобы N не зависело от того, есть ли выход.
fn others(exit: &str) -> &'static [&'static str] {
    match exit {
        "net-log" => &[STREAMS, "все строки по договору", "страница не видит сбора"],
        "har" => &[STREAMS, "страница не видит сбора"],
        "cli" => &["страница не видит сбора", SHOT],
        "cdp" => &[
            STREAMS,
            "сценарий страницы дошёл до конца",
            "постоянный скрипт",
            "isolated-мир внутри",
            "isolated-мир снаружи",
            SHOT,
            IDLE,
            "страница не видит сбора",
        ],
        _ => &[
            STREAMS,
            "сценарий страницы дошёл до конца",
            SINCE_NET,
            SINCE_SAME,
            SINCE_CON,
            "постоянный скрипт",
            "isolated-мир внутри",
            "isolated-мир снаружи",
            SHOT,
            IDLE,
            "страница не видит сбора",
        ],
    }
}

fn failed(exit: &str, why: &str) -> Vec<Item> {
    let net: Vec<_> = CASES
        .iter()
        .filter(|c| exit != "cli" && !(exit == "cdp" && HIDDEN.contains(c)))
        .copied()
        .collect();
    let console = match exit {
        "cdp" | "mcp" | "cli" => Some(FAILED),
        _ => None,
    };
    let mut v = absent(&net, console, why);
    v.extend(others(exit).iter().map(|o| {
        Item::new(
            OTHER,
            *o,
            vec![Miss {
                field: "выход".into(),
                want: "есть".into(),
                got: why.into(),
            }],
        )
    }));
    v
}

fn score(items: &[Item], group: &str) -> (usize, usize) {
    let of: Vec<&Item> = items
        .iter()
        .filter(|i| group.is_empty() || i.group == group)
        .collect();
    (of.iter().filter(|i| i.ok()).count(), of.len())
}

/// Строка выхода и его несовпадения, собранные по полю и причине.
fn summary(exit: &str, items: &[Item]) -> Vec<String> {
    let (ok, n) = score(items, "");
    let parts: Vec<String> = [NET, CONSOLE, OTHER]
        .iter()
        .map(|g| (g, score(items, g)))
        .filter(|(_, s)| s.1 > 0)
        .map(|(g, s)| format!("{g} {} из {}", s.0, s.1))
        .collect();
    let mut out = vec![format!(
        "{exit}: совпало {ok} из {n} ({})",
        parts.join(", ")
    )];
    let mut groups: Vec<(String, usize, String)> = Vec::new();
    for i in items {
        for m in &i.misses {
            // одинаковые отказы — одна строка; у расхождений значений — по полю
            let same =
                m.got.starts_with("выхода нет") || m.got.starts_with("нет") || m.got.contains(": ");
            let key = if same {
                format!("{}: {}", m.field, m.got)
            } else {
                m.field.clone()
            };
            let show = format!(
                "{} — {}: ждали {}, получили {}",
                i.what, m.field, m.want, m.got
            );
            match groups.iter_mut().find(|g| g.0 == key) {
                Some(g) => g.1 += 1,
                None => groups.push((key, 1, show)),
            }
        }
    }
    groups.sort_by_key(|g| std::cmp::Reverse(g.1));
    out.extend(
        groups
            .iter()
            .take(SHOWN)
            .map(|g| format!("  ×{} {}", g.1, g.2)),
    );
    if groups.len() > SHOWN {
        out.push(format!("  … ещё причин: {}", groups.len() - SHOWN));
    }
    out
}

fn full(exit: &str, items: &[Item]) -> String {
    let mut s = String::new();
    for i in items {
        s.push_str(&format!(
            "{exit}\t{}\t{}\t{}\n",
            if i.ok() { "ok" } else { "КРАСНОЕ" },
            i.group,
            i.what
        ));
        for m in &i.misses {
            s.push_str(&format!(
                "\t{}: ждали {}, получили {}\n",
                m.field, m.want, m.got
            ));
        }
    }
    s
}

pub fn gate(out: &mut Out, args: &[String]) -> bool {
    let chrome = args.iter().any(|a| a == "--chrome");
    let names: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|a| *a != "--chrome")
        .collect();
    if let Some(bad) = names.iter().find(|n| !EXITS.contains(n)) {
        out.line(format!(
            "неизвестный аргумент {bad}; ./x capture [{}…] [--chrome]",
            EXITS.join("|")
        ));
        return false;
    }
    match run(out, &names, chrome) {
        Ok(ok) => ok,
        Err(e) => {
            out.line(format!("capture: {e}"));
            false
        }
    }
}

fn run(out: &mut Out, names: &[&str], chrome: bool) -> Result<bool, String> {
    let bin = if chrome {
        collect::chrome_bin_for(&collect::cfg()?, false)?
    } else {
        untra_bin()
    };
    if !bin.exists() {
        return Err(format!("нет бинарника {}", bin.display()));
    }
    let foreign = winexe::foreign_exe(&bin);
    // относительный путь программы Windows не переводится, а каталог прогона строится от него
    let bin = if foreign { std::path::absolute(&bin).map_err(|e| format!("{}: {e}", bin.display()))? } else { bin };
    let name = {
        let tree = root()
            .file_name()
            .map_or("untra".into(), |n| n.to_string_lossy().into_owned());
        format!("{tree}-{}", std::process::id())
    };
    let tmp = std::env::var_os("TMPDIR").filter(|v| !v.is_empty());
    let keep = tmp.map_or_else(target_dir, PathBuf::from).join(BASE).join(&name);
    let dir = run_dir(&bin, foreign, &keep, &name);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let c = Ctx {
        foreign,
        bin,
        dir,
        chrome,
        runs: RefCell::new(0),
        notes: RefCell::new(Vec::new()),
    };
    if c.foreign
        && let Err(e) = std::fs::copy(collect::ref_profile(), c.profile())
    {
        let _ = std::fs::remove_dir_all(&c.dir);
        let _ = c.dir.parent().map(std::fs::remove_dir);
        return Err(format!("копия профиля: {e}"));
    }
    let picked: Vec<&str> = EXITS
        .into_iter()
        .filter(|e| {
            if chrome {
                *e == "cdp"
            } else {
                names.is_empty() || names.contains(e)
            }
        })
        .collect();
    let (mut lines, mut report, mut sum) = (Vec::new(), String::new(), (0, 0));
    for e in &picked {
        let r = match *e {
            "cdp" => via_cdp(&c),
            "mcp" => via_mcp(&c),
            "net-log" => via_net_log(&c),
            "har" => via_har(&c),
            _ => via_cli(&c),
        };
        let items = r.unwrap_or_else(|why| failed(e, &why));
        let (ok, n) = score(&items, "");
        sum = (sum.0 + ok, sum.1 + n);
        lines.extend(summary(e, &items));
        lines.append(&mut c.notes.borrow_mut());
        report.push_str(&full(e, &items));
    }
    // сессии и тела больше не нужны, остаётся один отчёт; пишущий процесс вернул бы каталог обратно
    // у программы Windows процессы видны только Windows: ищутся по пути каталога прогона в командной строке
    let left = if c.foreign {
        let exe = c.bin.file_name().unwrap_or_default().to_string_lossy();
        windows_left(&exe, native_path(&c.dir, true), winexe::bridged(), &winexe::windows_leftovers)
    } else if cdp::gone(&format!("{}/", c.dir.display()), Duration::from_secs(10)) {
        Ok(Vec::new())
    } else {
        lines.push("  процессы прогона ещё живы через 10 с".into());
        Ok(Vec::new())
    };
    let removed = std::fs::remove_dir_all(&c.dir).map_err(|e| format!("каталог {} не удалён: {e}", c.dir.display()));
    let clean = tidy(&mut lines, left, removed);
    if c.dir != keep {
        // общий каталог соседних прогонов: уходит с последним
        let _ = c.dir.parent().map(std::fs::remove_dir);
    }
    let file = keep.join("report.txt");
    std::fs::create_dir_all(&keep)
        .and_then(|()| std::fs::write(&file, report))
        .map_err(|e| format!("{}: {e}", file.display()))?;
    let whole = chrome || picked.len() == EXITS.len();
    let title = if chrome {
        " (поверка ожиданий на Chrome)"
    } else if whole {
        ""
    } else {
        " — НЕПОЛНЫЙ: не все выходы"
    };
    out.line(format!(
        "СБОР: совпало {} из {}{title}; {}",
        sum.0,
        sum.1,
        c.bin.display()
    ));
    lines.into_iter().for_each(|l| out.line(l));
    out.line(format!("полный список — {}", file.display()));
    // у программы Linux уборка только сообщается
    Ok(green(whole, sum) && (clean || !c.foreign))
}

#[cfg(test)]
mod tests {
    #[test]
    fn windows_program_runs_beside_itself() {
        let keep = std::path::Path::new("/t/capture/w-1");
        let dir = |bin: &str, foreign| super::run_dir(bin.as_ref(), foreign, keep, "w-1");
        assert_eq!(dir("/t/target/release/untra", false), keep);
        assert_eq!(dir("/mnt/d/b/untra.exe", true), std::path::Path::new("/mnt/d/b/untra-capture/w-1"));
    }

    #[test]
    fn leftovers_are_not_clean() {
        let mut lines = Vec::new();
        assert!(super::tidy(&mut lines, Ok(vec![]), Ok(())));
        assert!(lines.is_empty());
        assert!(!super::tidy(&mut lines, Ok(vec!["4 завершён".into()]), Ok(())));
        assert!(!super::tidy(&mut lines, Err("нет".into()), Ok(())));
        assert!(!super::tidy(&mut lines, Ok(vec![]), Err("каталог".into())));
        assert_eq!(lines.len(), 3);
        let one = |s: &str| Ok(vec![s.to_string()]);
        assert_eq!(super::both(one("4"), one("5")).unwrap(), ["4", "5"]);
        assert_eq!(super::both(Err("нет".into()), Ok(vec![])).unwrap_err(), "нет");
        assert_eq!(super::both(Err("нет".into()), one("5")).unwrap_err(), "нет; остались: 5");
        assert_eq!(super::both(Err("а".into()), Err("б".into())).unwrap_err(), "а; б");
    }

    #[test]
    fn programs_and_bridges_are_both_searched() {
        let mark = crate::winexe::bridge_mark();
        let program = ("untra.exe".to_string(), r"D:\b\w-1\".to_string());
        let bridge = ("powershell.exe".to_string(), mark);
        let search = |dir: Result<String, String>, bridged, broken: bool| {
            let asked = std::cell::RefCell::new(Vec::new());
            let left = super::windows_left("untra.exe", dir, bridged, &|name, mark, _| {
                asked.borrow_mut().push((name.to_string(), mark.to_string()));
                if broken && name == "untra.exe" { Err("нет ответа".into()) } else { Ok(vec![format!("{name} завершён")]) }
            });
            (asked.into_inner(), left)
        };
        let dir = || Ok(r"D:\b\w-1".to_string());
        let (asked, left) = search(dir(), true, false);
        assert_eq!(asked, [program.clone(), bridge.clone()]);
        assert_eq!(left.unwrap(), ["untra.exe завершён", "powershell.exe завершён"]);
        let (asked, left) = search(dir(), false, false);
        assert_eq!(asked, std::slice::from_ref(&program));
        assert_eq!(left.unwrap(), ["untra.exe завершён"]);
        // неудача первого поиска мосты не прячет
        let (asked, left) = search(dir(), true, true);
        assert_eq!(asked, [program, bridge.clone()]);
        assert_eq!(left.unwrap_err(), "нет ответа; остались: powershell.exe завершён");
        let (asked, left) = search(Err("нет пути".into()), true, false);
        assert_eq!(asked, [bridge]);
        assert_eq!(left.unwrap_err(), "нет пути; остались: powershell.exe завершён");
    }

    #[test]
    fn only_a_whole_matching_run_is_green() {
        assert!(super::green(true, (3, 3)));
        assert!(!super::green(false, (3, 3)));
        assert!(!super::green(true, (2, 3)));
        assert!(!super::green(true, (0, 0)));
    }

    use super::*;

    #[test]
    fn absent_exit_is_red_in_every_case() {
        for e in EXITS {
            let v = failed(e, "выхода нет: --x");
            assert_eq!(score(&v, "").0, 0, "{e}");
            assert_eq!(
                score(&v, NET).1,
                match e {
                    "cli" => 0,
                    "cdp" => CASES.len() - HIDDEN.len(),
                    _ => CASES.len(),
                },
                "{e}"
            );
            assert_eq!(summary(e, &v).len(), 2, "одна причина — одна строка");
        }
        let console = |e| score(&failed(e, "выхода нет"), CONSOLE).1;
        assert_eq!(console("cdp"), console("mcp"), "запись о /missing считается и в cdp");
    }

    #[test]
    fn since_answer_shows_repeats_and_missing_status() {
        let r = |p: &str, s: Value| json!({"url": format!("http://127.0.0.1:1{p}"), "status": s});
        let good = [r("/slow", json!(200)), r("/a.js", json!(200))];
        assert_eq!(changed(&good), "/a.js 200, /slow 200");
        assert_eq!(changed(&[]), "пусто");
        for bad in [r("/slow", Value::Null), r("/world", json!(200))] {
            assert_ne!(changed(&[good[1].clone(), bad]), changed(&good));
        }
    }

    #[test]
    fn mcp_unknown_parameter_is_an_absent_exit() {
        let a = Agent {
            m: None,
            tools: BTreeMap::from([(
                "evaluate".to_string(),
                BTreeSet::from(["expression".to_string()]),
            )]),
            foreign: false,
        };
        assert!(a.has("evaluate", "expression").is_ok());
        assert!(
            a.has("evaluate", "world")
                .unwrap_err()
                .contains("нет параметра world")
        );
        assert!(
            a.has("network_request", "")
                .unwrap_err()
                .contains("нет network_request")
        );
    }

    #[test]
    fn mcp_sources_do_not_cover_for_each_other() {
        let list = json!({"id": 7, "method": "POST", "url": "http://h/a", "status": 200});
        let mut full = Seen::new("POST", "http://h/a", "");
        (full.id, full.status, full.error) = (Some(7), Some(500), Some("net::ERR_FAILED".into()));
        full.body = Ok(b"record".to_vec());
        let file = || [Ok(b"file".to_vec()), Ok(Vec::new())];
        let s = joined(&list, full.clone(), Some(file()));
        assert_eq!(
            (s.status, s.error.as_deref(), s.body),
            (Some(500), Some("net::ERR_FAILED"), Ok(b"record".to_vec())),
            "полная запись не затёрта ни списком, ни файлом"
        );
        let of = |n: &str| s.also.iter().find(|x| x.name == n).unwrap();
        assert_eq!(
            (
                of("network_requests").status,
                &of("network_requests").failed
            ),
            (Some(Some(200)), &Some(None))
        );
        assert_eq!(of("save_to").body, Some(Ok(b"file".to_vec())));
        assert_eq!(
            of("network_request").who,
            Some(Ok(("POST".into(), "http://h/a".into())))
        );
        full.id = Some(8);
        let s = joined(&list, full, None);
        assert!(matches!(s.also[0].who, Some(Err(_))), "чужая запись");
    }

    #[test]
    fn paging_that_never_ends_is_an_error() {
        let page = |n: Value| json!({"_meta": {"untra": {"k": [n.clone()], "next_cursor": n}}});
        let run = |limit, f: &dyn Fn(u64) -> Value| pages("t", "k", limit, |at| Ok(f(at)));
        let s = Duration::from_secs(5);
        let good = run(s, &|at| {
            page(if at < 3 { json!(at + 1) } else { Value::Null })
        });
        assert_eq!(good.unwrap().len(), 4);
        for stuck in [json!(0), json!("0"), json!(-1)] {
            let e = run(s, &|_| page(stuck.clone())).unwrap_err();
            assert!(e.contains("не растёт"), "{e}");
        }
        assert!(
            run(s, &|at| page(json!(3 - at.min(3)))).is_err(),
            "идёт назад"
        );
        let e = run(Duration::ZERO, &|at| page(json!(at + 1))).unwrap_err();
        assert!(e.contains("не кончился"), "{e}");
    }

    #[test]
    fn scenario_pages_ask_for_every_case() {
        let pages: String = [
            "index.html",
            "run.js",
            "worker.js",
            "frame.html",
            "bye.html",
        ]
        .iter()
        .map(|f| {
            std::fs::read_to_string(crate::root().join("harness/pages/capture").join(f)).unwrap()
        })
        .collect();
        for (_, p) in CASES
            .iter()
            .filter(|c| c.1 != "/" && !c.1.starts_with("/after"))
        {
            assert!(pages.contains(p), "{p} не запрашивает ни одна страница");
        }
    }
}
