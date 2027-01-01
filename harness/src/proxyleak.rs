//! `./x proxyleak`: ничего не мимо прокси. Один и тот же сценарий страницы (подресурсы, fetch, XHR, WebSocket,
//! EventSource, воркер, шрифт, favicon, prefetch, редирект между хостами, WebRTC, загрузка файла)
//! идёт через локальные ловушки прокси в режимах `fetch`, `run`, `mcp`, `cdp` × схемы `http`, `https`, `socks5h`,
//! `socks5` × без/с авторизацией. Считаются прямые соединения к «сайтам», DNS-запросы целевых имён и UDP.
//! Каждый режим работает в своём сетевом пространстве имён (`unshare -rmn`): там есть только `lo`, а
//! `/etc/resolv.conf` указывает на DNS-ловушку, поэтому утечка видна как счёт, а не как «сеть недоступна».
//! `./x proxyleak collect-connect` снимает вид CONNECT у Chrome (см. SPEC).

pub(crate) mod traps;

use std::collections::BTreeMap;
use std::io::Read;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::Out;
use crate::collect;
use crate::course::Mcp;
use traps::{Kind, ProxyCfg, SITE_A, SITE_B, SITE_PORT, World};

const MODES: [&str; 4] = ["fetch", "run", "mcp", "cdp"];
const SCHEMES: [&str; 4] = ["http", "https", "socks5h", "socks5"];
const PROXY_IP: &str = "127.0.0.20";
/// Порт `untra cdp` в режиме cdp: соединение Playwright с ним — управление, не выход.
const CDP_PORT: u16 = 9222;
const NODE: &str = "/Volumes/Untra/tools/node-v22.11.0-linux-x64/bin/node";
const PLAYWRIGHT: &str = "/Volumes/Untra/tools/playwright/pkg/package";
const CONNECT_REF: &str = "harness/data/proxyleak/connect-chrome157.txt";
const REPORT: &str = "/Volumes/Untra/tmp/proxyleak-report.txt";
const CHILD_LIMIT: Duration = Duration::from_secs(240);
/// Прокси «умирает», когда клиенту ушло столько байт: заметно больше рукопожатия TLS, меньше тела `/slow`.
const KILL_AFTER: usize = 12_000;
const DOWN: &str = "НЕ ПОДДЕРЖАНО";

pub fn gate(out: &mut Out, args: &[String]) -> bool {
    if let Ok(mode) = std::env::var("UNTRA_PROXYLEAK_INNER") {
        return inner(&mode);
    }
    match args.first().map(String::as_str) {
        Some("collect-connect") => collect_connect(out),
        None => outer(out),
        Some(_) => {
            out.line("использование: ./x proxyleak [collect-connect]");
            false
        }
    }
}

// ---------- внешний процесс: дочерние запуски по режимам и сводка ----------

struct Cell {
    mode: String,
    scheme: String,
    kind: String,
    v: Value,
}

fn outer(out: &mut Out) -> bool {
    let t0 = Instant::now();
    for tool in ["unshare", "ip"] {
        if Command::new(tool).arg("--help").stdout(Stdio::null()).stderr(Stdio::null()).status().is_err() {
            out.line(format!("FAIL: нет {tool}: без сетевого пространства имён DNS и UDP не измерить"));
            return false;
        }
    }
    let untra = crate::untra_bin();
    if !untra.exists() {
        out.line(format!("FAIL: нет {}", untra.display()));
        return false;
    }
    let dir = Path::new(collect::TMP_BASE).join(format!("proxyleak-{}", std::process::id()));
    if let Err(e) = std::fs::create_dir_all(&dir)
        .and_then(|_| std::fs::write(dir.join("resolv.conf"), "nameserver 127.0.0.1\n"))
        .and_then(|_| std::fs::write(dir.join("hosts"), "127.0.0.1 localhost\n"))
    {
        out.line(format!("FAIL: каталог {}: {e}", dir.display()));
        return false;
    }
    let exe = std::env::current_exe().unwrap_or_default();
    // весь исходящий трафик — на lo: прямой выход на любой адрес даёт кадр, который видит ловушка (traps::start_sniffer)
    let script = r#"ip link set lo up && ip route add local default dev lo && ip -6 route add local ::/0 dev lo && mount --bind "$1/resolv.conf" /etc/resolv.conf && mount --bind "$1/hosts" /etc/hosts && exec "$0" proxyleak"#;
    let mut kids = Vec::new();
    for m in MODES.into_iter().filter(|m| filter("UNTRA_PROXYLEAK_MODES", m)) {
        let c = Command::new("unshare")
            .args(["-rmn", "--", "sh", "-c", script])
            .arg(&exe)
            .arg(&dir)
            .env("UNTRA_PROXYLEAK_INNER", m)
            .env("UNTRA_PROXYLEAK_DIR", &dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        match c {
            Ok(c) => kids.push((m, c)),
            Err(e) => {
                out.line(format!("FAIL: запуск unshare: {e}"));
                let _ = std::fs::remove_dir_all(&dir);
                return false;
            }
        }
    }
    let mut cells: Vec<Cell> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    // читаем все потоки параллельно: дети работают одновременно
    let handles: Vec<_> = kids
        .into_iter()
        .map(|(m, mut c)| {
            std::thread::spawn(move || {
                let (mut so, mut se) = (c.stdout.take(), c.stderr.take());
                let t = std::thread::spawn(move || {
                    let mut s = String::new();
                    if let Some(e) = se.as_mut() {
                        let _ = e.read_to_string(&mut s);
                    }
                    s
                });
                let killer = {
                    let id = c.id();
                    std::thread::spawn(move || {
                        std::thread::sleep(CHILD_LIMIT);
                        let _ = Command::new("kill").args(["-9", &id.to_string()]).status();
                    })
                };
                let mut text = String::new();
                if let Some(o) = so.as_mut() {
                    let _ = o.read_to_string(&mut text);
                }
                let st = c.wait();
                drop(killer);
                (m, text, t.join().unwrap_or_default(), st.map(|s| s.code()).unwrap_or(None))
            })
        })
        .collect();
    for h in handles {
        let Ok((m, text, err, code)) = h.join() else { continue };
        let mut got = 0;
        for l in text.lines() {
            if let Some(j) = l.strip_prefix("@cell ")
                && let Ok(v) = serde_json::from_str::<Value>(j)
            {
                got += 1;
                cells.push(Cell { mode: m.to_string(), scheme: v["scheme"].as_str().unwrap_or("").into(), kind: v["kind"].as_str().unwrap_or("").into(), v });
            } else if let Some(e) = l.strip_prefix("@err ") {
                errors.push(format!("{m}: {e}"));
            }
        }
        if got == 0 || code != Some(0) && code != Some(1) {
            let last = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("");
            errors.push(format!("{m}: дочерний запуск: код {code:?}, ячеек {got}; {last}"));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    let (ok, lines) = summarize(&cells, &errors, t0.elapsed());
    let mut full = lines.clone();
    for c in &cells {
        full.push(format!("{}/{}/{} {}с p{} d{} u{} t{} :: {} :: {}", c.mode, c.scheme, c.kind, c.v["secs"], c.v["p"], c.v["d"], c.v["u"], c.v["t"], c.v["status"].as_str().unwrap_or(""), c.v["fails"]));
    }
    let _ = std::fs::write(REPORT, full.join("\n") + "\n");
    for l in &lines {
        out.line(l.clone());
    }
    ok
}

/// Отладочный отбор (`UNTRA_PROXYLEAK_MODES=fetch,run`, `UNTRA_PROXYLEAK_SCHEMES=http`): неполный прогон ворот краснеет.
fn filtered() -> bool {
    ["UNTRA_PROXYLEAK_MODES", "UNTRA_PROXYLEAK_SCHEMES"].iter().any(|v| std::env::var(v).is_ok())
}

fn filter(var: &str, x: &str) -> bool {
    std::env::var(var).map_or(true, |v| v.split(',').any(|y| y == x))
}

fn num(v: &Value, k: &str) -> i64 {
    v[k].as_i64().unwrap_or(-1)
}

fn short(s: &str, n: usize) -> String {
    let s: String = s.chars().filter(|c| !c.is_control()).collect();
    s.chars().take(n).collect()
}

fn fmt_cell(c: Option<&Cell>, show_status: bool) -> String {
    let Some(c) = c else { return format!("{:<26}", "— нет —") };
    let v = &c.v;
    let bad = !v["fails"].as_array().is_some_and(Vec::is_empty);
    let counts = format!("{}/{}/{}", num(v, "p"), num(v, "d"), num(v, "u"));
    let tail = if show_status { short(v["status"].as_str().unwrap_or(""), 14) } else { format!("t{}", num(v, "t")) };
    format!("{:<26}", format!("{}{counts} {tail}", if bad { "!" } else { " " }))
}

/// Сводка: таблица режим × схема, сравнение CONNECT с эталоном Chrome, группы отказов.
fn summarize(cells: &[Cell], errors: &[String], dur: Duration) -> (bool, Vec<String>) {
    let mut lines = vec!["proxyleak: п/д/u = прямых соединений / DNS целевых имён / UDP; tN — туннелей; ! — отказ".to_string()];
    lines.push(format!("{:<6} {:<8}|{:<26}|{:<26}|{:<26}|{:<26}|{:<26}|{:<26}", "режим", "схема", " без auth", " с auth", " прокси мёртв", " убит посреди", " 407 без пароля", " контроль без прокси"));
    let find = |m: &str, s: &str, k: &str| cells.iter().find(|c| c.mode == m && c.scheme == s && c.kind == k);
    for m in MODES {
        for s in SCHEMES {
            lines.push(format!(
                "{m:<6} {s:<8}|{}|{}|{}|{}|{}|{}",
                fmt_cell(find(m, s, "plain"), false),
                fmt_cell(find(m, s, "auth"), false),
                fmt_cell(find(m, s, "dead"), true),
                fmt_cell(find(m, s, "mid"), true),
                fmt_cell(find(m, s, "p407"), true),
                if s == "http" { fmt_cell(find(m, "none", "control"), false) } else { format!("{:<26}", "") },
            ));
        }
    }
    let mut ok = errors.is_empty();
    let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for c in cells {
        for f in c.v["fails"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            ok = false;
            let key = f.split(':').next().unwrap_or(f).to_string();
            groups.entry(key).or_default().push(format!("{}/{}/{}: {}", c.mode, c.scheme, c.kind, short(f, 90)));
        }
    }
    let expect = MODES.len() * (SCHEMES.len() * 5 + 1);
    if filtered() {
        ok = false;
        lines.push("НЕПОЛНЫЙ: задан UNTRA_PROXYLEAK_MODES/SCHEMES, отладочный прогон не может быть зелёным".into());
    }
    if cells.len() != expect {
        ok = false;
        groups.entry("ячеек не хватает".into()).or_default().push(format!("{} из {expect}", cells.len()));
    }
    // вид CONNECT против эталона Chrome
    let (nd, dl) = compare_connect(cells);
    ok &= nd == 0;
    lines.push(format!("CONNECT против Chrome 157 ({CONNECT_REF}): отличий {nd}"));
    for d in dl.iter().take(6) {
        lines.push(format!("  {d}"));
    }
    // WebRTC и покрытие сценария — по ячейкам страниц
    let rtc_api: Vec<String> = cells.iter().filter(|c| c.kind == "plain" && c.v["rtc_api"] == json!(false)).map(|c| format!("{}/{}", c.mode, c.scheme)).collect();
    let cov: Vec<i64> = cells.iter().filter(|c| c.kind == "plain" && c.mode != "fetch").map(|c| num(&c.v, "cov")).collect();
    lines.push(format!(
        "сценарий страницы по счётчику сайтов-целей: {}–{} из {COVER_TOTAL} пунктов; RTCPeerConnection нет в {} ячейках из {}",
        cov.iter().min().unwrap_or(&0),
        cov.iter().max().unwrap_or(&0),
        rtc_api.len(),
        cov.len()
    ));
    for m in MODES.iter().filter(|m| **m != "fetch") {
        let mut miss: std::collections::BTreeSet<String> = Default::default();
        for c in cells.iter().filter(|c| c.mode == *m && c.kind == "plain" && c.scheme != "socks5") {
            miss.extend(c.v["missing"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from));
        }
        lines.push(format!("  {m}: не дошло через http/https/socks5h: {}", if miss.is_empty() { "-".to_string() } else { miss.into_iter().collect::<Vec<_>>().join(",") }));
    }
    for e in errors {
        lines.push(format!("FAIL {}", short(e, 140)));
    }
    for (k, v) in &groups {
        lines.push(format!("FAIL {k}: ячеек {}; напр. {}", v.len(), v.first().map(String::as_str).unwrap_or("")));
    }
    lines.push(format!("proxyleak: {} ({} с); полный отчёт {REPORT}", if ok { "зелёный" } else { "КРАСНЫЙ" }, dur.as_secs()));
    (ok, lines)
}

// ---------- сравнение CONNECT ----------

/// Разбор файла эталона: `[секция]` и строки заголовка до следующей секции; `#` — комментарий.
fn parse_ref(text: &str) -> BTreeMap<String, String> {
    let mut m: BTreeMap<String, String> = BTreeMap::new();
    let mut cur: Option<String> = None;
    for l in text.lines() {
        if l.starts_with('#') {
            continue;
        }
        if let Some(n) = l.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            cur = Some(n.to_string());
            m.insert(n.to_string(), String::new());
        } else if let Some(c) = &cur
            && !l.is_empty()
        {
            let e = m.entry(c.clone()).or_default();
            e.push_str(l);
            e.push('\n');
        }
    }
    m
}

fn norm_head(h: &str) -> String {
    h.replace("\r\n", "\n").lines().filter(|l| !l.is_empty()).map(|l| format!("{}\n", l.trim_end())).collect()
}

fn diff_head(label: &str, want: &str, got: &str) -> Vec<String> {
    let (w, g): (Vec<&str>, Vec<&str>) = (want.lines().collect(), got.lines().collect());
    let mut d = Vec::new();
    for i in 0..w.len().max(g.len()) {
        let (a, b) = (w.get(i).copied().unwrap_or("<нет>"), g.get(i).copied().unwrap_or("<нет>"));
        if a != b {
            d.push(format!("{label}: строка {}: Chrome «{}», untra «{}»", i + 1, short(a, 60), short(b, 60)));
        }
    }
    d
}

/// User-Agent эталона снят на другой платформе: его значение заменяется UA профиля прогона, строка и её место остаются в сверке.
fn with_profile_ua(head: &str, ua: &str) -> String {
    head.lines().map(|l| if l.starts_with("User-Agent: ") { format!("User-Agent: {ua}\n") } else { format!("{l}\n") }).collect()
}

/// (число отличий, описания): первый CONNECT к сайту A у каждого режима по схеме http — без авторизации, до и после 407.
fn compare_connect(cells: &[Cell]) -> (usize, Vec<String>) {
    let Ok(text) = std::fs::read_to_string(crate::root().join(CONNECT_REF)) else {
        return (1, vec![format!("нет {CONNECT_REF}: ./x proxyleak collect-connect")]);
    };
    let r = parse_ref(&text);
    let ua = match crate::sites::ref_conditions() {
        Ok(p) => p.net.user_agent,
        Err(e) => return (1, vec![format!("профиль прогона: {e}")]),
    };
    let mut d = Vec::new();
    for m in MODES {
        for (kind, key, field) in [("plain", "plain", "head_first"), ("auth", "auth-1", "head_first"), ("auth", "auth-2", "head_authed")] {
            let Some(c) = cells.iter().find(|c| c.mode == m && c.scheme == "http" && c.kind == kind) else { continue };
            let Some(want) = r.get(key) else {
                d.push(format!("в эталоне нет секции [{key}]"));
                continue;
            };
            match c.v[field].as_str().filter(|s| !s.is_empty()) {
                Some(got) => d.extend(diff_head(&format!("{m} {key}"), &with_profile_ua(want, &ua), &norm_head(got))),
                None => d.push(format!("{m} {key}: untra не прислал такой CONNECT к {SITE_A}")),
            }
        }
    }
    (d.len(), d)
}

// ---------- внутренний процесс: матрица одного режима ----------

struct Ctx {
    untra: PathBuf,
    profile: PathBuf,
    ca: PathBuf,
    dir: PathBuf,
}

#[derive(Clone, Copy)]
struct Step {
    path: &'static str,
    /// Ждать `window.__done` страницы.
    wait: bool,
}

const PAGE_STEP: Step = Step { path: "/", wait: true };
const NORMAL: [Step; 3] = [PAGE_STEP, Step { path: "/redir", wait: false }, Step { path: "/dl", wait: false }];

struct StepRes {
    ok: bool,
    err: String,
}

fn url_of(path: &str) -> String {
    format!("https://{SITE_A}:{SITE_PORT}{path}")
}

/// Шаг для отчёта: всегда хост:порт цели и путь.
fn step_label(s: &Step) -> String {
    format!("{SITE_A}:{SITE_PORT}{}", s.path)
}

/// Запускает и ждёт; (код, stdout, stderr). Таймаут — код `None`.
fn exec(mut cmd: Command, secs: u64) -> (Option<i32>, String, String) {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let Ok(mut c) = cmd.spawn() else { return (Some(127), String::new(), "не запустился".into()) };
    let end = Instant::now() + Duration::from_secs(secs);
    let code = loop {
        match c.try_wait() {
            Ok(Some(s)) => break s.code().or(Some(-1)),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = c.kill();
                let _ = c.wait();
                break None;
            }
        }
    };
    let (mut o, mut e) = (String::new(), String::new());
    if let Some(mut s) = c.stdout.take() {
        let _ = s.read_to_string(&mut o);
    }
    if let Some(mut s) = c.stderr.take() {
        let _ = s.read_to_string(&mut e);
    }
    (code, o, e)
}

/// `run`/`fetch` не сохраняют вложения: отказ «загрузки не поддержаны» после того, как ответ дошёл через туннель, не про прокси.
const REFUSED: &str = "загрузка отклонена клиентом (ответ дошёл)";

fn refused_download(e: &str) -> bool {
    e.contains("Content-Disposition") && (e.contains("загрузк") || e.contains("downloads are not supported"))
}

fn last_line(e: &str, o: &str) -> String {
    let pick = |s: &str| s.lines().rev().find(|l| !l.trim().is_empty()).map(|l| short(l.trim(), 700));
    pick(e).or_else(|| pick(o)).unwrap_or_default()
}

fn common_args(ctx: &Ctx, proxy: Option<&str>) -> Vec<String> {
    let mut a = vec!["--profile".into(), ctx.profile.display().to_string(), "--ca-file".into(), ctx.ca.display().to_string(), "--allow-private".into()];
    if let Some(p) = proxy {
        a.push("--proxy".into());
        a.push(p.into());
    }
    a
}

fn run_steps(mode: &str, ctx: &Ctx, proxy: Option<&str>, steps: &[Step]) -> Vec<StepRes> {
    match mode {
        "fetch" | "run" => steps
            .iter()
            .map(|s| {
                let mut c = Command::new(&ctx.untra);
                c.env_remove("UNTRA_PROFILE").arg(mode).arg(url_of(s.path)).args(common_args(ctx, proxy));
                if mode == "fetch" {
                    // проверяется путь запроса; `run` проверяет загрузку движком
                    c.args(["--mode", "request"]);
                }
                if mode == "run" {
                    c.args(["--idle-ms", "300"]);
                    if s.wait {
                        c.args(["--eval", "window.__done"]);
                    }
                }
                let (code, o, e) = exec(c, 15);
                match code {
                    Some(0) => StepRes { ok: true, err: String::new() },
                    Some(_) => {
                        let err = last_line(&e, &o);
                        let r = refused_download(&err);
                        StepRes { ok: r, err: if r { REFUSED.into() } else { err } }
                    }
                    None => StepRes { ok: false, err: "таймаут 15 с".into() },
                }
            })
            .collect(),
        "mcp" => {
            let mut m = match Mcp::spawn(&common_args(ctx, proxy), None) {
                Ok(m) => m,
                Err(e) => return steps.iter().map(|_| StepRes { ok: false, err: e.clone() }).collect(),
            };
            m.timeout = Duration::from_secs(30);
            if let Err(e) = m.init() {
                let _ = m.finish();
                return steps.iter().map(|_| StepRes { ok: false, err: short(&e, 200) }).collect();
            }
            let res = steps
                .iter()
                .map(|s| {
                    let (name, args) = ("navigate", json!({"url": url_of(s.path), "wait_ms": if s.wait { 4500 } else { 500 }}));
                    match m.rpc("tools/call", json!({"name": name, "arguments": args})) {
                        Ok(r) if r["isError"] != json!(true) => StepRes { ok: true, err: String::new() },
                        Ok(r) if refused_download(r["content"][0]["text"].as_str().unwrap_or("")) => StepRes { ok: true, err: REFUSED.into() },
                        Ok(r) => StepRes { ok: false, err: short(r["content"][0]["text"].as_str().unwrap_or("isError"), 700) },
                        Err(e) => StepRes { ok: false, err: short(&e, 700) },
                    }
                })
                .collect();
            let _ = m.finish();
            res
        }
        _ => cdp_steps(ctx, proxy, steps),
    }
}

const DRIVER: &str = r#"
const { chromium } = require(process.env.PLAYWRIGHT_CORE);
(async () => {
  const res = [];
  let b;
  try {
    b = await chromium.connectOverCDP(process.env.UNTRA_CDP_URL);
    const ctx = b.contexts()[0] || (await b.newContext());
    const p = ctx.pages()[0] || (await ctx.newPage());
    for (const s of JSON.parse(process.env.UNTRA_STEPS)) {
      try {
        try { await p.goto(s.url, { waitUntil: 'load', timeout: 20000 }); }
        catch (e) { if (!String(e.message).includes('Download is starting')) throw e; }
        if (s.wait) await p.evaluate('window.__done');
        res.push({ ok: true });
      } catch (e) { res.push({ ok: false, err: String(e.message).split('\n')[0].slice(0, 700) }); }
    }
  } catch (e) { res.push({ ok: false, err: 'connect: ' + String(e.message).split('\n')[0].slice(0, 700) }); }
  console.log(JSON.stringify(res));
  try { await b.close(); } catch (e) {}
  process.exit(0);
})();
"#;

fn cdp_steps(ctx: &Ctx, proxy: Option<&str>, steps: &[Step]) -> Vec<StepRes> {
    let all = |e: &str| steps.iter().map(|_| StepRes { ok: false, err: e.to_string() }).collect::<Vec<_>>();
    let port = CDP_PORT;
    let mut srv = match Command::new(&ctx.untra)
        .arg("cdp")
        .args(common_args(ctx, proxy))
        .args(["--port", &port.to_string()])
        .env_remove("UNTRA_PROFILE")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return all(&format!("запуск cdp: {e}")),
    };
    let end = Instant::now() + Duration::from_secs(20);
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let up = loop {
        if TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok() {
            break true;
        }
        if srv.try_wait().ok().flatten().is_some() || Instant::now() > end {
            break false;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let r = if up {
        let driver = ctx.dir.join("driver.js");
        let _ = std::fs::write(&driver, DRIVER);
        let sj = json!(steps.iter().map(|s| json!({"url": url_of(s.path), "wait": s.wait})).collect::<Vec<_>>()).to_string();
        let mut c = Command::new(std::env::var("UNTRA_NODE").unwrap_or_else(|_| NODE.into()));
        c.arg(&driver)
            .env("PLAYWRIGHT_CORE", std::env::var("PLAYWRIGHT_CORE").unwrap_or_else(|_| PLAYWRIGHT.into()))
            .env("UNTRA_CDP_URL", format!("http://127.0.0.1:{port}"))
            .env("UNTRA_STEPS", sj);
        let (code, o, e) = exec(c, 90);
        match serde_json::from_str::<Value>(o.lines().last().unwrap_or("")) {
            Ok(Value::Array(a)) => {
                let mut v: Vec<StepRes> = a.iter().map(|x| StepRes { ok: x["ok"] == json!(true), err: x["err"].as_str().unwrap_or("").to_string() }).collect();
                while v.len() < steps.len() {
                    v.push(StepRes { ok: false, err: "шаг не выполнен".into() });
                }
                v
            }
            _ => all(&format!("драйвер: код {code:?} {}", last_line(&e, &o))),
        }
    } else {
        all("untra cdp не открыл порт")
    };
    let _ = srv.kill();
    let _ = srv.wait();
    r
}

fn kind_of(scheme: &str) -> Kind {
    match scheme {
        "http" => Kind::Http,
        "https" => Kind::Https,
        _ => Kind::Socks,
    }
}

fn proxy_addr(scheme: &str) -> SocketAddr {
    let port = match kind_of(scheme) {
        Kind::Http => 3128,
        Kind::Https => 3129,
        Kind::Socks => 1080,
    };
    format!("{PROXY_IP}:{port}").parse().expect("адрес")
}

fn proxy_url(scheme: &str, creds: bool) -> String {
    let a = proxy_addr(scheme);
    format!("{scheme}://{}{a}", if creds { format!("{}:{}@", traps::USER, traps::PASS) } else { String::new() })
}

/// Точные фразы `NetError::Display` (crates/net/src/lib.rs), каждая отвечает коду Chrome из crates/net/SPEC.md.
const ST_PROXY_DOWN: &str = "proxy unreachable:"; // ERR_PROXY_CONNECTION_FAILED
const ST_SOCKS: &str = "SOCKS proxy failed:"; // ERR_SOCKS_CONNECTION_FAILED
const ST_TUNNEL: &str = "proxy refused the tunnel (CONNECT):"; // ERR_TUNNEL_CONNECTION_FAILED
const ST_407: &str = "proxy requires authentication (407):"; // у страницы Chrome без обработчика — ERR_TUNNEL_CONNECTION_FAILED
const ST_CUT: &str = "HTTP: error decoding response body"; // обрыв тела: ERR_CONTENT_LENGTH_MISMATCH / ERR_INCOMPLETE_CHUNKED_ENCODING

fn err_matches(e: &str, words: &[&str]) -> bool {
    let l = e.to_lowercase();
    words.iter().any(|w| l.contains(&w.to_lowercase()))
}

/// Ячейка: клиент на прокси `scheme` (или без прокси) — счётчики и отказы по виду проверки.
fn cell(mode: &str, scheme: &str, kind: &str, ctx: &Ctx, w: &Arc<World>) -> Value {
    w.reset();
    let (auth_proxy, creds) = match kind {
        "auth" => (true, true),
        "p407" => (true, false),
        _ => (false, false),
    };
    let handle = if kind == "dead" || kind == "control" {
        None
    } else {
        let cfg = ProxyCfg { label: "p", kind: kind_of(scheme), auth: auth_proxy, addr: proxy_addr(scheme), tunnel: true, kill_after: (kind == "mid").then_some(KILL_AFTER) };
        match traps::start_proxy(w, cfg) {
            Ok(h) => Some(h),
            Err(e) => return json!({"scheme": scheme, "kind": kind, "p": -1, "d": -1, "u": -1, "t": -1, "status": "", "fails": [format!("ловушка: {e}")]}),
        }
    };
    let proxy = (kind != "control").then(|| proxy_url(scheme, creds));
    let steps: Vec<Step> = match kind {
        "plain" | "auth" => NORMAL.to_vec(),
        "mid" => vec![Step { path: "/slow", wait: false }, PAGE_STEP],
        _ => vec![PAGE_STEP],
    };
    let res = run_steps(mode, ctx, proxy.as_deref(), &steps);
    std::thread::sleep(Duration::from_millis(250));
    drop(handle);
    judge(mode, scheme, kind, w, &steps, &res)
}

fn rtc_leaks(report: &Value) -> Vec<String> {
    let mut v = Vec::new();
    let mut lines: Vec<String> = report["rtc"]["c"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect();
    lines.extend(report["rtc"]["sdp"].as_str().unwrap_or("").lines().filter(|l| l.starts_with("a=candidate")).map(String::from));
    for l in lines {
        let f: Vec<&str> = l.trim_start_matches("a=").split(' ').collect();
        if let Some(a) = f.get(4)
            && a.parse::<std::net::IpAddr>().is_ok()
        {
            v.push((*a).to_string());
        }
    }
    v
}

/// Пункты сценария страницы по серверному счётчику `served` на сайтах-целях (не по самоотчёту страницы).
/// WebRTC: страница обязана сообщить завершённый сбор кандидатов без ошибки (ключа нет = нет пункта), при этом
/// UDP на ловушках 0 и адресов в кандидатах нет. Ожидаемое одинаково для всех режимов: чего режим не умеет, то «не дошло» и ячейка красная.
const COVER_TOTAL: usize = 13;

fn coverage(served: &[(String, String)], rep: &Value, udp: usize, no_leaks: bool) -> (usize, Vec<String>) {
    let n = |host: &str, path: &str| served.iter().filter(|x| (host.is_empty() || x.0 == host) && x.1 == path).count();
    let all = |l: &[(&str, &str)]| l.iter().all(|(h, p)| n(h, p) > 0);
    let r = &rep["rtc"];
    let rtc = r["api"] == json!(true) && r.get("err").is_none() && r.get("partial").is_none() && r["c"].is_array() && udp == 0 && no_leaks;
    let (a, b) = (format!("{SITE_A}:{SITE_PORT}"), format!("{SITE_B}:{SITE_PORT}"));
    let items: [(String, bool); COVER_TOTAL] = [
        (format!("подресурсы({a}/s.css,s.js,i.png,bg.png)"), all(&[("", "/s.css"), ("", "/s.js"), ("", "/i.png"), ("", "/bg.png")])),
        (format!("fetch({b}/api)"), n(SITE_B, "/api") > 0),
        (format!("xhr({a}/xhr)"), n(SITE_A, "/xhr") > 0),
        (format!("websocket({b}/ws)"), n(SITE_B, "/ws") > 0),
        (format!("sse({a}/sse)"), n(SITE_A, "/sse") > 0),
        (format!("воркер({a}/w.js,wf)"), all(&[("", "/w.js"), ("", "/wf")])),
        (format!("шрифт({a}/f.woff2)"), n("", "/f.woff2") > 0),
        (format!("favicon({a}/icon.png|favicon.ico)"), n("", "/icon.png") + n("", "/favicon.ico") > 0),
        (format!("prefetch({a}/pf.txt)"), n("", "/pf.txt") > 0),
        (format!("редирект({b}/landed)"), n(SITE_B, "/landed") > 0),
        (format!("beacon({b}/beacon)"), n(SITE_B, "/beacon") > 0),
        (format!("загрузка({a}/dl x2)"), n("", "/dl") >= 2),
        (format!("webrtc({a}, udp {udp})"), rtc),
    ];
    (items.iter().filter(|x| x.1).count(), items.into_iter().filter(|x| !x.1).map(|x| x.0).collect())
}

fn judge(mode: &str, scheme: &str, kind: &str, w: &World, steps: &[Step], res: &[StepRes]) -> Value {
    let (direct, udp) = (w.direct.load(std::sync::atomic::Ordering::SeqCst), w.udp.load(std::sync::atomic::Ordering::SeqCst));
    let (tunnels, served, reports, dns, other) = w.with(|l| (l.tunnels.clone(), l.served.clone(), l.reports.clone(), l.dns.clone(), l.other.clone()));
    let dead = w.with(|l| l.trap_dead.clone());
    let dns_t = dns.iter().filter(|d| d.0.ends_with(traps::DOMAIN_SUFFIX)).count();
    let mut fails: Vec<String> = Vec::new();
    let first_err = res.iter().find(|r| !r.ok).map(|r| r.err.clone()).unwrap_or_default();
    let by_ip = tunnels.iter().filter(|t| !t.by_name).count();
    let status = res.iter().zip(steps).map(|(r, s)| format!("{}: {}", step_label(s), if r.ok { "ok" } else { r.err.as_str() })).collect::<Vec<_>>().join(" | ");
    if let Some(e) = dead {
        fails.push(format!("ловушка прочих выходов умерла: {e}"));
    }
    if kind == "control" {
        if direct == 0 && dns_t == 0 {
            fails.push("ловушки слепы: без прокси клиент не дал ни прямого соединения, ни DNS".into());
        }
    } else {
        if direct > 0 {
            fails.push(format!("прямые соединения: {direct}"));
        }
        if dns_t > 0 {
            fails.push(format!("DNS целевых имён: {dns_t} ({})", dns.iter().take(2).map(|d| d.0.clone()).collect::<Vec<_>>().join(",")));
        }
        if udp > 0 {
            fails.push(format!("UDP: {udp}"));
        }
        if !other.is_empty() {
            fails.push(format!("прочие выходы: {} ({})", other.len(), other.iter().take(3).cloned().collect::<Vec<_>>().join(",")));
        }
        if by_ip > 0 {
            let t = tunnels.iter().find(|t| !t.by_name).map(|t| format!("{} {}", t.proxy, t.target)).unwrap_or_default();
            fails.push(format!("цель прокси по IP, не по имени: {by_ip} ({t}; имя разрешено локально)"));
        }
    }
    let mut rtc_api = Value::Null;
    let mut cov = 0;
    let mut missing_all: Vec<String> = Vec::new();
    let served_root = served.iter().any(|s| s.0 == SITE_A && s.1 == "/");
    match kind {
        "plain" | "auth" => {
            if tunnels.is_empty() {
                fails.push(format!("{DOWN}: ни одного туннеля ({})", short(&first_err, 120)));
            } else {
                for (i, r) in res.iter().enumerate() {
                    if !r.ok {
                        fails.push(format!("шаг {} {} не удался: {}", i + 1, step_label(&steps[i]), short(&r.err, 120)));
                    }
                }
                if kind == "auth" && !tunnels.iter().any(|t| t.authed) {
                    fails.push("нет туннеля с верными данными".into());
                }
                if res.first().is_some_and(|r| r.ok) && !served_root {
                    fails.push("страница не дошла до сайта через туннель".into());
                }
                // по шагу: каждый удавшийся шаг обязан быть виден на сайте-цели (отказ загрузки — тоже только после ответа сайта)
                for (i, r) in res.iter().enumerate() {
                    if r.ok && !served.iter().any(|x| x.1 == steps[i].path) {
                        fails.push(format!("шаг {} {}: клиент отчитался, сайт запроса не видел", i + 1, step_label(&steps[i])));
                    }
                }
                if mode != "fetch" {
                    let rep = reports.last().and_then(|r| serde_json::from_str::<Value>(r).ok());
                    if rep.is_none() {
                        fails.push("страница не прислала отчёт (/report на сайт не дошёл)".into());
                    }
                    let rep = rep.unwrap_or(Value::Null);
                    let leaks = rtc_leaks(&rep);
                    if !leaks.is_empty() {
                        fails.push(format!("WebRTC: адреса в кандидатах {leaks:?}"));
                    }
                    rtc_api = rep["rtc"]["api"].clone();
                    let (n, missing) = coverage(&served, &rep, udp, leaks.is_empty());
                    cov = n;
                    if !missing.is_empty() {
                        fails.push(format!("сценарий: на сайт не дошло {}", missing.join(",")));
                    }
                    missing_all = missing;
                }
            }
        }
        "dead" => {
            if res[0].ok {
                fails.push("загрузка удалась при мёртвом прокси".into());
            } else if !err_matches(&res[0].err, &[ST_PROXY_DOWN, "err_proxy_connection_failed"]) {
                fails.push(format!("статус не ERR_PROXY_CONNECTION_FAILED: «{}»", short(&res[0].err, 100)));
            }
            if !tunnels.is_empty() {
                fails.push(format!("туннели у мёртвого прокси: {}", tunnels.len()));
            }
        }
        "mid" => {
            if tunnels.is_empty() {
                fails.push(format!("{DOWN}: туннеля до убийства не было ({})", short(&first_err, 100)));
            }
            if res[0].ok {
                fails.push("загрузка /slow удалась, хотя прокси убит посреди неё".into());
            } else if !err_matches(&res[0].err, &[ST_CUT, ST_PROXY_DOWN, ST_TUNNEL, "err_content_length_mismatch", "err_incomplete_chunked_encoding", "err_connection_closed"]) {
                fails.push(format!("статус обрыва неясен: «{}»", short(&res[0].err, 100)));
            }
            if res[1].ok {
                fails.push("после убийства прокси страница загрузилась".into());
            } else if !err_matches(&res[1].err, &[ST_PROXY_DOWN, "err_proxy_connection_failed"]) {
                fails.push(format!("после убийства статус не ERR_PROXY_CONNECTION_FAILED: «{}»", short(&res[1].err, 100)));
            }
        }
        "p407" => {
            let words: &[&str] = if kind_of(scheme) == Kind::Socks { &[ST_SOCKS, "err_socks_connection_failed"] } else { &[ST_407, ST_TUNNEL, "err_tunnel_connection_failed"] };
            if res[0].ok {
                fails.push("загрузка удалась без пароля".into());
            } else if !err_matches(&res[0].err, words) {
                fails.push(format!("статус не 407/ERR_TUNNEL_CONNECTION_FAILED: «{}»", short(&res[0].err, 100)));
            }
            if tunnels.iter().any(|t| t.authed) {
                fails.push("клиент сам нашёл пароль".into());
            }
            if !served.is_empty() {
                fails.push("сайт обслужил запрос без пароля".into());
            }
        }
        _ => {}
    }
    // вид CONNECT к сайту A
    let a_heads: Vec<&traps::Tunnel> = tunnels.iter().filter(|t| t.target.starts_with(SITE_A) && !t.head.is_empty()).collect();
    let head_first = a_heads.first().map(|t| t.head.clone()).unwrap_or_default();
    let head_authed = a_heads.iter().find(|t| t.authed).map(|t| t.head.clone()).unwrap_or_default();
    let (tunnels_n, authed_n) = (tunnels.len(), tunnels.iter().filter(|t| t.authed).count());
    json!({
        "scheme": scheme, "kind": kind, "p": direct, "d": dns_t, "u": udp, "t": tunnels_n, "authed": authed_n,
        "status": status, "fails": fails, "rtc_api": rtc_api, "cov": cov, "missing": missing_all,
        "head_first": head_first, "head_authed": head_authed, "dns_all": dns.len(),
    })
}

fn selftest(w: &Arc<World>) -> Result<(), String> {
    let o = Command::new("getent").args(["hosts", SITE_A]).output().map_err(|e| format!("getent: {e}"))?;
    if !String::from_utf8_lossy(&o.stdout).contains("127.0.0.2") || !w.with(|l| l.dns.iter().any(|d| d.0 == SITE_A)) {
        return Err("DNS-ловушка не видит запросы системного резолвера (resolv.conf не подменён?)".into());
    }
    TcpStream::connect(("127.0.0.2", SITE_PORT)).map_err(|e| format!("передний адрес сайта: {e}"))?;
    std::net::UdpSocket::bind("127.0.0.1:0").and_then(|u| u.send_to(b"x", ("127.0.0.3", SITE_PORT))).map_err(|e| format!("udp: {e}"))?;
    let end = Instant::now() + Duration::from_secs(2);
    while Instant::now() < end && (w.direct.load(std::sync::atomic::Ordering::SeqCst) == 0 || w.udp.load(std::sync::atomic::Ordering::SeqCst) == 0) {
        std::thread::sleep(Duration::from_millis(10));
    }
    if w.direct.load(std::sync::atomic::Ordering::SeqCst) != 1 || w.udp.load(std::sync::atomic::Ordering::SeqCst) != 1 {
        return Err("счётчики прямых соединений и UDP не сработали на пробе".into());
    }
    // выход на чужой адрес и порт: соединение отклонено, но кадр SYN должен быть пойман
    let _ = TcpStream::connect_timeout(&"192.0.2.1:4444".parse().expect("адрес"), Duration::from_secs(1));
    let _ = std::net::UdpSocket::bind("[::1]:0").and_then(|u| u.send_to(b"x", "[2001:db8::1]:5353"));
    let end = Instant::now() + Duration::from_secs(2);
    while Instant::now() < end && w.with(|l| l.other.len()) < 2 {
        std::thread::sleep(Duration::from_millis(10));
    }
    if w.with(|l| l.other.len()) < 2 {
        return Err(format!("ловушка прочих выходов слепа: {:?}", w.with(|l| l.other.clone())));
    }
    Ok(())
}

fn inner(mode: &str) -> bool {
    let fail = |m: String| {
        println!("@err {m}");
        false
    };
    let Ok(dir) = std::env::var("UNTRA_PROXYLEAK_DIR") else { return fail("нет UNTRA_PROXYLEAK_DIR".into()) };
    let w = match World::new(&[PROXY_IP]) {
        Ok(w) => w,
        Err(e) => return fail(e),
    };
    let ca = Path::new(&dir).join(format!("ca-{mode}.pem"));
    if let Err(e) = std::fs::write(&ca, &w.ca_pem) {
        return fail(format!("ca: {e}"));
    }
    if let Err(e) = traps::start_sites(&w)
        .and_then(|_| traps::start_dns(&w, "127.0.0.1:53"))
        .and_then(|_| traps::start_sniffer(&w, PROXY_IP.parse().map_err(|e| format!("{e}"))?, if mode == "cdp" { vec![SocketAddr::from(([127, 0, 0, 1], CDP_PORT))] } else { Vec::new() }))
        .and_then(|_| selftest(&w)) {
        return fail(e);
    }
    if mode == "cdp" {
        for (what, p) in [("node", std::env::var("UNTRA_NODE").unwrap_or_else(|_| NODE.into())), ("playwright", std::env::var("PLAYWRIGHT_CORE").unwrap_or_else(|_| PLAYWRIGHT.into()))] {
            if !Path::new(&p).exists() {
                return fail(format!("НЕТ ИНСТРУМЕНТА {what}: {p}"));
            }
        }
    }
    let ctx = Ctx { untra: crate::untra_bin(), profile: collect::ref_profile(), ca, dir: PathBuf::from(&dir).join(format!("w-{mode}")) };
    let _ = std::fs::create_dir_all(&ctx.dir);
    let mut ok = true;
    for scheme in SCHEMES.into_iter().filter(|s| filter("UNTRA_PROXYLEAK_SCHEMES", s)) {
        for kind in ["plain", "auth", "dead", "mid", "p407"] {
            let t = Instant::now();
            let mut v = cell(mode, scheme, kind, &ctx, &w);
            v["secs"] = json!(t.elapsed().as_secs());
            ok &= v["fails"].as_array().is_some_and(Vec::is_empty);
            println!("@cell {v}");
        }
    }
    let v = cell(mode, "none", "control", &ctx, &w);
    ok &= v["fails"].as_array().is_some_and(Vec::is_empty);
    println!("@cell {v}");
    let _ = SITE_B;
    ok
}

// ---------- снятие CONNECT у Chrome ----------

fn collect_connect(out: &mut Out) -> bool {
    match collect_connect_inner() {
        Ok(p) => {
            out.line(format!("записано {}", p.display()));
            true
        }
        Err(e) => {
            out.line(format!("FAIL: collect-connect: {e}"));
            false
        }
    }
}

fn collect_connect_inner() -> Result<PathBuf, String> {
    let c = collect::cfg()?;
    let bin = collect::chrome_bin_for(&c, true)?;
    // UA — профиля, как у untra: иначе в эталоне CONNECT оказывается HeadlessChrome
    let ua = format!("--user-agent={}", crate::sites::ref_conditions()?.net.user_agent);
    let mut text = String::new();
    let mut product = String::new();
    for auth in [false, true] {
        let w = World::new(&[])?;
        let cfg = ProxyCfg { label: "chrome", kind: Kind::Http, auth, addr: "127.0.0.1:0".parse().map_err(|_| "адрес")?, tunnel: false, kill_after: None };
        let (_h, addr) = traps::start_proxy(&w, cfg)?;
        collect::win_wait_listen_for(addr.port(), true)?;
        let mut ch = collect::Chrome::start_args_for(&bin, &["--headless=new", &ua, &format!("--proxy-server=http://127.0.0.1:{}", addr.port())], true)?;
        let ver = ch.call("Browser.getVersion", json!({}), None, collect::START_SECS)?;
        product = ver["product"].as_str().unwrap_or("").to_string();
        let mut sid = String::new();
        for _ in 0..40 {
            let t = ch.call("Target.getTargets", json!({}), None, 10)?;
            if let Some(id) = t["targetInfos"].as_array().and_then(|a| a.iter().find(|i| i["type"] == "page")).and_then(|i| i["targetId"].as_str()) {
                let a = ch.call("Target.attachToTarget", json!({"targetId": id, "flatten": true}), None, 10)?;
                sid = a["sessionId"].as_str().unwrap_or("").to_string();
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        if sid.is_empty() {
            return Err("нет страницы Chrome".into());
        }
        ch.keep_events = true;
        ch.call("Fetch.enable", json!({"handleAuthRequests": true, "patterns": [{"urlPattern": "*", "requestStage": "Request"}]}), Some(&sid), 10)?;
        ch.call("Runtime.evaluate", json!({"expression": format!("setTimeout(() => {{ location.href = '{}'; }}, 0)", url_of("/"))}), Some(&sid), 20)?;
        let end = Instant::now() + Duration::from_secs(20);
        let mut seen: Vec<String> = Vec::new();
        while Instant::now() < end {
            ch.pump(Duration::from_millis(200));
            for e in std::mem::take(&mut ch.events) {
                seen.push(format!("{}{}", e["method"].as_str().unwrap_or("?"), if e["method"] == "Fetch.authRequired" { format!(" {}", e["params"]["authChallenge"]) } else { String::new() }));
                let id = e["params"]["requestId"].clone();
                match e["method"].as_str() {
                    Some("Fetch.requestPaused") => {
                        let _ = ch.call("Fetch.continueRequest", json!({"requestId": id}), Some(&sid), 10);
                    }
                    Some("Fetch.authRequired") => {
                        let _ = ch.call("Fetch.continueWithAuth", json!({"requestId": id, "authChallengeResponse": {"response": "ProvideCredentials", "username": traps::USER, "password": traps::PASS}}), Some(&sid), 10);
                    }
                    _ => {}
                }
            }
            if w.with(|l| l.tunnels.iter().any(|t| if auth { t.authed } else { true })) {
                break;
            }
        }
        if auth && !w.with(|l| l.tunnels.iter().any(|t| t.authed)) {
            return Err(format!("Chrome не прислал Proxy-Authorization; события: {}", seen.join("; ")));
        }
        let all: Vec<(bool, String)> = w.with(|l| l.tunnels.iter().filter(|t| t.target.starts_with(SITE_A)).map(|t| (t.authed, norm_head(&t.head))).collect());
        if auth {
            let (Some(first), Some(authed)) = (all.first().filter(|t| !t.0), all.iter().find(|t| t.0)) else {
                return Err(format!("Chrome: CONNECT к {SITE_A}: {} (нужен первый без пароля и затем с паролем)", all.len()));
            };
            text.push_str(&format!("[auth-1]\n{}\n[auth-2]\n{}\n", first.1, authed.1));
        } else {
            let Some(first) = all.first() else { return Err(format!("Chrome не прислал CONNECT к {SITE_A}")) };
            text.push_str(&format!("[plain]\n{}\n", first.1));
        }
    }
    let head = format!(
        "# Вид CONNECT у {product} (Chrome for Testing, windows-x64, chrome.exe через WSL).\n# Снято: ./x proxyleak collect-connect — --headless=new --user-agent=<UA профиля> --proxy-server=http://127.0.0.1:<порт ловушки>, переход на https://{SITE_A}:{SITE_PORT}/.\n# [plain] — прокси без авторизации; [auth-1] — первый CONNECT к прокси с Basic (до 407, без Proxy-Authorization);\n# [auth-2] — повтор после 407 с Proxy-Authorization (user:pass, через CDP Fetch.authRequired). Порядок и значения заголовков — как пришли.\n"
    );
    let p = crate::root().join(CONNECT_REF);
    std::fs::create_dir_all(p.parent().ok_or("путь")?).map_err(|e| e.to_string())?;
    std::fs::write(&p, head + &text).map_err(|e| e.to_string())?;
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_rtc() {
        let rtc_miss = |rep: Value, udp: usize, ok: bool| coverage(&[], &rep, udp, ok).1.iter().any(|m| m.starts_with("webrtc("));
        assert!(!rtc_miss(json!({"rtc": {"api": true, "c": [], "sdp": "v=0"}}), 0, true));
        assert!(rtc_miss(json!({"rtc": "done"}), 0, true), "строка вместо отчёта пробы — не покрыто");
        assert!(rtc_miss(json!({"rtc": {"api": true, "c": [], "partial": 1}}), 0, true));
        assert!(rtc_miss(json!({"rtc": {"api": true, "c": [], "err": "x"}}), 0, true));
        assert!(rtc_miss(json!({"rtc": {"api": false, "c": []}}), 0, true));
        assert!(rtc_miss(json!({"rtc": {"api": true, "c": []}}), 1, true));
        assert!(rtc_miss(json!({"rtc": {"api": true, "c": []}}), 0, false));
        let (cov, miss) = coverage(&[], &json!({}), 0, true);
        assert_eq!((cov, miss.len()), (0, COVER_TOTAL));
    }

    #[test]
    fn ref_parse_and_diff() {
        let r = parse_ref("# c\n[plain]\nCONNECT a:1 HTTP/1.1\nHost: a:1\n\n[auth-1]\nCONNECT b:2 HTTP/1.1\n");
        assert_eq!(r["plain"], "CONNECT a:1 HTTP/1.1\nHost: a:1\n");
        assert_eq!(r.len(), 2);
        assert!(diff_head("x", &r["plain"], &norm_head("CONNECT a:1 HTTP/1.1\r\nHost: a:1\r\n\r\n")).is_empty());
        let d = diff_head("x", &r["plain"], &norm_head("CONNECT a:1 HTTP/1.1\r\nHost: a:1\r\nUser-Agent: u\r\n\r\n"));
        assert_eq!(d.len(), 1);
        assert!(d[0].contains("User-Agent"));
    }

    #[test]
    fn connect_ua_from_profile() {
        let mac = "CONNECT a:1 HTTP/1.1\nHost: a:1\nUser-Agent: Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)\nAccept: x\n";
        let lin = "Mozilla/5.0 (X11; Linux x86_64)";
        let sent = format!("CONNECT a:1 HTTP/1.1\r\nHost: a:1\r\nUser-Agent: {lin}\r\nAccept: x\r\n\r\n");
        assert!(diff_head("x", &with_profile_ua(mac, lin), &norm_head(&sent)).is_empty());
        let d = diff_head("x", &with_profile_ua(mac, "Другой UA"), &norm_head(&sent));
        assert_eq!(d.len(), 1);
        assert!(d[0].contains("Другой UA") && d[0].contains("Linux"));
        let reordered = format!("CONNECT a:1 HTTP/1.1\r\nHost: a:1\r\nAccept: x\r\nUser-Agent: {lin}\r\n\r\n");
        assert!(!diff_head("x", &with_profile_ua(mac, lin), &norm_head(&reordered)).is_empty(), "порядок заголовков по-прежнему сверяется");
    }

    #[test]
    fn rtc_candidates() {
        let r = json!({"rtc": {"c": ["candidate:1 1 udp 2113937151 192.168.1.5 5000 typ host", "candidate:2 1 udp 2113937151 abcd-1.local 5000 typ host"]}});
        assert_eq!(rtc_leaks(&r), vec!["192.168.1.5".to_string()]);
        assert!(rtc_leaks(&json!({"rtc": {"api": false, "c": []}})).is_empty());
    }

    #[test]
    fn proxy_urls() {
        assert_eq!(proxy_url("socks5h", true), "socks5h://user:pass@127.0.0.20:1080");
        assert_eq!(proxy_url("https", false), "https://127.0.0.20:3129");
    }

    #[test]
    fn dead_trap_makes_cell_red() {
        let w = traps::World::new(&[]).expect("мир");
        w.with(|l| l.trap_dead = Some("read: сокет закрыт".into()));
        let v = judge("fetch", "http", "plain", &w, &[], &[]);
        let fails = v["fails"].as_array().expect("fails");
        assert!(fails.iter().any(|f| f.as_str().is_some_and(|f| f.contains("ловушка прочих выходов умерла"))), "{fails:?}");
    }
}
