//! `./x perf chrome`: untra против Chrome for Testing на одних локальных страницах
//! (размер поставки, ОЗУ, запуск, загрузка, CPU). Медиана из `RUNS` прогонов,
//! результат в `perf/chrome.json`. Время стены и ОЗУ зависят от хоста, поэтому в ratchet не входит.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::collect::{self, Chrome};
use crate::{Out, root, target_dir, untra_bin};

const RUNS: usize = 15;
/// Минимум свободной памяти (MemAvailable, КБ): меньше — замер недействителен.
const MIN_AVAIL_KB: u64 = 2 * 1024 * 1024;
pub(crate) const PAGES: &[&str] = &["empty", "nodes_5k", "article"];
/// Окно после загрузки, в котором снимается ОЗУ: страница уже простаивает.
const SETTLE_MS: u64 = 400;
/// Начало окна простоя untra от старта процесса: загрузка к этому моменту закончена.
const UNTRA_WINDOW_FROM_MS: u64 = 250;
/// Тиков `utime`/`stime` в секунде (`sysconf(_SC_CLK_TCK)` на Linux — 100).
const TICKS_PER_SEC: f64 = 100.0;

fn article_page() -> String {
    let mut css = String::new();
    for i in 0..300 {
        css.push_str(&format!(
            ".c{i}{{margin:{}px;padding:{}px;color:#{:06x};line-height:1.{}}}.c{i}:hover>span{{text-decoration:underline}}\n",
            i % 7,
            i % 11,
            (i * 7919) % 0xffffff,
            i % 9
        ));
    }
    let mut s = format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>Статья</title><style>body{{font:16px/1.5 serif;margin:0}}header,nav,article,footer{{display:block;padding:8px}}table{{border-collapse:collapse}}td{{border:1px solid #888;padding:2px 6px}}\n{css}</style></head><body><header><h1>Заголовок статьи</h1></header><nav>"
    );
    for i in 0..12 {
        s.push_str(&format!("<a href=\"#s{i}\" class=\"c{i}\">Раздел {i}</a> "));
    }
    s.push_str("</nav><article>");
    for i in 0..80 {
        s.push_str(&format!(
            "<h2 id=\"s{i}\">Глава {i}</h2><p class=\"c{}\">Съешь ещё этих мягких французских булок, да выпей чаю. <span>Вложенный <b>текст</b> номер {i}</span>, <a href=\"#s0\">ссылка</a>, <em>акцент</em>.</p>",
            i % 300
        ));
    }
    s.push_str("<table>");
    for r in 0..40 {
        s.push_str("<tr>");
        for c in 0..6 {
            s.push_str(&format!("<td>{r}.{c}</td>"));
        }
        s.push_str("</tr>");
    }
    s.push_str("</table><ul id=\"cm\"></ul></article><footer>Подвал</footer>");
    s.push_str(
        "<script>var ul=document.getElementById('cm'),t=0;for(var i=0;i<400;i++){var li=document.createElement('li');li.className='c'+(i%300);li.textContent='Комментарий '+i;li.setAttribute('data-n',String(i));ul.appendChild(li);t+=li.textContent.length}\n\
         var ps=document.querySelectorAll('p');for(var j=0;j<ps.length;j++){ps[j].classList.add('c'+(j%50))}\n\
         window.total=t+document.getElementsByTagName('*').length;</script></body></html>",
    );
    s
}

pub(crate) fn write_pages(dir: &Path) -> Result<PathBuf, String> {
    let dir = dir.to_path_buf();
    std::fs::create_dir_all(&dir).map_err(|e| format!("каталог страниц: {e}"))?;
    for name in PAGES {
        let body = match *name {
            "empty" => "<!DOCTYPE html><html><head></head><body></body></html>".to_string(),
            "nodes_5k" => {
                let mut s = String::from("<!DOCTYPE html><html><head></head><body>");
                for _ in 0..4_995 {
                    s.push_str("<div></div>");
                }
                s.push_str("</body></html>");
                s
            }
            _ => article_page(),
        };
        std::fs::write(dir.join(format!("{name}.html")), body).map_err(|e| format!("запись {name}: {e}"))?;
    }
    Ok(dir)
}

pub(crate) fn dir_bytes(p: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(p) else {
        return 0;
    };
    rd.flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_bytes(&e.path()),
            Ok(t) if t.is_file() => e.metadata().map(|m| m.len()).unwrap_or(0),
            _ => 0,
        })
        .sum()
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Sample {
    pub(crate) pss: u64,
    pub(crate) rss: u64,
    ticks: u64,
}

fn field_kb(text: &str, key: &str) -> u64 {
    text.lines()
        .find_map(|l| l.strip_prefix(key))
        .and_then(|r| r.split_whitespace().next())
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0)
        * 1024
}

/// Суммы PSS, RSS и тиков CPU (своих и уже завершённых потомков) по дереву процессов `root_pid`.
pub(crate) fn tree_sample(root_pid: u32) -> Sample {
    let mut parent: HashMap<u32, u32> = HashMap::new();
    if let Ok(rd) = std::fs::read_dir("/proc") {
        for e in rd.flatten() {
            let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
                continue;
            };
            if let Ok(st) = std::fs::read_to_string(e.path().join("stat"))
                && let Some(rest) = st.rsplit_once(')').map(|x| x.1)
                && let Some(ppid) = rest.split_whitespace().nth(1).and_then(|v| v.parse().ok())
            {
                parent.insert(pid, ppid);
            }
        }
    }
    let mut tree: HashSet<u32> = HashSet::from([root_pid]);
    loop {
        let before = tree.len();
        for (pid, ppid) in &parent {
            if tree.contains(ppid) {
                tree.insert(*pid);
            }
        }
        if tree.len() == before {
            break;
        }
    }
    let mut s = Sample::default();
    for pid in tree {
        let base = PathBuf::from(format!("/proc/{pid}"));
        if let Ok(r) = std::fs::read_to_string(base.join("smaps_rollup")) {
            s.pss += field_kb(&r, "Pss:");
            s.rss += field_kb(&r, "Rss:");
        }
        if let Ok(st) = std::fs::read_to_string(base.join("stat"))
            && let Some(rest) = st.rsplit_once(')').map(|x| x.1)
        {
            let f: Vec<u64> = rest.split_whitespace().map(|v| v.parse().unwrap_or(0)).collect();
            // поля 14–17 stat: utime, stime, cutime, cstime
            s.ticks += f.get(11).unwrap_or(&0) + f.get(12).unwrap_or(&0);
            if pid == root_pid {
                s.ticks += f.get(13).unwrap_or(&0) + f.get(14).unwrap_or(&0);
            }
        }
    }
    s
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Run {
    pub(crate) pss: f64,
    pub(crate) rss: f64,
    pub(crate) startup_ms: f64,
    pub(crate) exit_ms: f64,
    pub(crate) load_ms: f64,
    pub(crate) cpu_ms: f64,
}

pub(crate) static REFUSED: AtomicBool = AtomicBool::new(false);

/// Замер отклонён из-за нагрузки хоста: результата нет, код выхода ворот 2.
pub fn refused() -> bool {
    REFUSED.load(Ordering::Relaxed)
}

/// Порядок прогонов: Chrome и untra строго по очереди (ABAB), у каждого `runs` замеров.
fn schedule(runs: usize) -> Vec<bool> {
    (0..runs * 2).map(|i| i % 2 == 0).collect()
}

/// Хост пригоден для замера: loadavg1 не больше половины ядер, свободно не меньше 2 ГБ.
fn check_host(load1: f64, cores: usize, avail_kb: u64) -> Result<(), String> {
    if load1 > cores as f64 / 2.0 {
        return Err(format!("loadavg1 {load1:.1} > {:.1} (половина ядер)", cores as f64 / 2.0));
    }
    if avail_kb < MIN_AVAIL_KB {
        return Err(format!("свободно {} МБ < 2048 МБ", avail_kb / 1024));
    }
    Ok(())
}

fn host_guard() -> Result<(), String> {
    let load1 = std::fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|s| s.split_whitespace().next().and_then(|v| v.parse::<f64>().ok()))
        .ok_or("нет /proc/loadavg")?;
    let mem = std::fs::read_to_string("/proc/meminfo").map_err(|e| format!("/proc/meminfo: {e}"))?;
    let avail = field_kb(&mem, "MemAvailable:") / 1024;
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    check_host(load1, cores, avail).map_err(|e| {
        REFUSED.store(true, Ordering::Relaxed);
        format!("результат недействителен, замер отклонён: {e}")
    })
}

/// Мгновение «готов» у Chrome: от spawn до ответа `Runtime.evaluate("1")` на `about:blank`.
fn chrome_run(bin: &Path, page: &Path) -> Result<Run, String> {
    let t0 = Instant::now();
    let mut ch = Chrome::start_args(bin, &["--headless=new", "--no-sandbox", "--disable-gpu"])?;
    let mut target = None;
    for _ in 0..2000 {
        let t = ch.call("Target.getTargets", json!({}), None, 10)?;
        target = t["targetInfos"]
            .as_array()
            .and_then(|a| a.iter().find(|i| i["type"] == "page"))
            .and_then(|i| i["targetId"].as_str().map(str::to_string));
        if target.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let target = target.ok_or("Chrome: нет страницы about:blank")?;
    let a = ch.call("Target.attachToTarget", json!({"targetId": target, "flatten": true}), None, 10)?;
    let sid = a["sessionId"].as_str().ok_or("нет sessionId")?.to_string();
    ch.call("Runtime.evaluate", json!({"expression": "1", "returnByValue": true}), Some(&sid), 10)?;
    let startup_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let url = format!("file://{}", page.display());
    ch.call("Page.navigate", json!({"url": url}), Some(&sid), 30)?;
    // Одно ожидание события load в странице вместо опроса: опрос шёл бы в CPU Chrome.
    let expr = format!(
        "new Promise(r=>{{const d=()=>{{const n=performance.getEntriesByType('navigation')[0];r(location.href==={url:?}&&n&&n.loadEventEnd>0?n.loadEventEnd:0)}};if(document.readyState==='complete')setTimeout(d,0);else addEventListener('load',()=>setTimeout(d,0))}})"
    );
    let mut load_ms = 0.0;
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        let r = ch.call(
            "Runtime.evaluate",
            json!({"expression": expr, "awaitPromise": true, "returnByValue": true}),
            Some(&sid),
            30,
        )?;
        load_ms = r["result"]["value"].as_f64().unwrap_or(0.0);
        if load_ms > 0.0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if load_ms <= 0.0 {
        return Err("Chrome: страница не загрузилась за 30 с".into());
    }
    let pid = ch.pid();
    let cpu = tree_sample(pid).ticks;
    let end = Instant::now() + Duration::from_millis(SETTLE_MS);
    let (mut pss, mut rss) = (0, 0);
    while Instant::now() < end {
        let s = tree_sample(pid);
        pss = pss.max(s.pss);
        rss = rss.max(s.rss);
        std::thread::sleep(Duration::from_millis(30));
    }
    // Завершение — отдельный столбец: от Browser.close до зомби/исчезновения главного процесса.
    let t1 = Instant::now();
    let _ = ch.call("Browser.close", json!({}), None, 5);
    let gone = Instant::now() + Duration::from_secs(10);
    while Instant::now() < gone && !process_done(pid) {
        std::thread::sleep(Duration::from_millis(1));
    }
    let exit_ms = t1.elapsed().as_secs_f64() * 1000.0;
    ch.shutdown();
    Ok(Run {
        pss: pss as f64,
        rss: rss as f64,
        startup_ms,
        exit_ms,
        load_ms,
        cpu_ms: cpu as f64 * 1000.0 / TICKS_PER_SEC,
    })
}

fn process_done(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|s| s.rsplit_once(')').and_then(|x| x.1.trim().chars().next()))
        .is_none_or(|c| c == 'Z')
}

/// Тики user+sys уже завершённых и ожидавших потомков этого процесса (`cutime`+`cstime`).
fn waited_children_ticks() -> u64 {
    std::fs::read_to_string("/proc/self/stat")
        .ok()
        .and_then(|st| st.rsplit_once(')').map(|x| x.1.to_string()))
        .map(|rest| {
            let f: Vec<u64> = rest.split_whitespace().map(|v| v.parse().unwrap_or(0)).collect();
            f.get(13).unwrap_or(&0) + f.get(14).unwrap_or(&0)
        })
        .unwrap_or(0)
}

/// Результат одного `untra run`: «готов» — от spawn до первой строки результата `--eval` в stdout,
/// завершение — от неё до конца процесса, CPU — прирост `cutime`+`cstime` харнесса после `wait`.
struct Probe {
    ready_ms: f64,
    exit_ms: f64,
    cpu_ms: f64,
    value: String,
}

fn untra_probe(page: &Path, expr: &str) -> Result<Probe, String> {
    let ticks0 = waited_children_ticks();
    let t0 = Instant::now();
    let mut child = Command::new(untra_bin())
        .arg("run")
        .arg(page)
        .args(["--idle-ms", "0", "--eval", expr])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("запуск untra: {e}"))?;
    let mut line = String::new();
    let stdout = child.stdout.take().ok_or("нет stdout untra")?;
    BufReader::new(stdout).read_line(&mut line).map_err(|e| format!("чтение untra: {e}"))?;
    let t1 = Instant::now();
    child.wait().map_err(|e| format!("ожидание untra: {e}"))?;
    let t2 = Instant::now();
    if line.trim().is_empty() {
        return Err("untra не вернул результат --eval".into());
    }
    Ok(Probe {
        ready_ms: (t1 - t0).as_secs_f64() * 1000.0,
        exit_ms: (t2 - t1).as_secs_f64() * 1000.0,
        cpu_ms: (waited_children_ticks() - ticks0) as f64 * 1000.0 / TICKS_PER_SEC,
        value: line.trim().to_string(),
    })
}

/// Один прогон untra: запуск и завершение на пустой странице (`--eval 1`), загрузка — внутренняя метка
/// `loadEventEnd` того же процесса, ОЗУ — отдельный долгоживущий запуск.
fn untra_run(dir: &Path, page: &Path) -> Result<Run, String> {
    let start = untra_probe(&dir.join("empty.html"), "1")?;
    let load = untra_probe(page, "String(performance.getEntriesByType('navigation')[0].loadEventEnd)")?;
    let load_ms: f64 = load.value.parse().map_err(|_| format!("loadEventEnd untra: {:?}", load.value))?;
    if load_ms <= 0.0 {
        return Err("untra: loadEventEnd не выставлен".into());
    }
    let (pss, rss) = untra_mem(page)?;
    Ok(Run {
        pss,
        rss,
        startup_ms: start.ready_ms,
        exit_ms: start.exit_ms,
        load_ms,
        cpu_ms: load.cpu_ms,
    })
}

/// Тот же запуск, но с живой страницей: ОЗУ снимается в окне простоя `SETTLE_MS` мс, как у Chrome.
/// Загрузка страницы (в т.ч. статьи) заканчивается за ~60 мс, окно открывается с `UNTRA_WINDOW_FROM_MS`.
fn untra_mem(page: &Path) -> Result<(f64, f64), String> {
    let hold = UNTRA_WINDOW_FROM_MS + SETTLE_MS + 100;
    let mut child = Command::new(untra_bin())
        .arg("run")
        .arg(page)
        .args(["--eval", &format!("new Promise(r=>setTimeout(()=>r('ok'),{hold}))")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("запуск untra: {e}"))?;
    let (mut pss, mut rss) = (0, 0);
    let begin = Instant::now();
    while let Ok(None) = child.try_wait() {
        let t = begin.elapsed().as_millis() as u64;
        if (UNTRA_WINDOW_FROM_MS..UNTRA_WINDOW_FROM_MS + SETTLE_MS).contains(&t) {
            let s = tree_sample(child.id());
            pss = pss.max(s.pss);
            rss = rss.max(s.rss);
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    if pss == 0 {
        return Err("untra завершился до снятия ОЗУ".into());
    }
    Ok((pss as f64, rss as f64))
}

pub(crate) fn median(v: Vec<f64>) -> f64 {
    percentile(v, 0.5)
}

/// Порядковая статистика по ближайшему рангу: `p` = 0,5 — медиана, 0,9 — p90.
pub(crate) fn percentile(mut v: Vec<f64>, p: f64) -> f64 {
    v.sort_by(|a, b| a.total_cmp(b));
    v[(((v.len() - 1) as f64) * p).round() as usize]
}

pub(crate) fn mb(b: f64) -> f64 {
    b / (1024.0 * 1024.0)
}

pub fn gate(out: &mut Out) -> bool {
    match run(out) {
        Ok(ok) => ok,
        Err(e) => {
            out.line(format!("perf chrome: {e}"));
            false
        }
    }
}

/// Подпись и ключи отчёта: Linux (PSS/RSS) и Windows (private working set / working set).
pub(crate) struct Meta {
    pub(crate) title: String,
    pub(crate) host: String,
    pub(crate) chrome_version: String,
    pub(crate) runs: usize,
    pub(crate) untra_size: u64,
    pub(crate) chrome_size: u64,
    /// Ключи json для двух столбцов памяти.
    pub(crate) mem_keys: (&'static str, &'static str),
    /// Строка заголовка таблицы: названия столбцов памяти.
    pub(crate) mem_head: &'static str,
    /// Пояснение методики под таблицей.
    pub(crate) note: &'static str,
    pub(crate) json_path: PathBuf,
    pub(crate) extra: Vec<(&'static str, Value)>,
}

/// Таблица и json по прогонам `(страница, chrome, untra)`; общая для Linux и Windows.
pub(crate) fn report(out: &mut Out, m: &Meta, results: &[(String, Vec<Run>, Vec<Run>)]) -> Result<(), String> {
    let mut pages = serde_json::Map::new();
    let mut rows = Vec::new();
    for (name, cr, ur) in results {
        let col = |v: &[Run], f: fn(&Run) -> f64| -> Vec<f64> { v.iter().map(f).collect() };
        let side = |v: &[Run]| {
            let stat = |f: fn(&Run) -> f64| {
                let x = col(v, f);
                json!({"median": median(x.clone()), "p90": percentile(x.clone(), 0.9),
                    "min": percentile(x.clone(), 0.0), "max": percentile(x, 1.0)})
            };
            json!({
                m.mem_keys.0: median(col(v, |r| r.pss)), m.mem_keys.1: median(col(v, |r| r.rss)),
                "startup_ms": median(col(v, |r| r.startup_ms)), "exit_ms": median(col(v, |r| r.exit_ms)),
                "load_ms": median(col(v, |r| r.load_ms)), "cpu_ms": median(col(v, |r| r.cpu_ms)),
                "spread": {"startup_ms": stat(|r| r.startup_ms), "exit_ms": stat(|r| r.exit_ms),
                    "load_ms": stat(|r| r.load_ms)},
            })
        };
        let (cs, us) = (side(cr), side(ur));
        let f = |v: &Value, k: &str| v[k].as_f64().unwrap_or(0.0);
        let p90 = |v: &Value| v["spread"]["startup_ms"]["p90"].as_f64().unwrap_or(0.0);
        rows.push(format!(
            "{name:<9} {:>6.1} {:>6.1} {:>6.1} {:>6.1} {:>7.1} {:>7.1} {:>7.1} {:>7.1} {:>6.1} {:>6.1} {:>7.1} {:>7.1} {:>6.0} {:>6.0}",
            mb(f(&us, m.mem_keys.0)),
            mb(f(&cs, m.mem_keys.0)),
            mb(f(&us, m.mem_keys.1)),
            mb(f(&cs, m.mem_keys.1)),
            f(&us, "startup_ms"),
            f(&cs, "startup_ms"),
            p90(&us),
            p90(&cs),
            f(&us, "exit_ms"),
            f(&cs, "exit_ms"),
            f(&us, "load_ms"),
            f(&cs, "load_ms"),
            f(&us, "cpu_ms"),
            f(&cs, "cpu_ms"),
        ));
        pages.insert(name.clone(), json!({"untra": us, "chrome": cs}));
    }
    out.line(m.title.clone());
    out.line(format!(
        "размер поставки: untra {:.1} МБ, Chrome {:.1} МБ (в {:.1} раз меньше)",
        mb(m.untra_size as f64),
        mb(m.chrome_size as f64),
        m.chrome_size as f64 / m.untra_size.max(1) as f64
    ));
    out.line(m.mem_head);
    out.line("страница  untra chrome untra chrome  untra   chrome      untra   chrome   untra chrome  untra   chrome  untra chrome");
    for r in rows {
        out.line(r);
    }
    out.line(m.note);
    let mut doc = json!({
        "chrome_version": m.chrome_version,
        "host": m.host,
        "runs": m.runs,
        "install_bytes": {"untra": m.untra_size, "chrome": m.chrome_size},
        "pages": pages,
    });
    for (k, v) in &m.extra {
        doc[*k] = v.clone();
    }
    std::fs::write(&m.json_path, collect::pretty(&doc)).map_err(|e| format!("запись {}: {e}", m.json_path.display()))?;
    out.line(format!("записано {}", m.json_path.display()));
    Ok(())
}

fn run(out: &mut Out) -> Result<bool, String> {
    let c = collect::cfg()?;
    let chrome = collect::chrome_bin(&c)?;
    let chrome_dir = chrome.parent().ok_or("нет каталога Chrome")?.to_path_buf();
    let dir = write_pages(&target_dir().join("perf-pages/chrome"))?;
    let untra = untra_bin();
    let untra_size = std::fs::metadata(&untra).map_err(|e| format!("{}: {e}", untra.display()))?.len();
    let chrome_size = dir_bytes(&chrome_dir);
    host_guard()?;
    let mut results = Vec::new();
    // прогрев кэша файлов: первый запуск каждого бинаря не входит в статистику
    let _ = untra_run(&dir, &dir.join("empty.html"));
    let _ = chrome_run(&chrome, &dir.join("empty.html"));
    for name in PAGES {
        let page = dir.join(format!("{name}.html"));
        let (mut cr, mut ur) = (Vec::new(), Vec::new());
        for chrome_turn in schedule(RUNS) {
            host_guard()?;
            if chrome_turn {
                cr.push(chrome_run(&chrome, &page)?);
            } else {
                ur.push(untra_run(&dir, &page)?);
            }
        }
        results.push((name.to_string(), cr, ur));
    }
    let meta = Meta {
        title: format!(
            "perf chrome: untra против Chrome for Testing {} (headless=new), медиана из {RUNS}, ABAB",
            c.version
        ),
        host: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        chrome_version: c.version.clone(),
        runs: RUNS,
        untra_size,
        chrome_size,
        mem_keys: ("pss_bytes", "rss_bytes"),
        mem_head: "          PSS МБ       RSS МБ      запуск мс (медиана)   запуск p90      выход мс      загрузка мс    CPU мс",
        note: "запуск: от spawn до ответа скрипта в странице (untra — первая строка `--eval 1` в stdout на пустой странице; Chrome — Runtime.evaluate(1) на about:blank по CDP). выход: от этого момента (untra) / от Browser.close (Chrome) до конца процесса. загрузка: loadEventEnd страницы у обоих (untra — внутренняя метка того же процесса), без вычитания.",
        json_path: root().join("perf/chrome.json"),
        extra: Vec::new(),
    };
    report(out, &meta, &results)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_alternates_abab() {
        let s = schedule(15);
        assert_eq!(s.len(), 30);
        assert_eq!(s.iter().filter(|c| **c).count(), 15);
        assert!(s.windows(2).all(|w| w[0] != w[1]));
        assert!(s[0]);
    }

    #[test]
    fn host_guard_refuses_load_and_low_memory() {
        assert!(check_host(5.9, 12, 8 * 1024 * 1024).is_ok());
        assert!(check_host(6.0, 12, 8 * 1024 * 1024).is_ok());
        assert!(check_host(6.1, 12, 8 * 1024 * 1024).unwrap_err().contains("loadavg1"));
        assert!(check_host(0.5, 12, 2 * 1024 * 1024 - 1).unwrap_err().contains("свободно"));
        assert!(check_host(0.5, 12, 2 * 1024 * 1024).is_ok());
    }

    #[test]
    fn percentiles() {
        let v: Vec<f64> = (1..=15).map(f64::from).collect();
        assert_eq!(median(v.clone()), 8.0);
        assert_eq!(percentile(v.clone(), 0.9), 14.0);
        assert_eq!(percentile(v, 1.0), 15.0);
    }
}
