//! `./x sites show [сайт…]` — страница не замечает окна `--show`: каждый сайт из архива грузится в untra
//! трижды одновременно, дважды без окна и раз с ним. Что совпало у двух запусков без окна, обязано совпасть и с окном:
//! DOM, список и число запросов, консоль, ректы, видимость, фокус, viewport, прокрутка. Плюс компоненты `./x fp` и журнал
//! порядка событий своей страницы (`journal`).

use std::collections::{BTreeMap, BTreeSet};
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Archive, Entry, Fails, LIMIT_S, SETTLE_DEFAULT_MS, Site, b64_decode, navigate, obs_path, observe_untra_show, parse_eval, run_scenario, short, start_chrome, start_replay};
use crate::Out;
use crate::capture::cdp;
use crate::collect::{self, Chrome};

/// Без имён: разметка без скриптов, список с сетью, приложения на React и Vue, подгрузка прокруткой, переходы и шрифты.
/// Только те, что повторяются сами по себе (три круга из трёх без всякого окна): у bootstrap, go-dev, mdn-js, angular и
/// wiki-rust разметка или запросы случайны при каждой загрузке, сравнение на них ничего не доказывает.
const DEFAULT: [&str; 9] = ["hn", "todomvc-react", "todomvc-vue", "quotes-scroll", "react-dev", "vuejs", "nodejs", "svelte", "htmx"];
/// Сайтов сразу; у каждого три процесса untra.
const JOBS: usize = 3;
/// Зритель закрывается сам; срок больше обычной загрузки с ожиданием тишины, чтобы кадры шли всю загрузку.
const EXIT_MS: &str = "15000";
/// Страница-самописец: таймеры, rAF, наблюдатели; отдаёт порядок и счётчики без времён.
const JOURNAL: &str = "harness/pages/show_journal.html";
/// Пар «без окна и с окном»; совпасть обязаны все журналы до байта.
const JOURNAL_PAIRS: usize = 20;
const JOURNAL_EXIT_MS: &str = "6000";
/// Поля наблюдения, которые сравниваются; порядок — порядок отчёта.
const KEYS: [&str; 13] = ["loaded", "dom", "page", "view", "url", "title", "nodes", "rects", "scenario", "count", "console", "browser_log", "exit"];

/// `--show` и каталог собранных картинок вместо окна: дисплей у untra снят, иначе окно открылось бы на столе и задало размер.
pub(crate) fn with_show(cmd: &mut Command, dump: &Path) {
    cmd.arg("--show").env("UNTRA_SHOW_DUMP", dump).env("UNTRA_SHOW_EXIT_MS", EXIT_MS);
    for v in ["WAYLAND_SOCKET", "WAYLAND_DISPLAY", "DISPLAY"] {
        cmd.env_remove(v);
    }
}

/// Своя страница без сети: запись под тестовым именем в `dir`, отдаёт её прокси воспроизведения (на частные адреса untra не ходит).
pub(crate) fn own_site(name: &str, html: &[u8], dir: &Path) -> Result<Site, String> {
    let url = format!("https://{name}.show-score.test/");
    let entry = Entry {
        method: "GET".into(),
        url: url.clone(),
        status: 200,
        headers: vec![("content-type".into(), "text/html; charset=utf-8".into())],
        body: html.to_vec(),
        error: None,
        by: String::new(),
    };
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Archive { main: url.clone(), entries: vec![entry], volatile: Vec::new(), seen: Vec::new() }.save(dir)?;
    Ok(Site { name: name.into(), url, selectors: Vec::new(), scenario: "return true;".into(), skip: None })
}

/// Каталог архива сайта для платформы ворот.
pub(crate) fn archive_dir(s: &Site) -> PathBuf {
    s.arch_dir()
}

/// Вид страницы в Chrome: два снимка подряд (что между ними изменилось — движется само) и ответ `probe`.
pub(crate) struct ChromeView {
    pub(crate) shots: [Vec<u8>; 2],
    pub(crate) probe: Value,
}

/// Виды страницы из архива `dir` в Chrome: запуск, воспроизведение и ожидание — как у `./x sites`; `steps` — что исполнить
/// перед каждым видом. Первое число — сколько ждать после загрузки (`settle_ms`), столько же ждёт untra.
pub(crate) fn chrome_views(s: &Site, dir: &Path, steps: &[&str], probe: &str) -> Result<(u64, Vec<ChromeView>), String> {
    let rp = start_replay(Archive::load(dir)?, true)?;
    let (mut ch, sid) = start_chrome(Some(&rp))?;
    let mut fails = Some(Fails::start(&mut ch, &sid, &rp)?);
    let (loaded, settle) = navigate(&mut ch, &sid, &s.url, &mut fails)?;
    if !loaded {
        return Err(format!("страница не загрузилась за {LIMIT_S} с"));
    }
    let mut views = Vec::new();
    for step in steps {
        run_scenario(&mut ch, &sid, &stepped(step, "'{}'"), &mut fails)?;
        let shot = |ch: &mut Chrome| -> Result<Vec<u8>, String> {
            let r = ch.call("Page.captureScreenshot", json!({"format": "png"}), Some(&sid), 60)?;
            r["data"].as_str().map(b64_decode).ok_or_else(|| "снимок без данных".into())
        };
        let first = shot(&mut ch)?;
        let probe = run_scenario(&mut ch, &sid, &stepped("", &format!("JSON.stringify({probe})")), &mut fails)?;
        views.push(ChromeView { shots: [first, shot(&mut ch)?], probe });
    }
    Ok((settle, views))
}

/// Пауза после шага: подгрузка по прокрутке и переходы успевают закончиться.
const STEP_MS: u64 = 2000;

fn stepped(step: &str, result: &str) -> String {
    let wait = if step.is_empty() { 0 } else { STEP_MS };
    format!("(async () => {{ {step}; await new Promise(r => setTimeout(r, {wait})); return {result}; }})()")
}

/// Высота полосы снимка всей страницы: и Chrome, и untra ограничены в размере одной картинки (у untra — 16384 px и 2^26
/// пикселей). Границы полос у обеих сторон общие, последняя полоса короче. Полоса — самая высокая из возможных: Chrome на
/// каждый вызов заново раскладывает страницу, и у длинной это десятки секунд при любой высоте полосы.
pub(crate) const STRIP: u64 = 16384;

/// Вся страница: ширина окна и высота документа до съёма, полосы снимка, ответ `probe`.
pub(crate) struct FullView {
    pub(crate) size: [u64; 2],
    pub(crate) strips: Vec<Vec<u8>>,
    /// Те же полосы, снятые ещё раз (у Chrome): что изменилось — движется само.
    pub(crate) again: Vec<Vec<u8>>,
    pub(crate) probe: Value,
}

/// Полосы документа: начало и высота.
pub(crate) fn strips(height: u64) -> impl Iterator<Item = (u64, u64)> {
    (0..height).step_by(STRIP as usize).map(move |y| (y, STRIP.min(height - y)))
}

/// Размер снимка: ширина окна (или документа, если он шире) и высота документа.
fn full_size(metrics: &Value) -> Result<[u64; 2], String> {
    let side = |k: &str, s: &str| metrics[k][s].as_f64().map(|v| v.ceil() as u64).filter(|v| *v > 0);
    let get = |s: &str| side("cssContentSize", s).ok_or_else(|| format!("getLayoutMetrics без {s}: {}", short(&metrics.to_string(), 200)));
    Ok([get("width")?.max(side("cssLayoutViewport", "clientWidth").unwrap_or(0)), get("height")?])
}

fn clip([w, _]: [u64; 2], (y, h): (u64, u64)) -> Value {
    json!({"format": "png", "captureBeyondViewport": true, "clip": {"x": 0, "y": y, "width": w, "height": h, "scale": 1}})
}

fn image(r: &Value) -> Result<Vec<u8>, String> {
    r["data"].as_str().map(b64_decode).ok_or_else(|| "снимок без данных".into())
}

/// Вся страница из архива `dir` в Chrome, по разу после каждого шага. Окно не прокручивается: ленивое ниже края окна не
/// загружено и на снимке Chrome.
pub(crate) fn chrome_full(s: &Site, dir: &Path, steps: &[&str], probe: &str) -> Result<(u64, Vec<FullView>), String> {
    let mut took = Took { start: Instant::now(), last: Instant::now(), text: String::new() };
    let got = full_steps(s, dir, steps, probe, &mut took);
    eprintln!("show-score: {}: Chrome, вся страница за {:.0} с:{}", s.name, took.start.elapsed().as_secs_f32(), took.text);
    got
}

/// Предел на страницу: одна зависшая не должна съедать время остальных. Самая долгая (wiki-cat, 36869 px) снимается 230 с.
const FULL_LIMIT: Duration = Duration::from_secs(420);

/// Сколько заняли этапы съёма: по ним видно, ждали или работали.
struct Took {
    start: Instant,
    last: Instant,
    text: String,
}

impl Took {
    fn stage(&mut self, what: &str) -> Result<(), String> {
        self.text += &format!(" {what} {:.1}", self.last.elapsed().as_secs_f32());
        self.last = Instant::now();
        if self.start.elapsed() > FULL_LIMIT { Err(format!("съём дольше {} с:{}", FULL_LIMIT.as_secs(), self.text)) } else { Ok(()) }
    }
}

fn full_steps(s: &Site, dir: &Path, steps: &[&str], probe: &str, took: &mut Took) -> Result<(u64, Vec<FullView>), String> {
    let rp = start_replay(Archive::load(dir)?, true)?;
    let (mut ch, sid) = start_chrome(Some(&rp))?;
    let mut fails = Some(Fails::start(&mut ch, &sid, &rp)?);
    took.stage("запуск")?;
    let (loaded, settle) = navigate(&mut ch, &sid, &s.url, &mut fails)?;
    took.stage("загрузка")?;
    if !loaded {
        return Err(format!("страница не загрузилась за {LIMIT_S} с"));
    }
    let mut views = Vec::new();
    for step in steps {
        run_scenario(&mut ch, &sid, &stepped(step, "'{}'"), &mut fails)?;
        let [w, h] = full_size(&ch.call("Page.getLayoutMetrics", json!({}), Some(&sid), 60)?)?;
        // Ширина окна — вместе с полосой прокрутки: на снимке всей страницы её нет ни у Chrome, ни у untra.
        let bar = |ch: &mut Chrome, hidden: bool| ch.call("Emulation.setScrollbarsHidden", json!({"hidden": hidden}), Some(&sid), 20);
        let wide = run_scenario(&mut ch, &sid, "(async () => String(innerWidth))()", &mut fails)?.as_u64().unwrap_or(0);
        let size = [w.max(wide), h];
        let shoot = |ch: &mut Chrome, took: &mut Took| -> Result<Vec<Vec<u8>>, String> {
            let shot = |p| {
                let got = ch.call("Page.captureScreenshot", clip(size, p), Some(&sid), 120);
                took.stage(&format!("полоса {}", p.0 / STRIP + 1))?;
                image(&got?)
            };
            strips(h).map(shot).collect()
        };
        let first = shoot(&mut ch, took)?;
        // Проба видит раскладку снимка: полосы прокрутки убраны и на её время.
        bar(&mut ch, true)?;
        let probe = run_scenario(&mut ch, &sid, &stepped("0", &format!("JSON.stringify(({probe})(Infinity))")), &mut fails)?;
        took.stage("проба")?;
        let again = shoot(&mut ch, took)?;
        bar(&mut ch, false)?;
        views.push(FullView { size, strips: first, again, probe });
    }
    Ok((settle, views))
}

/// Ответ untra на вызов CDP: снимок полосы длинной страницы и проба на ней идут дольше обычного.
const FULL_CALL: Duration = Duration::from_secs(120);
/// Порция пробы: заметно короче срока сторожа untra (10 с на вычисление).
const SLICE_MS: u64 = 4000;

/// То же в untra через его CDP. Ответов `probe` два: до съёма (что загружено и какие стили) и при окне во всю высоту
/// документа — в такой раскладке untra и снимает (`Page.captureScreenshot` с `captureBeyondViewport`).
pub(crate) fn untra_full(s: &Site, dir: &Path, settle: u64, probe: &str) -> Result<(FullView, Value), String> {
    let rp = start_replay(Archive::load(dir)?, false)?;
    let tmp = fresh(&format!("full-{}", rp.port))?;
    let got = full_run(s, &rp, &tmp, settle, probe);
    let _ = std::fs::remove_dir_all(&tmp);
    got
}

fn full_run(s: &Site, rp: &super::Replay, tmp: &Path, settle: u64, probe: &str) -> Result<(FullView, Value), String> {
    let ca = tmp.join("ca.pem");
    std::fs::write(&ca, &rp.ca_pem).map_err(|e| format!("{}: {e}", ca.display()))?;
    let text = |p: &Path| p.to_string_lossy().into_owned();
    let args = ["--profile".into(), text(&collect::ref_profile()), "--ca-file".into(), text(&ca), "--proxy".into(), format!("http://127.0.0.1:{}", rp.port)];
    let (_kid, mut cdp) = cdp::start_untra(&crate::untra_bin(), &args, tmp)?;
    cdp.limit = FULL_CALL;
    let sid = cdp.open(false)?;
    cdp.call("Page.enable", json!({}), &sid)?;
    cdp.call("Page.navigate", json!({"url": s.url}), &sid)?;
    let start = Instant::now();
    loop {
        // Пока документ меняется, вычисление может оборваться: это ещё не ошибка.
        let ready = cdp.eval("location.href !== 'about:blank' && document.readyState === 'complete'", &sid, None);
        if ready == Ok(json!(true)) {
            break;
        }
        if start.elapsed() > Duration::from_secs(LIMIT_S) {
            return Err(format!("страница не загрузилась за {LIMIT_S} с{}", ready.err().map_or(String::new(), |e| format!(": {e}"))));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    // Та же пауза, что у окна (`--idle-ms`).
    cdp.pump(Duration::from_millis(settle.clamp(2000, LIMIT_S * 1000)), |_| false)?;
    let ask = |cdp: &mut cdp::Cdp| -> Result<Value, String> {
        let r = cdp.call("Runtime.evaluate", json!({"expression": probe}), &sid)?;
        let id = r["result"]["objectId"].as_str().ok_or_else(|| format!("проба не началась: {}", short(&r.to_string(), 200)))?;
        let more = json!({"objectId": id, "returnByValue": true, "arguments": [{"value": SLICE_MS}],
            "functionDeclaration": "function (ms) { const v = this(ms); return v && JSON.stringify(v); }"});
        let start = Instant::now();
        while start.elapsed() < FULL_CALL {
            let r = cdp.call("Runtime.callFunctionOn", more.clone(), &sid)?;
            if r.get("exceptionDetails").is_some() {
                return Err(format!("проба: {}", short(&r["exceptionDetails"].to_string(), 300)));
            }
            if let Some(v) = r["result"]["value"].as_str() {
                return serde_json::from_str(v).map_err(|e| format!("проба: {e}"));
            }
        }
        Err(format!("проба не закончилась за {} с", FULL_CALL.as_secs()))
    };
    let state = ask(&mut cdp)?;
    let [w, h] = full_size(&cdp.call("Page.getLayoutMetrics", json!({}), &sid)?)?;
    let wide = state["view"][0].as_u64().ok_or("проба без окна")?;
    let size = [w.max(wide), h];
    let mut shots = Vec::new();
    for p in strips(h) {
        shots.push(image(&cdp.call("Page.captureScreenshot", clip(size, p), &sid)?)?);
    }
    cdp.call("Emulation.setDeviceMetricsOverride", json!({"width": wide, "height": h, "deviceScaleFactor": 1, "mobile": false}), &sid)?;
    let laid = ask(&mut cdp)?;
    Ok((FullView { size, strips: shots, again: Vec::new(), probe: state }, laid))
}

/// Срок окна заведомо больше прогона: процесс снимается, как только картинка устоялась.
const VIEW_EXIT_MS: &str = "150000";
/// Ответ страницы ждут не дольше.
const VIEW_LIMIT: Duration = Duration::from_secs(120);
/// Картинка устоялась: столько без новых файлов, но не дольше `STILL_LIMIT` (на странице с анимацией они идут всё время).
const STILL: Duration = Duration::from_secs(2);
const STILL_LIMIT: Duration = Duration::from_secs(12);

/// Тот же вид в untra с `--show`: ответ `probe` и последняя картинка окна (тот же `Output`, что у окна Windows).
pub(crate) fn untra_view(s: &Site, dir: &Path, settle: u64, step: &str, probe: &str) -> Result<(Value, Vec<u8>), String> {
    let rp = start_replay(Archive::load(dir)?, false)?;
    let tmp = fresh(&format!("view-{}", rp.port))?;
    let got = window_run(s, &rp, &tmp, settle, &stepped(step, &format!("JSON.stringify({probe})")));
    let _ = std::fs::remove_dir_all(&tmp);
    got
}

fn window_run(s: &Site, rp: &super::Replay, tmp: &Path, settle: u64, expr: &str) -> Result<(Value, Vec<u8>), String> {
    let (ca, log, dump) = (tmp.join("ca.pem"), tmp.join("stderr"), tmp.join("shots"));
    std::fs::create_dir_all(&dump).and_then(|()| std::fs::write(&ca, &rp.ca_pem)).map_err(|e| format!("{}: {e}", tmp.display()))?;
    let err = std::fs::File::create(&log).map_err(|e| format!("{}: {e}", log.display()))?;
    let mut cmd = Command::new(crate::untra_bin());
    cmd.arg("run").arg(&s.url);
    with_show(&mut cmd, &dump);
    let mut child = cmd
        .env("UNTRA_SHOW_EXIT_MS", VIEW_EXIT_MS)
        .arg("--profile")
        .arg(collect::ref_profile())
        .arg("--ca-file")
        .arg(&ca)
        .arg("--proxy")
        .arg(format!("http://127.0.0.1:{}", rp.port))
        .args(["--idle-from", "load", "--idle-ms", &settle.clamp(2000, LIMIT_S * 1000).to_string(), "--timeout-ms", &(LIMIT_S * 1000).to_string(), "--eval", expr])
        .env_remove("UNTRA_PROFILE")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(err)
        .spawn()
        .map_err(|e| format!("запуск untra: {e}"))?;
    let out = child.stdout.take().ok_or("stdout")?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for l in std::io::BufReader::new(out).lines().map_while(Result::ok) {
            if let Some(v) = parse_eval(&l) {
                let _ = tx.send(v);
            }
        }
    });
    let answer = rx.recv_timeout(VIEW_LIMIT);
    if answer.is_ok() {
        let (start, mut last, mut since) = (Instant::now(), newest(&dump), Instant::now());
        while since.elapsed() < STILL && start.elapsed() < STILL_LIMIT {
            std::thread::sleep(Duration::from_millis(100));
            let now = newest(&dump);
            if now != last {
                (last, since) = (now, Instant::now());
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    let probe = answer.map_err(|_| format!("untra не ответил: {}", short(&std::fs::read_to_string(&log).unwrap_or_default(), 300)))?;
    let file = newest(&dump).ok_or("картинок окна нет")?;
    Ok((probe, std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?))
}

fn newest(dump: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dump).ok()?.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "png")).max()
}

/// Наблюдение `sites` плюс разметка целиком и то, что могло бы выдать окно.
fn expr(site: &Site) -> String {
    format!(
        "(async () => {{ const o = JSON.parse(await ({})); \
         o.dom = document.documentElement.outerHTML; \
         o.page = [document.visibilityState, document.hidden, document.hasFocus(), innerWidth, innerHeight, outerWidth, outerHeight, scrollX, scrollY]; \
         return JSON.stringify(o); }})()",
        site.expr()
    )
}

fn field(o: &Value, k: &str) -> Value {
    if k == "count" { o["requests"]["count"].clone() } else { o[k].clone() }
}

/// Диагностика Google Tag Manager: gtm.js при загрузке бросает `Math.random()` и шлёт её лишь у малой доли загрузок
/// (`this.P>=e&&this.P<e+f`, адреса `/a` и `/td`), с окном и без него. Остальные запросы того же узла сравниваются.
const SAMPLED: [&str; 2] = ["https://www.googletagmanager.com/a?", "https://www.googletagmanager.com/td?"];

/// Строка журнала на ответ архива такому запросу; адреса в ней нет, а журнал — множество, поэтому при выборке хотя бы в
/// одном из трёх запусков она не сравнивается ни в одном. Лишний запрос с тем же ответом виден в `count`.
const SAMPLED_LOG: &str = "Failed to load resource: the server responded with a status of 404 (Not Found)";

fn is_sampled(key: &str) -> bool {
    SAMPLED.iter().any(|u| key.strip_prefix("GET ").is_some_and(|x| x.starts_with(u)))
}

/// Параметры адресов (адрес до `?`, имя), значения которых разные уже у двух запусков без окна: номера и часы счётчиков.
type Volatile = BTreeSet<(String, String)>;

fn params(key: &str) -> impl Iterator<Item = (&str, &str, &str)> {
    let (path, query) = key.split_once('?').unwrap_or((key, ""));
    query.split('&').filter_map(move |p| p.split_once('=').map(|(n, v)| (path, n, v)))
}

fn volatile(plain: &[Value]) -> Volatile {
    let values = |o: &Value| {
        let mut m: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
        for (path, n, v) in o["requests"]["count"].as_object().into_iter().flat_map(|c| c.keys()).flat_map(|k| params(k)) {
            m.entry((path.into(), n.into())).or_default().insert(v.into());
        }
        m
    };
    let all: Vec<_> = plain.iter().map(values).collect();
    all.iter().flatten().filter(|(k, v)| all.iter().any(|o| o.get(*k).is_some_and(|w| w != *v))).map(|(k, _)| k.clone()).collect()
}

/// Без случайной выборки `SAMPLED`; значения случайных параметров заменены на `*`; адрес, имена параметров, остальные значения и число запросов — как были.
fn mask(o: &mut Value, vol: &Volatile, sampled: bool) {
    let mut m: BTreeMap<String, u64> = BTreeMap::new();
    if let Some(log) = o["browser_log"].as_array_mut().filter(|_| sampled) {
        log.retain(|l| l.as_str() != Some(SAMPLED_LOG));
    }
    for (k, n) in o["requests"]["count"].as_object().into_iter().flatten().filter(|(k, _)| !is_sampled(k)) {
        let (path, query) = k.split_once('?').unwrap_or((k, ""));
        let part = |p: &str| match p.split_once('=') {
            Some((name, _)) if vol.contains(&(path.to_string(), name.to_string())) => format!("{name}=*"),
            _ => p.to_string(),
        };
        let q = query.split('&').map(part).collect::<Vec<_>>().join("&");
        *m.entry(if k.contains('?') { format!("{path}?{q}") } else { k.clone() }).or_insert(0) += n.as_u64().unwrap_or(0);
    }
    o["requests"]["count"] = json!(m);
}

/// (замеченное окно, поля, которые и без окна раз от раза разные).
fn compare(plain: &[Value], shown: &Value) -> (Vec<String>, Vec<String>) {
    let (mut seen, mut loose) = (Vec::new(), Vec::new());
    for k in KEYS {
        let (x, s) = (field(&plain[0], k), field(shown, k));
        if let Some(y) = plain.iter().map(|o| field(o, k)).find(|y| *y != x) {
            loose.push(format!("{k}: {}", first_diff(&x, &y)));
        } else if s != x {
            seen.push(format!("{k}: {}", first_diff(&x, &s)));
        }
    }
    (seen, loose)
}

/// Место первого различия, а не оба значения целиком: разметка бывает в мегабайты.
fn first_diff(plain: &Value, shown: &Value) -> String {
    if let (Some(p), Some(s)) = (plain.as_object(), shown.as_object()) {
        let keys: BTreeSet<_> = p.keys().chain(s.keys()).filter(|k| p.get(*k) != s.get(*k)).collect();
        let n = |o: &serde_json::Map<String, Value>, k: &str| o.get(k).map_or_else(|| "0".into(), Value::to_string);
        // Адреса счётчиков длинные и отличаются в конце: общее начало пары не печатается целиком.
        let at = match keys.iter().collect::<Vec<_>>()[..] {
            [a, b] => a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count(),
            _ => 0,
        };
        let part = |k: &str| {
            let tail = k.chars().skip(at.saturating_sub(20)).collect::<String>();
            if at > 120 { format!("{}…{}", short(k, 60), short(&tail, 80)) } else { short(k, 160) }
        };
        return keys.iter().take(4).map(|k| format!("{} {}→{}", part(k), n(p, k), n(s, k))).collect::<Vec<_>>().join(", ");
    }
    let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_string);
    let (p, s) = (text(plain), text(shown));
    let at = p.chars().zip(s.chars()).take_while(|(x, y)| x == y).count();
    let part = |t: &str| t.chars().skip(at.saturating_sub(30)).take(110).collect::<String>();
    format!("без окна «{}», с окном «{}»", part(&p), part(&s))
}

fn frames(dump: &Path) -> usize {
    std::fs::read_dir(dump).map_or(0, |d| d.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "png")).count())
}

fn fresh(name: &str) -> Result<PathBuf, String> {
    let dir = Path::new(collect::TMP_BASE).join(format!("sites-show-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(dir)
}

/// Сравнение после маскировки случайных параметров.
fn judge(plain: &[Value], shown: &Value) -> (Vec<String>, Vec<String>) {
    let vol = volatile(plain);
    let sampled = plain.iter().chain([shown]).any(|o| o["requests"]["count"].as_object().is_some_and(|c| c.keys().any(|k| is_sampled(k))));
    let masked = |o: &Value| {
        let mut o = o.clone();
        mask(&mut o, &vol, sampled);
        o
    };
    compare(&plain.iter().map(masked).collect::<Vec<_>>(), &masked(shown))
}

/// Один журнал и число картинок окна.
fn journal_run(profile: &Path, dump: Option<&Path>) -> Result<(String, usize), String> {
    let mut cmd = Command::new(crate::untra_bin());
    cmd.arg("run").arg(crate::root().join(JOURNAL));
    if let Some(d) = dump {
        with_show(&mut cmd, d);
        cmd.env("UNTRA_SHOW_EXIT_MS", JOURNAL_EXIT_MS);
    }
    let o = cmd
        .args(["--url", "http://127.0.0.1/show_journal.html", "--eval", "__JOURNAL", "--profile"])
        .arg(profile)
        .env_remove("UNTRA_PROFILE")
        .output()
        .map_err(|e| format!("запуск untra: {e}"))?;
    let text = String::from_utf8_lossy(&o.stdout).trim_end().to_string();
    if !o.status.success() || !text.starts_with('{') {
        return Err(format!("журнала нет ({:?}): {}", o.status.code(), short(&String::from_utf8_lossy(&o.stderr), 300)));
    }
    Ok((text, dump.map_or(0, frames)))
}

/// Итог по журналам; пара — (без окна, с окном). Повторимость без окна обязательна: иначе совпадение ничего не доказывает.
fn judge_journal(pairs: &[(String, String)]) -> Result<String, String> {
    let base = &pairs.first().ok_or("журналов нет")?.0;
    let differ = |list: Vec<&String>| (list.iter().filter(|j| **j != base).count(), list.into_iter().find(|j| *j != base).cloned());
    let (plain, p) = differ(pairs.iter().map(|x| &x.0).collect());
    let (shown, s) = differ(pairs.iter().map(|x| &x.1).collect());
    let place = |j: Option<String>| j.map_or_else(String::new, |j| first_diff(&json!(base), &json!(j)));
    match (plain, shown) {
        (0, 0) => Ok(format!("журнал событий: одинаков, пар {}", pairs.len())),
        (0, n) => Err(format!("журнал событий: ОКНО ЗАМЕТНО, {n} из {}: {}", pairs.len(), place(s))),
        (n, _) => Err(format!("журнал событий: и без окна разный, {n} из {}: {}", pairs.len(), place(p))),
    }
}

fn journal() -> Result<String, String> {
    let profile = collect::ref_profile();
    let dir = fresh("journal")?;
    let next = std::sync::atomic::AtomicUsize::new(0);
    let worker = || {
        let mut got = Vec::new();
        loop {
            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if i >= JOURNAL_PAIRS {
                return Ok(got);
            }
            let dump = dir.join(i.to_string());
            std::fs::create_dir_all(&dump).map_err(|e| format!("{}: {e}", dump.display()))?;
            let (plain, shown) = std::thread::scope(|t| {
                let plain = t.spawn(|| journal_run(&profile, None));
                let shown = journal_run(&profile, Some(&dump));
                (plain.join(), shown)
            });
            let ((plain, _), (shown, shots)) = (plain.map_err(|_| "запуск без окна упал")??, shown?);
            if shots < 2 {
                return Err(format!("журнал событий: картинок окна {shots}, съём не шёл"));
            }
            got.push((plain, shown));
        }
    };
    let runs: Vec<Result<Vec<_>, String>> = std::thread::scope(|t| {
        let all: Vec<_> = (0..JOBS).map(|_| t.spawn(worker)).collect();
        all.into_iter().map(|h| h.join().unwrap_or_else(|_| Err("проверка упала".into()))).collect()
    });
    let _ = std::fs::remove_dir_all(&dir);
    judge_journal(&runs.into_iter().collect::<Result<Vec<_>, _>>()?.concat())
}

struct Verdict {
    line: String,
    ok: bool,
    /// DOM и запросы повторялись без окна, то есть сравнение с окном что-то доказывает.
    firm: bool,
}

fn site(s: &Site) -> Result<Verdict, String> {
    let settle = std::fs::read_to_string(obs_path(s, "chrome"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|c| c["settle_ms"].as_u64())
        .unwrap_or(SETTLE_DEFAULT_MS);
    let (e, dump) = (expr(s), fresh(&s.name)?);
    let run = |show: Option<&Path>| observe_untra_show(s, &s.arch_dir(), settle, &e, show);
    let two = || {
        std::thread::scope(|t| {
            let (a, b) = (t.spawn(|| run(None)), t.spawn(|| run(None)));
            [a.join(), b.join()].into_iter().map(|r| r.map_err(|_| "запуск без окна упал".to_string())?).collect::<Result<Vec<_>, _>>()
        })
    };
    let (plain, shown) = std::thread::scope(|t| {
        let plain = t.spawn(two);
        let shown = run(Some(&dump));
        (plain.join(), shown)
    });
    let shots = frames(&dump);
    let _ = std::fs::remove_dir_all(&dump);
    let (mut plain, shown) = (plain.map_err(|_| "запуск без окна упал")??, shown?);
    let (mut seen, mut loose) = judge(&plain, &shown);
    // Случайное значение у двух запусков может и совпасть: подозрение проверяют ещё два запуска без окна, наблюдение
    // с окном остаётся тем же.
    if !seen.is_empty() {
        plain.extend(two()?);
        (seen, loose) = judge(&plain, &shown);
    }
    if let Some(o) = plain.iter().find(|o| o["loaded"] != json!(true)) {
        return Err(format!("без окна не загрузился ({}) {}", o["exit"], o["stderr"]));
    }
    if shown["loaded"] != json!(true) {
        return Err(format!("с окном не загрузился ({}) {}", shown["exit"], shown["stderr"]));
    }
    if shots < 2 {
        seen.push(format!("картинок окна {shots}: съём не шёл, сравнивать нечего {}", shown["stderr"]));
    }
    let tail = if loose.is_empty() { String::new() } else { format!("; и без окна разное: {}", short(&loose.join(" | "), 500)) };
    let line = if seen.is_empty() {
        format!("{}: одинаково, картинок окна {shots}{tail}", s.name)
    } else {
        format!("{}: ОКНО ЗАМЕТНО: {}{tail}", s.name, short(&seen.join(" | "), 600))
    };
    Ok(Verdict { line, ok: seen.is_empty(), firm: !loose.iter().any(|l| l.starts_with("dom:") || l.starts_with("count:")) })
}

pub(super) fn run(out: &mut Out, all: &[Site], names: &[String]) -> bool {
    let names: Vec<String> = if names.is_empty() { DEFAULT.map(str::to_string).to_vec() } else { names.to_vec() };
    let sites = match super::pick(all, &names) {
        Ok(s) => s,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    let (mut ok, mut firm) = (true, 0);
    let fp = std::thread::scope(|t| {
        let fp = t.spawn(|| fresh("fp").and_then(|d| {
            let r = crate::fp::show_diff(&d);
            let _ = std::fs::remove_dir_all(&d);
            r
        }));
        for group in sites.chunks(JOBS) {
            let runs: Vec<_> = group.iter().map(|s| (s, t.spawn(|| site(s)))).collect();
            for (s, h) in runs {
                match h.join().unwrap_or_else(|_| Err("проверка упала".into())) {
                    Ok(v) => {
                        ok &= v.ok;
                        firm += usize::from(v.firm);
                        out.line(v.line);
                    }
                    Err(e) => {
                        ok = false;
                        out.line(format!("{}: ОШИБКА: {e}", s.name));
                    }
                }
            }
        }
        fp.join().unwrap_or_else(|_| Err("проверка упала".into()))
    });
    match fp {
        Ok(d) if d.is_empty() => out.line("отпечаток fp.html: одинаков с окном и без"),
        Ok(d) => {
            ok = false;
            out.line(format!("отпечаток fp.html: ОКНО ЗАМЕТНО: {}", short(&d.join(", "), 600)));
        }
        Err(e) => {
            ok = false;
            out.line(format!("отпечаток fp.html: ОШИБКА: {e}"));
        }
    }
    match journal() {
        Ok(l) => out.line(l),
        Err(e) => {
            ok = false;
            out.line(e);
        }
    }
    // Хотя бы половина сайтов обязана повторяться сама по себе, иначе «одинаково» ничего не доказывает.
    if firm * 2 < sites.len() {
        ok = false;
        out.line(format!("DOM и запросы без окна повторились только у {firm} из {}: проверка не доказательна", sites.len()));
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(dom: &str, requests: u64) -> Value {
        json!({"loaded": true, "dom": dom, "requests": {"count": {"GET https://a.test/": requests}}})
    }

    #[test]
    fn difference_only_with_the_window_is_reported() {
        let (seen, loose) = compare(&[obs("<p>", 1), obs("<p>", 1)], &obs("<p>", 2));
        assert_eq!((seen.len(), loose.len()), (1, 0), "{seen:?}");
        assert!(seen[0].starts_with("count:"));
    }

    #[test]
    fn field_unstable_without_the_window_is_not_blamed_on_it() {
        let (seen, loose) = compare(&[obs("<p>1", 1), obs("<p>2", 1)], &obs("<p>3", 1));
        assert!(seen.is_empty(), "{seen:?}");
        assert!(loose.len() == 1 && loose[0].starts_with("dom:"), "{loose:?}");
    }

    fn urls(list: &[&str]) -> Value {
        let count: BTreeMap<_, _> = list.iter().map(|u| (format!("GET https://a.test/{u}"), 1)).collect();
        json!({"loaded": true, "requests": {"count": count}})
    }

    fn masked(a: &[&str], b: &[&str], shown: &[&str]) -> (usize, usize) {
        let (seen, loose) = judge(&[urls(a), urls(b)], &urls(shown));
        (seen.len(), loose.len())
    }

    #[test]
    fn random_parameter_is_masked_but_the_rest_of_the_request_is_not() {
        let (a, b) = (["c?cid=1&t=view"], ["c?cid=2&t=view"]);
        assert_eq!(masked(&a, &b, &["c?cid=3&t=view"]), (0, 0));
        assert_eq!(masked(&a, &b, &["c?cid=3&t=hidden"]), (1, 0), "стабильный параметр");
        assert_eq!(masked(&a, &b, &["c?cid=3&t=view", "c?cid=4&t=view"]), (1, 0), "лишний запрос");
        assert_eq!(masked(&a, &b, &["c?cid=3&t=view&w=1"]), (1, 0), "лишний параметр");
        let more = [urls(&["c?n=1"]), urls(&["c?n=1"]), urls(&["c?n=2"])];
        assert!(!judge(&more[..2], &urls(&["c?n=3"])).0.is_empty() && judge(&more, &urls(&["c?n=3"])).0.is_empty());
        assert_eq!(masked(&["c?t=1"], &["c?t=1"], &["c?t=2"]), (1, 0), "без случайных масок нет");
    }

    #[test]
    fn only_the_sampled_tag_manager_pings_are_left_out() {
        let with = |extra: &str| json!({"loaded": true, "requests": {"count": {"GET https://a.test/": 1, extra: 1}}});
        let plain = [with("GET https://b.test/"), with("GET https://b.test/")];
        let shown = |u: &str| {
            let mut o = with("GET https://b.test/");
            o["requests"]["count"][u] = json!(1);
            judge(&plain, &o).0.len()
        };
        assert_eq!(shown("GET https://www.googletagmanager.com/a?id=G-1&pid=5"), 0);
        assert_eq!(shown("GET https://www.googletagmanager.com/gtag/js?id=G-1"), 1);
        assert_eq!(shown("GET https://a.test/?u=1"), 1);
    }

    #[test]
    fn the_404_line_is_left_out_only_with_a_sampled_ping() {
        let o = |url: &str, log: &[&str]| json!({"loaded": true, "browser_log": log, "requests": {"count": {"GET https://a.test/": 1, url: 1}}});
        const PING: &str = "GET https://www.googletagmanager.com/a?id=G-1&pid=5";
        let same = "GET https://a.test/";
        let quiet = [o(same, &[]), o(same, &[])];
        assert_eq!(judge(&quiet, &o(PING, &[SAMPLED_LOG])).0, Vec::<String>::new());
        assert_eq!(judge(&quiet, &o(same, &[SAMPLED_LOG])).0.len(), 1);
        assert_eq!(judge(&quiet, &o(PING, &[SAMPLED_LOG, "иное"])).0.len(), 1);
        let noisy = [o(same, &[SAMPLED_LOG]), o(same, &[SAMPLED_LOG])];
        assert_eq!(judge(&noisy, &o(PING, &[SAMPLED_LOG])).0, Vec::<String>::new());
    }

    #[test]
    fn journal_must_repeat_without_the_window_and_match_with_it() {
        let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert!(judge_journal(&[pair("a", "a"), pair("a", "a")]).is_ok());
        assert!(judge_journal(&[pair("a", "a"), pair("a", "b")]).unwrap_err().contains("ОКНО ЗАМЕТНО, 1 из 2"));
        assert!(judge_journal(&[pair("a", "a"), pair("b", "a")]).unwrap_err().contains("и без окна разный, 1 из 2"));
        assert!(judge_journal(&[]).is_err());
    }

    #[test]
    fn first_diff_shows_the_place_not_the_whole_text() {
        let long = "ж".repeat(5000);
        let d = first_diff(&json!(format!("{long}а")), &json!(format!("{long}б")));
        assert!(d.chars().count() < 300 && d.contains('а') && d.contains('б'), "{d}");
    }
}
