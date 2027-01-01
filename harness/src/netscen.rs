//! Сценарный эталон сети (`./x collect net --scen`) и его сверка (`./x net --scen`).
//!
//! Один Chrome проходит сценарии пользователя на страницах ловушки `/scen/*`: навигация с
//! `Accept-CH: rtt, downlink, ect` и вторая навигация, щелчок по ссылке, отправка формы POST
//! (ответ 302 и переход), перезагрузка F5, iframe своего и чужого origin. Ввод — только
//! `Input.dispatch*` без эмуляций: `Emulation.*` и `Network.*` меняют заголовки. Записываются
//! заголовки (с порядком), приоритет HTTP/2 и тело запроса; значения `rtt`/`downlink` — в `volatile`.
//! Эталон — отдельный файл `net-scenarios.json`: `net.json` и `subresources.json` не меняются.

use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::brands;
use crate::collect::{self, Cfg, Chrome};
use crate::input::{Driver, Untra};
use crate::net::{self, Env};
use crate::netnorm;
use crate::netsub;
use crate::trap::{self, CORS_HOST, HOST, SCEN_PREFIX};
use crate::Out;

const FILE: &str = "net-scenarios.json";
const RUNS: usize = 5;
/// Вид, метод, хост, путь, номер запроса этого пути (по сквозному порядку).
const SCENARIOS: &[(&str, &str, &str, &str, usize)] = &[
    ("nav_start", "GET", HOST, "/scen/start", 0),
    ("nav_second", "GET", HOST, "/scen/second", 0),
    ("link_click", "GET", HOST, "/scen/target", 0),
    ("form_post", "POST", HOST, "/scen/post", 0),
    ("form_redirect", "GET", HOST, "/scen/after", 0),
    ("form_post_multipart", "POST", HOST, "/scen/post_mp", 0),
    ("form_redirect_multipart", "GET", HOST, "/scen/after_mp", 0),
    ("reload", "GET", HOST, "/scen/reload", 1),
    ("iframe_same", "GET", HOST, "/scen/frame", 0),
    ("iframe_cross", "GET", CORS_HOST, "/scen/frame", 0),
];
/// Заголовки подсказок сети: значение зависит от оценки сети и соли процесса (ADR 076, SPEC «Сеть»);
/// в эталоне вместо значения `<volatile>`, сверяются наличие, позиция и формат.
const VOLATILE_HEADERS: &[&str] = &["rtt", "downlink"];
const PLACEHOLDER: &str = "<volatile>";
/// Храповик ворот `./x net --scen`: не пройденные клиентом виды и расхождения в пройденных. Только уменьшать.
/// 0/0: все восемь видов проходят без расхождений.
const MISSING_MAX: usize = 0;
const DIFFS_MAX: usize = 0;

/// Формат значения подсказки (Chromium `RoundRtt`/`RoundKbpsToMbps`): rtt кратно 50 мс, не более 3000;
/// downlink кратно 0,05 Мбит/с, не более 10.
fn format_ok(name: &str, v: &str) -> bool {
    match name {
        "rtt" => v.parse::<u32>().is_ok_and(|n| n % 50 == 0 && n <= 3000),
        "downlink" => v
            .parse::<f64>()
            .is_ok_and(|d| (0.0..=10.0).contains(&d) && (d * 20.0 - (d * 20.0).round()).abs() < 1e-6),
        _ => false,
    }
}

const BOUNDARY_PREFIX: &str = "----WebKitFormBoundary";
const BOUNDARY_MASK: &str = "----WebKitFormBoundary<random>";

/// Граница multipart у Chrome — `----WebKitFormBoundary` и 16 случайных букв/цифр (Blink
/// `FormDataEncoder::GenerateUniqueBoundaryString`); случайная часть заменяется меткой при
/// проверенном формате, в заголовках и теле.
fn mask_boundary(e: &mut Value) {
    let found = e["headers"].as_array().and_then(|a| {
        a.iter().find_map(|h| {
            let b = h.as_str()?.strip_prefix("content-type: multipart/form-data; boundary=")?;
            let tail = b.strip_prefix(BOUNDARY_PREFIX)?;
            (tail.len() == 16 && tail.bytes().all(|c| c.is_ascii_alphanumeric())).then(|| b.to_string())
        })
    });
    let Some(b) = found else { return };
    if let Some(a) = e["headers"].as_array_mut() {
        for h in a {
            if let Some(t) = h.as_str() {
                *h = json!(t.replace(&b, BOUNDARY_MASK));
            }
        }
    }
    if let Some(t) = e["body"].as_str() {
        e["body"] = json!(t.replace(&b, BOUNDARY_MASK));
    }
}

fn requests(recs: &[trap::Rec]) -> Vec<Value> {
    let mut v: Vec<Value> = recs.iter().flat_map(|r| r.requests.iter().cloned()).collect();
    v.sort_by_key(|r| r["seq"].as_u64().unwrap_or(0));
    v
}

fn count(env: &Env, host: &str, path: &str) -> usize {
    requests(&env.trap.snapshot())
        .iter()
        .filter(|r| trap::host_of(r) == host && r["path"] == path)
        .count()
}

/// Нормализация запуска: (стабильная часть по видам, `volatile` по видам, не найденные виды).
fn normalize(recs: &[trap::Rec], port: u16) -> (Value, Value, Vec<&'static str>) {
    let all = requests(recs);
    let (mut stable, mut vol, mut missing) = (Map::new(), Map::new(), vec![]);
    for (kind, method, host, path, nth) in SCENARIOS {
        let hit = all
            .iter()
            .filter(|r| r["method"] == *method && trap::host_of(r) == *host && r["path"] == *path)
            .nth(*nth);
        let Some(r) = hit else {
            missing.push(*kind);
            continue;
        };
        let mut headers = vec![];
        let mut v = Map::new();
        for h in netnorm::norm_headers(&r["headers"], port).as_array().cloned().unwrap_or_default() {
            let s = h.as_str().unwrap_or("");
            match s.split_once(": ") {
                Some((n, val)) if VOLATILE_HEADERS.contains(&n) && format_ok(n, val) => {
                    v.insert(n.into(), json!(val));
                    headers.push(json!(format!("{n}: {PLACEHOLDER}")));
                }
                _ => headers.push(h),
            }
        }
        let pr = match r.get("priority") {
            Some(p) => json!({"exclusive": p["exclusive"], "weight": p["weight"]}),
            None => Value::Null,
        };
        let mut e = json!({"headers": headers, "priority": pr});
        if let Some(b) = r.get("body") {
            e["body"] = b.clone();
        }
        mask_boundary(&mut e);
        stable.insert((*kind).into(), e);
        if !v.is_empty() {
            vol.insert((*kind).into(), Value::Object(v));
        }
    }
    (Value::Object(stable), Value::Object(vol), missing)
}

// ---------- ведение сценариев ----------

struct Sess<'a> {
    d: &'a mut dyn Driver,
    sid: String,
    env: &'a Env,
}

impl Sess<'_> {
    fn eval(&mut self, expr: &str) -> Result<Value, String> {
        let r = self.d.call(
            "Runtime.evaluate",
            json!({"expression": expr, "awaitPromise": true, "returnByValue": true}),
            Some(&self.sid),
            30,
        )?;
        if let Some(e) = r.get("exceptionDetails") {
            return Err(format!("{expr}: {}", e["exception"]["description"]));
        }
        Ok(r["result"]["value"].clone())
    }

    fn wait(&mut self, what: &str, mut ok: impl FnMut(&mut Self) -> bool) -> Result<(), String> {
        let end = Instant::now() + Duration::from_secs(25);
        while Instant::now() < end {
            if ok(self) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err(format!("не дождались: {what}"))
    }

    /// Страница с этим путём загружена целиком.
    fn on(&mut self, path: &str) -> bool {
        self.eval("location.pathname + ' ' + document.readyState").ok() == Some(json!(format!("{path} complete")))
    }

    fn goto(&mut self, path: &str) -> Result<(), String> {
        let url = format!("https://{HOST}:{}{path}", self.env.trap.port);
        self.d.call("Page.navigate", json!({"url": url}), Some(&self.sid), 40)?;
        self.wait(path, |s| s.on(path))
    }

    /// Центр элемента во вьюпорте.
    fn center(&mut self, sel: &str) -> Result<(f64, f64), String> {
        let v = self.eval(&format!(
            "(function(){{var r=document.querySelector('{sel}').getBoundingClientRect();return [r.left+r.width/2,r.top+r.height/2]}})()"
        ))?;
        match (v[0].as_f64(), v[1].as_f64()) {
            (Some(x), Some(y)) => Ok((x.round(), y.round())),
            _ => Err(format!("нет координат {sel}")),
        }
    }

    /// Щелчок как у пользователя: движение, нажатие и отпускание левой кнопки.
    fn click(&mut self, sel: &str) -> Result<(), String> {
        let (x, y) = self.center(sel)?;
        let ev = |t: &str, b: &str, buttons: i64, n: i64| {
            json!({"type": t, "x": x, "y": y, "button": b, "buttons": buttons, "clickCount": n, "modifiers": 0})
        };
        for p in [ev("mouseMoved", "none", 0, 0), ev("mousePressed", "left", 1, 1), ev("mouseReleased", "left", 0, 1)] {
            self.d.call("Input.dispatchMouseEvent", p, Some(&self.sid), 20)?;
        }
        Ok(())
    }

    /// F5 как нажатие клавиши, не `Page.reload`: у того другие заголовки кэша.
    fn f5(&mut self) -> Result<(), String> {
        let base = json!({"modifiers": 0, "windowsVirtualKeyCode": 116, "nativeVirtualKeyCode": 116, "code": "F5", "key": "F5"});
        for t in ["rawKeyDown", "keyUp"] {
            let mut p = base.clone();
            p["type"] = json!(t);
            self.d.call("Input.dispatchKeyEvent", p, Some(&self.sid), 20)?;
        }
        Ok(())
    }

    fn seen(&self, host: &str, path: &str, n: usize) -> bool {
        count(self.env, host, path) >= n
    }
}

/// Проходит сценарии; шаги независимы, ошибки шагов возвращаются списком.
fn drive(d: &mut dyn Driver, env: &Env) -> (Value, Vec<String>) {
    let mut errs = vec![];
    let mut probes = json!({});
    let sid = (|| -> Result<String, String> {
        let t = d.call("Target.createTarget", json!({"url": "about:blank"}), None, 20)?;
        let target = t["targetId"].as_str().ok_or("нет targetId")?.to_string();
        let a = d.call("Target.attachToTarget", json!({"targetId": target, "flatten": true}), None, 20)?;
        Ok(a["sessionId"].as_str().ok_or("нет sessionId")?.to_string())
    })();
    let sid = match sid {
        Ok(s) => s,
        Err(e) => return (probes, vec![e]),
    };
    let mut s = Sess { d, sid, env };
    let mut step = |name: &str, r: Result<(), String>| {
        if let Err(e) = r {
            errs.push(format!("{name}: {e}"));
        }
    };
    // 1-2: первая навигация просит подсказки, вторая получает их
    step("nav_start", s.goto("/scen/start"));
    step("nav_second", s.goto("/scen/second"));
    // 3: ссылка
    step("link_click", (|| {
        s.goto("/scen/links")?;
        s.click("#go")?;
        s.wait("/scen/target", |s| s.on("/scen/target"))
    })());
    // 4-5: форма, POST, 302, GET
    step("form_post", (|| {
        s.goto("/scen/form")?;
        s.click("#go")?;
        s.wait("/scen/after", |s| s.on("/scen/after"))
    })());
    // 4б-5б: форма multipart/form-data
    step("form_post_multipart", (|| {
        s.goto("/scen/form_mp")?;
        s.click("#go")?;
        s.wait("/scen/after_mp", |s| s.on("/scen/after_mp"))
    })());
    // 6: перезагрузка
    step("reload", (|| {
        s.goto("/scen/reload")?;
        s.f5()?;
        s.wait("второй запрос /scen/reload", |s| s.seen(HOST, "/scen/reload", 2))
    })());
    // 7-8: iframe своего и чужого origin
    step("iframe", (|| {
        s.goto("/scen/iframe")?;
        s.wait("запросы iframe", |s| s.seen(HOST, "/scen/frame", 1) && s.seen(CORS_HOST, "/scen/frame", 1))
    })());
    // проба user-activation при щелчке через CDP
    step("probe", (|| {
        s.goto("/scen/probe")?;
        s.click("#go")?;
        s.wait("щелчок на пробе", |s| s.eval("!!window.__p").ok() == Some(json!(true)))?;
        probes["click_activation"] = s.eval("window.__p")?;
        Ok(())
    })());
    std::thread::sleep(Duration::from_millis(500));
    (probes, errs)
}

// ---------- сбор ----------

struct Run {
    stable: Value,
    vol: Value,
    probes: Value,
}

fn run_chrome(c: &Cfg) -> Result<Run, String> {
    let env = Env::new()?;
    let bin = collect::chrome_bin(c)?;
    let args = net::chrome_net_args(&env);
    let mut ch = Chrome::start_args(&bin, &[args[0].as_str(), args[1].as_str()])?;
    ch.call("Browser.getVersion", json!({}), None, collect::START_SECS)?;
    let (probes, errs) = drive(&mut ch, &env);
    drop(ch);
    if !errs.is_empty() {
        return Err(errs.join("; "));
    }
    let (stable, vol, missing) = normalize(&env.trap.snapshot(), env.trap.port);
    if !missing.is_empty() {
        return Err(format!("Chrome не запросил: {}", missing.join(", ")));
    }
    Ok(Run { stable, vol, probes })
}

fn collect_runs(c: &Cfg) -> Result<Value, String> {
    let mut runs = vec![];
    for i in 0..RUNS {
        runs.push(run_chrome(c).map_err(|e| format!("запуск {}: {e}", i + 1))?);
    }
    for (i, r) in runs.iter().enumerate().skip(1) {
        let mut d = vec![];
        netnorm::diff(&runs[0].stable, &r.stable, "", &mut d);
        netnorm::diff(&runs[0].probes, &r.probes, "probes", &mut d);
        if let Some(x) = d.first() {
            return Err(format!("запуски 1 и {} различаются: {} ({} / {})", i + 1, x.path, x.want, x.got));
        }
    }
    let mut vol = Value::Object(Map::new());
    for (kind, ..) in SCENARIOS {
        for h in VOLATILE_HEADERS {
            let vals: Vec<Value> = runs.iter().map(|r| r.vol[*kind][*h].clone()).collect();
            if vals.iter().any(|v| !v.is_null()) {
                if vals.iter().any(Value::is_null) {
                    return Err(format!("{kind}: {h} есть не во всех запусках"));
                }
                collect::put(&mut vol, &[kind, h], json!(vals));
            }
        }
    }
    Ok(collect::canon(json!({
        "page": SCEN_PREFIX,
        "scenarios": runs[0].stable,
        "probes": runs[0].probes,
        "volatile": vol,
        "runs": RUNS,
    })))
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
        Err(e) => return net::fail(out, format!("сбор сценариев: {e}")),
    };
    let dir = collect::ref_dir(&c.version);
    if args.iter().any(|a| a == "--verify") {
        let Some(old) = read_ref(&c) else {
            return net::fail(out, format!("нет {FILE}: ./x collect net --scen"));
        };
        let mut d = vec![];
        netnorm::diff(&old["scenarios"], &doc["scenarios"], "", &mut d);
        netnorm::diff(&old["probes"], &doc["probes"], "/probes", &mut d);
        if d.is_empty() {
            out.line(format!("collect net --scen --verify: {RUNS} новых запусков совпадают с записанным (volatile не сравнивается)"));
            return true;
        }
        out.line(format!("расхождения с записанным: {}", d.len()));
        for x in d.iter().take(40) {
            out.line(format!("  {}: ожидалось {}, получено {}", x.path, x.want, x.got));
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
    if let Err(e) = std::fs::write(dir.join(FILE), &txt).and_then(|_| std::fs::write(&meta_path, collect::pretty(&meta))) {
        return net::fail(out, format!("запись эталона: {e}"));
    }
    out.line(format!("записано: {}/{FILE} ({} байт, видов: {})", dir.display(), txt.len(), SCENARIOS.len()));
    true
}

// ---------- ворота ----------

/// Сверка сценариев клиента (`untra cdp`) с эталоном; храповик по порогам. `--report <файл>` — полный список.
pub fn gate(out: &mut Out, c: &Cfg, args: &[String]) -> bool {
    let Some(reference) = read_ref(c) else {
        return net::fail(out, format!("net --scen: нет эталона {FILE}: ./x collect net --scen"));
    };
    let env = match Env::new() {
        Ok(e) => e,
        Err(e) => return net::fail(out, format!("net --scen: {e}")),
    };
    let port = env.trap.port;
    let extra = vec![
        "--resolve".to_string(),
        format!("{HOST}:{port}:127.0.0.1"),
        "--resolve".to_string(),
        format!("{CORS_HOST}:{port}:127.0.0.1"),
        "--ca-file".to_string(),
        env.ca.display().to_string(),
    ];
    let mut u = match Untra::start_with(&collect::ref_profile(), &extra) {
        Ok(u) => u,
        Err(e) => return net::fail(out, format!("net --scen: {e}")),
    };
    let (probes, errs) = drive(&mut u, &env);
    drop(u);
    let (mut got, _, missing) = normalize(&env.trap.snapshot(), port);
    let mut want = reference["scenarios"].clone();
    match brands::Expect::from_profile(&collect::ref_profile()) {
        Ok(e) => e.expect_net(&mut want),
        Err(e) => return net::fail(out, e),
    }
    netnorm::mask_profile(&mut want);
    netnorm::mask_profile(&mut got);
    let mut diffs = vec![];
    for (kind, ..) in SCENARIOS {
        if missing.contains(kind) || want.get(*kind).is_none() {
            continue;
        }
        netnorm::diff(&want[*kind], &got[*kind], kind, &mut diffs);
    }
    netnorm::diff(&reference["probes"], &probes, "probes", &mut diffs);
    let ok = netsub::within(missing.len(), MISSING_MAX) && netsub::within(diffs.len(), DIFFS_MAX);
    out.line(format!(
        "net --scen: {}, не пройдено видов: {} (порог {MISSING_MAX}), расхождений в пройденных: {} (порог {DIFFS_MAX})",
        if ok { "не хуже порога" } else { "КРАСНЫЕ" },
        missing.len(),
        diffs.len()
    ));
    if !missing.is_empty() {
        out.line(format!("  не пройдено: {}", missing.join(", ")));
    }
    for e in &errs {
        out.line(format!("  шаг: {e}"));
    }
    if netsub::below(missing.len(), MISSING_MAX) || netsub::below(diffs.len(), DIFFS_MAX) {
        out.line("  лучше порога — опустить MISSING_MAX/DIFFS_MAX в harness/src/netscen.rs");
    }
    let lines: Vec<String> = diffs
        .iter()
        .map(|x| format!("{}: ожидалось {}, получено {}", x.path, x.want, x.got))
        .collect();
    if let Some(p) = args.iter().position(|a| a == "--report").and_then(|i| args.get(i + 1)) {
        let mut t = String::from("# net --scen: расхождения Untra с эталоном\n\n");
        t.push_str(&format!("не пройдено видов: {}\n\n", missing.join(", ")));
        for e in &errs {
            t.push_str(&format!("- шаг: {e}\n"));
        }
        for l in &lines {
            t.push_str(&format!("- {l}\n"));
        }
        if let Err(e) = std::fs::write(p, t) {
            out.line(format!("  отчёт {p}: {e}"));
        }
    }
    for l in lines.iter().take(if ok { 12 } else { 40 }) {
        out.line(format!("  {l}"));
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundary_mask() {
        let mut e = json!({"headers": ["content-type: multipart/form-data; boundary=----WebKitFormBoundaryAbCd0123456789xY"], "body": "------WebKitFormBoundaryAbCd0123456789xY\r\n"});
        mask_boundary(&mut e);
        assert_eq!(e["headers"][0], "content-type: multipart/form-data; boundary=----WebKitFormBoundary<random>");
        assert_eq!(e["body"], "------WebKitFormBoundary<random>\r\n");
    }

    #[test]
    fn hint_format() {
        assert!(format_ok("rtt", "100") && format_ok("rtt", "3000") && format_ok("rtt", "0"));
        assert!(!format_ok("rtt", "120") && !format_ok("rtt", "3050") && !format_ok("rtt", "1.5"));
        assert!(format_ok("downlink", "1.45") && format_ok("downlink", "10") && format_ok("downlink", "0.05"));
        assert!(!format_ok("downlink", "1.43") && !format_ok("downlink", "10.05") && !format_ok("downlink", "x"));
        assert!(!format_ok("ect", "4g"));
    }

    fn rec(path: &str, seq: u64, headers: Value, body: Option<&str>) -> trap::Rec {
        let mut r = json!({"method": "GET", "authority": format!("{HOST}:7"), "path": path, "seq": seq, "headers": headers});
        if let Some(b) = body {
            r["body"] = json!(b);
        }
        trap::Rec { requests: vec![r], ..Default::default() }
    }

    #[test]
    fn volatile_placeholder_keeps_position() {
        let h = json!([["rtt", "100"], ["downlink", "1.45"], ["ect", "4g"]]);
        let bad = json!([["rtt", "120"], ["ect", "4g"]]);
        let recs = [rec("/scen/start", 0, bad, None), rec("/scen/second", 1, h, Some("a=1"))];
        let (st, vol, missing) = normalize(&recs, 7);
        assert_eq!(st["nav_second"]["headers"], json!(["rtt: <volatile>", "downlink: <volatile>", "ect: 4g"]));
        assert_eq!(vol["nav_second"], json!({"rtt": "100", "downlink": "1.45"}));
        // значение не того формата остаётся как есть и всплывёт расхождением
        assert_eq!(st["nav_start"]["headers"], json!(["rtt: 120", "ect: 4g"]));
        assert_eq!(st["nav_second"]["body"], json!("a=1"));
        assert!(missing.contains(&"reload"));
    }

    #[test]
    fn reload_is_second_request_by_seq() {
        let a = rec("/scen/reload", 5, json!([["x", "second"]]), None);
        let b = rec("/scen/reload", 2, json!([["x", "first"]]), None);
        let (st, _, missing) = normalize(&[a, b], 7);
        assert_eq!(st["reload"]["headers"], json!(["x: second"]));
        assert!(!missing.contains(&"reload"));
    }
}
