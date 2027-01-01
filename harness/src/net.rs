//! `./x collect net` (эталон сети с Chrome) и ворота `./x net`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::brands;
use crate::collect::{self, Cfg};
use crate::netnorm::{self, Diff, NET_VOLATILE};
use crate::trap::{self, CORS_HOST, HOST, Rec, Trap};
use crate::Out;

const RUNS: usize = 5;
pub(crate) const WAIT: Duration = Duration::from_secs(40);
const DEFAULT_CLIENT: &str = "{untra} fetch {url} --mode request --profile {profile} --resolve untra-ref.test:{port}:127.0.0.1 --ca-file {ca} --allow-private";
const CURL_CLIENT: &str = "/usr/bin/curl --http2 -s -o /dev/null --cacert {ca} --resolve untra-ref.test:{port}:127.0.0.1 {url}";

enum Client {
    Chrome,
    Cmd(String),
}

/// Ловушка и каталог с PEM; каталог удаляется по точному пути.
pub(crate) struct Env {
    pub(crate) trap: Trap,
    pub(crate) dir: PathBuf,
    pub(crate) ca: PathBuf,
}

impl Env {
    pub(crate) fn new() -> Result<Env, String> {
        let trap = trap::start()?;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir =
            Path::new(collect::TMP_BASE).join(format!("net-trap-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let ca = dir.join("ca.pem");
        std::fs::write(&ca, &trap.ca_pem).map_err(|e| e.to_string())?;
        Ok(Env { trap, dir, ca })
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Ждёт соединение, дошедшее до запроса `/`; возвращает все соединения запуска по порядку приёма.
fn wait_rec(trap: &Trap, limit: Duration, child: Option<&mut Child>) -> Result<Vec<Rec>, String> {
    let end = Instant::now() + limit;
    let mut child = child;
    loop {
        let snap = trap.snapshot();
        if snap
            .iter()
            .any(|r| r.complete && r.path.as_deref() == Some("/"))
        {
            std::thread::sleep(Duration::from_millis(500)); // остальные соединения успевают записаться
            return Ok(trap.snapshot());
        }
        let exited = child
            .as_mut()
            .is_some_and(|c| matches!(c.try_wait(), Ok(Some(_))));
        if exited || Instant::now() > end {
            let last = snap.iter().rev().find_map(|r| r.error.clone());
            return Err(match last {
                Some(e) => format!("ловушка: {e} (соединений: {})", snap.len()),
                None => format!("ловушка не получила запрос / (соединений: {})", snap.len()),
            });
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn run_chrome(c: &Cfg, env: &Env) -> Result<Vec<Rec>, String> {
    let (mut child, prof) = spawn_chrome(c, env, "/")?;
    let r = wait_rec(&env.trap, WAIT, Some(&mut child));
    stop_chrome(child, &prof);
    r
}

pub(crate) fn stop_chrome(mut child: Child, prof: &Path) {
    // мост Windows (ADR 076) закрывает дерево chrome.exe по концу stdin
    if child.stdin.take().is_some() {
        let end = std::time::Instant::now() + Duration::from_secs(15);
        while std::time::Instant::now() < end && !matches!(child.try_wait(), Ok(Some(_))) {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    if collect::collect_windows() {
        collect::win_cleanup(prof);
        return;
    }
    std::thread::sleep(Duration::from_millis(300));
    let _ = std::fs::remove_dir_all(prof);
}

/// Ключи Chrome для ловушки: наши имена на 127.0.0.1, остальное не разрешается, сертификат — по SPKI.
pub(crate) fn chrome_net_args(env: &Env) -> [String; 2] {
    [
        format!(
            "--host-resolver-rules=MAP {HOST} 127.0.0.1, MAP {CORS_HOST} 127.0.0.1, MAP * ~NOTFOUND, EXCLUDE 127.0.0.1"
        ),
        format!("--ignore-certificate-errors-spki-list={}", env.trap.spki_b64),
    ]
}

/// Запускает эталонный Chrome на странице ловушки `path`; наружу он не ходит.
pub(crate) fn spawn_chrome(c: &Cfg, env: &Env, path: &str) -> Result<(Child, PathBuf), String> {
    let bin = collect::chrome_bin(c)?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let win = collect::collect_windows();
    if win {
        collect::win_orphans();
    }
    let base = if win { collect::WIN_ROOT } else { collect::TMP_BASE };
    let prof = Path::new(base).join(format!("ref-net-chrome-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&prof).map_err(|e| e.to_string())?;
    let mut cmd = if win {
        // ADR 076: тот же мост, что у CDP-сборщика; CDP здесь не используется,
        // stdin держит мост живым до stop_chrome
        let mut c = collect::win_bridge(&bin, &prof)?;
        c.stdin(Stdio::piped());
        c
    } else {
        let mut c = Command::new(&bin);
        c.arg(format!("--user-data-dir={}", prof.display()))
            .stdin(Stdio::null());
        collect::chrome_libs(&mut c);
        c
    };
    if win {
        // окно из WSL считается закрытым другими окнами: страница hidden, и Chrome откладывает
        // загрузку <video>/<audio> до показа; сетевых заголовков это не меняет
        cmd.arg("--disable-features=CalculateNativeWinOcclusion");
    }
    let spawned = cmd
        .args([
            "--no-first-run",
            "--no-default-browser-check",
            "--use-mock-keychain",
        ])
        // всё, кроме наших имён, не разрешается: наружу Chrome не ходит
        .args(chrome_net_args(env))
        .arg(format!("https://{HOST}:{}{path}", env.trap.port))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    match spawned {
        Ok(c) => Ok((c, prof)),
        Err(e) => {
            if win {
                collect::win_cleanup(&prof);
            }
            let _ = std::fs::remove_dir_all(&prof);
            Err(format!("запуск Chrome: {e}"))
        }
    }
}

fn run_cmd(tpl: &str, is_default: bool, env: &Env) -> Result<Vec<Rec>, String> {
    let untra = crate::target_dir().join("release/untra");
    if is_default && !untra.exists() {
        return Err(format!(
            "нет бинарника {}: клиент untra fetch не собран",
            untra.display()
        ));
    }
    let port = env.trap.port;
    let cmd = tpl
        .replace("{untra}", &untra.display().to_string())
        .replace(
            "{profile}",
            &crate::collect::ref_profile().display().to_string(),
        )
        .replace("{url}", &format!("https://{HOST}:{port}/"))
        .replace("{port}", &port.to_string())
        .replace("{ca}", &env.ca.display().to_string());
    let errf = env.dir.join("client.err");
    let ef = std::fs::File::create(&errf).map_err(|e| e.to_string())?;
    let mut child = Command::new("/bin/sh")
        .arg("-c")
        .arg(&cmd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(ef)
        .spawn()
        .map_err(|e| format!("запуск клиента: {e}"))?;
    let end = Instant::now() + WAIT;
    let status = loop {
        if let Ok(Some(s)) = child.try_wait() {
            break Some(s);
        }
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let r = wait_rec(&env.trap, Duration::from_secs(2), None);
    r.map_err(|e| {
        let err = std::fs::read_to_string(&errf).unwrap_or_default();
        let last = err
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .to_string();
        let st = status.map_or("таймаут".to_string(), |s| {
            format!("код {}", s.code().unwrap_or(-1))
        });
        format!("клиент: {st}, запрос не дошёл ({e}); stderr: {last}")
    })
}

fn run(client: &Client, c: &Cfg, env: &Env) -> Result<Vec<Rec>, String> {
    match client {
        Client::Chrome => run_chrome(c, env),
        Client::Cmd(t) => run_cmd(
            t,
            std::env::var("UNTRA_NET_CLIENT").is_err() && t == DEFAULT_CLIENT,
            env,
        ),
    }
}

/// Каждый запуск — своя ловушка (свой порт и сертификат): общий сервер делал бы
/// порядок расширений и длину ECH у Chrome одинаковыми между процессами.
fn normalized(client: &Client, c: &Cfg, n: usize) -> Result<Vec<Value>, String> {
    let mut v = vec![];
    for i in 0..n {
        let env = Env::new()?;
        let r = run(client, c, &env).map_err(|e| format!("запуск {}: {e}", i + 1))?;
        v.push(netnorm::normalize(&r, env.trap.port));
    }
    Ok(v)
}

// ---------- эталон ----------

/// Делит нормализованные записи на стабильную часть и `volatile`; необъявленная изменчивость — ошибка.
fn build_doc(recs: &[Value]) -> Result<Value, String> {
    let mut vol = Value::Object(Map::new());
    let mut stable: Vec<Value> = recs.to_vec();
    for (i, s) in stable.iter().enumerate() {
        let ext = &s["client_hello"]["extension_set"];
        if s["client_hello"].is_null() || s["h2"].is_null() {
            return Err(format!("запуск {}: нет client_hello или h2", i + 1));
        }
        for bad in ["pre_shared_key", "early_data"] {
            if ext.as_array().is_some_and(|a| a.iter().any(|e| e == bad)) {
                return Err(format!(
                    "запуск {}: в первом ClientHello есть {bad} (возобновление)",
                    i + 1
                ));
            }
        }
    }
    let conns: Vec<Value> = stable
        .iter_mut()
        .map(|s| netnorm::take_path(s, "connections").unwrap_or(Value::Null))
        .collect();
    for p in NET_VOLATILE {
        let vals: Vec<Value> = stable
            .iter_mut()
            .map(|s| netnorm::take_path(s, p).unwrap_or(Value::Null))
            .collect();
        let path: Vec<&str> = p.split('/').collect();
        collect::put(&mut vol, &path, json!(vals));
    }
    for s in &stable[1..] {
        let mut d = vec![];
        netnorm::diff(&stable[0], s, "", &mut d);
        if !d.is_empty() {
            let l: Vec<String> = d
                .iter()
                .take(5)
                .map(|d| format!("{} ({} / {})", d.path, d.want, d.got))
                .collect();
            return Err(format!(
                "между соединениями различается необъявленное в NET_VOLATILE: {}",
                l.join("; ")
            ));
        }
    }
    let mut doc = stable.swap_remove(0);
    doc["volatile"] = vol;
    doc["connections"] = json!({"runs": conns});
    Ok(doc)
}

pub fn collect_net(out: &mut Out, args: &[String]) -> bool {
    if args.iter().any(|a| a == "--sub") {
        return crate::netsub::collect(out, args);
    }
    if args.iter().any(|a| a == "--scen") {
        return crate::netscen::collect(out, args);
    }
    let verify = args.iter().any(|a| a == "--verify");
    let c = match collect::cfg() {
        Ok(c) => c,
        Err(e) => return fail(out, e),
    };
    let doc = match normalized(&Client::Chrome, &c, RUNS).and_then(|r| build_doc(&r)) {
        Ok(d) => collect::canon(d),
        Err(e) => return fail(out, format!("сбор net: {e}")),
    };
    let dir = collect::ref_dir(&c.version);
    if verify {
        let Ok(txt) = std::fs::read_to_string(dir.join("net.json")) else {
            return fail(out, "нет net.json: ./x collect net".into());
        };
        let mut old: Value = match serde_json::from_str(&txt) {
            Ok(v) => v,
            Err(e) => return fail(out, format!("net.json: {e}")),
        };
        let mut new = doc.clone();
        old.as_object_mut().map(|m| m.remove("connections"));
        new.as_object_mut().map(|m| m.remove("connections"));
        let (ov, nv) = (
            old.as_object_mut().and_then(|m| m.remove("volatile")),
            new.as_object_mut().and_then(|m| m.remove("volatile")),
        );
        let mut d = vec![];
        netnorm::diff(&old, &new, "", &mut d);
        let keys = |v: &Option<Value>| {
            let mut ks = vec![];
            for p in NET_VOLATILE {
                let mut x = v.clone().unwrap_or(Value::Null);
                ks.push(netnorm::take_path(&mut x, p).is_some());
            }
            ks
        };
        if keys(&ov) != keys(&nv) {
            d.push(Diff {
                path: "volatile (набор путей)".into(),
                want: String::new(),
                got: String::new(),
            });
        }
        if d.is_empty() {
            out.line(format!("collect net --verify: {RUNS} новых соединений совпадают с записанным (volatile не сравнивается)"));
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
    let Ok(mt) = std::fs::read_to_string(&meta_path) else {
        return fail(out, "нет meta.json: сначала ./x collect values".into());
    };
    let Ok(mut meta) = serde_json::from_str::<Value>(&mt) else {
        return fail(out, "meta.json не разбирается".into());
    };
    meta["files"]["net.json"] = json!(collect::sha_hex(txt.as_bytes()));
    if let Err(e) = std::fs::write(dir.join("net.json"), &txt)
        .and_then(|_| std::fs::write(&meta_path, collect::pretty(&meta)))
    {
        return fail(out, format!("запись эталона: {e}"));
    }
    out.line(format!(
        "записано: {}/net.json ({} байт)",
        dir.display(),
        txt.len()
    ));
    true
}

pub(crate) fn fail(out: &mut Out, m: String) -> bool {
    out.line(m);
    false
}

// ---------- ворота ----------

struct Report {
    diffs: BTreeMap<Diff, usize>,
    errors: Vec<String>,
    orders: usize,
}

fn judge(c: &Cfg, client: &Client) -> Report {
    let mut rep = Report {
        diffs: BTreeMap::new(),
        errors: vec![],
        orders: 0,
    };
    let dir = collect::ref_dir(&c.version);
    let Some(reference) = std::fs::read_to_string(dir.join("net.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    else {
        rep.errors
            .push("нет эталона net.json: ./x collect net".into());
        return rep;
    };
    let mut want = reference.clone();
    want.as_object_mut().map(|m| m.remove("connections"));
    let ref_orders = want
        .as_object_mut()
        .and_then(|m| m.remove("volatile"))
        .and_then(|mut v| netnorm::take_path(&mut v, "client_hello/extension_order"))
        .and_then(|v| {
            v.as_array().map(|a| {
                a.iter()
                    .map(Value::to_string)
                    .collect::<std::collections::BTreeSet<_>>()
                    .len()
            })
        })
        .unwrap_or(0);
    match brands::Expect::from_profile(&collect::ref_profile()) {
        Ok(e) => e.expect_net(&mut want),
        Err(e) => {
            rep.errors.push(e);
            return rep;
        }
    }
    netnorm::mask_profile(&mut want);
    let recs = match normalized(client, c, RUNS) {
        Ok(r) => r,
        Err(e) => {
            rep.errors.push(e);
            return rep;
        }
    };
    let mut orders = std::collections::BTreeSet::new();
    for mut got in recs {
        netnorm::take_path(&mut got, "connections");
        if got["client_hello"]["extension_set"]
            .as_array()
            .is_some_and(|a| a.iter().any(|e| e == "pre_shared_key"))
        {
            *rep.diffs
                .entry(Diff {
                    path: "client_hello/extensions/pre_shared_key".into(),
                    want: "нет: первое соединение не возобновляется".into(),
                    got: "клиент шлёт pre_shared_key в первом ClientHello".into(),
                })
                .or_default() += 1;
        }
        if let Some(o) = netnorm::take_path(&mut got, "client_hello/extension_order") {
            orders.insert(o.to_string());
        }
        for p in NET_VOLATILE
            .iter()
            .filter(|p| **p != "client_hello/extension_order")
        {
            netnorm::take_path(&mut got, p);
        }
        netnorm::mask_profile(&mut got);
        let mut d = vec![];
        netnorm::diff(&want, &got, "", &mut d);
        for x in d {
            *rep.diffs.entry(x).or_default() += 1;
        }
    }
    rep.orders = orders.len();
    if orders.len() < 2 {
        rep.diffs.insert(
            Diff {
                path: "client_hello/extension_order (изменчивость)".into(),
                want: format!(
                    "порядок меняется между соединениями (в эталоне {ref_orders} разных из {RUNS})"
                ),
                got: format!("одинаков во всех {RUNS}"),
            },
            RUNS,
        );
    }
    rep
}

fn report_lines(out: &mut Out, rep: &Report, limit: usize) {
    for e in &rep.errors {
        out.line(e.clone());
    }
    for (i, (d, n)) in rep.diffs.iter().enumerate() {
        if i >= limit {
            out.line(format!("… ещё расхождений: {}", rep.diffs.len() - limit));
            break;
        }
        let times = if *n < RUNS {
            format!(" [{n} из {RUNS}]")
        } else {
            String::new()
        };
        out.line(format!(
            "{}: ожидалось {}, получено {}{times}",
            d.path, d.want, d.got
        ));
    }
}

fn red(rep: &Report) -> bool {
    !rep.errors.is_empty() || !rep.diffs.is_empty()
}

fn client_from_env() -> Client {
    Client::Cmd(std::env::var("UNTRA_NET_CLIENT").unwrap_or_else(|_| DEFAULT_CLIENT.into()))
}

pub fn gate(out: &mut Out, args: &[String]) -> bool {
    let c = match collect::cfg() {
        Ok(c) => c,
        Err(e) => return fail(out, e),
    };
    if args.iter().any(|a| a == "--self-check") {
        return self_check(out, &c);
    }
    if args.iter().any(|a| a == "--scen") {
        return crate::netscen::gate(out, &c, args);
    }
    match brands::Expect::from_profile(&collect::ref_profile()) {
        Ok(e) => out.line(e.line()),
        Err(e) => return fail(out, e),
    }
    let rep = judge(&c, &client_from_env());
    if !red(&rep) {
        out.line(format!(
            "net: зелёные, {RUNS} соединений совпадают с эталоном (порядок расширений: {} разных)",
            rep.orders
        ));
        return crate::netsub::gate(out, &c);
    }
    out.line(format!(
        "net: КРАСНЫЕ, расхождений: {}",
        rep.diffs.len() + rep.errors.len()
    ));
    report_lines(out, &rep, 44);
    false
}

fn self_check(out: &mut Out, c: &Cfg) -> bool {
    let chrome = judge(c, &Client::Chrome);
    let ok_chrome = !red(&chrome);
    out.line(format!(
        "self-check Chrome: {} (ожидалось зелёное), порядок расширений: {} разных из {RUNS}",
        if ok_chrome {
            "зелёные"
        } else {
            "КРАСНЫЕ"
        },
        chrome.orders
    ));
    if !ok_chrome {
        report_lines(out, &chrome, 15);
    }
    let curl = judge(c, &Client::Cmd(CURL_CLIENT.into()));
    let n = curl.diffs.len() + curl.errors.len();
    let ok_curl = red(&curl) && curl.errors.is_empty() && n >= 5;
    out.line(format!(
        "self-check curl: {} (ожидалось красное), расхождений: {n}",
        if red(&curl) {
            "красные"
        } else {
            "ЗЕЛЁНЫЕ"
        }
    ));
    if !ok_curl {
        out.line("  curl должен давать осмысленный список расхождений (не ошибку запуска)");
    }
    report_lines(out, &curl, 26);
    ok_chrome && ok_curl
}
