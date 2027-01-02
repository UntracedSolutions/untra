//! untra-harness: ворота `./x <имя>`. Каждые ворота печатают не больше
//! 50 строк и возвращают 0 (зелёные) или 1.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

mod agent;
mod brands;
mod bump;
mod capture;
mod collect;
mod course;
mod docs;
mod features;
mod fp;
mod fp_holdout;
mod fpcheck;
mod fpcol;
mod geom;
mod geom_why;
mod input;
mod input_smoke;
mod integrations;
mod live;
#[cfg(test)]
mod live300;
mod net;
mod netnorm;
mod netscen;
mod netsub;
#[path = "../../crates/cli/func_names.rs"]
mod func_names;
mod order;
mod own;
mod parity;
mod perfchrome;
mod perfwin;
mod proxyleak;
mod ratchet_win;
mod resume;
mod shape;
mod show_score;
mod size;
mod sites;
mod sites_why;
mod surface;
mod tiers;
mod trap;
mod winexe;

/// Вывод ворот с пределом строк.
#[derive(Default)]
pub struct Out {
    lines: Vec<String>,
}

impl Out {
    pub fn line(&mut self, s: impl Into<String>) {
        self.lines.push(s.into());
    }
    fn print(self, limit: usize) {
        let n = self.lines.len();
        for l in self.lines.iter().take(limit) {
            println!("{l}");
        }
        if n > limit {
            println!("… скрыто строк: {}", n - limit);
        }
    }
}

pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("корень репозитория")
        .to_path_buf()
}

/// Каталог сборки: `CARGO_TARGET_DIR` (относительный — от корня), иначе `<корень>/target`.
pub fn target_dir() -> PathBuf {
    match std::env::var_os("CARGO_TARGET_DIR") {
        Some(p) if !p.is_empty() => root().join(p),
        _ => root().join("target"),
    }
}

/// Бинарь под ворота. `UNTRA_BIN` — сборка под платформу эталона, лежащая
/// вне `target/release` (например `target/linux/untra` для `./x geom`).
fn untra_bin() -> PathBuf {
    match std::env::var_os("UNTRA_BIN") {
        Some(p) if !p.is_empty() => PathBuf::from(p),
        _ => target_dir().join("release/untra"),
    }
}

fn tail(s: &str, n: usize) -> Vec<String> {
    let v: Vec<&str> = s.lines().collect();
    v[v.len().saturating_sub(n)..]
        .iter()
        .map(|l| l.to_string())
        .collect()
}

/// `untra run <page> --eval <expr>` → (stdout без перевода строки, stderr, успех).
fn run_untra(page: &Path, extra: &[&str]) -> (String, String, bool) {
    run_untra_env(page, extra, false)
}

/// `without_fonts` — без `UNTRA_FONTS_DIR` (замеры perf в условиях базы: каталог шрифтов
/// читается при старте и добавляет ~125 КБ к пустой странице).
fn run_untra_env(page: &Path, extra: &[&str], without_fonts: bool) -> (String, String, bool) {
    let mut cmd = Command::new(untra_bin());
    cmd.arg("run").arg(page).args(extra);
    if without_fonts {
        cmd.env_remove("UNTRA_FONTS_DIR");
    }
    untra_output(&mut cmd)
}

/// `untra <args>` → (stdout, stderr, успех).
fn run_untra_args(args: &[&str]) -> (String, String, bool) {
    untra_output(Command::new(untra_bin()).args(args))
}

fn untra_output(cmd: &mut Command) -> (String, String, bool) {
    match cmd.output() {
        Ok(o) => {
            let so = String::from_utf8_lossy(&o.stdout).to_string();
            let se = String::from_utf8_lossy(&o.stderr).to_string();
            (so, se, o.status.success())
        }
        Err(e) => (String::new(), format!("запуск untra: {e}"), false),
    }
}

fn slice(out: &mut Out) -> bool {
    let dir = root().join("harness/pages");
    let table = match std::fs::read_to_string(dir.join("slice.tsv")) {
        Ok(t) => t,
        Err(e) => {
            out.line(format!("нет harness/pages/slice.tsv: {e}"));
            return false;
        }
    };
    let mut ok = true;
    let mut n = 0;
    for row in table.lines().filter(|l| !l.trim().is_empty()) {
        // Третья колонка может быть пустой (ожидается пустая строка).
        let cols: Vec<&str> = row.splitn(3, '\t').collect();
        if cols.len() < 2 {
            out.line(format!("плохая строка: {row}"));
            ok = false;
            continue;
        }
        let (page, expr, expected) = (cols[0], cols[1], cols.get(2).copied().unwrap_or(""));
        n += 1;
        let (so, se, success) = run_untra(&dir.join(page), &["--eval", expr]);
        let got = so.strip_suffix('\n').unwrap_or(&so);
        if success && got == expected {
            out.line(format!("ok   {page}: {expr}"));
        } else {
            ok = false;
            out.line(format!("FAIL {page}: {expr}"));
            out.line(format!(
                "     ждали {expected:?}, получили {got:?} {}",
                se.lines().next().unwrap_or("")
            ));
        }
    }
    out.line(format!(
        "slice: {} из {n}",
        if ok {
            "все прошли"
        } else {
            "есть падения"
        }
    ));
    ok
}

// ---------- perf ----------

#[derive(Clone, Copy, Default, Debug)]
struct Stats {
    rss_peak_bytes: u64,
    /// Анонимная часть RSS; 0 — платформа не отдаёт (ADR 062).
    rss_anon_bytes: u64,
    v8_used_bytes: u64,
    v8_total_bytes: u64,
    cppgc_objects: u64,
    cppgc_bytes: u64,
}

/// Ключи `untra --stats`; все обязательны и в выводе, и в базе.
const KEYS: &[&str] = &[
    "rss_peak_bytes",
    "rss_anon_bytes",
    "v8_used_bytes",
    "v8_total_bytes",
    "cppgc_objects",
    "cppgc_bytes",
];

impl Stats {
    /// Собирает статистику из пар «ключ → значение»; `Err` — отсутствующие ключи.
    fn from_map(m: &BTreeMap<&str, u64>) -> Result<Stats, Vec<&'static str>> {
        let missing: Vec<&'static str> = KEYS
            .iter()
            .copied()
            .filter(|k| !m.contains_key(k))
            .collect();
        if !missing.is_empty() {
            return Err(missing);
        }
        Ok(Stats {
            rss_peak_bytes: m["rss_peak_bytes"],
            rss_anon_bytes: m["rss_anon_bytes"],
            v8_used_bytes: m["v8_used_bytes"],
            v8_total_bytes: m["v8_total_bytes"],
            cppgc_objects: m["cppgc_objects"],
            cppgc_bytes: m["cppgc_bytes"],
        })
    }

    fn get(&self, k: &str) -> u64 {
        match k {
            "rss_peak_bytes" => self.rss_peak_bytes,
            "rss_anon_bytes" => self.rss_anon_bytes,
            "v8_used_bytes" => self.v8_used_bytes,
            "v8_total_bytes" => self.v8_total_bytes,
            "cppgc_objects" => self.cppgc_objects,
            "cppgc_bytes" => self.cppgc_bytes,
            _ => unreachable!("неизвестный ключ {k}"),
        }
    }
}

const PERF_PAGES: &[(&str, usize)] = &[("empty", 0), ("nodes_5k", 5_000), ("nodes_100k", 100_000)];
const TARGET_MB: f64 = 60.0;
/// Запас пика RSS на файловые страницы бинаря (ADR 062): файл вытесняется из кэша перед замером, разброс ~0,5 МБ.
const RSS_FILE_NOISE: u64 = 5 * 1024 * 1024;

/// Страница примерно на `nodes` узлов DOM (документ, doctype, html, head, body + div).
fn perf_page(nodes: usize) -> String {
    let mut s = String::from("<!DOCTYPE html><html><head></head><body>");
    for _ in 0..nodes.saturating_sub(5) {
        s.push_str("<div></div>");
    }
    s.push_str("</body></html>");
    s
}

fn measure_page(dir: &Path, out: &mut Out, name: &str, nodes: usize) -> Option<Stats> {
    let p = dir.join(format!("{name}.html"));
    if let Err(e) = std::fs::write(&p, perf_page(nodes)) {
        out.line(format!("запись {name}: {e}"));
        return None;
    }
    let (so, se, ok) = run_untra_env(&p, &["--stats"], true);
    if !ok {
        out.line(format!(
            "untra упал на {name}: {}",
            se.lines().next().unwrap_or("")
        ));
        return None;
    }
    let mut m = BTreeMap::new();
    for l in so.lines() {
        let Some(kv) = l.strip_prefix("stats ") else {
            continue;
        };
        let Some((k, v)) = kv.split_once('=') else {
            continue;
        };
        match v.parse::<u64>() {
            Ok(v) => {
                m.insert(k, v);
            }
            Err(_) => {
                out.line(format!("perf: {name}: нечисловое значение {k}={v}"));
                return None;
            }
        }
    }
    match Stats::from_map(&m) {
        Ok(st) => Some(st),
        Err(missing) => {
            out.line(format!(
                "perf: {name}: untra --stats не выдал {}",
                missing.join(", ")
            ));
            None
        }
    }
}

fn perf_dir(out: &mut Out) -> Option<PathBuf> {
    let dir = target_dir().join("perf-pages");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        out.line(format!("каталог страниц: {e}"));
        return None;
    }
    Some(dir)
}

/// Вытесняет файл из кэша страниц (Linux). Файловая часть RSS зависит от того, какими кусками файл лёг в кэш
/// при записи: один и тот же бинарник давал 36 МБ на месте и 46 МБ в побайтной копии, после вытеснения — 33,2–33,6
/// в обоих (ADR 062).
fn evict_from_cache(file: &Path) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        let f = std::fs::File::open(file).map_err(|e| e.to_string())?;
        // грязные страницы не вытесняются: сначала запись на диск
        f.sync_data().map_err(|e| e.to_string())?;
        rustix::fs::fadvise(&f, 0, None, rustix::fs::Advice::DontNeed).map_err(|e| e.to_string())?;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = file;
    Ok(())
}

fn measure(out: &mut Out) -> Option<BTreeMap<String, Stats>> {
    let dir = perf_dir(out)?;
    if let Err(e) = evict_from_cache(&untra_bin()) {
        out.line(format!("perf: файл untra не вытеснен из кэша страниц, замер пика RSS невозможен: {e}"));
        return None;
    }
    let mut res = BTreeMap::new();
    for (name, nodes) in PERF_PAGES {
        let mut runs = Vec::new();
        for _ in 0..PERF_REPEATS {
            runs.push(measure_page(&dir, out, name, *nodes)?);
        }
        let peaks: Vec<u64> = runs.iter().map(|r| r.rss_peak_bytes).collect();
        let anon: Vec<u64> = runs.iter().map(|r| r.rss_anon_bytes).collect();
        out.line(format!("perf: {name}: {PERF_RUNS} {peaks:?}, анонимная часть {anon:?}"));
        res.insert(name.to_string(), combine(name, &runs)?);
    }
    Some(res)
}

/// Запусков на страницу. Пик RSS от запуска к запуску гуляет на ~1,5 МБ из-за файловых страниц
/// бинаря — берётся минимум; без анонимной части (не Linux) пик — единственный сторож памяти вне
/// куч, там первый запуск, как раньше. Анонимная часть: у пустой медиана (шумит на 1–2 страницы
/// памяти у самого порога), у остальных максимум, чтобы редкая утечка не спряталась (ADR 062).
const PERF_REPEATS: usize = 5;
/// Метка строки со всеми запусками страницы: ratchet печатает её и при зелёном исходе.
const PERF_RUNS: &str = "пик RSS по запускам";

/// Одна сводка из запусков одной страницы; остальные поля — из первого.
fn combine(name: &str, runs: &[Stats]) -> Option<Stats> {
    let mut st = *runs.first()?;
    let mut anon: Vec<u64> = runs.iter().map(|r| r.rss_anon_bytes).collect();
    if anon.iter().any(|a| *a > 0) {
        st.rss_peak_bytes = runs.iter().map(|r| r.rss_peak_bytes).min()?;
    }
    st.rss_anon_bytes = if anon.contains(&0) {
        0
    } else if name == "empty" {
        median(&mut anon)
    } else {
        anon.into_iter().max()?
    };
    Some(st)
}

fn median(v: &mut [u64]) -> u64 {
    v.sort_unstable();
    v[v.len() / 2]
}

fn mb(b: u64) -> f64 {
    b as f64 / (1024.0 * 1024.0)
}

fn table(out: &mut Out, res: &BTreeMap<String, Stats>) {
    out.line(
        "страница      пик RSS МБ  анон. МБ  V8 used КБ  V8 total КБ  cppgc КБ  объектов cppgc  цель 60 МБ",
    );
    for (name, _) in PERF_PAGES {
        let s = res[*name];
        let verdict = if mb(s.rss_peak_bytes) <= TARGET_MB {
            "в пределах"
        } else {
            "превышена"
        };
        out.line(format!(
            "{name:<12}  {:>10.1}  {:>8.1}  {:>10}  {:>11}  {:>8}  {:>14}  {verdict}",
            mb(s.rss_peak_bytes),
            mb(s.rss_anon_bytes),
            s.v8_used_bytes / 1024,
            s.v8_total_bytes / 1024,
            s.cppgc_bytes / 1024,
            s.cppgc_objects
        ));
    }
    if let (Some(a), Some(b)) = (res.get("empty"), res.get("nodes_100k")) {
        let n = 100_000.0 - 5.0;
        out.line(format!(
            "на узел (100k − пустая): RSS {:.0} Б, cppgc {:.0} Б, V8 {:.0} Б",
            (b.rss_peak_bytes as f64 - a.rss_peak_bytes as f64) / n,
            (b.cppgc_bytes as f64 - a.cppgc_bytes as f64) / n,
            (b.v8_used_bytes as f64 - a.v8_used_bytes as f64) / n
        ));
    }
}

/// База `./x perf` — своя у каждой машины-эталона (RSS и кучи зависят от ОС и аллокатора):
/// `perf/baseline.json` — macos-arm64, иначе `perf/baseline-<ос>-<арх>.json`.
fn baseline_path() -> PathBuf {
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        a => a,
    };
    match (std::env::consts::OS, arch) {
        ("macos", "arm64") => root().join("perf/baseline.json"),
        (os, arch) => root().join(format!("perf/baseline-{os}-{arch}.json")),
    }
}

fn write_baseline(res: &BTreeMap<String, Stats>) -> std::io::Result<()> {
    let mut s = String::from("{\n");
    let n = res.len();
    for (i, (name, st)) in res.iter().enumerate() {
        s.push_str(&format!(
            "  \"{name}\": {{\"rss_peak_bytes\": {}, \"rss_anon_bytes\": {}, \"v8_used_bytes\": {}, \"v8_total_bytes\": {}, \"cppgc_objects\": {}, \"cppgc_bytes\": {}}}{}\n",
            st.rss_peak_bytes,
            st.rss_anon_bytes,
            st.v8_used_bytes,
            st.v8_total_bytes,
            st.cppgc_objects,
            st.cppgc_bytes,
            if i + 1 < n { "," } else { "" }
        ));
    }
    s.push_str("}\n");
    if let Some(d) = baseline_path().parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(baseline_path(), s)
}

/// Читает baseline.json в собственном формате (одна страница на строку).
/// Отсутствующий или нечисловой ключ — ошибка, а не ноль.
fn read_baseline() -> Result<BTreeMap<String, Stats>, String> {
    let text = std::fs::read_to_string(baseline_path())
        .map_err(|e| format!("нет {} ({e}; сначала ./x perf --update-baseline на базе)", baseline_path().display()))?;
    let mut res = BTreeMap::new();
    for l in text.lines() {
        let l = l.trim();
        let Some(rest) = l.strip_prefix('"') else {
            continue;
        };
        let Some((name, body)) = rest.split_once('"') else {
            continue;
        };
        let mut m = BTreeMap::new();
        for k in KEYS {
            let key = format!("\"{k}\": ");
            let digits: Option<String> = body.find(&key).map(|i| {
                body[i + key.len()..]
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect()
            });
            if let Some(v) = digits.and_then(|d| d.parse::<u64>().ok()) {
                m.insert(*k, v);
            }
        }
        let st = Stats::from_map(&m).map_err(|missing| {
            format!("perf/baseline.json: у {name} нет {}", missing.join(", "))
        })?;
        res.insert(name.to_string(), st);
    }
    Ok(res)
}

/// Режим `./x perf [арг]`: по умолчанию только сверка с базой; запись — только `--update-baseline`.
#[derive(Debug, PartialEq)]
enum PerfMode {
    Check,
    Update,
    Chrome,
    Usage,
}

fn perf_mode(arg: Option<&str>) -> PerfMode {
    match arg {
        None => PerfMode::Check,
        Some("--update-baseline") => PerfMode::Update,
        Some("chrome") => PerfMode::Chrome,
        Some(_) => PerfMode::Usage,
    }
}

fn perf_update(out: &mut Out) -> bool {
    let Some(res) = measure(out) else {
        return false;
    };
    table(out, &res);
    match write_baseline(&res) {
        Ok(()) => out.line(format!("записано {}", baseline_path().display())),
        Err(e) => {
            out.line(format!("запись perf/baseline.json: {e}"));
            return false;
        }
    }
    true
}

/// Сверка с базой: кучи и анонимная часть RSS не хуже чем на 10 %; пик RSS — на 10 %,
/// а где есть анонимная часть — база + запас на файловые страницы + 10 % анонимной (ADR 062).
fn perf_check(out: &mut Out) -> bool {
    let base = match read_baseline() {
        Ok(b) => b,
        Err(e) => {
            out.line(format!("perf: {e}"));
            return false;
        }
    };
    let Some(now) = measure(out) else {
        return false;
    };
    let mut ok = true;
    for (name, _) in PERF_PAGES {
        let (Some(b), Some(n)) = (base.get(*name), now.get(*name)) else {
            out.line(format!("perf: нет данных для {name}"));
            ok = false;
            continue;
        };
        // ADR 062: пик RSS на Linux — в основном файловые страницы бинаря; один и тот же
        // код даёт разброс до ~5 МБ. Расход памяти сторожит анонимная часть (+10 %), а пик
        // RSS — база + шум файловых страниц (RSS_FILE_NOISE) + 10 % анонимной части.
        // На Linux нулевая анонимная часть — красное, как отсутствующий ключ.
        if cfg!(target_os = "linux") && (b.rss_anon_bytes == 0 || n.rss_anon_bytes == 0) {
            ok = false;
            out.line(format!("perf: {name}: rss_anon_bytes = 0 (база или замер)"));
            continue;
        }
        let anon = b.rss_anon_bytes > 0 && n.rss_anon_bytes > 0;
        let rss_limit = if anon {
            b.rss_peak_bytes + RSS_FILE_NOISE + b.rss_anon_bytes / 10
        } else {
            b.rss_peak_bytes + b.rss_peak_bytes / 10
        };
        if n.rss_peak_bytes > rss_limit {
            ok = false;
            out.line(format!(
                "perf: {name} RSS {} > предела {rss_limit} (база {})",
                n.rss_peak_bytes, b.rss_peak_bytes
            ));
        }
        let mut checks = vec![("V8", "v8_used_bytes"), ("cppgc", "cppgc_bytes")];
        if anon {
            checks.push(("RSS анон.", "rss_anon_bytes"));
        }
        for (what, key) in checks {
            let (bv, nv) = (b.get(key), n.get(key));
            if nv as f64 > bv as f64 * 1.10 {
                ok = false;
                out.line(format!("perf: {name} {what} {nv} > базы {bv} + 10%"));
            }
        }
    }
    if ok {
        out.line("perf: в пределах базы (кучи и анонимная часть +10%)");
    }
    ok
}

// ---------- lint ----------

fn rs_files(dir: &Path, acc: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            rs_files(&p, acc);
        } else if p.extension().is_some_and(|x| x == "rs") {
            acc.push(p);
        }
    }
}

const CONTAINERS: &[&str] = &[
    "Vec<",
    "Box<",
    "HashMap<",
    "BTreeMap<",
    "HashSet<",
    "VecDeque<",
    "Rc<",
    "Arc<",
    "RefCell<",
];

/// Места, где `Gc<` стоит внутри обобщённого контейнера.
fn gc_in_containers(text: &str) -> Vec<usize> {
    let mut hits = Vec::new();
    for c in CONTAINERS {
        let mut from = 0;
        while let Some(i) = text[from..].find(c) {
            let start = from + i;
            from = start + c.len();
            let prev = text[..start].chars().last();
            if prev.is_some_and(|p| p.is_alphanumeric() || p == '_') {
                continue;
            }
            let mut depth = 1;
            let mut end = from;
            for (j, ch) in text[from..].char_indices() {
                match ch {
                    '<' => depth += 1,
                    '>' => {
                        depth -= 1;
                        if depth == 0 {
                            end = from + j;
                            break;
                        }
                    }
                    ';' | '{' => break,
                    _ => {}
                }
            }
            let inner = &text[from..end.max(from)];
            if inner
                .split(|ch: char| !(ch.is_alphanumeric() || ch == '_' || ch == '<'))
                .any(|t| t.starts_with("Gc<"))
            {
                hits.push(text[..start].lines().count());
            }
        }
    }
    hits
}

/// `bindings.rs` именно этой сборки: каталоги `build-script-executed` из JSON-вывода cargo. Обход `target`
/// брал бы и вывод прежнего генератора — release или каталог с другим хешем.
fn generated_bindings(cargo_json: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = cargo_json
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|m| m["reason"] == "build-script-executed")
        .filter_map(|m| m["out_dir"].as_str().map(PathBuf::from))
        .filter(|d| {
            d.parent()
                .and_then(Path::file_name)
                .is_some_and(|n| n.to_string_lossy().starts_with("untra-bindings-"))
        })
        .map(|d| d.join("bindings.rs"))
        .filter(|p| p.exists())
        .collect();
    v.sort();
    v.dedup();
    v
}

#[cfg(test)]
mod generated_tests {
    #[test]
    fn only_bindings_of_this_build() {
        let t = std::env::temp_dir().join(format!("untra-lint-gen-{}", std::process::id()));
        let dir = |d: &str| t.join(d).join("out");
        let all = ["debug/build/untra-bindings-new", "debug/build/untra-bindings-old", "release/build/untra-bindings-old", "debug/build/untra-css-new"];
        for d in all {
            std::fs::create_dir_all(dir(d)).expect("каталог");
            std::fs::write(dir(d).join("bindings.rs"), "").expect("файл");
        }
        let msg = |d: &str| serde_json::json!({"reason": "build-script-executed", "out_dir": dir(d)}).to_string();
        let json = format!("{}\nне JSON\n{}\n{{\"reason\":\"build-finished\",\"success\":true}}\n", msg(all[3]), msg(all[0]));
        let got = super::generated_bindings(&json);
        let _ = std::fs::remove_dir_all(&t);
        assert_eq!(got, vec![dir(all[0]).join("bindings.rs")]);
    }
}

/// Печатает нарушения проверки или строку `ok`; возвращает, зелёная ли она.
fn report(out: &mut Out, ok_line: String, bad: Vec<String>) -> bool {
    if bad.is_empty() {
        out.line(ok_line);
        return true;
    }
    for b in bad.iter().take(10) {
        out.line(b.clone());
    }
    if bad.len() > 10 {
        out.line(format!("… ещё нарушений: {}", bad.len() - 10));
    }
    false
}

fn lint(out: &mut Out) -> bool {
    let mut ok = true;
    let r = Command::new("cargo")
        .current_dir(root())
        .args([
            "clippy",
            "--workspace",
            "--all-targets",
            "--quiet",
            "--message-format=json-render-diagnostics",
            "--",
            "-D",
            "warnings",
        ])
        .output();
    let generated = r.as_ref().map(|o| generated_bindings(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default();
    match r {
        Ok(o) if o.status.success() => out.line("clippy: без предупреждений"),
        Ok(o) => {
            ok = false;
            out.line("clippy: FAIL");
            for l in tail(&String::from_utf8_lossy(&o.stderr), 30) {
                out.line(l);
            }
        }
        Err(e) => {
            ok = false;
            out.line(format!("clippy: не запустился: {e}"));
        }
    }

    // Уровни доверия (ADR 014 п. 4): политика — harness/tiers.toml, проверки — `tiers`.
    let r = root();
    let pol = match tiers::Policy::load(&r) {
        Ok(p) => p,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    // forbid(unsafe_code) в корнях всех крейтов без unsafe-кода.
    let roots = pol.forbid_roots(&r);
    let mut missing = 0;
    for p in &roots {
        let t = std::fs::read_to_string(p).unwrap_or_default();
        if !t.contains("#![forbid(unsafe_code)]") {
            missing += 1;
            ok = false;
            out.line(format!(
                "нет #![forbid(unsafe_code)]: {}",
                p.strip_prefix(&r).unwrap_or(p).display()
            ));
        }
    }
    if missing == 0 {
        out.line(format!(
            "forbid(unsafe_code): есть во всех {} корнях крейтов без unsafe-кода",
            roots.len()
        ));
    }

    let (n, bad) = tiers::manifests_policy(&r, &pol);
    ok &= report(
        out,
        format!("(е) манифесты по harness/tiers.toml: зависимости, [lints], build.rs ({n} манифестов)"),
        bad,
    );
    let (n, bad) = tiers::outer_cargo_configs(&r);
    ok &= report(
        out,
        format!("(е) настройки Cargo выше корня и в CARGO_HOME без флагов и подмен ({n} файлов)"),
        bad,
    );
    let (n, bad) = tiers::restricted_deps(&r, &pol);
    ok &= report(
        out,
        format!("(г) закрытые пакеты только у своего уровня ({n} манифестов и Cargo.lock)"),
        bad,
    );
    let (n, bad) = tiers::level3_paths(&r, &pol);
    ok &= report(
        out,
        format!("(а) уровень 3 не называет v8, glue и закрытые крейты ({n} файлов)"),
        bad,
    );
    let (n, bad) = tiers::unsafe_tokens(&r, &pol, &generated);
    ok &= report(
        out,
        format!(
            "(б) токен unsafe только на уровне 1 ({n} файлов, из них сгенерированных {})",
            generated.len()
        ),
        bad,
    );
    let (n, bad) = tiers::proc_macros(&r, &pol);
    ok &= report(
        out,
        format!("(в) proc-macro крейты — по политике ({n} манифестов)"),
        bad,
    );
    let (n, bad) = tiers::glue_calls(&r, &pol, &generated);
    ok &= report(
        out,
        format!("(д) клей без опасных вызовов v8 ({n} файлов)"),
        bad,
    );
    if generated.is_empty() {
        ok = false;
        out.line("нет сгенерированного bindings.rs: проверки (б), (д) неполны");
    }

    // Gc внутри контейнеров вне untra-js.
    let mut files = Vec::new();
    if let Ok(rd) = std::fs::read_dir(r.join("crates")) {
        for e in rd.flatten() {
            if e.file_name() != "js" {
                rs_files(&e.path(), &mut files);
            }
        }
    }
    rs_files(&r.join("crates/js/macros"), &mut files);
    rs_files(&r.join("harness/src"), &mut files);
    files.extend(generated.iter().cloned());
    let mut bad = 0;
    for f in &files {
        let t = std::fs::read_to_string(f).unwrap_or_default();
        for line in gc_in_containers(&t) {
            bad += 1;
            ok = false;
            out.line(format!(
                "Gc в контейнере: {}:{line}",
                f.strip_prefix(&r).unwrap_or(f).display()
            ));
        }
    }
    if bad == 0 {
        out.line(format!(
            "Gc в контейнерах: нет ({} файлов, из них сгенерированных {})",
            files.len(),
            generated.len()
        ));
    }
    let (n, bad) = tiers::tree_litter(&r);
    ok &= report(out, format!("мусор в хранилище: нет ({n} файлов)"), bad);
    ok
}

// ---------- deny ----------

/// Ворота этапа 3: доля подтестов WPT, проходящих в Chrome 157, которые проходит движок
/// (≥70 % по области). Измеритель и счёт — `harness/wpt/gate.py`, эталон — `reference/wpt/`.
/// `wpt diff [каталог...]` — подтесты против итогов Chrome 157 с wpt.fyi, `harness/wpt/diff.py`.
fn wpt(out: &mut Out, args: &[String]) -> bool {
    let (script, args) = match args.split_first() {
        Some((first, rest)) if first == "diff" => ("harness/wpt/diff.py", rest),
        _ => ("harness/wpt/gate.py", args),
    };
    python(out, script, args)
}

/// Измеритель на python из `harness/`: хвосты его вывода и зелёность по коду возврата.
fn python(out: &mut Out, script: &str, args: &[String]) -> bool {
    let r = Command::new("python3")
        .current_dir(root())
        .arg(root().join(script))
        .args(args)
        .output();
    match r {
        Ok(o) => {
            for l in tail(&String::from_utf8_lossy(&o.stdout), 40) {
                out.line(l);
            }
            for l in tail(&String::from_utf8_lossy(&o.stderr), 10) {
                out.line(l);
            }
            o.status.success()
        }
        Err(e) => {
            out.line(format!("python3: {e}"));
            false
        }
    }
}

fn deny(out: &mut Out) -> bool {
    let bin = std::env::var("CARGO_HOME")
        .map(|h| PathBuf::from(h).join("bin/cargo-deny"))
        .unwrap_or_default();
    if !bin.exists() {
        out.line("cargo-deny не установлен ($CARGO_HOME/bin/cargo-deny): cargo install cargo-deny --locked");
        return false;
    }
    let r = Command::new(&bin)
        .current_dir(root())
        .args(["deny", "--log-level", "error", "check", "licenses", "bans"])
        .output();
    match r {
        Ok(o) if o.status.success() => {
            out.line("cargo deny check licenses bans: ok");
            true
        }
        Ok(o) => {
            out.line("cargo deny: FAIL");
            for l in tail(&String::from_utf8_lossy(&o.stderr), 40) {
                out.line(l);
            }
            false
        }
        Err(e) => {
            out.line(format!("cargo deny не запустился: {e}"));
            false
        }
    }
}

// ---------- profile ----------

/// `profile` — пример и корпус испорченных профилей (ADR 005);
/// `profile check <файл> [--host] [--allow-arch-mismatch]` — схема, загрузка и правила для файла.
fn profile(out: &mut Out, args: &[String]) -> bool {
    let crate_dir = root().join("crates/profile");
    match args.first().map(String::as_str) {
        None => {
            let problems = untra_profile::corpus::run(&crate_dir);
            if problems.is_empty() {
                out.line(
                    "profile: пример проходит, испорченные профили отклоняются своими правилами",
                );
                return true;
            }
            out.line("profile: КРАСНЫЕ");
            for l in problems.into_iter().take(40) {
                out.line(format!("  {l}"));
            }
            false
        }
        Some("check") => {
            let Some(file) = args.get(1) else {
                out.line("profile check <файл> [--host] [--allow-arch-mismatch]");
                return false;
            };
            let text = match std::fs::read_to_string(file) {
                Ok(t) => t,
                Err(e) => {
                    out.line(format!("{file}: {e}"));
                    return false;
                }
            };
            let host = if args.iter().any(|a| a == "--host") {
                let Some(arch) = untra_profile::rules::host_arch() else {
                    out.line("архитектура машины не поддерживается профилями");
                    return false;
                };
                Some(untra_profile::Host {
                    arch,
                    allow_arch_mismatch: args.iter().any(|a| a == "--allow-arch-mismatch"),
                })
            } else {
                None
            };
            let r = untra_profile::validate(&text, host);
            if r.violations.is_empty() {
                let hash = r.profile.map(|p| p.hash()).unwrap_or_default();
                out.line(format!("{file}: согласован (sha256 {hash})"));
                return true;
            }
            out.line(format!("{file}: нарушений {}", r.violations.len()));
            for v in r.violations.iter().take(45) {
                out.line(format!("  [{}] {}", v.rule, v.message));
            }
            false
        }
        Some("from-ref") => profile_from_ref(out, &args[1..]),
        Some(_) => {
            out.line("profile | profile check <файл> [--host] [--allow-arch-mismatch] | profile from-ref <os-arch>/chrome-<версия> -o <файл> [--fill-from <черновик>]");
            false
        }
    }
}

/// `profile from-ref <spec> -o <файл> [--fill-from <черновик>]`: профиль из эталона; без `--fill-from`
/// отсутствующие в эталоне поля схемы — ошибка, с ним — копия из черновика и список `<файл без .json>.gaps.txt`.
fn profile_from_ref(out: &mut Out, args: &[String]) -> bool {
    let opt = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1));
    let (Some(spec), Some(file)) = (args.first().filter(|a| !a.starts_with('-')), opt("-o")) else {
        out.line("profile from-ref <os-arch>/chrome-<версия> -o <файл> [--fill-from <черновик>]");
        return false;
    };
    let fill = match opt("--fill-from") {
        None => None,
        Some(f) => match std::fs::read_to_string(f).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str::<serde_json::Value>(&t).map_err(|e| e.to_string())) {
            Ok(v) => Some(v),
            Err(e) => {
                out.line(format!("{f}: {e}"));
                return false;
            }
        },
    };
    let built = untra_profile::from_ref::load_ref(&root().join("reference"), spec)
        .and_then(|r| untra_profile::from_ref::build(&r, fill.as_ref()));
    let built = match built {
        Ok(b) => b,
        Err(e) => {
            out.line(format!("from-ref: {e}"));
            return false;
        }
    };
    let text = serde_json::to_string_pretty(&built.profile).unwrap_or_default() + "\n";
    if let Err(e) = std::fs::write(file, text) {
        out.line(format!("{file}: {e}"));
        return false;
    }
    if !built.gaps.is_empty() {
        let gaps = format!("{}.gaps.txt", file.strip_suffix(".json").unwrap_or(file));
        let body = format!(
            "Поля профиля {file}, которых нет в эталоне {spec}; значения взяты из чернового профиля:\n{}\n",
            built
                .gaps
                .iter()
                .map(|g| format!("{g}  # откуда брать: {}", untra_profile::from_ref::gap_source(g)))
                .collect::<Vec<_>>()
                .join("\n")
        );
        if let Err(e) = std::fs::write(&gaps, body) {
            out.line(format!("{gaps}: {e}"));
            return false;
        }
        out.line(format!("{file}: записан; не из эталона полей: {} (список: {gaps})", built.gaps.len()));
    } else {
        out.line(format!("{file}: записан, все поля из эталона"));
    }
    true
}

// ---------- tests ----------

/// Нижняя граница числа пройденных тестов рабочего пространства: тест не может
/// исчезнуть молча. Поднимает сопровождающий при приёмке.
const TESTS_MIN: usize = 724;

/// Сумма «N passed» по строкам `test result:` вывода `cargo test`.
fn passed_in(text: &str) -> usize {
    text.lines()
        .filter(|l| l.trim_start().starts_with("test result:"))
        .filter_map(|l| {
            let head = l.split(" passed").next()?;
            head.rsplit(' ').next()?.parse::<usize>().ok()
        })
        .sum()
}

/// `cargo-nextest` на томе (как узлы и playwright в `agent.rs`); `UNTRA_NEXTEST` — другой путь.
const NEXTEST: &str = "/Volumes/Untra/tools/nextest/bin/cargo-nextest";

/// Тест-бинарник, который не годится под «процесс на тест» и идёт отдельным шагом `cargo test`:
/// один `cargo check` фикстуры на все случаи (`OnceLock`), а не по процессу на случай.
const COMPILE_FAIL_FILTER: &str = "not (package(untra-js) & binary(compile_fail))";

/// Сколько тестов прошло по строке `Summary` nextest: «Summary [ 1.2s] 4198 tests run: 4198 passed (2 slow), 0 skipped».
fn nextest_passed_in(text: &str) -> usize {
    text.lines()
        .filter(|l| l.trim_start().starts_with("Summary ["))
        .filter_map(|l| {
            let run = l.split("] ").nth(1)?.split(" run:").nth(1)?;
            run.trim().split(" passed").next()?.parse::<usize>().ok()
        })
        .sum()
}

/// Строки-падения из вывода `cargo test`/nextest.
fn failed_lines(text: &str) -> Vec<String> {
    text.lines()
        .filter(|l| {
            let t = l.trim_start();
            l.contains("FAILED")
                || l.contains("panicked")
                || l.starts_with("error")
                || ["FAIL [", "TIMEOUT [", "SIGABRT [", "SIGSEGV [", "SIGKILL [", "LEAK [", "ABORT ["]
                    .iter()
                    .any(|p| t.starts_with(p))
        })
        .map(str::to_string)
        .collect()
}

/// Запуск команды с захватом stdout+stderr: (успех, текст).
fn capture(cmd: &mut Command, what: &str) -> Result<(bool, String), String> {
    let o = cmd.current_dir(root()).output().map_err(|e| format!("{what} не запустился: {e}"))?;
    let text = format!("{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    Ok((o.status.success(), text))
}

/// Число потоков параллельного запуска: `RUST_TEST_THREADS`, иначе `CARGO_BUILD_JOBS`.
fn test_threads() -> Option<String> {
    ["RUST_TEST_THREADS", "CARGO_BUILD_JOBS"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| v.parse::<usize>().is_ok_and(|n| n > 0))
}

/// Метки строк времени: ratchet печатает их и при зелёном исходе.
const SLOW_TESTS: &str = "самые долгие тесты";
const STEP_TIMES: &str = "время шагов (со сборкой), с";

/// Самые долгие тесты из вывода nextest (`PASS [  12.3s] (1/9) пакет::файл тест`), по убыванию.
fn slowest(text: &str, limit: usize) -> Vec<String> {
    let mut v: Vec<(f64, &str)> = text
        .lines()
        .filter_map(|l| {
            let l = l.trim_start();
            let (state, rest) = l.split_once('[')?;
            if !matches!(state.trim(), "PASS" | "FAIL" | "LEAK") {
                return None;
            }
            let (t, name) = rest.split_once("s]")?;
            let name = name.trim_start();
            let name = if name.starts_with('(') { name.split_once(')')?.1.trim_start() } else { name };
            Some((t.trim().parse().ok()?, name))
        })
        .collect();
    v.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(b.1)));
    v.dedup();
    v.into_iter().take(limit).map(|(t, name)| format!("{t:.0} с {name}")).collect()
}

/// Тесты всех крейтов рабочего пространства: все проходят, и их не меньше порога.
/// Три шага: `cargo nextest run` (процесс на тест, параллельно между бинарниками; без `compile_fail`),
/// `cargo test -p untra-js --test compile_fail` (фикстура общая на все случаи) и doctests (nextest их не гоняет).
fn tests(out: &mut Out) -> bool {
    let nextest = std::env::var("UNTRA_NEXTEST").unwrap_or_else(|_| NEXTEST.into());
    if !std::path::Path::new(&nextest).is_file() {
        out.line(format!("cargo-nextest не найден: {nextest} (путь — UNTRA_NEXTEST)"));
        return false;
    }
    let mut steps: Vec<(&str, Command)> = Vec::new();
    let mut nx = Command::new(&nextest);
    nx.args(["nextest", "run", "--workspace", "--no-fail-fast", "--status-level", "pass", "--final-status-level", "fail", "-E", COMPILE_FAIL_FILTER]);
    if let Some(n) = test_threads() {
        nx.args(["--test-threads", &n]);
    }
    steps.push(("nextest", nx));
    let mut cf = Command::new("cargo");
    cf.args(["test", "-p", "untra-js", "--test", "compile_fail", "--quiet"]);
    steps.push(("compile_fail", cf));
    let mut doc = Command::new("cargo");
    doc.args(["test", "--workspace", "--doc", "--quiet"]);
    steps.push(("doctests", doc));

    let mut n = 0;
    let mut bad: Vec<String> = Vec::new();
    let mut parts: Vec<String> = Vec::new();
    let mut times: Vec<String> = Vec::new();
    for (what, mut cmd) in steps {
        let start = std::time::Instant::now();
        let (ok, text) = match capture(&mut cmd, what) {
            Ok(r) => r,
            Err(e) => {
                out.line(e);
                return false;
            }
        };
        let k = if what == "nextest" { nextest_passed_in(&text) } else { passed_in(&text) };
        times.push(format!("{what} {}", secs(start.elapsed())));
        if what == "nextest" {
            let slow = slowest(&text, 20);
            out.lines.extend(slow.chunks(4).map(|c| format!("{SLOW_TESTS}: {}", c.join("; "))));
        }
        n += k;
        parts.push(format!("{what} {k}"));
        if !ok {
            let mut f = failed_lines(&text);
            if f.is_empty() {
                f.push(format!("{what}: завершился с ошибкой"));
            }
            // в отчёт идут только строки-падения; текст паники целиком — в файле
            let log = std::path::Path::new(collect::TMP_BASE).join(format!("tests-{what}-{}.log", std::process::id()));
            f.push(match std::fs::write(&log, &text) {
                Ok(()) => format!("полный вывод {what}: {}", log.display()),
                Err(e) => format!("полный вывод {what} не записан ({}): {e}", log.display()),
            });
            bad.extend(f);
        }
    }
    out.line(format!("{STEP_TIMES}: {}", times.join(", ")));
    if n < TESTS_MIN {
        bad.push(format!("пройдено тестов {n}, порог {TESTS_MIN}: тесты исчезли"));
    }
    let hint = if n > TESTS_MIN {
        format!(" (порог {TESTS_MIN} можно поднять)")
    } else {
        String::new()
    };
    report(out, format!("tests: пройдено {n} ({}){hint}", parts.join(", ")), bad)
}

#[cfg(test)]
mod tests_summary {
    #[test]
    fn perf_runs_are_combined_per_page() {
        let run = |peak, anon, used| super::Stats {
            rss_peak_bytes: peak,
            rss_anon_bytes: anon,
            v8_used_bytes: used,
            v8_total_bytes: 2,
            cppgc_objects: 3,
            cppgc_bytes: 4,
        };
        let get = |name, runs: &[super::Stats]| {
            let s = super::combine(name, runs).unwrap();
            (s.rss_peak_bytes, s.rss_anon_bytes, s.v8_used_bytes)
        };
        let runs = [run(36, 5, 1), run(34, 9, 7), run(51, 6, 8)];
        assert_eq!(get("empty", &runs), (34, 6, 1));
        assert_eq!(get("nodes_5k", &runs), (34, 9, 1));
        // Нет анонимной части — пик первого запуска; ноль хотя бы в одном запуске не прячется.
        assert_eq!(get("empty", &[run(36, 0, 1), run(34, 0, 1)]), (36, 0, 1));
        assert_eq!(get("nodes_5k", &[run(36, 5, 1), run(34, 0, 1)]).1, 0);
        assert!(super::combine("empty", &[]).is_none());
    }

    #[test]
    fn nextest_summary_counts_passed() {
        let t = "noise\n     Summary [  12.3s] 4198 tests run: 4198 passed (2 slow), 43 skipped\n";
        assert_eq!(super::nextest_passed_in(t), 4198);
        let f = "     Summary [   1.0s] 10 tests run: 8 passed, 2 failed, 0 skipped\n";
        assert_eq!(super::nextest_passed_in(f), 8);
        assert_eq!(super::nextest_passed_in("nothing"), 0);
    }
    #[test]
    fn slowest_sorts_and_drops_repeats() {
        let t = "        PASS [   0.1s] (1/3) a b\n        PASS [  12.3s] ( 2/3) untra-x::bin t::u\n        FAIL [ 100.0s] (3/3) c d\n\
                 \x20       FAIL [ 100.0s] (3/3) c d\n        SLOW [> 60.000s] (───) c d\n     Summary [ 101.0s] 3 tests run\n";
        assert_eq!(super::slowest(t, 2), ["100 с c d", "12 с untra-x::bin t::u"]);
    }
    #[test]
    fn failed_lines_pick_nextest_failures() {
        let t = "        PASS [ 0.1s] a b\n        FAIL [   0.2s] untra-x::bin t::u\nok\n";
        assert_eq!(super::failed_lines(t).len(), 1);
    }
}

// ---------- ratchet ----------

fn self_gate(name: &str) -> (bool, String) {
    let exe = std::env::current_exe().expect("путь к себе");
    match Command::new(exe).args(name.split(' ')).output() {
        Ok(o) => {
            let s = String::from_utf8_lossy(&o.stdout).to_string();
            (o.status.success(), s)
        }
        Err(e) => (false, format!("{e}")),
    }
}

fn secs(d: std::time::Duration) -> String {
    format!("{:.1}", d.as_secs_f64())
}

fn lap(t: &mut std::time::Instant) -> String {
    let d = secs(t.elapsed());
    *t = std::time::Instant::now();
    d
}

#[cfg(test)]
mod secs_tests {
    #[test]
    fn secs_keeps_subsecond() {
        assert_eq!(super::secs(std::time::Duration::from_millis(430)), "0.4");
        assert_eq!(super::secs(std::time::Duration::from_millis(61_240)), "61.2");
    }
}

/// Метка строки зелёных ворот, которую ratchet показывает.
const WARNING: &str = "ПРЕДУПРЕЖДЕНИЕ";

/// Задана — красная фаза до `tests` кончает ratchet сразу.
const FAIL_FAST: &str = "UNTRA_RATCHET_FAIL_FAST";

/// Ворота-подпроцессы ratchet; не-perf часть фаз `heavy`/полной. Дешёвые — до `tests`.
const HEAVY_GATES: &[&str] = &[
    "slice", "own", "lint", "docs --check", "size", "deny", "profile", "tests", "net", "course", "integrations",
    "order",
];

/// Фаза ratchet (`UNTRA_RATCHET_PHASE`): полный набор, `heavy` (всё, кроме perf) или `quiet` (только perf).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Full,
    Heavy,
    Quiet,
}

impl Phase {
    fn parse(v: Option<&str>) -> Phase {
        match v {
            Some("heavy") => Phase::Heavy,
            Some("quiet") => Phase::Quiet,
            _ => Phase::Full,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Phase::Full => "полная",
            Phase::Heavy => "heavy",
            Phase::Quiet => "quiet",
        }
    }
    /// Какие этапы входят: (ворота-подпроцессы, shape/ref/блок windows, perf).
    fn includes(self) -> (bool, bool) {
        (self != Phase::Quiet, self != Phase::Heavy)
    }
}

fn phase() -> Phase {
    Phase::parse(std::env::var("UNTRA_RATCHET_PHASE").ok().as_deref())
}

fn ratchet(out: &mut Out) -> bool {
    let mut ok = true;
    let total = std::time::Instant::now();
    let mut t;
    let phase = phase();
    let (heavy, quiet) = phase.includes();
    let journal = match resume::Journal::from_env(out) {
        Ok(j) => j,
        Err(e) => {
            out.line(format!("ratchet: КРАСНЫЙ — журнал: {e}"));
            return false;
        }
    };
    for g in HEAVY_GATES.iter().filter(|_| heavy) {
        let g = *g;
        if g == "tests" && !ok && std::env::var_os(FAIL_FAST).is_some() {
            out.line("ratchet: КРАСНЫЙ — фазы до тестов красные, тесты не запускались");
            return false;
        }
        if journal.skip(out, g) {
            continue;
        }
        let start = std::time::Instant::now();
        t = start;
        let (pass, text) = self_gate(g);
        out.line(format!(
            "{g}: {} [{} с]",
            if pass {
                "зелёные"
            } else {
                "КРАСНЫЕ"
            },
            lap(&mut t)
        ));
        let (time, text): (Vec<&str>, Vec<&str>) = text.lines().partition(|l| l.contains(SLOW_TESTS) || l.contains(STEP_TIMES));
        for l in time {
            out.line(format!("  {l}"));
        }
        if !pass {
            ok = false;
            for l in tail(&text.join("\n"), 8) {
                out.line(format!("  {l}"));
            }
        } else {
            for l in text.iter().filter(|l| l.contains(WARNING)) {
                out.line(format!("  {l}"));
            }
        }
        journal.record(out, g, pass, start.elapsed().as_secs_f64());
    }
    if heavy {
    if !journal.skip(out, "shape") {
    let start = std::time::Instant::now();
    t = start;
    let mut r = Out::default();
    let pass = shape::ratchet(&mut r);
    out.line(format!(
        "shape: {} [{} с]",
        if pass {
            "не хуже порога"
        } else {
            "ХУЖЕ ПОРОГА"
        },
        lap(&mut t)
    ));
    if !pass {
        ok = false;
        for l in r.lines.into_iter().take(4) {
            out.line(format!("  {l}"));
        }
    }
    journal.record(out, "shape", pass, start.elapsed().as_secs_f64());
    }
    if !journal.skip(out, "ref") {
    let start = std::time::Instant::now();
    t = start;
    let mut r = Out::default();
    let pass = collect::ref_check(&mut r);
    out.line(format!(
        "ref: {} [{} с]",
        if pass {
            "зелёные"
        } else {
            "КРАСНЫЕ"
        },
        lap(&mut t)
    ));
    if !pass {
        ok = false;
        for l in r.lines.into_iter().take(6) {
            out.line(format!("  {l}"));
        }
    }
    journal.record(out, "ref", pass, start.elapsed().as_secs_f64());
    }
    }
    if quiet {
    t = std::time::Instant::now();
    let mut p = Out::default();
    let pass = perf_check(&mut p);
    out.line(format!(
        "perf: {} [{} с]",
        if pass {
            "зелёные"
        } else {
            "КРАСНЫЕ"
        },
        lap(&mut t)
    ));
    for l in p.lines.iter().filter(|l| l.contains(PERF_RUNS)) {
        out.line(format!("  {l}"));
    }
    if !pass {
        ok = false;
        for l in p.lines.into_iter().filter(|l| !l.contains(PERF_RUNS)).take(10) {
            out.line(format!("  {l}"));
        }
    }
    }
    // блок windows — после существующих ворот, на платформе windows-x64 (ratchet_win.rs)
    if heavy && !ratchet_win::run(out, &journal) {
        ok = false;
    }
    ok &= journal.finish(out);
    out.line(format!(
        "ratchet, фаза {}: {} за {} с{}",
        phase.name(),
        if ok { "зелёный" } else { "КРАСНЫЙ" },
        secs(total.elapsed()),
        journal.summary()
    ));
    ok
}

fn main() -> ExitCode {
    let gate = std::env::args().nth(1).unwrap_or_default();
    let mut out = Out::default();
    let ok = match gate.as_str() {
        "slice" => slice(&mut out),
        "own" => own::own(&mut out),
        "own-stress-child" => own::stress_child(&mut out),
        "perf" => match perf_mode(std::env::args().nth(2).as_deref()) {
            PerfMode::Check => perf_check(&mut out),
            PerfMode::Update => perf_update(&mut out),
            PerfMode::Chrome => match std::env::args().nth(3).as_deref() {
                Some("--windows") => perfwin::gate(&mut out, &std::env::args().skip(4).collect::<Vec<_>>()),
                _ => perfchrome::gate(&mut out),
            },
            PerfMode::Usage => {
                out.line("использование: ./x perf [--update-baseline | chrome [--windows ...]]; без аргумента — только сверка с базой");
                false
            }
        },
        "lint" => lint(&mut out),
        "tests" => tests(&mut out),
        "deny" => deny(&mut out),
        "size" => size::gate(&mut out, &std::env::args().skip(2).collect::<Vec<_>>()),
        "order" => order::gate(&mut out),
        "ratchet" => ratchet(&mut out),
        "profile" => profile(&mut out, &std::env::args().skip(2).collect::<Vec<_>>()),
        "collect" => collect::collect(&mut out, &std::env::args().skip(2).collect::<Vec<_>>()),
        "chrome" => collect::chrome_eval(&mut out, &std::env::args().skip(2).collect::<Vec<_>>()),
        "bump" => bump::gate(&mut out, &std::env::args().skip(2).collect::<Vec<_>>()),
        "ref" => collect::refcmd(&mut out, &std::env::args().skip(2).collect::<Vec<_>>()),
        "net" => net::gate(&mut out, &std::env::args().skip(2).collect::<Vec<_>>()),
        "course" => course::gate(&mut out),
        "capture" => capture::gate(&mut out, &std::env::args().skip(2).collect::<Vec<_>>()),
        "live" => live::gate(&mut out),
        "live300" => python(&mut out, "harness/live300/pass.py", &std::env::args().skip(2).collect::<Vec<_>>()),
        "proxyleak" => proxyleak::gate(&mut out, &std::env::args().skip(2).collect::<Vec<_>>()),
        "agent" => agent::gate(&mut out, &std::env::args().skip(2).collect::<Vec<_>>()),
        "fpcheck" => fpcheck::gate(&mut out, &std::env::args().skip(2).collect::<Vec<_>>()),
        "integrations" => integrations::gate(&mut out),
        "docs" => docs::gate(&mut out, &std::env::args().skip(2).collect::<Vec<_>>()),
        "shape" => shape::gate(&mut out, &std::env::args().skip(2).collect::<Vec<_>>()),
        "surface" => surface::gate(&mut out, &std::env::args().skip(2).collect::<Vec<_>>()),
        "wpt" => wpt(&mut out, &std::env::args().skip(2).collect::<Vec<_>>()),
        "geom" => geom::gate(&mut out, &std::env::args().skip(2).collect::<Vec<_>>()),
        "parity" => parity::gate(&mut out, &std::env::args().skip(2).collect::<Vec<_>>()),
        "input" => input::gate(&mut out, &std::env::args().skip(2).collect::<Vec<_>>()),
        "fp" => fp::gate(&mut out, &std::env::args().skip(2).collect::<Vec<_>>()),
        "sites" => sites::gate(&mut out, &std::env::args().skip(2).collect::<Vec<_>>()),
        "show-score" => show_score::gate(&mut out, &std::env::args().skip(2).collect::<Vec<_>>()),
        "why" => sites_why::gate(&mut out, &std::env::args().skip(2).collect::<Vec<_>>()),
        _ => {
            out.line(
                "ворота: slice own perf lint deny profile ratchet | collect ref bump | net course capture live agent fpcheck proxyleak integrations docs shape surface wpt fp geom parity input sites show-score why",
            );
            false
        }
    };
    out.print(50);
    if ok {
        ExitCode::SUCCESS
    } else if perfchrome::refused() {
        ExitCode::from(2)
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod phase_tests {
    use super::*;

    #[test]
    fn heavy_and_quiet_cover_full_set_exactly() {
        let (fh, fp) = Phase::Full.includes();
        let (hh, hp) = Phase::Heavy.includes();
        let (qh, qp) = Phase::Quiet.includes();
        assert!(fh && fp);
        assert_eq!((hh || qh, hp || qp), (fh, fp));
        assert!(!(hh && qh) && !(hp && qp), "этапы не пересекаются");
        assert_eq!(Phase::parse(Some("heavy")), Phase::Heavy);
        assert_eq!(Phase::parse(Some("quiet")), Phase::Quiet);
        assert_eq!(Phase::parse(None), Phase::Full);
    }
}

#[cfg(test)]
mod perf_mode_tests {
    use super::*;

    #[test]
    fn baseline_written_only_by_explicit_flag() {
        assert_eq!(perf_mode(None), PerfMode::Check);
        assert_eq!(perf_mode(Some("--update-baseline")), PerfMode::Update);
        assert_eq!(perf_mode(Some("chrome")), PerfMode::Chrome);
        for a in ["--help", "-h", "help", "--bogus", ""] {
            assert_eq!(perf_mode(Some(a)), PerfMode::Usage, "{a}");
        }
    }
}
