//! Измеритель `./x fpcheck` (не ворота): открывает публичные страницы самопроверки браузера профилем через
//! `untra cdp` (Playwright connectOverCDP) и эталонным Chrome for Testing (с GPU и с `--disable-gpu`), сохраняет
//! текст и снимок как есть, выбирает из текста «отметки» (общий набор маркеров) и печатает таблицу страница × клиент.
//! Одна загрузка страницы на клиента, проверки и отказы записываются, не обходятся.
//! Код 1 — только если сломан сам прогон (нет инструмента, клиент не запустился); замечания — измерение.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use untra_profile::{Profile, derive};

use crate::live::human_check;
use crate::sites::{b64_decode, expected_view};
use crate::{Out, collect, root};

const OUT_BASE: &str = "/Volumes/Untra/tmp/fpcheck";
const DEFAULT_PROFILE: &str = "crates/profile/examples/windows-x64-chrome157-nogpu.json";
/// Потолок ожидания сети на страницу и добавочная выдержка после тишины (скрипты страниц считают долго).
const CEILING: Duration = Duration::from_secs(30);
const SETTLE: Duration = Duration::from_secs(3);
/// Условия, какими их видит страница (порядок — как в `expected_view`, без Accept-Language).
const VIEW_JS: &str = r#"(async () => { const u = navigator.userAgentData; const h = u ? await u.getHighEntropyValues(['fullVersionList']) : null; const q = (l) => l ? l.map((b) => '"' + b.brand + '";v="' + b.version + '"').join(', ') : ''; return [innerWidth, innerHeight, devicePixelRatio, screen.width, screen.height, navigator.language, Intl.DateTimeFormat().resolvedOptions().timeZone, navigator.platform, navigator.userAgent, navigator.languages.join(','), q(u && u.brands), q(h && h.fullVersionList), screen.availWidth, screen.availHeight, screen.colorDepth]; })()"#;

/// Страницы самопроверки: имя файла и адрес.
const PAGES: &[(&str, &str)] = &[
    ("browserleaks-canvas", "https://browserleaks.com/canvas"),
    ("browserleaks-webgl", "https://browserleaks.com/webgl"),
    ("browserleaks-fonts", "https://browserleaks.com/fonts"),
    ("browserleaks-javascript", "https://browserleaks.com/javascript"),
    ("browserleaks-client-hints", "https://browserleaks.com/client-hints"),
    ("browserleaks-tls", "https://browserleaks.com/tls"),
    ("creepjs", "https://abrahamjuliot.github.io/creepjs/"),
    ("amiunique", "https://amiunique.org/fingerprint"),
    ("eff-cover-your-tracks", "https://coveryourtracks.eff.org/"),
    ("sannysoft", "https://bot.sannysoft.com/"),
    ("browserscan", "https://www.browserscan.net/"),
    ("pixelscan", "https://pixelscan.net/"),
];

/// Описание страницы (данные, не ветки кода): кнопка запуска проверки, если страница сама её не начинает,
/// и тексты «не готово» (страница ещё считает): до их исчезновения ждём `READY`, после — «не измерено».
struct Scenario {
    name: &'static str,
    click: Option<&'static str>,
    /// Строка результата и маркер «ещё считает»: строка текста страницы, начинающаяся с `.0`, содержит `.1` (без учёта регистра).
    pending: Option<(&'static str, &'static str)>,
}

const SCENARIOS: &[Scenario] = &[
    Scenario { name: "creepjs", click: None, pending: Some(("FP ID:", "computing")) },
    Scenario { name: "pixelscan", click: Some("Scan My Browser Now"), pending: None },
];

/// Предел ожидания готовности страницы после загрузки и запуска сканирования.
const READY: Duration = Duration::from_secs(40);

fn scenario(name: &str) -> (Option<&'static str>, Option<(&'static str, &'static str)>) {
    SCENARIOS.iter().find(|s| s.name == name).map_or((None, None), |s| (s.click, s.pending))
}

/// Выражение страницы: нажать видимую кнопку/ссылку с точным текстом (без учёта регистра); `true` — нажали.
fn click_js(text: &str) -> String {
    format!(
        "((t)=>{{const c=[...document.querySelectorAll('button,a,[role=button]')].filter(e=>e.offsetParent!==null&&(e.innerText||'').trim().toLowerCase()===t);if(!c.length)return false;c[0].click();return true}})({})",
        json!(text.to_lowercase())
    )
}

/// Выражение страницы: есть ли строка результата с маркером «не готово» (только в строке с меткой, не по всему тексту).
fn pending_js(label: &str, marker: &str) -> String {
    format!(
        "((l,m)=>(document.body?document.body.innerText:'').split('\\n').some(x=>{{const t=x.trim().toLowerCase();return t.startsWith(l)&&t.includes(m)}}))({},{})",
        json!(label.to_lowercase()),
        json!(marker.to_lowercase())
    )
}

const DRIVER_JS: &str = r#"
const { chromium } = require(process.env.PLAYWRIGHT_CORE);
const fs = require('fs');
const out = (o) => process.stdout.write(JSON.stringify(o) + '\n');
(async () => {
  const pages = JSON.parse(process.env.FP_PAGES), dir = process.env.FP_DIR;
  const b = await chromium.connectOverCDP(process.env.UNTRA_CDP_URL);
  const ctx = b.contexts()[0] || (await b.newContext());
  const p = ctx.pages()[0] || (await ctx.newPage());
  out({ ready: true });
  for (const [name, url, clickJs, pendingJs] of pages) {
    const r = { name };
    try {
      const resp = await p.goto(url, { waitUntil: 'load', timeout: 30000 });
      r.http = resp ? resp.status() : 0;
      try { await p.waitForLoadState('networkidle', { timeout: Number(process.env.FP_CEILING_MS) }); } catch (e) { r.note = 'networkidle: потолок'; }
      await new Promise((x) => setTimeout(x, Number(process.env.FP_SETTLE_MS)));
      if (clickJs) {
        r.clicked = await p.evaluate(clickJs);
        if (r.clicked) await new Promise((x) => setTimeout(x, Number(process.env.FP_SETTLE_MS)));
      }
      if (pendingJs && !(clickJs && !r.clicked)) {
        const end = Date.now() + Number(process.env.FP_READY_MS);
        while (Date.now() < end && (await p.evaluate(pendingJs))) await new Promise((x) => setTimeout(x, 1000));
        r.pending = !!(await p.evaluate(pendingJs));
      }
      fs.writeFileSync(dir + '/' + name + '.txt', await p.innerText('body'));
      await p.screenshot({ path: dir + '/' + name + '.png' });
    } catch (e) { r.err = String(e.message).split('\n')[0].slice(0, 200); }
    out(r);
  }
  // Условия читаем на одной и той же https-странице (первой в списке) после загрузки — так же, как у Chrome.
  try { if (process.env.FP_VIEW_URL) await p.goto(process.env.FP_VIEW_URL, { waitUntil: 'load', timeout: 30000 }); } catch (e) {}
  let late = null, lateErr = '';
  for (let i = 0; i < 5 && !late; i++) {
    try { await p.waitForLoadState('load', { timeout: 10000 }); } catch (e) {}
    try { late = await p.evaluate(process.env.FP_VIEW_JS); } catch (e) { lateErr = String(e.message).split('\n')[0].slice(0, 200); await new Promise((x) => setTimeout(x, 2000)); }
  }
  out({ viewLate: late, lateErr });
  try { await b.close(); } catch (e) {}
  process.exit(0);
})().catch((e) => { out({ err: 'connect: ' + String(e.message).split('\n')[0] }); process.exit(1); });
"#;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Client {
    Untra,
    ChromeGpu,
    ChromeNoGpu,
}

const CLIENTS: [Client; 3] = [Client::Untra, Client::ChromeGpu, Client::ChromeNoGpu];

impl Client {
    fn dir(self) -> &'static str {
        match self {
            Client::Untra => "untra",
            Client::ChromeGpu => "chrome-gpu",
            Client::ChromeNoGpu => "chrome-nogpu",
        }
    }
}

/// Итог одной загрузки.
#[derive(Clone, Debug, PartialEq)]
enum Cell {
    /// Страница снята; отметки (нормализованные строки).
    Ok(Vec<String>),
    /// Не учитывается: причина (HTTP-отказ, проверка, сбой загрузки).
    Skip(String),
    /// Сценарий страницы не дошёл до результата (скан не запущен, «считает» после предела). У Chrome — «не измерено»;
    /// у untra — замечание, если у Chrome тот же сценарий отработал (см. `resolve`).
    Stuck(String),
}

/// Эвристика: строка текста — «отметка», если в ней фраза или статус, какими страницы сообщают о проблеме:
/// `✗`; `inconsistent`/`mismatch` целыми словами; `bot detected`, `headless detected`, `headlesschrome`;
/// `headless` рядом со значением true/yes; `failed` как значение поля (последнее слово строки или после `:`);
/// `lie`/`lies` рядом с ненулевым счётчиком. Одиночные «шумные» слова (red, bot, lie, failed где попало) не считаются.
/// Набор общий, по тексту, а не по устройству скрипта конкретной страницы.
fn is_mark(line: &str) -> bool {
    let low = line.to_lowercase();
    if low.contains('✗') || low.contains("headlesschrome") {
        return true;
    }
    let words: Vec<&str> = low.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let has = |w: &str| words.contains(&w);
    let phrase = |a: &str, b: &str| words.windows(2).any(|p| p[0] == a && p[1] == b);
    if has("inconsistent") || has("mismatch") || phrase("bot", "detected") || phrase("headless", "detected") {
        return true;
    }
    // Одиночное «detected» (WebDriver/Automation/CDP/Proxy/Masking detected) — отметка. Гасим точечно (строки из сохранённых
    // текстов): отрицание («Flash not detected», «No automated behavior detected») и счётчик «70 properties detected»
    // (amiunique, список свойств navigator — перечень, не обнаружение).
    // Отрицание гасит только конструкцию при «detected»: «not detected», «no … detected» (до двух слов между).
    // «detected as X» — классификация значения, не обнаружение (browserleaks-client-hints: «hints that are detected as Low Entropy»).
    let negated_at = |j: usize| words[j.saturating_sub(3)..j].iter().any(|w| matches!(*w, "not" | "no" | "none" | "never" | "without"));
    let classified_at = |j: usize| words.get(j + 1) == Some(&"as");
    let plain_detected = words.iter().enumerate().any(|(j, w)| *w == "detected" && !negated_at(j) && !classified_at(j));
    let property_count = words.len() == 3 && words[0].parse::<u64>().is_ok() && words[1] == "properties";
    if plain_detected && !property_count && !has("lie") && !has("lies") {
        return true;
    }
    if words.windows(2).any(|p| p[0] == "headless" && matches!(p[1], "true" | "yes")) {
        return true;
    }
    if low.contains("(failed)") {
        return true;
    }
    if low.split(':').skip(1).any(|v| v.trim().trim_end_matches(['.', '!']) == "failed") || (low.trim_end_matches(['.', '!']).ends_with(" failed") && words.len() <= 4) {
        return true;
    }
    // Счётчик у «lie/lies»: первое число справа в пределах строки («Lies detected: 3», «lies: 0 of 3» — 0); если справа
    // числа нет — число слева («3 lies», «2 lies — no details»). «none/no» гасит строку, когда это значение поля
    // («lies: none», «Trust 95 lies: none») или слева числа нет («No lies», «Lies none»).
    let num = |w: &&str| w.parse::<u64>().ok();
    let colon_none = low
        .find("lie")
        .map(|i| low[i..].trim_start_matches(|c: char| c.is_alphabetic()).trim_start())
        .and_then(|t| t.strip_prefix([':', '=']))
        .and_then(|t| t.split(|c: char| !c.is_alphanumeric()).find(|w| !w.is_empty()))
        .is_some_and(|w| matches!(w, "none" | "no"));
    words.iter().enumerate().any(|(i, w)| {
        if !matches!(*w, "lie" | "lies") {
            return false;
        }
        let right = &words[i + 1..];
        let left = words[..i].iter().rev().find_map(num);
        match right.iter().find_map(num) {
            Some(n) => n > 0,
            None if colon_none => false,
            None if left.is_none() && right.first().is_some_and(|r| matches!(*r, "none" | "no")) => false,
            None => left.is_some_and(|n| n > 0),
        }
    })
}

pub(crate) fn marks(text: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut v = Vec::new();
    for raw in text.lines() {
        let line = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        if !line.is_empty() && is_mark(&line) {
            let short: String = line.chars().take(160).collect();
            if seen.insert(short.clone()) {
                v.push(short);
            }
        }
    }
    v
}

/// Ключ сравнения: числа — часть отпечатка и не сворачиваются; регистр не важен.
fn key(line: &str) -> String {
    line.to_lowercase()
}

/// Отметки untra, которых нет ни у одного из Chrome (по ключу сравнения).
fn ours_only(ours: &[String], chromes: &[&[String]]) -> Vec<String> {
    let theirs: BTreeSet<String> = chromes.iter().flat_map(|c| c.iter()).map(|l| key(l)).collect();
    ours.iter().filter(|l| !theirs.contains(&key(l))).cloned().collect()
}

/// Состояние загрузки по ответу и тексту: `None` — страница снята, иначе причина пропуска.
fn skip_reason(http: u64, text: &str) -> Option<String> {
    if http >= 400 {
        return Some(format!("HTTP {http}"));
    }
    if human_check(text) {
        return Some("проверка".into());
    }
    if text.trim().is_empty() {
        return Some("пустая страница".into());
    }
    None
}

struct Results {
    /// страница -> клиент -> итог
    cells: BTreeMap<&'static str, BTreeMap<Client, Cell>>,
    /// Расхождения условий untra с профилем (окно, экран, UA, client hints): замечания untra, страницы всё равно измеряются.
    conditions: BTreeMap<Client, Vec<String>>,
    /// Пояснения прогона для итога (режим эталона, признаки headless).
    notes: Vec<String>,
    /// Клиенты-эталоны, снятые в `--headless=new`: их отметки не доказывают норму Chrome.
    headless: BTreeSet<Client>,
}

/// Сводка: таблица страница × клиент и список «у нас есть, у Chrome нет».
fn summary(profile: &str, r: &Results) -> Vec<String> {
    let mut out = vec![format!("fpcheck {profile}: страница | untra | chrome-gpu | chrome-nogpu (число замечаний)")];
    let mut extra = Vec::new();
    let mut same_as_headless = Vec::new();
    let mut unverified = Vec::new();
    for (page, row) in &r.cells {
        let cell = |c: Client| match row.get(&c) {
            Some(Cell::Ok(m)) => m.len().to_string(),
            Some(Cell::Skip(why) | Cell::Stuck(why)) => format!("не измерено ({why})"),
            None => "не измерено".into(),
        };
        out.push(format!("{page}: {} / {} / {}", cell(Client::Untra), cell(Client::ChromeGpu), cell(Client::ChromeNoGpu)));
        if let Some(Cell::Ok(ours)) = row.get(&Client::Untra) {
            let marks_of = |headless: bool| -> Vec<&[String]> {
                [Client::ChromeGpu, Client::ChromeNoGpu]
                    .iter()
                    .filter(|c| r.headless.contains(c) == headless)
                    .filter_map(|c| match row.get(c) {
                        Some(Cell::Ok(m)) => Some(m.as_slice()),
                        _ => None,
                    })
                    .collect()
            };
            let (real, headless) = (marks_of(false), marks_of(true));
            if real.is_empty() && headless.is_empty() {
                // сверить не с чем: отметки untra не теряются, а идут отдельным списком
                unverified.extend(ours.iter().map(|l| format!("{page}: {l}")));
            } else {
                // Совпавшее с обычным Chrome — норма; совпавшее только с headless-эталоном остаётся замечанием untra.
                for l in ours_only(ours, &real) {
                    if ours_only(std::slice::from_ref(&l), &headless).is_empty() {
                        same_as_headless.push(format!("{page}: {l}"));
                    } else {
                        extra.push(format!("{page}: {l}"));
                    }
                }
            }
        }
    }
    for d in r.conditions.get(&Client::Untra).into_iter().flatten() {
        extra.push(format!("условия untra не равны профилю: {d}"));
    }
    let total = r.cells.len();
    let missing = |c: Client| r.cells.values().filter(|row| !matches!(row.get(&c), Some(Cell::Ok(_)))).count();
    out.push(format!(
        "не измерено (из {total} страниц): untra {}, chrome-gpu {}, chrome-nogpu {}",
        missing(Client::Untra),
        missing(Client::ChromeGpu),
        missing(Client::ChromeNoGpu)
    ));
    out.push(format!(
        "замечаний по измеренным: untra {}, chrome-gpu {}, chrome-nogpu {}",
        row_sum(r, Client::Untra),
        row_sum(r, Client::ChromeGpu),
        row_sum(r, Client::ChromeNoGpu)
    ));
    let partial = CLIENTS.iter().any(|c| missing(*c) > 0);
    out.push(format!(
        "у нас есть, у Chrome нет: {}{}",
        extra.len(),
        if partial { " (итог неполный: есть неизмеренные страницы, это не «чисто»)" } else { "" }
    ));
    out.extend(extra.into_iter().map(|l| format!("  {l}")));
    if !same_as_headless.is_empty() {
        out.push(format!("совпадает с headless-эталоном (считается замечанием untra): {}", same_as_headless.len()));
        out.extend(same_as_headless.into_iter().map(|l| format!("  {l}")));
    }
    if !unverified.is_empty() {
        out.push(format!("отметки untra без эталона (ни один Chrome страницу не измерил): {}", unverified.len()));
        out.extend(unverified.into_iter().map(|l| format!("  {l}")));
    }
    out.extend(r.notes.iter().cloned());
    out
}

fn row_sum(r: &Results, c: Client) -> usize {
    let marks: usize = r.cells.values().filter_map(|row| match row.get(&c) {
        Some(Cell::Ok(m)) => Some(m.len()),
        _ => None,
    }).sum();
    marks + r.conditions.get(&c).map_or(0, Vec::len)
}

fn today() -> String {
    Command::new("date").arg("+%F").output().ok().and_then(|o| String::from_utf8(o.stdout).ok()).map_or("undated".into(), |s| s.trim().to_string())
}

/// Снимок страницы одного клиента до разбора: код ответа, текст (None — снимок не снят), причина сбоя.
struct Shot {
    http: u64,
    err: Option<String>,
    /// Шаг сценария «запустить проверку» не выполнен (кнопка не найдена).
    not_started: bool,
    /// После предела ожидания страница всё ещё показывает «не готово» (строка результата с маркером).
    pending: bool,
}

/// Результат клиента: снимки страниц и условия, как их увидела страница (`VIEW_JS`).
struct Run {
    shots: BTreeMap<&'static str, Shot>,
    view: Value,
    /// Режим эталона и признаки headless (только Chrome).
    notes: Vec<String>,
    /// Эталон Chrome шёл в `--headless=new`: его отметки не доказывают, что у настоящего Chrome так же.
    headless: bool,
}

/// Расхождения условий клиента с профилем (UA, окно, языки, таймзона…): без подмены, строкой для вывода.
fn view_diff(view: &Value, p: &Profile) -> Vec<String> {
    let major = derive::chrome_major(&p.meta.chrome_version).unwrap_or(0);
    let brand = p.meta.browser.brand.as_deref();
    let sc = &p.screen;
    let extra = [
        ("userAgentData.brands", json!(derive::sec_ch_ua(major, brand))),
        ("userAgentData.fullVersionList", json!(derive::sec_ch_ua_full_version_list(major, brand, &p.meta.chrome_version))),
        ("availWidth", json!(sc.avail_width)),
        ("availHeight", json!(sc.avail_height)),
        ("colorDepth", json!(sc.color_depth)),
    ];
    expected_view(p)
        .into_iter()
        .filter(|(n, _)| *n != "Accept-Language")
        .chain(extra)
        .enumerate()
        .filter_map(|(i, (name, want))| {
            let got = &view[i];
            let same = match (want.as_f64(), got.as_f64()) {
                (Some(a), Some(b)) => a == b,
                _ => want == *got,
            };
            (!same).then(|| format!("{name}: {got} вместо {want}"))
        })
        .collect()
}

/// Обрыв по времени (`page.goto: Timeout …`, «timed out») — «не измерено (таймаут)», а не сбой.
fn is_timeout(err: &str) -> bool {
    let e = err.to_lowercase();
    e.contains("timeout") || e.contains("timed out")
}

fn cell_of(dir: &Path, name: &str, shot: &Shot) -> Cell {
    if let Some(e) = &shot.err {
        return Cell::Stuck(if is_timeout(e) { "таймаут".into() } else { format!("сбой: {e}") });
    }
    let text = std::fs::read_to_string(dir.join(format!("{name}.txt"))).unwrap_or_default();
    if let Some(why) = skip_reason(shot.http, &text) {
        return Cell::Skip(why);
    }
    if shot.not_started {
        return Cell::Stuck("скан не запущен: кнопка не найдена".into());
    }
    if shot.pending {
        let m = scenario(name).1.map_or("", |(_, m)| m);
        return Cell::Stuck(format!("не готова: «{m}» после {} с ожидания", READY.as_secs()));
    }
    Cell::Ok(marks(&text))
}

/// Страница у Chrome снята, а у untra нет (сценарий, ошибка, таймаут, HTTP, проверка, падение клиента) — замечание untra.
/// «Не измерено» у untra — только когда страница не снята и у всех Chrome. У Chrome незавершённое — всегда «не измерено».
fn resolve(r: &mut Results) {
    for row in r.cells.values_mut() {
        let chrome_ok = [Client::ChromeGpu, Client::ChromeNoGpu].iter().any(|c| matches!(row.get(c), Some(Cell::Ok(_))));
        for (c, cell) in row.iter_mut() {
            if let Cell::Skip(why) | Cell::Stuck(why) = cell {
                *cell = if *c == Client::Untra && chrome_ok { Cell::Ok(vec![format!("не снято у untra, у Chrome снято: {why}")]) } else { Cell::Skip(why.clone()) };
            }
        }
    }
}

fn run_untra(p: &Path, pages: &[(&'static str, &'static str)], dir: &Path) -> Result<Run, String> {
    let port = TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map_err(|e| e.to_string())?.port();
    let mut server = Command::new(crate::untra_bin())
        .arg("cdp")
        .args(["--profile", &p.display().to_string(), "--port", &port.to_string()])
        .env_remove("UNTRA_PROFILE")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("запуск untra cdp: {e}"))?;
    let res = untra_session(port, pages, dir);
    let _ = server.kill();
    let _ = server.wait();
    res
}

fn untra_session(port: u16, pages: &[(&'static str, &'static str)], dir: &Path) -> Result<Run, String> {
    let end = Instant::now() + Duration::from_secs(30);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        if Instant::now() > end {
            return Err("untra cdp не открыл порт за 30 с".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let node = std::env::var("UNTRA_NODE").unwrap_or_else(|_| crate::agent::NODE.into());
    let pw = std::env::var("PLAYWRIGHT_CORE").unwrap_or_else(|_| crate::agent::PLAYWRIGHT.into());
    let drv = dir.join("driver.js");
    std::fs::write(&drv, DRIVER_JS).map_err(|e| e.to_string())?;
    let list: Vec<Value> = pages
        .iter()
        .map(|(n, u)| {
            let (click, pending) = scenario(n);
            json!([n, u, click.map(click_js), pending.map(|(l, m)| pending_js(l, m))])
        })
        .collect();
    let mut child = Command::new(node)
        .arg(&drv)
        .env("PLAYWRIGHT_CORE", pw)
        .env("UNTRA_CDP_URL", format!("http://127.0.0.1:{port}"))
        .env("FP_PAGES", json!(list).to_string())
        .env("FP_DIR", dir)
        .env("FP_VIEW_JS", VIEW_JS)
        .env("FP_VIEW_URL", pages.first().map_or("", |(_, u)| *u))
        .env("FP_CEILING_MS", CEILING.as_millis().to_string())
        .env("FP_SETTLE_MS", SETTLE.as_millis().to_string())
        .env("FP_READY_MS", READY.as_millis().to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("запуск node: {e}"))?;
    let rd = BufReader::new(child.stdout.take().ok_or("нет stdout драйвера")?);
    let mut shots = BTreeMap::new();
    let mut view = Value::Null;
    for l in rd.lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<Value>(&l) else { continue };
        if v.get("viewLate").is_some() {
            view = v["viewLate"].clone();
            if let Some(e) = v["lateErr"].as_str().filter(|e| !e.is_empty()) {
                let _ = std::fs::write(dir.join("view-error.txt"), e);
            }
        }
        if let Some(e) = v["err"].as_str().filter(|_| v["name"].is_null()) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e.to_string());
        }
        if let Some(n) = v["name"].as_str().and_then(|n| pages.iter().find(|(p, _)| *p == n)) {
            shots.insert(n.0, Shot { http: v["http"].as_u64().unwrap_or(0), err: v["err"].as_str().map(str::to_string), not_started: v["clicked"] == json!(false), pending: v["pending"] == json!(true) });
        }
    }
    let _ = child.wait();
    Ok(Run { shots, view, notes: Vec::new(), headless: false })
}

/// Chrome-эталон: условия профиля — ключами и окружением процесса: окно — `--window-size`/`--window-position`,
/// языки — `--lang` и `--accept-lang`, таймзона — `TZ` процесса. UA с `userAgentMetadata` и экран профиля
/// (`Emulation.setUserAgentOverride`, `Emulation.addScreen`) ставятся в `run_chrome` одинаково в обоих режимах.
/// Сначала с окном (без `--headless`); если окно из WSL не открылось — `--headless=new` (запись в `modes`).
fn chrome_flags_native(p: &Profile, gpu: bool, headless: bool, frame: (i64, i64)) -> Vec<String> {
    let mut v = vec![
        format!("--window-size={},{}", p.screen.window.inner_width as i64 + frame.0, p.screen.window.inner_height as i64 + frame.1),
        "--window-position=0,0".to_string(),
        format!("--lang={}", derive::navigator_language(p)),
        format!("--accept-lang={}", p.locale.languages.join(",")),
        "--disable-background-networking".to_string(),
        "--disable-component-update".to_string(),
    ];
    if headless {
        v.push("--headless=new".into());
    }
    if !gpu {
        v.push("--disable-gpu".into());
    }
    v
}

/// `--window-size` задаёт внешний размер окна, а профиль — внутренний (viewport): пробуем довести окно до inner
/// профиля через `Browser.setWindowBounds` с поправкой на рамку (без Emulation). `true` — inner сошёлся с профилем.
/// Не сошёлся (окно без менеджера окон не меняет размер) — вызывающий уходит в `--headless=new`, где inner = window-size.
fn fit_window(ch: &mut collect::Chrome, sid: &str, target: &str, p: &Profile) -> bool {
    let (want_w, want_h) = (p.screen.window.inner_width as i64, p.screen.window.inner_height as i64);
    let inner = |ch: &mut collect::Chrome| -> Option<(i64, i64)> {
        let v = ch.call("Runtime.evaluate", json!({"expression": "[innerWidth, innerHeight]", "returnByValue": true}), Some(sid), 20).ok()?;
        let a = v["result"]["value"].as_array()?;
        Some((a.first()?.as_f64()? as i64, a.get(1)?.as_f64()? as i64))
    };
    for _ in 0..2 {
        let Some((w, h)) = inner(ch) else { return false };
        if (w, h) == (want_w, want_h) {
            return true;
        }
        let Ok(win) = ch.call("Browser.getWindowForTarget", json!({"targetId": target}), None, 20) else { return false };
        let (Some(id), Some(bw), Some(bh)) = (win["windowId"].as_i64(), win["bounds"]["width"].as_i64(), win["bounds"]["height"].as_i64()) else { return false };
        let b = json!({"windowState": "normal", "width": bw + want_w - w, "height": bh + want_h - h});
        if ch.call("Browser.setWindowBounds", json!({"windowId": id, "bounds": b}), None, 20).is_err() {
            return false;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    inner(ch) == Some((want_w, want_h))
}

/// ((innerWidth, innerHeight), (outerWidth, outerHeight)) страницы.
fn window_sizes(ch: &mut collect::Chrome, sid: &str) -> Option<((i64, i64), (i64, i64))> {
    let v = ch.call("Runtime.evaluate", json!({"expression": "[innerWidth, innerHeight, outerWidth, outerHeight]", "returnByValue": true}), Some(sid), 20).ok()?;
    let a: Vec<i64> = v["result"]["value"].as_array()?.iter().filter_map(|x| x.as_f64().map(|f| f as i64)).collect();
    (a.len() == 4).then(|| ((a[0], a[1]), (a[2], a[3])))
}

/// `sites::ua_override`; `fullVersionList` — из `derive`, как и там.
fn chrome_ua_override(p: &Profile) -> Value {
    let mut v = crate::sites::ua_override(p);
    let major = derive::chrome_major(&p.meta.chrome_version).unwrap_or(0);
    let list = derive::sec_ch_ua_full_version_list(major, p.meta.browser.brand.as_deref(), &p.meta.chrome_version);
    v["userAgentMetadata"]["fullVersionList"] = json!(parse_brand_list(&list));
    v
}

/// `"Brand";v="1.2", …` -> `[{brand, version}]`.
pub(crate) fn parse_brand_list(s: &str) -> Vec<Value> {
    s.split(", ")
        .filter_map(|i| i.split_once("\";v=\""))
        .map(|(b, v)| json!({"brand": b.trim_start_matches('"'), "version": v.trim_end_matches('"')}))
        .collect()
}

/// Признаки headless, видимые детекторам, одной строкой (значения как есть; за норму не принимаются).
const HEADLESS_SIGNS_JS: &str = r#"[navigator.webdriver, navigator.plugins.length, navigator.mimeTypes.length, navigator.languages.length, innerWidth + 'x' + innerHeight + ' outer ' + outerWidth + 'x' + outerHeight, typeof window.chrome, Notification.permission, matchMedia('(hover: hover)').matches, screen.width + 'x' + screen.height + ' avail ' + screen.availWidth + 'x' + screen.availHeight].join(' | ')"#;

/// Аргументы `Emulation.addScreen` из профиля: физические пиксели (DIP × DPR).
fn screen_args(p: &Profile) -> serde_json::Value {
    let s = &p.screen;
    // addScreen принимает физические пиксели (headless SetDisplayGeometry делит на DPR), профиль — в DIP
    let px = |v: f64| (v * s.device_pixel_ratio).round() as i64;
    let (w, h) = (s.width as i64, s.height as i64);
    let (bottom, right) = ((h - s.avail_top as i64 - s.avail_height as i64) as f64, (w - s.avail_left as i64 - s.avail_width as i64) as f64);
    let insets = json!({"top": px(s.avail_top as f64), "left": px(s.avail_left as f64), "bottom": px(bottom), "right": px(right)});
    json!({"left": 0, "top": 0, "width": px(w as f64), "height": px(h as f64), "workAreaInsets": insets, "devicePixelRatio": s.device_pixel_ratio, "colorDepth": s.color_depth, "label": "profile"})
}

/// Экран эталона из профиля: `Emulation.addScreen` (размеры, `workAreaInsets` из avail*, colorDepth, DPR)
/// и `setPrimaryScreen` — Chrome на Linux не может дать панель задач Windows. Ответ: строка для условий эталона.
fn add_profile_screen(ch: &mut collect::Chrome, sid: &str, p: &Profile) -> Result<String, String> {
    let s = &p.screen;
    let (w, h) = (s.width, s.height);
    let args = screen_args(p);
    let added = ch.call("Emulation.addScreen", args.clone(), Some(sid), 20).or_else(|_| ch.call("Emulation.addScreen", args, None, 20)).map_err(|e| format!("Emulation.addScreen: {e}"))?;
    let id = added["screenInfo"]["id"].as_str().ok_or("addScreen: нет id экрана")?.to_string();
    ch.call("Emulation.setPrimaryScreen", json!({"screenId": id}), Some(sid), 20).or_else(|_| ch.call("Emulation.setPrimaryScreen", json!({"screenId": id}), None, 20)).map_err(|e| format!("Emulation.setPrimaryScreen: {e}"))?;
    let infos = ch.call("Emulation.getScreenInfos", json!({}), Some(sid), 20).or_else(|_| ch.call("Emulation.getScreenInfos", json!({}), None, 20)).map_err(|e| format!("Emulation.getScreenInfos: {e}"))?;
    // Профиль — один экран: страница живёт на исходном экране headless, поэтому остальные убираем (isExtended=false, как у одного монитора).
    for old in infos["screenInfos"].as_array().into_iter().flatten().filter_map(|i| i["id"].as_str()).filter(|i| *i != id) {
        ch.call("Emulation.removeScreen", json!({"screenId": old}), Some(sid), 20).or_else(|_| ch.call("Emulation.removeScreen", json!({"screenId": old}), None, 20)).map_err(|e| format!("Emulation.removeScreen: {e}"))?;
    }
    Ok(format!("экран эталона — Emulation.addScreen из профиля, единственный и основной: {w}x{h}, avail {}x{}, colorDepth {}, DPR {}", s.avail_width, s.avail_height, s.color_depth, s.device_pixel_ratio))
}

fn run_chrome(p: &Profile, gpu: bool, pages: &[(&'static str, &'static str)], dir: &Path, out: &mut Out) -> Result<Run, String> {
    let c = collect::cfg()?;
    let bin = collect::chrome_bin_for(&c, true)?;
    let tz = [("TZ", p.locale.timezone.as_str())];
    let start = |headless: bool, frame: (i64, i64)| -> Result<collect::Chrome, String> {
        let flags = chrome_flags_native(p, gpu, headless, frame);
        let refs: Vec<&str> = flags.iter().map(String::as_str).collect();
        let mut ch = collect::Chrome::start_args_env(&bin, &refs, true, &tz)?;
        ch.keep_events = true;
        ch.call("Browser.getVersion", json!({}), None, 120)?;
        Ok(ch)
    };
    let open = |headless: bool, frame: (i64, i64)| -> Result<(collect::Chrome, String, String), String> {
        let mut ch = start(headless, frame)?;
        let mut target = None;
        for _ in 0..40 {
            let t = ch.call("Target.getTargets", json!({}), None, 30)?;
            target = t["targetInfos"].as_array().and_then(|a| a.iter().find(|i| i["type"] == "page")).and_then(|i| i["targetId"].as_str().map(str::to_string));
            if target.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        let target = target.ok_or("нет страницы about:blank")?;
        let a = ch.call("Target.attachToTarget", json!({"targetId": target, "flatten": true}), None, 30)?;
        let sid = a["sessionId"].as_str().ok_or("нет sessionId")?.to_string();
        for m in ["Network.enable", "Page.enable", "Runtime.enable"] {
            ch.call(m, json!({}), Some(&sid), 20)?;
        }
        // Одинаковые условия у всех Chrome-эталонов (с окном и headless): UA и userAgentMetadata профиля, как в sites.
        ch.call("Emulation.setUserAgentOverride", chrome_ua_override(p), Some(&sid), 10)?;
        Ok((ch, sid, target))
    };
    let headed = match open(false, (0, 0)) {
        Ok((mut ch, sid, target)) => {
            if fit_window(&mut ch, &sid, &target, p) {
                Some((ch, sid))
            } else {
                out.line("fpcheck: inner окна Chrome не сошёлся с профилем, запуск --headless=new".to_string());
                None
            }
        }
        Err(e) => {
            out.line(format!("fpcheck: окно Chrome не открылось ({}), запуск --headless=new", e.chars().take(80).collect::<String>()));
            None
        }
    };
    let (mut ch, sid, mode) = match headed {
        Some((ch, sid)) => (ch, sid, "с окном"),
        None => {
            // В headless=new `--window-size` — внешний размер: рамку (outer - inner) берём у самого Chrome и прибавляем.
            let (mut ch, mut sid, _) = open(true, (0, 0))?;
            let (inner, outer) = window_sizes(&mut ch, &sid).unwrap_or(((0, 0), (0, 0)));
            let frame = (outer.0 - inner.0, outer.1 - inner.1);
            if frame != (0, 0) {
                drop(ch);
                (ch, sid, _) = open(true, frame)?;
            }
            (ch, sid, "headless=new")
        }
    };
    let _ = std::fs::write(dir.join("mode.txt"), mode);
    let mut notes = vec![format!("эталон Chrome ({}): режим {mode}; UA и userAgentMetadata профиля через Emulation.setUserAgentOverride", if gpu { "gpu" } else { "nogpu" })];
    let headless = mode == "headless=new";
    notes.push(add_profile_screen(&mut ch, &sid, p).unwrap_or_else(|e| format!("экран эталона не добавлен ({e}): условия screen/avail смотри ниже")));
    if headless {
        let signs = ch.call("Runtime.evaluate", json!({"expression": HEADLESS_SIGNS_JS, "returnByValue": true}), Some(&sid), 20).ok().and_then(|v| v["result"]["value"].as_str().map(str::to_string)).unwrap_or_else(|| "не прочитаны".into());
        let _ = std::fs::write(dir.join("headless-signs.txt"), &signs);
        notes.push(format!("  признаки headless, видимые детекторам (webdriver | plugins | mimeTypes | languages | окно | window.chrome | Notification | hover | экран), за норму не принимаются: {signs}"));
    }
    let mut shots = BTreeMap::new();
    for (name, url) in pages {
        shots.insert(*name, chrome_page(&mut ch, &sid, name, url, dir));
    }
    // Условия читаем на той же https-странице (первой в списке) после загрузки, что и у untra (на about:blank `userAgentData` пуст).
    // Ждём `load`, затем до 5 попыток с паузой 2 с — как у untra.
    if let Some((_, u)) = pages.first() {
        ch.events.clear();
        let _ = ch.call("Page.navigate", json!({"url": u}), Some(&sid), 30);
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(30) && !ch.events.iter().any(|e| e["method"] == "Page.loadEventFired") {
            ch.pump(Duration::from_millis(250));
        }
    }
    let mut view = Value::Null;
    for _ in 0..5 {
        if let Ok(v) = ch.call("Runtime.evaluate", json!({"expression": VIEW_JS, "returnByValue": true, "awaitPromise": true}), Some(&sid), 20) {
            view = v["result"]["value"].clone();
            if !view.is_null() {
                break;
            }
        }
        ch.pump(Duration::from_secs(2));
    }
    Ok(Run { shots, view, notes, headless })
}

fn chrome_page(ch: &mut collect::Chrome, sid: &str, name: &str, url: &str, dir: &Path) -> Shot {
    let go = |ch: &mut collect::Chrome| -> Result<(u64, bool, bool), String> {
        ch.events.clear();
        ch.call("Page.navigate", json!({"url": url}), Some(sid), 30)?;
        let start = Instant::now();
        let (mut loaded, mut quiet) = (false, 0);
        while start.elapsed() < CEILING {
            let before = ch.events.iter().filter(|e| is_net(e)).count();
            ch.pump(Duration::from_millis(500));
            let now = ch.events.iter().filter(|e| is_net(e)).count();
            loaded |= ch.events.iter().any(|e| e["method"] == "Page.loadEventFired");
            quiet = if now == before { quiet + 1 } else { 0 };
            if loaded && quiet >= 2 {
                break;
            }
        }
        ch.pump(SETTLE);
        let http = ch
            .events
            .iter()
            .find(|e| e["method"] == "Network.responseReceived" && e["params"]["type"] == "Document")
            .and_then(|e| e["params"]["response"]["status"].as_u64())
            .unwrap_or(0);
        let (click, pending) = scenario(name);
        let eval = |ch: &mut collect::Chrome, js: &str| -> Result<bool, String> {
            Ok(ch.call("Runtime.evaluate", json!({"expression": js, "returnByValue": true}), Some(sid), 30)?["result"]["value"] == json!(true))
        };
        let mut not_started = false;
        if let Some(c) = click {
            if eval(ch, &click_js(c))? {
                ch.pump(SETTLE);
            } else {
                not_started = true;
            }
        }
        let mut still = false;
        if let Some((l, m)) = pending.filter(|_| !not_started) {
            let start = Instant::now();
            while start.elapsed() < READY && eval(ch, &pending_js(l, m))? {
                ch.pump(Duration::from_secs(1));
            }
            still = eval(ch, &pending_js(l, m))?;
        }
        let t = ch.call("Runtime.evaluate", json!({"expression": "document.body ? document.body.innerText : ''", "returnByValue": true}), Some(sid), 30)?;
        std::fs::write(dir.join(format!("{name}.txt")), t["result"]["value"].as_str().unwrap_or("")).map_err(|e| e.to_string())?;
        let s = ch.call("Page.captureScreenshot", json!({"format": "png"}), Some(sid), 60)?;
        std::fs::write(dir.join(format!("{name}.png")), b64_decode(s["data"].as_str().unwrap_or(""))).map_err(|e| e.to_string())?;
        Ok((http, not_started, still))
    };
    match go(ch) {
        Ok((http, not_started, pending)) => Shot { http, err: None, not_started, pending },
        Err(e) => Shot { http: 0, err: Some(e.chars().take(200).collect()), not_started: false, pending: false },
    }
}

fn is_net(e: &Value) -> bool {
    e["method"].as_str().is_some_and(|m| m.starts_with("Network."))
}

fn profile_arg(args: &[String]) -> Result<Vec<PathBuf>, String> {
    let mut v = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--profile" => {
                for f in it.by_ref() {
                    if f.starts_with("--") {
                        return Err(format!("неизвестный аргумент {f}"));
                    }
                    v.push(PathBuf::from(f));
                }
            }
            f if !f.starts_with("--") && !v.is_empty() => v.push(PathBuf::from(f)),
            o => return Err(format!("неизвестный аргумент {o}; ожидается --profile <файл>...")),
        }
    }
    if v.is_empty() {
        v.push(root().join(DEFAULT_PROFILE));
    }
    Ok(v)
}

/// Страницы из `todo`, которых клиент не снял. Ни одного снимка при непустом `todo` — драйвер не работал.
fn unshot(todo: &[(&'static str, &'static str)], shots: &BTreeMap<&'static str, Shot>) -> Result<Vec<&'static str>, String> {
    if !todo.is_empty() && shots.is_empty() {
        return Err("драйвер не выдал ни одного снимка".into());
    }
    Ok(todo.iter().map(|(n, _)| *n).filter(|n| !shots.contains_key(n)).collect())
}

/// Прогон одного профиля; `Ok(true)` — какой-то клиент упал (прогон сломан, таблица всё равно печатается).
fn measure(out: &mut Out, file: &Path, date: &str) -> Result<bool, String> {
    let text = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let p = untra_profile::load(&text).map_err(|e| format!("{}: {e}", file.display()))?;
    let pname = file.file_stem().map_or("profile".into(), |s| s.to_string_lossy().to_string());
    let base = Path::new(OUT_BASE).join(date).join(&pname);
    let todo: Vec<(&'static str, &'static str)> = PAGES.to_vec();
    let mut r = Results { cells: PAGES.iter().map(|(n, _)| (*n, BTreeMap::new())).collect(), conditions: BTreeMap::new(), notes: Vec::new(), headless: BTreeSet::new() };
    let mut crashed = false;
    for c in CLIENTS {
        let dir = base.join(c.dir());
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let run = match c {
            Client::Untra => run_untra(file, &todo, &dir),
            Client::ChromeGpu => run_chrome(&p, true, &todo, &dir, out),
            Client::ChromeNoGpu => run_chrome(&p, false, &todo, &dir, out),
        };
        let run = match run {
            Ok(run) if !run.shots.is_empty() && run.shots.values().all(|s| s.err.is_some()) => Err("ни одна страница не загрузилась".to_string()),
            Ok(run) => unshot(&todo, &run.shots).map(|missing| (run, missing)),
            Err(e) => Err(e),
        };
        let run = match run {
            Ok((run, missing)) => {
                // драйвер оборвался посреди прогона: неснятые страницы — сбой клиента, а не «не измерено»
                if !missing.is_empty() {
                    out.line(format!("клиент упал: {}: нет снимков {}", c.dir(), missing.join(", ")));
                    crashed = true;
                    for n in &missing {
                        r.cells.get_mut(n).map(|row| row.insert(c, Cell::Skip("клиент упал: снимка нет".into())));
                    }
                }
                run
            }
            Err(e) => {
                out.line(format!("клиент упал: {}: {e}", c.dir()));
                crashed = true;
                for n in &todo {
                    r.cells.get_mut(n.0).map(|row| row.insert(c, Cell::Skip("клиент упал".into())));
                }
                continue;
            }
        };
        let diff = view_diff(&run.view, &p);
        r.notes.extend(run.notes.iter().cloned());
        if run.headless {
            r.headless.insert(c);
        }
        if !diff.is_empty() {
            out.line(format!("условия не равны: {}: {}", c.dir(), diff.join("; ")));
            let _ = std::fs::write(dir.join("conditions.txt"), diff.join("\n"));
        }
        // Условия untra не равны профилю — замечание untra, страницы измеряются. Условия Chrome не равны — эталон негоден.
        let chrome_bad = c != Client::Untra && !diff.is_empty();
        if c == Client::Untra && !diff.is_empty() {
            r.conditions.insert(c, diff.clone());
        }
        for (n, sh) in &run.shots {
            let cell = if chrome_bad { Cell::Skip(format!("условия: {}", diff.iter().map(|d| d.split(':').next().unwrap_or("")).collect::<Vec<_>>().join(", "))) } else { cell_of(&dir, n, sh) };
            if let Cell::Skip(why) | Cell::Stuck(why) = &cell {
                let _ = std::fs::write(dir.join(format!("{n}.status")), why);
            }
            r.cells.get_mut(n).map(|row| row.insert(c, cell));
        }
    }
    resolve(&mut r);
    let lines = summary(&pname, &r);
    let _ = std::fs::write(base.join("summary.txt"), lines.join("\n") + "\n");
    for l in lines {
        out.line(l);
    }
    Ok(crashed)
}

pub fn gate(out: &mut Out, args: &[String]) -> bool {
    let profiles = match profile_arg(args) {
        Ok(p) => p,
        Err(e) => {
            out.line(format!("fpcheck: {e}"));
            return false;
        }
    };
    let bin = crate::untra_bin();
    for (what, p) in [("untra", bin.display().to_string()), ("node", std::env::var("UNTRA_NODE").unwrap_or_else(|_| crate::agent::NODE.into()))] {
        if !Path::new(&p).exists() {
            out.line(format!("fpcheck: сбой измерителя: нет {what}: {p}"));
            return false;
        }
    }
    let date = today();
    let mut ok = true;
    for f in &profiles {
        match measure(out, f, &date) {
            Ok(crashed) => ok &= !crashed,
            Err(e) => {
                out.line(format!("fpcheck: сбой прогона {}: {e}", f.display()));
                ok = false;
            }
        }
    }
    let _ = std::io::stdout().flush();
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_phrases_not_noise() {
        let t = "Fingerprint OK\nlies (2)\nlies: 0\nBoth sides\nStatus RED\nnot a bot\nWebGL ✗ blocked\nheadless: true\nheadless: false\nBot detected\nresult: failed\nfailed to load font\nUA mismatch\nHeadlessChrome/157\n19% like headless: 2eb544f2\n0% stealth: 0c019315\n";
        assert_eq!(marks(t), vec!["lies (2)", "WebGL ✗ blocked", "headless: true", "Bot detected", "result: failed", "UA mismatch", "HeadlessChrome/157"]);
    }

    #[test]
    fn lies_counter_anywhere_in_line() {
        for l in ["Lies detected: 3", "lies detected 12", "3 lies detected", "Lies: found 2 (see below)", "95 lies detected", "2 lies — no details", "lies: 2 of 3"] {
            assert!(is_mark(l), "{l}");
        }
        for l in ["Lies detected: 0", "lies: 0", "0 lies detected", "no lies", "Lies none", "lies detected: none", "Trust 95 lies: none", "Trust score 95 lies: no", "No lies", "lies: 0 of 3"] {
            assert!(!is_mark(l), "{l}");
        }
    }

    #[test]
    fn bracketed_status_words() {
        // Строки bot.sannysoft.com из сохранённых текстов: untra и Chrome.
        assert!(is_mark("\tmissing (failed)"));
        assert!(!is_mark("\tmissing (passed)"));
        assert!(!is_mark("\tpresent (passed)"));
    }

    #[test]
    fn marks_dedup_and_empty() {
        assert!(marks("").is_empty());
        assert_eq!(marks("Status: failed\nStatus: failed\n  Status:   failed ").len(), 1);
    }

    #[test]
    fn ours_only_keeps_digits_ignores_case() {
        let ours = vec!["Lies: 12".to_string(), "Headless: true".to_string(), "lies: 3".to_string()];
        let ch = vec!["lies: 3".to_string()];
        assert_eq!(ours_only(&ours, &[&ch]), vec!["Lies: 12".to_string(), "Headless: true".to_string()]);
    }

    #[test]
    fn skip_reasons() {
        assert_eq!(skip_reason(403, "x"), Some("HTTP 403".into()));
        assert_eq!(skip_reason(200, "Verify you are human"), Some("проверка".into()));
        assert_eq!(skip_reason(200, "  "), Some("пустая страница".into()));
        assert_eq!(skip_reason(200, "hello"), None);
    }

    #[test]
    fn detected_is_mark_except_negated_and_counts() {
        // Строки из сохранённых текстов (browserscan, sannysoft, amiunique).
        for l in ["Proxy detected", "Masking detected", "WebDriver detected"] {
            assert!(is_mark(l), "{l}");
        }
        for l in ["WebDriver detected (not hidden)", "Detected: no cause given", "Bot detected as automated"] {
            assert!(is_mark(l), "{l}");
        }
        for l in ["\tFlash not detected", "No automated behavior detected", "\t70 properties detected", "Client Hints that are detected as Low Entropy because they were received without prompting are marked with an asterisk (*)."] {
            assert!(!is_mark(l), "{l}");
        }
    }

    #[test]
    fn pending_marker_only_in_result_line() {
        let (_, pending) = scenario("creepjs");
        let (label, marker) = pending.unwrap();
        let js = pending_js(label, marker);
        assert!(js.contains("fp id:") && js.contains("computing"));
        // Статус «Computing…» на странице креп-джс — строка «FP ID: Computing...» (96 байт у untra против 4546 у Chrome).
        assert_eq!(scenario("sannysoft").1, None);
    }

    #[test]
    fn scenario_failure_is_mark_for_untra_only_when_chrome_ran() {
        let mut cells: BTreeMap<&'static str, BTreeMap<Client, Cell>> = BTreeMap::new();
        let row = cells.entry("creepjs").or_default();
        row.insert(Client::Untra, Cell::Stuck("не готова: «computing» после 40 с ожидания".into()));
        row.insert(Client::ChromeGpu, Cell::Ok(vec![]));
        row.insert(Client::ChromeNoGpu, Cell::Stuck("не готова".into()));
        let row = cells.entry("pixelscan").or_default();
        row.insert(Client::Untra, Cell::Stuck("скан не запущен: кнопка не найдена".into()));
        row.insert(Client::ChromeGpu, Cell::Skip("проверка".into()));
        let mut r = Results { cells, conditions: BTreeMap::new(), notes: Vec::new(), headless: BTreeSet::new() };
        resolve(&mut r);
        assert!(matches!(&r.cells["creepjs"][&Client::Untra], Cell::Ok(m) if m.len() == 1));
        assert!(matches!(&r.cells["creepjs"][&Client::ChromeNoGpu], Cell::Skip(_)));
        assert!(matches!(&r.cells["pixelscan"][&Client::Untra], Cell::Skip(_)));
    }

    #[test]
    fn untra_failure_is_remark_when_chrome_took_the_page() {
        let mut cells: BTreeMap<&'static str, BTreeMap<Client, Cell>> = BTreeMap::new();
        let row = cells.entry("a").or_default();
        row.insert(Client::Untra, Cell::Stuck("таймаут".into()));
        row.insert(Client::ChromeGpu, Cell::Ok(vec![]));
        let row = cells.entry("b").or_default();
        row.insert(Client::Untra, Cell::Stuck("таймаут".into()));
        row.insert(Client::ChromeGpu, Cell::Skip("HTTP 403".into()));
        let mut r = Results { cells, conditions: BTreeMap::new(), notes: Vec::new(), headless: BTreeSet::new() };
        resolve(&mut r);
        assert!(matches!(&r.cells["a"][&Client::Untra], Cell::Ok(m) if m.len() == 1));
        assert!(matches!(&r.cells["b"][&Client::Untra], Cell::Skip(w) if w == "таймаут"));
    }

    #[test]
    fn headless_reference_marks_do_not_strike_untra_marks() {
        let mut cells: BTreeMap<&'static str, BTreeMap<Client, Cell>> = BTreeMap::new();
        let row = cells.entry("p1").or_default();
        row.insert(Client::Untra, Cell::Ok(vec!["headless: true".into(), "lies: 3".into()]));
        row.insert(Client::ChromeGpu, Cell::Ok(vec!["headless: true".into()]));
        let r = Results { cells, conditions: BTreeMap::new(), notes: Vec::new(), headless: BTreeSet::from([Client::ChromeGpu]) };
        let s = summary("prof", &r);
        assert!(s.contains(&"замечаний по измеренным: untra 2, chrome-gpu 1, chrome-nogpu 0".to_string()));
        assert!(s.contains(&"у нас есть, у Chrome нет: 1 (итог неполный: есть неизмеренные страницы, это не «чисто»)".to_string()));
        assert!(s.contains(&"совпадает с headless-эталоном (считается замечанием untra): 1".to_string()));
        assert!(s.contains(&"  p1: headless: true".to_string()));
    }

    #[test]
    fn scenarios_are_data() {
        assert_eq!(scenario("pixelscan").0, Some("Scan My Browser Now"));
        assert_eq!(scenario("sannysoft"), (None, None));
        assert!(click_js("Scan My Browser Now").contains("scan my browser now"));
    }

    #[test]
    fn add_screen_args_are_physical_pixels_at_dpr_1_5() {
        let text = include_str!("../../crates/profile/examples/windows-x64-chrome157-nogpu.json");
        let mut v: Value = serde_json::from_str(text).unwrap();
        v["screen"]["device_pixel_ratio"] = json!(1.5);
        v["screen"]["width"] = json!(1280);
        v["screen"]["height"] = json!(720);
        v["screen"]["avail_width"] = json!(1280);
        v["screen"]["avail_height"] = json!(672);
        let p = untra_profile::load(&v.to_string()).unwrap();
        let a = screen_args(&p);
        assert_eq!((a["width"].as_i64(), a["height"].as_i64()), (Some(1920), Some(1080)));
        assert_eq!(a["workAreaInsets"], json!({"top": 0, "left": 0, "bottom": 72, "right": 0}));
        assert_eq!(a["devicePixelRatio"], json!(1.5));
    }

    #[test]
    fn brand_list_parses() {
        let v = parse_brand_list("\"Chromium\";v=\"157.0.8103.78\", \"Not.A/Brand\";v=\"99.0.0.0\"");
        assert_eq!(v, vec![json!({"brand": "Chromium", "version": "157.0.8103.78"}), json!({"brand": "Not.A/Brand", "version": "99.0.0.0"})]);
    }

    #[test]
    fn untra_marks_without_chrome_are_listed() {
        let mut cells: BTreeMap<&'static str, BTreeMap<Client, Cell>> = BTreeMap::new();
        let row = cells.entry("p1").or_default();
        row.insert(Client::Untra, Cell::Ok(vec!["bot b".into()]));
        row.insert(Client::ChromeGpu, Cell::Skip("клиент упал".into()));
        let s = summary("prof", &Results { cells, conditions: BTreeMap::new(), notes: Vec::new(), headless: BTreeSet::new() });
        assert!(s.contains(&"отметки untra без эталона (ни один Chrome страницу не измерил): 1".to_string()));
        assert!(s.contains(&"  p1: bot b".to_string()));
    }

    #[test]
    fn driver_cut_short_is_a_crash() {
        let todo = [("a", "https://a/"), ("b", "https://b/")];
        let mut shots = BTreeMap::new();
        assert!(unshot(&todo, &shots).is_err());
        assert_eq!(unshot(&[], &shots), Ok(vec![]));
        shots.insert("a", Shot { http: 200, err: None, not_started: false, pending: false });
        assert_eq!(unshot(&todo, &shots), Ok(vec!["b"]));
    }

    #[test]
    fn summary_table_and_diff() {
        let mut cells: BTreeMap<&'static str, BTreeMap<Client, Cell>> = BTreeMap::new();
        let row = cells.entry("p1").or_default();
        row.insert(Client::Untra, Cell::Ok(vec!["lie a".into(), "bot b".into()]));
        row.insert(Client::ChromeGpu, Cell::Ok(vec!["lie a".into()]));
        row.insert(Client::ChromeNoGpu, Cell::Skip("HTTP 403".into()));
        let s = summary("prof", &Results { cells, conditions: BTreeMap::new(), notes: Vec::new(), headless: BTreeSet::new() });
        assert_eq!(s[1], "p1: 2 / 1 / не измерено (HTTP 403)");
        assert!(s.contains(&"не измерено (из 1 страниц): untra 0, chrome-gpu 0, chrome-nogpu 1".to_string()));
        assert!(s.contains(&"замечаний по измеренным: untra 2, chrome-gpu 1, chrome-nogpu 0".to_string()));
        assert!(s.iter().any(|l| l.starts_with("у нас есть, у Chrome нет: 1 (итог неполный")));
        assert!(s.contains(&"  p1: bot b".to_string()));
    }

    #[test]
    fn untra_conditions_are_marks_chrome_conditions_are_skips() {
        let mut cells: BTreeMap<&'static str, BTreeMap<Client, Cell>> = BTreeMap::new();
        let row = cells.entry("p1").or_default();
        row.insert(Client::Untra, Cell::Ok(vec![]));
        row.insert(Client::ChromeGpu, Cell::Skip("условия: ширина окна".into()));
        row.insert(Client::ChromeNoGpu, Cell::Ok(vec![]));
        let conditions = BTreeMap::from([(Client::Untra, vec!["ширина окна: 913 вместо 929".to_string()])]);
        let s = summary("prof", &Results { cells, conditions, notes: Vec::new(), headless: BTreeSet::new() });
        assert_eq!(s[1], "p1: 0 / не измерено (условия: ширина окна) / 0");
        assert!(s.contains(&"замечаний по измеренным: untra 1, chrome-gpu 0, chrome-nogpu 0".to_string()));
        assert!(s.contains(&"  условия untra не равны профилю: ширина окна: 913 вместо 929".to_string()));
    }

    #[test]
    fn untra_error_and_timeout_are_stuck() {
        let shot = |e: &str| Shot { http: 0, err: Some(e.into()), not_started: false, pending: false };
        let d = Path::new("/nonexistent");
        assert!(matches!(cell_of(d, "sannysoft", &shot("page.goto: Timeout 30000ms exceeded.")), Cell::Stuck(w) if w == "таймаут"));
        assert!(matches!(cell_of(d, "sannysoft", &shot("net::ERR_FAILED")), Cell::Stuck(w) if w.starts_with("сбой")));
    }

    #[test]
    fn profile_args() {
        assert_eq!(profile_arg(&["--profile".into(), "a.json".into(), "b.json".into()]).unwrap().len(), 2);
        assert_eq!(profile_arg(&[]).unwrap().len(), 1);
        assert!(profile_arg(&["--gen".into()]).is_err());
    }
}
