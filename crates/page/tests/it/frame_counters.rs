//! Счёт кадров и цена съёма под `UNTRA_STAGES` (`dom/src/rendering/counts.rs`, `dom/src/screenshot/cost.rs`):
//! числа сходятся с тем, что видит страница, а журнал страницы с признаком и без него один. Признак
//! читается один раз на процесс, поэтому страница — в дочернем процессе.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};
use untra_dom::{CaptureLayout, FrameShots};
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Tainting, Url};

const CASE_VAR: &str = "UNTRA_FRAME_COUNTERS_CASE";
const WINDOWS: &str = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
/// Скрипт в конце тела держит разбор, а кадры идут: `before` — колбэков кадра до `DOMContentLoaded`.
const TOP: &str = "<!DOCTYPE html><body><p id=p>x</p><script>n = 0; before = -1; r = [];\
    addEventListener('DOMContentLoaded', () => { before = n; r.push('dcl') }); addEventListener('load', () => r.push('load'));\
    requestAnimationFrame(function f() { n++; if (before < 0) requestAnimationFrame(f) })</script><script src=/slow.js></script>";
/// Кадр в кадре: запись внешнего почти вся — внутренний, а у того много боксов. Попади запись в список,
/// внутренний вошёл бы в список дважды, и на запись не осталось бы ничего.
const OUTER: &str = "<!DOCTYPE html><body style='margin:0'><iframe src=/inner width=700 height=500></iframe>";
const INNER: &str = "<!DOCTYPE html><body><script>for (let i = 0; i < 1500; i++) {\
    const b = document.createElement('b'); b.textContent = i; b.style.background = `rgb(${i % 256} 0 0)`; document.body.append(b, ' ') }</script>";
/// Пустых кадров подряд.
const EMPTY: u32 = 4;

struct Slow;

impl ResourceLoader for Slow {
    fn start(&self, request: Request, reply: Reply) {
        let script = request.url.path() == "/slow.js";
        let (kind, body) = match request.url.path() {
            "/slow.js" => ("text/javascript", "r.push('slow')"),
            "/outer" => ("text/html; charset=utf-8", OUTER),
            "/inner" => ("text/html; charset=utf-8", INNER),
            _ => ("text/html; charset=utf-8", TOP),
        };
        let response = Response {
            status: 200,
            headers: vec![("content-type".into(), kind.into())],
            body: body.into(),
            url: request.url.clone(),
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
            nav: None,
        };
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(if script { 300 } else { 0 }));
            reply.send(Ok(response));
        });
    }
}

/// Тело дочернего процесса: шаги, метка `MARK` в stderr после каждого, журнал страницы — в stdout.
fn child() {
    let mut profile = untra_profile::load(WINDOWS).expect("пример профиля");
    profile.screen.refresh_rate = Some(60.0);
    let opts = LoadOptions { virtual_time: false, loader: Some(Arc::new(Slow)), profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let mut p = Page::load_url(Url::parse("https://a.test/").expect("URL"), opts).expect("загрузка");
    let mut step = |name: &str, src: &str| {
        let value = p.evaluate(src).expect("шаг");
        assert_eq!(p.run_until_idle(RunLimits { max_tasks: 5_000, max_time: Duration::from_secs(60) }), RunOutcome::Idle, "{name}");
        eprintln!("MARK {name}");
        value
    };
    step("load", "0");
    step("empty", &format!("k = 0; requestAnimationFrame(function f() {{ r.push('empty'); if (++k < {EMPTY}) requestAnimationFrame(f) }}); 0"));
    step("edit", "requestAnimationFrame(() => { p.style.height = '50px'; r.push('edit ' + p.offsetHeight) }); 0");
    let log = step("log", "r.join()");
    let before = step("before", "before");
    step("frames", "f = document.createElement('iframe'); f.width = 720; f.height = 520; f.src = '/outer'; document.body.append(f); 0");
    let shot = p.capture_frame_for_testing(4000, 4000, CaptureLayout::Ready, &FrameShots::default()).expect("съём");
    assert!(shot.is_some_and(|s| !s.partial), "раскладка не готова");
    println!("LOG:{log}\nBEFORE:{before}");
}

/// Журнал страницы, `before` и stderr.
fn run(stages: bool) -> (String, u32, String) {
    let mut c = Command::new(std::env::current_exe().expect("путь теста"));
    c.args(["--exact", "frame_counters::frames_are_counted_and_not_noticed", "--nocapture", "--test-threads=1"]).env(CASE_VAR, "1");
    if stages {
        c.env("UNTRA_STAGES", "1");
    } else {
        c.env_remove("UNTRA_STAGES");
    }
    let out = c.output().expect("дочерний процесс");
    let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout).to_string(), String::from_utf8_lossy(&out.stderr).to_string());
    assert!(out.status.success(), "{stdout}\n{stderr}");
    let value = |key: &str| stdout.lines().find_map(|l| l.split_once(key).map(|(_, v)| v.to_owned())).expect(key);
    (value("LOG:"), value("BEFORE:").parse().expect("число"), stderr)
}

/// Поле `<ключ>=<число>` или `<ключ>=<число>/<число>` строки.
fn field(line: &str, key: &str) -> Vec<u32> {
    let v = line.split(' ').find_map(|w| w.strip_prefix(key)?.strip_prefix('=')).unwrap_or_else(|| panic!("{key}: {line}"));
    v.split('/').map(|n| n.parse().expect("число")).collect()
}

#[test]
fn frames_are_counted_and_not_noticed() {
    if std::env::var_os(CASE_VAR).is_some() {
        return child();
    }
    let (log, before, err) = run(true);
    let (plain_log, _, plain_err) = run(false);
    assert_eq!(log, format!("slow,dcl,load,{}edit 50", "empty,".repeat(EMPTY as usize)));
    assert_eq!(plain_log, log);
    assert!(!plain_err.contains("untra-stages"), "{plain_err}");

    // Последний счёт к каждой метке.
    let mut last = None;
    let mut at = HashMap::new();
    for l in err.lines() {
        if l.starts_with("untra-stages") && l.contains(" frame page=") {
            last = Some(l);
        } else if let Some(name) = l.strip_prefix("MARK ") {
            at.insert(name, last.unwrap_or_else(|| panic!("кадров до {name} нет: {err}")));
        }
    }
    let dcl = field(at["load"], "dcl");
    assert!(before > 0 && dcl[0] >= before, "страница: {before}, счёт: {}", at["load"]);
    assert!(dcl[1] >= 1 && dcl[1] < dcl[0], "пустые кадры до DCL — не новые: {}", at["load"]);
    let after = |name: &str| field(at[name], "after");
    let (load, empty, edit) = (after("load"), after("empty"), after("edit"));
    assert!(empty[0] >= load[0] + EMPTY, "{}", at["empty"]);
    assert_eq!(empty[1], load[1], "пустой кадр картинку не меняет: {}", at["empty"]);
    assert_eq!(edit[1], empty[1] + 1, "{}", at["edit"]);
    assert_eq!(field(at["edit"], "dcl"), dcl);
    assert_eq!(field(at["edit"], "page"), [1]);

    let captures: Vec<_> = err.lines().filter(|l| l.starts_with("untra-stages") && l.contains(" capture list=")).collect();
    assert_eq!(captures.len(), 1, "{err}");
    assert!(field(captures[0], "list")[0] > 0 && field(captures[0], "record")[0] > 0, "вложенные списки — не запись и не дважды: {}", captures[0]);
}

/// Запись сайта, распакованная `unpack.py` замера: у ответа `n` файл `n.head` (метод и адрес, статус,
/// заголовки построчно) и тело `n.body`.
struct Replay {
    dir: PathBuf,
    /// По `<метод> <адрес>` и по нему же без запроса адреса — первый такой ответ.
    exact: HashMap<String, String>,
    bare: HashMap<String, String>,
}

impl Replay {
    fn open(dir: PathBuf) -> Replay {
        let (mut exact, mut bare) = (HashMap::new(), HashMap::new());
        let mut names: Vec<u32> = std::fs::read_dir(&dir)
            .expect("каталог записи")
            .filter_map(|e| e.expect("файл записи").file_name().to_str()?.strip_suffix(".head")?.parse().ok())
            .collect();
        names.sort_unstable();
        for n in names {
            let head = std::fs::read_to_string(dir.join(format!("{n}.head"))).expect("заголовки");
            let key = head.lines().next().expect("адрес");
            exact.entry(key.to_owned()).or_insert_with(|| n.to_string());
            bare.entry(key.split('?').next().expect("адрес").to_owned()).or_insert_with(|| n.to_string());
        }
        Replay { dir, exact, bare }
    }

    /// Статус, заголовки и тело; вне записи — 404.
    fn answer(&self, key: &str) -> (u16, Vec<(String, String)>, Vec<u8>) {
        let found = self.exact.get(key).or_else(|| self.bare.get(key.split('?').next().expect("адрес")));
        let Some(n) = found else { return (404, vec![("content-type".into(), "text/plain".into())], vec![]) };
        let head = std::fs::read_to_string(self.dir.join(format!("{n}.head"))).expect("заголовки");
        let mut lines = head.lines().skip(1);
        let status = lines.next().and_then(|s| s.parse().ok()).expect("статус");
        let headers = lines.filter_map(|l| l.split_once(": ")).map(|(k, v)| (k.to_ascii_lowercase(), v.to_owned())).collect();
        (status, headers, std::fs::read(self.dir.join(format!("{n}.body"))).expect("тело"))
    }
}

impl ResourceLoader for Replay {
    fn start(&self, request: Request, reply: Reply) {
        let url = request.url.clone();
        let (status, headers, body) = self.answer(&format!("{} {}", request.method, url.as_str().split('#').next().expect("адрес")));
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            reply.send(Ok(Response { status, headers, body, url, redirects: vec![], status_text: String::new(), tainting: Tainting::Basic, nav: None }));
        });
    }
}

/// Мкс списка и записи на записанном сайте: `UNTRA_STAGES=1 UNTRA_REPLAY=<каталог> UNTRA_REPLAY_URL=<адрес>`,
/// съём готовой раскладки каждые 250 мс в течение `UNTRA_REPLAY_SECS` секунд; числа — в stderr.
#[test]
#[ignore = "замер"]
fn capture_cost_on_a_recorded_site() {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("нет {name}"));
    let secs = var("UNTRA_REPLAY_SECS").parse().expect("секунды");
    let mut profile = untra_profile::load(WINDOWS).expect("пример профиля");
    profile.screen.refresh_rate = Some(60.0);
    let loader = Arc::new(Replay::open(var("UNTRA_REPLAY").into()));
    let opts = LoadOptions { virtual_time: false, loader: Some(loader), profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let mut p = Page::load_url(Url::parse(&var("UNTRA_REPLAY_URL")).expect("URL"), opts).expect("загрузка");
    let (start, shots) = (Instant::now(), FrameShots::default());
    let (mut taken, mut unready) = (0, 0);
    while start.elapsed() < Duration::from_secs(secs) {
        let next = Instant::now() + Duration::from_millis(250);
        while let Some(left) = next.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) {
            if p.run_until_idle(RunLimits { max_tasks: 1_000, max_time: left }) == RunOutcome::Idle {
                std::thread::sleep(next.saturating_duration_since(Instant::now()));
            }
        }
        match p.capture_frame_for_testing(1280, 800, CaptureLayout::Ready, &shots).expect("съём") {
            Some(_) => taken += 1,
            None => unready += 1,
        }
    }
    eprintln!("съёмов {taken}, раскладка не готова {unready}");
    assert!(taken > 0, "съёмов нет");
}
