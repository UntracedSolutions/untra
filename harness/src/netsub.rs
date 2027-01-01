//! Эталон запросов подресурсов (`./x collect net --sub`) и их сверка в воротах `./x net`.
//!
//! Страница ловушки `/sub/` запрашивает по одному ресурсу каждого вида, в том числе
//! кросс-доменный `PUT` на второй origin ловушки с предварительным `OPTIONS`; записываются
//! заголовки (с порядком) и приоритет HTTP/2 каждого запроса. Эталон — отдельный файл
//! `subresources.json`: запись навигации в `net.json` не меняется.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::brands;
use crate::collect::{self, Cfg};
use crate::net::{self, Env, WAIT};
use crate::netnorm;
use crate::trap::{self, CORS_HOST, CORS_PATH, HOST, Rec, SUB_PAGE};
use crate::Out;

const FILE: &str = "subresources.json";
const RUNS: usize = 3;
/// Вид запроса → метод, хост (`:authority` без порта) и путь на странице ловушки.
const KINDS: &[(&str, &str, &str, &str)] = &[
    ("style", "GET", HOST, "/sub/c.css"),
    ("script", "GET", HOST, "/sub/s.js"),
    ("script_async", "GET", HOST, "/sub/a.js"),
    ("script_defer", "GET", HOST, "/sub/d.js"),
    ("image", "GET", HOST, "/sub/i.png"),
    ("script_cors", "GET", HOST, "/sub/sc.js"),
    ("script_module", "GET", HOST, "/sub/m.js"),
    ("style_cors", "GET", HOST, "/sub/cc.css"),
    ("image_cors", "GET", HOST, "/sub/ic.png"),
    ("font", "GET", HOST, "/sub/u.woff2"),
    ("video", "GET", HOST, "/sub/v.mp4"),
    ("audio", "GET", HOST, "/sub/au.mp3"),
    ("video_cross", "GET", CORS_HOST, "/sub/vx.mp4"),
    ("audio_cross", "GET", CORS_HOST, "/sub/ax.mp3"),
    ("fetch", "GET", HOST, "/sub/f"),
    ("xhr", "GET", HOST, "/sub/x"),
    ("cors_preflight", "OPTIONS", CORS_HOST, CORS_PATH),
    ("cors_put", "PUT", CORS_HOST, CORS_PATH),
];
/// Храповик: сколько видов клиент ещё не запрашивает и сколько расхождений в запрошенных.
/// Только уменьшать.
const MISSING_MAX: usize = 0;
/// 3 — кросс-доменный запрос с предварительным: у `OPTIONS` заголовок `priority` (`u=1, i` у
/// Chrome, `u=1` у Untra — две строки), у `PUT` порядок заголовков автора. Только уменьшать.
const DIFFS_MAX: usize = 0;
const CLIENT: &str = "{untra} run {url} --profile {profile} --resolve untra-ref.test:{port}:127.0.0.1 --resolve cors.untra-ref.test:{port}:127.0.0.1 --ca-file {ca} --allow-private --idle-ms 500";

fn requests(recs: &[Rec]) -> Vec<Value> {
    recs.iter().flat_map(|r| r.requests.iter().cloned()).collect()
}

/// Запрос того же вида: метод, хост и путь.
fn is(r: &Value, (_, method, host, path): &(&str, &str, &str, &str)) -> bool {
    r["method"] == *method && trap::host_of(r) == *host && r["path"] == *path
}

/// Метка запроса: путь для `GET` своего origin, иначе метод, хост и путь.
fn label(r: &Value) -> String {
    let (m, p) = (r["method"].as_str().unwrap_or("?"), r["path"].as_str().unwrap_or("?"));
    let h = trap::host_of(r);
    if m == "GET" && h == HOST {
        p.to_string()
    } else {
        format!("{m} {h}{p}")
    }
}

fn sub_paths(recs: &[Rec]) -> Vec<String> {
    requests(recs)
        .iter()
        .filter(|r| r["path"].as_str().is_some_and(|p| p.starts_with("/sub/")))
        .map(label)
        .filter(|l| l != SUB_PAGE)
        .collect()
}

fn seen_all(recs: &[Rec]) -> bool {
    let got = requests(recs);
    KINDS.iter().all(|k| got.iter().any(|r| is(r, k)))
}

/// Вид → `{headers, priority}` по первому запросу вида. Из приоритета HTTP/2 берутся вес и
/// исключительность; зависимость проверяет `tree_violations`.
fn normalize(recs: &[Rec], port: u16) -> Value {
    let mut m = Map::new();
    for k in KINDS {
        let kind = k.0;
        let hit = recs.iter().find_map(|rec| rec.requests.iter().find(|r| is(r, k)));
        if let Some(r) = hit {
            let pr = match r.get("priority") {
                Some(p) => json!({"exclusive": p["exclusive"], "weight": p["weight"]}),
                None => Value::Null,
            };
            m.insert(
                kind.into(),
                json!({"headers": netnorm::norm_headers(&r["headers"], port), "priority": pr}),
            );
        }
    }
    Value::Object(m)
}

/// Нарушения правила дерева приоритетов Chrome (`Http2PriorityDependencies`): поток зависит
/// либо от корня, либо от более раннего потока того же соединения с весом не ниже своего,
/// исключительно. Сам родитель со снимком не сверяется: он зависит от того, успел ли закрыться
/// прежний поток, и у Chrome меняется от запуска к запуску.
fn tree_violations(recs: &[Rec]) -> Vec<String> {
    let mut bad = vec![];
    for rec in recs {
        for r in &rec.requests {
            let (Some(p), Some(sid)) = (r.get("priority"), r["stream"].as_u64()) else {
                continue;
            };
            let path = r["path"].as_str().unwrap_or("?");
            if p["exclusive"] != json!(true) {
                bad.push(format!("{path}: зависимость не исключительная"));
            }
            let dep = p["depends_on"].as_u64().unwrap_or(0);
            if dep == 0 {
                continue;
            }
            let up = rec.requests.iter().find(|x| x["stream"].as_u64() == Some(dep));
            match up {
                Some(x) if dep < sid => {
                    let (w, pw) = (p["weight"].as_u64(), x["priority"]["weight"].as_u64());
                    if pw < w {
                        bad.push(format!("{path}: родитель {dep} легче ({pw:?} < {w:?})"));
                    }
                }
                _ => bad.push(format!("{path}: родитель {dep} — не более ранний поток соединения")),
            }
        }
    }
    bad
}

fn run_chrome(c: &Cfg, env: &Env) -> Result<Vec<Rec>, String> {
    let (mut child, prof) = net::spawn_chrome(c, env, SUB_PAGE)?;
    let end = Instant::now() + WAIT;
    let r = loop {
        let snap = env.trap.snapshot();
        if seen_all(&snap) {
            std::thread::sleep(Duration::from_millis(500));
            let all = env.trap.snapshot();
            let bad = tree_violations(&all);
            if !bad.is_empty() {
                break Err(format!("Chrome нарушает правило дерева приоритетов: {}", bad.join("; ")));
            }
            break Ok(all);
        }
        if matches!(child.try_wait(), Ok(Some(_))) || Instant::now() > end {
            break Err(format!(
                "Chrome запросил не все подресурсы; получено: {} (соединений: {}, все запросы: {})",
                sub_paths(&snap).join(" "),
                snap.len(),
                requests(&snap).iter().map(label).collect::<Vec<_>>().join(" ")
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    net::stop_chrome(child, &prof);
    r
}

fn run_client(env: &Env) -> Result<Vec<Rec>, String> {
    let untra = crate::target_dir().join("release/untra");
    if !untra.exists() {
        return Err(format!("нет бинарника {}", untra.display()));
    }
    let port = env.trap.port;
    let cmd = CLIENT
        .replace("{untra}", &untra.display().to_string())
        .replace(
            "{profile}",
            &crate::collect::ref_profile().display().to_string(),
        )
        .replace("{url}", &format!("https://{HOST}:{port}{SUB_PAGE}"))
        .replace("{port}", &port.to_string())
        .replace("{ca}", &env.ca.display().to_string());
    let mut child = Command::new("/bin/sh")
        .arg("-c")
        .arg(&cmd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("запуск клиента: {e}"))?;
    let end = Instant::now() + WAIT;
    loop {
        if let Ok(Some(_)) = child.try_wait() {
            break;
        }
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            return Err("клиент не завершился".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(300));
    let snap = env.trap.snapshot();
    if !requests(&snap).iter().any(|r| r["path"] == SUB_PAGE) {
        return Err(format!("клиент не запросил {SUB_PAGE}"));
    }
    Ok(snap)
}

fn collect_runs(c: &Cfg) -> Result<Value, String> {
    let mut runs = vec![];
    let mut orders = vec![];
    for i in 0..RUNS {
        let env = Env::new()?;
        let recs = run_chrome(c, &env).map_err(|e| format!("запуск {}: {e}", i + 1))?;
        runs.push(normalize(&recs, env.trap.port));
        orders.push(json!(sub_paths(&recs)));
    }
    for (i, r) in runs.iter().enumerate().skip(1) {
        let mut d = vec![];
        netnorm::diff(&runs[0], r, "", &mut d);
        if let Some(x) = d.first() {
            return Err(format!(
                "запуски 1 и {} различаются: {} ({} / {})",
                i + 1,
                x.path,
                x.want,
                x.got
            ));
        }
    }
    Ok(collect::canon(
        json!({"page": SUB_PAGE, "requests": runs[0], "order_runs": orders}),
    ))
}

fn read_ref(c: &Cfg) -> Option<Value> {
    std::fs::read_to_string(collect::ref_dir(&c.version).join(FILE))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
}

pub fn collect(out: &mut Out, args: &[String]) -> bool {
    let c = match collect::cfg() {
        Ok(c) => c,
        Err(e) => return net::fail(out, e),
    };
    let doc = match collect_runs(&c) {
        Ok(d) => d,
        Err(e) => return net::fail(out, format!("сбор подресурсов: {e}")),
    };
    let dir = collect::ref_dir(&c.version);
    if args.iter().any(|a| a == "--verify") {
        let Some(old) = read_ref(&c) else {
            return net::fail(out, format!("нет {FILE}: ./x collect net --sub"));
        };
        let mut d = vec![];
        netnorm::diff(&old["requests"], &doc["requests"], "", &mut d);
        if d.is_empty() {
            out.line(format!(
                "collect net --sub --verify: {RUNS} новых запусков совпадают с записанным"
            ));
            return true;
        }
        out.line(format!("расхождения с записанным: {}", d.len()));
        for x in d.iter().take(40) {
            out.line(format!(
                "  {}: ожидалось {}, получено {}",
                x.path, x.want, x.got
            ));
        }
        return false;
    }
    let txt = collect::pretty(&doc);
    let meta_path = dir.join("meta.json");
    let Some(mut meta) = std::fs::read_to_string(&meta_path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    else {
        return net::fail(out, "нет meta.json: сначала ./x collect values".into());
    };
    meta["files"][FILE] = json!(collect::sha_hex(txt.as_bytes()));
    if let Err(e) = std::fs::write(dir.join(FILE), &txt)
        .and_then(|_| std::fs::write(&meta_path, collect::pretty(&meta)))
    {
        return net::fail(out, format!("запись эталона: {e}"));
    }
    out.line(format!(
        "записано: {}/{FILE} ({} байт, видов: {})",
        dir.display(),
        txt.len(),
        doc["requests"].as_object().map_or(0, Map::len)
    ));
    true
}

/// Сверка запросов подресурсов клиента с эталоном; храповик по порогам.
pub fn gate(out: &mut Out, c: &Cfg) -> bool {
    let Some(reference) = read_ref(c) else {
        return net::fail(
            out,
            format!("net (подресурсы): нет эталона {FILE}: ./x collect net --sub"),
        );
    };
    let got = match Env::new().and_then(|env| {
        let recs = run_client(&env)?;
        Ok((normalize(&recs, env.trap.port), tree_violations(&recs)))
    }) {
        Ok(g) => g,
        Err(e) => return net::fail(out, format!("net (подресурсы): {e}")),
    };
    let mut want = reference["requests"].clone();
    let (mut got, tree) = got;
    match brands::Expect::from_profile(&collect::ref_profile()) {
        Ok(e) => e.expect_net(&mut want),
        Err(e) => return net::fail(out, e),
    }
    netnorm::mask_profile(&mut want);
    netnorm::mask_profile(&mut got);
    let mut missing = vec![];
    let mut diffs = vec![];
    for (kind, ..) in KINDS {
        if want.get(*kind).is_none() {
            continue;
        }
        match got.get(*kind) {
            None => missing.push(*kind),
            Some(g) => netnorm::diff(&want[*kind], g, kind, &mut diffs),
        }
    }
    for t in tree {
        diffs.push(netnorm::Diff {
            path: "дерево приоритетов".into(),
            want: "правило Chrome".into(),
            got: t,
        });
    }
    let ok = within(missing.len(), MISSING_MAX) && within(diffs.len(), DIFFS_MAX);
    out.line(format!(
        "net (подресурсы): {}, не запрошено видов: {} (порог {MISSING_MAX}), расхождений в запрошенных: {} (порог {DIFFS_MAX})",
        if ok { "не хуже порога" } else { "КРАСНЫЕ" },
        missing.len(),
        diffs.len()
    ));
    if !missing.is_empty() {
        out.line(format!("  не запрошено: {}", missing.join(", ")));
    }
    if below(missing.len(), MISSING_MAX) || below(diffs.len(), DIFFS_MAX) {
        out.line("  лучше порога — опустить MISSING_MAX/DIFFS_MAX в harness/src/netsub.rs");
    }
    for x in diffs.iter().take(if ok { 12 } else { 40 }) {
        out.line(format!(
            "  {}: ожидалось {}, получено {}",
            x.path, x.want, x.got
        ));
    }
    ok
}

/// Сравнение с порогом храповика; порог может быть нулём.
pub(crate) fn within(n: usize, max: usize) -> bool {
    n <= max
}

pub(crate) fn below(n: usize, max: usize) -> bool {
    n < max
}
