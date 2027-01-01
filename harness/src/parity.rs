//! Ворота `./x parity` (решение №155 §4): один набор своих страниц, один файл ожиданий
//! `harness/parity/expected.json` для Linux, Windows и macOS. Виды вывода: `text` и `dom` (`untra fetch --dump`),
//! `image` (`--screenshot`, по пикселям), `net` (запросы, как их увидел сервер), `values` (`collect/values.js`).
//! Отдельных ожиданий на платформу нет: любое отличие красное и называет вид, страницу и первое место.
//! Профиль один (windows-x64), шрифты — из данных репозитория под именами семейств профиля, наружу страницы не ходят.
//!
//! Часов с заданным временем у движка нет, поэтому страницы набора «сейчас» не выводят. Из вывода исключено
//! поимённо: порт сервера ([`strip_port`]), порядок прихода запросов ([`journal`]) и [`VALUES_SKIP`].

use crate::collect::{pretty, sha_hex, win_wait_listen_for};
use crate::{root, target_dir, untra_bin, Out};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const USAGE: &str = "использование: parity [<untra | untra.exe>] [--page <часть имени>] | parity --update";
const PROFILE: &str = "crates/profile/examples/windows-x64-cft157-ref.json";
const VALUES_JS: &str = include_str!("../collect/values.js");
/// Страница, на которой снимаются значения профиля: сами значения от страницы не зависят.
const VALUES_PAGE: &str = "harness/pages/fp.html";
const FONT_FILES: &str = "crates/gfx/tests/data/webfont";
const AHEM: &str = "crates/page/tests/data/Ahem.ttf";
/// Файл, из которого делаются шрифты «хоста», и семейства профиля, под именами которых он лежит.
const HOST_FONT: &str = "crates/gfx/tests/data/webfont/KaTeX_Main-Regular.ttf";
const HOST_FAMILIES: &[&str] =
    &["Arial", "Times New Roman", "Consolas", "Segoe UI", "Courier New", "Comic Sans MS", "Impact"];
/// Части `values.js`, которых в сводке нет: (строка сценария, замена, причина).
const VALUES_SKIP: &[(&str, &str, &str)] = &[
    (
        "out.timing = await sec(async () => {",
        "out.timing = await sec(async () => { return null;",
        "раздел timing измеряет шаг часов хоста",
    ),
    (
        "for (const ks of ['com.widevine.alpha', 'com.microsoft.playready', 'com.apple.fps', 'com.apple.fps.1_0', 'org.w3.clearkey'])",
        "for (const ks of [])",
        "обещание requestMediaKeySystemAccess не завершается, пять ожиданий по 5 с не входят в предел --eval",
    ),
];
/// Сторона плитки снимка, px: первое отличие картинки называется с этой точностью.
const TILE: usize = 64;
/// Отметка снимка, на котором ничего не нарисовано.
const PLAIN: &str = ", одноцветный";
/// Предел одного запуска untra.
const LIMIT: Duration = Duration::from_secs(120);

/// Вид вывода → строки; страница → виды.
type Kinds = BTreeMap<String, Vec<String>>;
type Pages = BTreeMap<String, Kinds>;

struct Args {
    bin: PathBuf,
    page: Option<String>,
    update: bool,
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut a = Args { bin: untra_bin(), page: None, update: false };
    let mut it = args.iter();
    while let Some(s) = it.next() {
        match s.as_str() {
            "--update" => a.update = true,
            "--page" => a.page = Some(it.next().ok_or(USAGE)?.clone()),
            s if s.starts_with('-') => return Err(USAGE.into()),
            s => a.bin = PathBuf::from(s),
        }
    }
    let own = target_dir().join("release/untra");
    if a.update && (a.page.is_some() || a.bin != own) {
        return Err(format!("--update пишет весь набор и только своей сборкой ({}), без UNTRA_BIN и пути", own.display()));
    }
    Ok(a)
}

/// `untra.exe`, запущенный из WSL: пути ему нужны в виде Windows, порт — проброшенный.
fn foreign_exe(bin: &Path) -> bool {
    !cfg!(windows) && bin.extension().is_some_and(|e| e == "exe")
}

pub fn gate(out: &mut Out, args: &[String]) -> bool {
    match parse_args(args).and_then(|a| run(out, &a)) {
        Ok(ok) => ok,
        Err(e) => {
            out.line(format!("parity: {e}"));
            false
        }
    }
}

fn expected_path() -> PathBuf {
    root().join("harness/parity/expected.json")
}

fn run(out: &mut Out, a: &Args) -> Result<bool, String> {
    let start = Instant::now();
    let host = if foreign_exe(&a.bin) { "windows" } else { std::env::consts::OS };
    let dir = target_dir().join("parity").join(host);
    let inputs = inputs()?;
    let pages = shoot(a, &dir)?;
    if a.update {
        let again = shoot(a, &dir)?;
        let diffs = compare(&pages, &again);
        if !diffs.is_empty() {
            out.line("два прогона подряд разошлись, ожидания не записаны");
            diffs.iter().take(20).for_each(|d| out.line(format!("  {}", d.text())));
            return Ok(false);
        }
        let empty = hollow(&pages);
        if !empty.is_empty() {
            out.line("пустой вывод, ожидания не записаны (пустых страниц в наборе нет)");
            empty.iter().take(40).for_each(|e| out.line(format!("  {e}")));
            return Ok(false);
        }
        match std::fs::read_to_string(expected_path()).map_err(|e| e.to_string()).and_then(|t| parse_expected(&t)) {
            Ok((_, old)) => {
                let v = changed(&old, &pages);
                out.line(format!("против прежнего файла изменилось страниц: {}", v.len()));
                v.iter().for_each(|l| out.line(format!("  {l}")));
            }
            Err(e) => out.line(format!("прежнего файла для сравнения нет: {e}")),
        }
        write(&expected_path(), pretty(&expected_json(&inputs, &pages)).as_bytes())?;
        out.line(format!("записано: {} ({})", expected_path().display(), counts(&pages)));
        return Ok(true);
    }
    let text = std::fs::read_to_string(expected_path()).map_err(|e| format!("нет ожиданий ({e}): ./x parity --update"))?;
    let (want_inputs, mut want) = parse_expected(&text)?;
    if want_inputs != inputs {
        let f = first_changed(&want_inputs, &inputs);
        return Err(format!("набор изменился ({f}), ожидания сняты с другого: ./x parity --update на Linux"));
    }
    if let Some(p) = &a.page {
        want.retain(|k, _| k.contains(p.as_str()));
        if want.is_empty() {
            return Err(format!("нет страниц с «{p}» в имени"));
        }
    }
    let diffs = compare(&want, &pages);
    let lines: Vec<String> = diffs.iter().map(|d| d.text() + &pixel_note(d, host, &want)).collect();
    let summary = json!({
        "host": host,
        "arch": if host == "windows" { "x86_64" } else { std::env::consts::ARCH },
        "untra": version(&a.bin),
        "total": total(&pages),
        "expected_total": total(&want),
        "hashes": hashes(&pages),
        "diffs": lines,
    });
    let file = dir.join("summary.json");
    write(&file, pretty(&summary).as_bytes())?;
    out.line(format!(
        "parity {host}: {}, отличий {}, сводка {} (ожидалась {}), {:.0} с",
        counts(&pages),
        diffs.len(),
        &total(&pages)[..16],
        &total(&want)[..16],
        start.elapsed().as_secs_f64()
    ));
    lines.iter().take(40).for_each(|l| out.line(format!("  {l}")));
    out.line(format!("  хеши и вывод: {}", file.display()));
    Ok(diffs.is_empty())
}

fn counts(p: &Pages) -> String {
    format!("страниц {}, пар {}", p.len(), p.values().map(BTreeMap::len).sum::<usize>())
}

fn write(p: &Path, b: &[u8]) -> Result<(), String> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    std::fs::write(p, b).map_err(|e| format!("{}: {e}", p.display()))
}

fn read(p: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))
}

fn version(bin: &Path) -> String {
    let o = Command::new(bin).arg("--version").stdin(Stdio::null()).output();
    o.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

// ---------- набор ----------

/// Страницы набора: корпус `geom` и свои страницы (`net-frame.html` — кадр, не страница).
fn page_names() -> Result<Vec<String>, String> {
    let mut v = Vec::new();
    for d in ["geom", "parity"] {
        for (name, _) in files(&root().join("harness/pages").join(d))? {
            if name.ends_with(".html") && name != "net-frame.html" {
                v.push(format!("{d}/{name}"));
            }
        }
    }
    Ok(v)
}

/// Файлы каталога по имени.
fn files(dir: &Path) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let mut v = BTreeMap::new();
    for e in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let p = e.map_err(|e| e.to_string())?.path();
        if let (true, Some(n)) = (p.is_file(), p.file_name().and_then(|n| n.to_str())) {
            v.insert(n.to_string(), read(&p)?);
        }
    }
    Ok(v)
}

/// Что отдаёт сервер: путь → содержимое.
fn site() -> Result<BTreeMap<String, Vec<u8>>, String> {
    let mut v = BTreeMap::new();
    for (at, dir) in [("geom", "harness/pages/geom"), ("parity", "harness/pages/parity"), ("font", FONT_FILES)] {
        v.extend(files(&root().join(dir))?.into_iter().map(|(n, b)| (format!("/{at}/{n}"), b)));
    }
    v.insert("/font/Ahem.ttf".into(), read(&root().join(AHEM))?);
    // описания и лицензии рядом со шрифтами страницам не нужны и не должны менять хеш набора
    v.retain(|p, _| mime(p) != "text/plain");
    Ok(v)
}

/// Хеши всего, от чего зависит вывод, кроме самого untra.
fn inputs() -> Result<BTreeMap<String, String>, String> {
    let mut v: BTreeMap<String, String> = site()?.iter().map(|(p, b)| (p.clone(), sha_hex(b))).collect();
    for f in [PROFILE, VALUES_PAGE, HOST_FONT] {
        v.insert(f.into(), sha_hex(&read(&root().join(f))?));
    }
    v.insert("values.js".into(), sha_hex(values_script()?.as_bytes()));
    v.insert("families".into(), HOST_FAMILIES.join(", "));
    Ok(v)
}

fn first_changed(a: &BTreeMap<String, String>, b: &BTreeMap<String, String>) -> String {
    a.keys().chain(b.keys()).find(|k| a.get(*k) != b.get(*k)).cloned().unwrap_or_default()
}

/// `values.js` без [`VALUES_SKIP`]; итог — JSON с отступами: отличие называется одной строкой.
fn values_script() -> Result<String, String> {
    let mut s = VALUES_JS.trim_end().trim_end_matches(';').to_string();
    for (from, to, why) in VALUES_SKIP {
        if s.matches(from).count() != 1 {
            return Err(format!("values.js изменился, исключение не найдено: {why}"));
        }
        s = s.replace(from, to);
    }
    Ok(format!("(\n{s}\n).then((v) => JSON.stringify(v, null, 1))"))
}

/// Шрифт sfnt под именем семейства `family`: таблица `name` заменяется, остальное — байт в байт.
fn rename_font(font: &[u8], family: &str) -> Result<Vec<u8>, String> {
    let u16_at = |i: usize| font.get(i..i + 2).map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])));
    let u32_at = |i: usize| font.get(i..i + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize);
    let n = u16_at(4).ok_or("шрифт: нет заголовка")?;
    let entry = (0..n).map(|i| 12 + 16 * i).find(|&e| font.get(e..e + 4) == Some(b"name")).ok_or("шрифт: нет таблицы name")?;
    let table = name_table(family);
    let mut v = font.to_vec();
    v.resize(v.len().next_multiple_of(4), 0);
    let at = v.len();
    let word = |c: &[u8]| c.iter().fold(0u32, |a, b| (a << 8) | u32::from(*b));
    let mut padded = table.clone();
    padded.resize(padded.len().next_multiple_of(4), 0);
    let sum = padded.chunks(4).fold(0u32, |a, c| a.wrapping_add(word(c)));
    u32_at(entry + 12).ok_or("шрифт: каталог таблиц обрезан")?;
    let small = |x: usize| u32::try_from(x).map_err(|e| e.to_string());
    for (i, x) in [sum, small(at)?, small(table.len())?].iter().enumerate() {
        v[entry + 4 + 4 * i..entry + 8 + 4 * i].copy_from_slice(&x.to_be_bytes());
    }
    v.extend(padded);
    Ok(v)
}

/// Таблица `name` формата 0: семейство, начертание, полное и PostScript-имя (Windows, en-US).
fn name_table(family: &str) -> Vec<u8> {
    let ids = [(1u16, family.to_string()), (2, "Regular".into()), (4, family.to_string()), (6, family.replace(' ', ""))];
    let be = |v: &mut Vec<u8>, x: usize| v.extend(u16::try_from(x).unwrap_or(u16::MAX).to_be_bytes());
    let (mut v, mut text) = (Vec::new(), Vec::new());
    [0, ids.len(), 6 + 12 * ids.len()].into_iter().for_each(|x| be(&mut v, x));
    for (id, s) in &ids {
        let b: Vec<u8> = s.encode_utf16().flat_map(u16::to_be_bytes).collect();
        [3, 1, 0x409, usize::from(*id), b.len(), text.len()].into_iter().for_each(|x| be(&mut v, x));
        text.extend(b);
    }
    v.extend(text);
    v
}

fn host_fonts(dir: &Path) -> Result<(), String> {
    let font = read(&root().join(HOST_FONT))?;
    for f in HOST_FAMILIES {
        write(&dir.join(format!("{}.ttf", f.replace(' ', "-"))), &rename_font(&font, f)?)?;
    }
    Ok(())
}

// ---------- сервер ----------

type Log = Arc<Mutex<Vec<String>>>;

/// Локальный сервер набора; каждый запрос целиком (строка, заголовки по порядку, тело) — в журнал.
fn serve(log: Log) -> Result<u16, String> {
    let site = Arc::new(site()?);
    let l = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let port = l.local_addr().map_err(|e| e.to_string())?.port();
    std::thread::spawn(move || {
        for conn in l.incoming().flatten() {
            let (site, log) = (site.clone(), log.clone());
            std::thread::spawn(move || answer(conn, &site, &log));
        }
    });
    Ok(port)
}

fn answer(mut s: TcpStream, site: &BTreeMap<String, Vec<u8>>, log: &Log) -> Option<()> {
    s.set_read_timeout(Some(Duration::from_secs(30))).ok()?;
    let mut data = Vec::new();
    let mut b = [0u8; 4096];
    let head = loop {
        if let Some(i) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        match s.read(&mut b) {
            Ok(n) if n > 0 => data.extend_from_slice(&b[..n]),
            _ => return None,
        }
    };
    let text = String::from_utf8_lossy(&data[..head]).to_string();
    let len = text
        .lines()
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    while data.len() < head + 4 + len {
        match s.read(&mut b) {
            Ok(n) if n > 0 => data.extend_from_slice(&b[..n]),
            _ => return None,
        }
    }
    let mut entry = text.replace("\r\n", "\n");
    if len > 0 {
        entry += &format!("\n\n{}", String::from_utf8_lossy(&data[head + 4..]).escape_debug());
    }
    log.lock().ok()?.push(entry);
    let path = text.split(' ').nth(1).unwrap_or("").split('?').next().unwrap_or("");
    let (status, body) = match site.get(path) {
        Some(b) => ("200 OK", b.as_slice()),
        None if path == "/parity/echo" => ("200 OK", b"ok".as_slice()),
        None => ("404 Not Found", b"".as_slice()),
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        mime(path),
        body.len()
    );
    s.write_all(head.as_bytes()).and_then(|()| s.write_all(body)).ok()
}

fn mime(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" => "text/html",
        "js" => "text/javascript",
        "css" => "text/css",
        "svg" => "image/svg+xml",
        "json" => "application/json",
        "ttf" => "font/ttf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        _ => "text/plain",
    }
}

/// Порт сервера выбирает ОС: в выводе он заменяется именем. Только вместе с адресом сервера.
fn strip_port(s: &str, port: u16) -> String {
    s.replace(&format!("127.0.0.1:{port}"), "127.0.0.1:<порт>")
}

/// Журнал сети строками. Порядок прихода по параллельным соединениям задаёт планировщик хоста, поэтому
/// запросы упорядочены по тексту; состав, число повторов, заголовки, их порядок и тело сравниваются все.
fn journal(mut log: Vec<String>, port: u16) -> Vec<String> {
    log.sort();
    log.iter().flat_map(|e| strip_port(e, port).lines().map(str::to_string).chain([String::new()]).collect::<Vec<_>>()).collect()
}

// ---------- съём ----------

struct Shooter {
    bin: PathBuf,
    foreign: bool,
    profile: String,
    fonts: String,
}

impl Shooter {
    fn path(&self, p: &Path) -> Result<String, String> {
        native_path(p, self.foreign)
    }

    /// `untra <args>` с профилем и шрифтами набора: stdout как есть.
    fn untra(&self, args: &[&str]) -> Result<Vec<u8>, String> {
        let mut child = Command::new(&self.bin)
            .args(args)
            .args(["--profile", &self.profile, "--fonts-dir", &self.fonts])
            .env_remove("UNTRA_PROFILE")
            .env_remove("UNTRA_FONTS_DIR")
            // Mac на ARM: профиль x64 допускается явным флагом (ADR 044, 146); на x64 флаг ничего не меняет
            .env("UNTRA_ALLOW_ARCH_MISMATCH", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("запуск {}: {e}", self.bin.display()))?;
        let (mut so, mut se) = (child.stdout.take().ok_or("stdout")?, child.stderr.take().ok_or("stderr")?);
        let drain = std::thread::spawn(move || {
            let mut v = Vec::new();
            so.read_to_end(&mut v).map(|_| v)
        });
        let errors = std::thread::spawn(move || {
            let mut v = Vec::new();
            se.read_to_end(&mut v).map(|_| v)
        });
        let end = Instant::now() + LIMIT;
        let status = loop {
            if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
                break s;
            }
            if Instant::now() > end {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("нет ответа {} с", LIMIT.as_secs()));
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let text = drain.join().map_err(|_| "stdout")?.map_err(|e| e.to_string())?;
        if status.success() {
            return Ok(text);
        }
        let err = errors.join().map_err(|_| "stderr")?.map_err(|e| e.to_string())?;
        Err(format!("код {:?}: {}", status.code(), crate::tail(&String::from_utf8_lossy(&err), 1).join(" ")))
    }
}

fn native_path(p: &Path, foreign: bool) -> Result<String, String> {
    if !foreign {
        return Ok(p.display().to_string());
    }
    let o = Command::new("wslpath").arg("-w").arg(p).output().map_err(|e| format!("wslpath: {e}"))?;
    if !o.status.success() {
        return Err(format!("wslpath -w {}: ошибка", p.display()));
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// Вывод построчно; `\r` остаётся в строке, чтобы другой перевод строк был виден.
fn lines(b: &[u8], port: u16) -> Result<Vec<String>, String> {
    let s = std::str::from_utf8(b).map_err(|e| format!("вывод не UTF-8: {e}"))?;
    Ok(strip_port(s, port).split('\n').map(str::to_string).collect())
}

/// Весь набор одной сборкой; сырой вывод — в `dir`.
fn shoot(a: &Args, dir: &Path) -> Result<Pages, String> {
    if dir.exists() {
        std::fs::remove_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    host_fonts(&dir.join("fonts"))?;
    let foreign = foreign_exe(&a.bin);
    let sh = Shooter {
        bin: a.bin.clone(),
        foreign,
        profile: native_path(&root().join(PROFILE), foreign)?,
        fonts: native_path(&dir.join("fonts"), foreign)?,
    };
    let log = Log::default();
    let port = serve(log.clone())?;
    win_wait_listen_for(port, foreign)?;
    let wanted = |n: &str| a.page.as_deref().is_none_or(|p| n.contains(p));
    let mut pages = Pages::new();
    for name in page_names()?.into_iter().filter(|n| wanted(n)) {
        let k = shoot_page(&sh, &name, dir, port, &log).map_err(|e| format!("{name}: {e}"))?;
        pages.insert(name, k);
    }
    if wanted("values") {
        // Виртуальные часы (ADR 015): ожидания сценария не занимают времени и не зависят от нагрузки хоста.
        let (page, js) = (sh.path(&root().join(VALUES_PAGE))?, values_script()?);
        let v = sh
            .untra(&["run", &page, "--url", "http://127.0.0.1/fp.html", "--virtual-time", "--eval", &js])
            .map_err(|e| format!("values: {e}"))?;
        write(&dir.join("values.json"), &v)?;
        pages.insert("values".into(), Kinds::from([("values".into(), lines(&v, port)?)]));
    }
    Ok(pages)
}

fn shoot_page(sh: &Shooter, name: &str, dir: &Path, port: u16, log: &Log) -> Result<Kinds, String> {
    let url = format!("http://127.0.0.1:{port}/{name}");
    let raw = |ext: &str| dir.join(format!("{}.{ext}", name.replace('/', "-")));
    // networkidle0: запросы страницы закончились до съёма, состав журнала не зависит от скорости хоста
    let common = ["--allow-private", "--wait-until", "networkidle0", "--dump"];
    let fetch = |rest: &[&str]| sh.untra(&[&["fetch", &url], common.as_slice(), rest].concat());
    let text = fetch(&["text"])?;
    write(&raw("txt"), &text)?;
    log.lock().map_err(|e| e.to_string())?.clear();
    let png = raw("png");
    // файл заводится заранее: путь для untra.exe строится по существующему
    write(&png, b"")?;
    // страница целиком: расхождение ниже первого экрана тоже видно
    let dom = fetch(&["html", "--full-page", "--screenshot", &sh.path(&png)?])?;
    write(&raw("html"), &dom)?;
    let net = journal(std::mem::take(&mut *log.lock().map_err(|e| e.to_string())?), port);
    write(&raw("net"), net.join("\n").as_bytes())?;
    Ok(Kinds::from([
        ("text".into(), lines(&text, port)?),
        ("dom".into(), lines(&dom, port)?),
        ("image".into(), Image::decode(&read(&png)?)?.tiles()),
        ("net".into(), net),
    ]))
}

// ---------- картинка ----------

/// Развёрнутый снимок: сравниваются пиксели, а не сжатие PNG.
struct Image {
    w: usize,
    h: usize,
    bpp: usize,
    px: Vec<u8>,
}

impl Image {
    /// PNG без чересстрочности, 8 бит на канал, RGB или RGBA — то, что пишет `untra --screenshot`.
    fn decode(png: &[u8]) -> Result<Image, String> {
        let bad = || "снимок: повреждённый PNG".to_string();
        let mut rest = png.strip_prefix(b"\x89PNG\r\n\x1a\n").ok_or_else(bad)?;
        let (mut head, mut z) = (None, Vec::new());
        while rest.len() >= 12 {
            let n = u32::from_be_bytes(rest[..4].try_into().map_err(|_| bad())?) as usize;
            let body = rest.get(8..8 + n).ok_or_else(bad)?;
            match &rest[4..8] {
                b"IHDR" => head = Some(body),
                b"IDAT" => z.extend_from_slice(body),
                _ => {}
            }
            rest = rest.get(12 + n..).ok_or_else(bad)?;
        }
        let h = head.filter(|h| h.len() == 13).ok_or_else(bad)?;
        let bpp = match h[8..13] {
            [8, 2, 0, 0, 0] => 3,
            [8, 6, 0, 0, 0] => 4,
            _ => return Err(format!("снимок: формат PNG {:?} не разбирается", &h[8..13])),
        };
        let dim = |i: usize| u32::from_be_bytes([h[i], h[i + 1], h[i + 2], h[i + 3]]) as usize;
        let (w, h) = (dim(0), dim(4));
        let raw = inflate_zlib(&z).ok_or_else(bad)?;
        let row = w * bpp;
        if row == 0 || raw.len() != h * (row + 1) {
            return Err(bad());
        }
        let mut px = vec![0u8; h * row];
        for y in 0..h {
            let (filter, src) = (raw[y * (row + 1)], &raw[y * (row + 1) + 1..(y + 1) * (row + 1)]);
            for x in 0..row {
                let at = |dx: usize, dy: usize| if x >= dx && y >= dy { px[(y - dy) * row + x - dx] } else { 0 };
                let (l, u, ul) = (at(bpp, 0), at(0, 1), if x >= bpp { at(bpp, 1) } else { 0 });
                let (l, u) = (if x >= bpp { l } else { 0 }, if y >= 1 { u } else { 0 });
                let p = match filter {
                    0 => 0,
                    1 => l,
                    2 => u,
                    3 => u8::midpoint(l, u),
                    4 => paeth(l, u, ul),
                    _ => return Err(bad()),
                };
                px[y * row + x] = src[x].wrapping_add(p);
            }
        }
        Ok(Image { w, h, bpp, px })
    }

    /// Размер (и отметка об одноцветном снимке), затем по строке хешей на ряд плиток.
    fn tiles(&self) -> Vec<String> {
        let row = self.w * self.bpp;
        let tile = |tx: usize, ty: usize| {
            let (x0, x1) = (tx * self.bpp, (tx + TILE).min(self.w) * self.bpp);
            let b: Vec<u8> = (ty..(ty + TILE).min(self.h)).flat_map(|y| &self.px[y * row + x0..y * row + x1]).copied().collect();
            sha_hex(&b)[..12].to_string()
        };
        let plain = if self.px.chunks(self.bpp).all(|p| p == &self.px[..self.bpp]) { PLAIN } else { "" };
        let mut v = vec![format!("{}x{}, каналов {}, плитка {TILE}{plain}", self.w, self.h, self.bpp)];
        v.extend((0..self.h).step_by(TILE).map(|y| (0..self.w).step_by(TILE).map(|x| tile(x, y)).collect::<Vec<_>>().join(" ")));
        v
    }

    /// Первый отличающийся пиксель и число отличающихся.
    fn diff(&self, o: &Image) -> Option<String> {
        if (self.w, self.h, self.bpp) != (o.w, o.h, o.bpp) {
            return None;
        }
        let d: Vec<usize> = (0..self.w * self.h).filter(|i| self.at(*i) != o.at(*i)).collect();
        let i = *d.first()?;
        Some(format!("пиксель {},{}: {:?} ≠ {:?}, всего пикселей {}", i % self.w, i / self.w, o.at(i), self.at(i), d.len()))
    }

    fn at(&self, i: usize) -> &[u8] {
        &self.px[i * self.bpp..(i + 1) * self.bpp]
    }
}

/// Поток zlib (RFC 1950, 1951) с проверкой Adler-32. Свой: разборщика сжатия среди зависимостей harness нет.
fn inflate_zlib(z: &[u8]) -> Option<Vec<u8>> {
    if z.len() < 6 || z[0] & 15 != 8 || z[1] & 32 != 0 {
        return None;
    }
    let mut b = Bits { data: &z[2..], pos: 0 };
    let mut out = Vec::new();
    loop {
        let last = b.take(1)? == 1;
        match b.take(2)? {
            0 => {
                b.pos = b.pos.next_multiple_of(8);
                let (n, inv) = (b.take(16)?, b.take(16)?);
                if n ^ inv != 0xffff {
                    return None;
                }
                let at = b.pos / 8;
                out.extend_from_slice(b.data.get(at..at + n)?);
                b.pos += n * 8;
            }
            1 => {
                let len: Vec<u8> = (0..288).map(|i| [8, 9, 7, 8][usize::from(i > 143) + usize::from(i > 255) + usize::from(i > 279)]).collect();
                inflate_block(&mut b, &mut out, &Huffman::new(&len), &Huffman::new(&[5; 30]))?;
            }
            2 => {
                let (nl, nd, nc) = (b.take(5)? + 257, b.take(5)? + 1, b.take(4)? + 4);
                let mut cl = [0u8; 19];
                for i in [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15].into_iter().take(nc) {
                    cl[i] = u8::try_from(b.take(3)?).ok()?;
                }
                let codes = Huffman::new(&cl);
                let mut len: Vec<u8> = Vec::new();
                while len.len() < nl + nd {
                    let (v, n) = match codes.read(&mut b)? {
                        16 => (*len.last()?, 3 + b.take(2)?),
                        17 => (0, 3 + b.take(3)?),
                        18 => (0, 11 + b.take(7)?),
                        v => (u8::try_from(v).ok()?, 1),
                    };
                    len.resize(len.len() + n, v);
                }
                inflate_block(&mut b, &mut out, &Huffman::new(&len[..nl]), &Huffman::new(len.get(nl..nl + nd)?))?;
            }
            _ => return None,
        }
        if last {
            break;
        }
    }
    let at = b.pos.div_ceil(8);
    let (mut s1, mut s2) = (1u32, 0u32);
    for x in &out {
        s1 = (s1 + u32::from(*x)) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    (b.data.get(at..at + 4)? == ((s2 << 16) | s1).to_be_bytes()).then_some(out)
}

fn inflate_block(b: &mut Bits, out: &mut Vec<u8>, lit: &Huffman, dist: &Huffman) -> Option<()> {
    loop {
        let len = match lit.read(b)? {
            256 => return Some(()),
            v @ 0..256 => {
                out.push(u8::try_from(v).ok()?);
                continue;
            }
            v @ 257..265 => v - 254,
            v @ 265..285 => {
                let e = (v - 261) / 4;
                3 + ((4 + (v - 265) % 4) << e) + b.take(e)?
            }
            285 => 258,
            _ => return None,
        };
        let back = match dist.read(b)? {
            d @ 0..4 => d + 1,
            d @ 4..30 => {
                let e = d / 2 - 1;
                1 + ((2 + d % 2) << e) + b.take(e)?
            }
            _ => return None,
        };
        for _ in 0..len {
            out.push(*out.get(out.len().checked_sub(back)?)?);
        }
    }
}

struct Bits<'a> {
    data: &'a [u8],
    /// Позиция в битах.
    pos: usize,
}

impl Bits<'_> {
    fn take(&mut self, n: usize) -> Option<usize> {
        let mut v = 0;
        for i in 0..n {
            v |= usize::from((self.data.get(self.pos / 8)? >> (self.pos % 8)) & 1) << i;
            self.pos += 1;
        }
        Some(v)
    }
}

/// Канонический код: число кодов каждой длины и символы по возрастанию кода.
struct Huffman {
    count: [usize; 16],
    symbols: Vec<usize>,
}

impl Huffman {
    fn new(len: &[u8]) -> Huffman {
        let mut count = [0; 16];
        len.iter().filter(|l| **l > 0).for_each(|l| count[usize::from(*l)] += 1);
        let mut symbols: Vec<usize> = (0..len.len()).filter(|i| len[*i] > 0).collect();
        symbols.sort_by_key(|i| len[*i]);
        Huffman { count, symbols }
    }

    fn read(&self, b: &mut Bits) -> Option<usize> {
        let (mut code, mut first, mut index) = (0, 0, 0);
        for n in &self.count[1..] {
            code |= b.take(1)?;
            if code < first + n {
                return self.symbols.get(index + code - first).copied();
            }
            index += n;
            first = (first + n) << 1;
            code <<= 1;
        }
        None
    }
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = i16::from(a) + i16::from(b) - i16::from(c);
    let d = |x: u8| (p - i16::from(x)).abs();
    if d(a) <= d(b) && d(a) <= d(c) {
        a
    } else if d(b) <= d(c) {
        b
    } else {
        c
    }
}

/// Для картинки — точный пиксель, если рядом лежит снимок другой системы, равный ожиданию.
fn pixel_note(d: &Diff, host: &str, want: &Pages) -> String {
    if d.kind != "image" {
        return String::new();
    }
    let file = format!("{}.png", d.page.replace('/', "-"));
    let open = |h: &str| Image::decode(&read(&target_dir().join("parity").join(h).join(&file)).ok()?).ok();
    let Some(got) = open(host) else { return String::new() };
    let expected = want.get(&d.page).and_then(|k| k.get("image"));
    ["linux", "windows", "macos"]
        .into_iter()
        .filter(|h| *h != host)
        .filter_map(open)
        .find(|i| Some(&i.tiles()) == expected)
        .and_then(|i| got.diff(&i))
        .map(|t| format!("; {t}"))
        .unwrap_or_default()
}

// ---------- сравнение ----------

#[derive(Debug)]
struct Diff {
    page: String,
    kind: String,
    what: String,
}

impl Diff {
    fn text(&self) -> String {
        format!("{} · {}: {}", self.page, self.kind, self.what)
    }
}

fn compare(want: &Pages, got: &Pages) -> Vec<Diff> {
    let mut v = Vec::new();
    let empty = Kinds::new();
    let pages: std::collections::BTreeSet<&String> = want.keys().chain(got.keys()).collect();
    for page in pages {
        let (w, g) = (want.get(page).unwrap_or(&empty), got.get(page).unwrap_or(&empty));
        let kinds: std::collections::BTreeSet<&String> = w.keys().chain(g.keys()).collect();
        for kind in kinds {
            let what = match (w.get(kind), g.get(kind)) {
                (Some(w), Some(g)) if w == g => continue,
                (Some(w), Some(g)) => first_diff(kind, w, g),
                (Some(_), None) => "вывода нет, в ожиданиях есть".into(),
                _ => "вывод есть, в ожиданиях нет".into(),
            };
            v.push(Diff { page: page.clone(), kind: kind.clone(), what });
        }
    }
    v
}

/// Пустой вывод: страница и вид.
fn hollow(p: &Pages) -> Vec<String> {
    let empty = |kind: &str, l: &[String]| match kind {
        "image" => l.first().is_none_or(|h| h.ends_with(PLAIN)),
        "dom" => l.concat().split_once("<body").and_then(|(_, b)| b.split_once('>')).is_none_or(|(_, b)| b.trim_start().starts_with("</body>")),
        _ => l.iter().all(|s| s.trim().is_empty()),
    };
    p.iter().flat_map(|(n, k)| k.iter().filter(|(k, l)| empty(k, l)).map(move |(k, _)| format!("{n} · {k}"))).collect()
}

/// Изменившееся против прежних ожиданий, строка на страницу: виды через запятую.
fn changed(old: &Pages, new: &Pages) -> Vec<String> {
    let mut v: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for d in compare(old, new) {
        let has = |p: &Pages| p.get(&d.page).is_some_and(|k| k.contains_key(&d.kind));
        let mark = if !has(old) { " (новый)" } else if !has(new) { " (убран)" } else { "" };
        v.entry(d.page).or_default().push(d.kind + mark);
    }
    v.into_iter().map(|(p, k)| format!("{p}: {}", k.join(", "))).collect()
}

fn first_diff(kind: &str, want: &[String], got: &[String]) -> String {
    let i = want.iter().zip(got).position(|(a, b)| a != b).unwrap_or(want.len().min(got.len()));
    let (w, g) = (want.get(i).map(String::as_str), got.get(i).map(String::as_str));
    if let ("image", 1.., Some(w), Some(g)) = (kind, i, w, g) {
        let x = w.split(' ').zip(g.split(' ')).position(|(a, b)| a != b).unwrap_or(0);
        return format!("плитка x={} y={} ({TILE} px)", x * TILE, (i - 1) * TILE);
    }
    let at = w.unwrap_or("").chars().zip(g.unwrap_or("").chars()).take_while(|(a, b)| a == b).count();
    let cut = |s: Option<&str>| {
        s.map_or("конец вывода".to_string(), |s| {
            let from = at.saturating_sub(30);
            format!("«{}»", s.chars().skip(from).take(80).collect::<String>().escape_debug())
        })
    };
    format!("строка {}, знак {}: ожидалось {}, получено {}", i + 1, at + 1, cut(w), cut(g))
}

fn hash(lines: &[String]) -> String {
    sha_hex(lines.join("\n").as_bytes())
}

fn hashes(p: &Pages) -> Value {
    json!(p.iter().map(|(n, k)| (n, k.iter().map(|(k, l)| (k, hash(l))).collect::<BTreeMap<_, _>>())).collect::<BTreeMap<_, _>>())
}

/// Одна сводка на весь набор.
fn total(p: &Pages) -> String {
    let all: String = p.iter().flat_map(|(n, k)| k.iter().map(move |(k, l)| format!("{n}\t{k}\t{}\n", hash(l)))).collect();
    sha_hex(all.as_bytes())
}

fn expected_json(inputs: &BTreeMap<String, String>, p: &Pages) -> Value {
    let pages: Map<String, Value> = p
        .iter()
        .map(|(n, k)| {
            let k: Map<String, Value> = k.iter().map(|(k, l)| (k.clone(), json!({"sha256": hash(l), "lines": l}))).collect();
            (n.clone(), Value::Object(k))
        })
        .collect();
    json!({"inputs": inputs, "pages": pages})
}

/// Файл ожиданий; строки, не сходящиеся со своим хешем, — ошибка, а не отличие вывода.
fn parse_expected(text: &str) -> Result<(BTreeMap<String, String>, Pages), String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("ожидания: {e}"))?;
    let bad = |w: &str| format!("ожидания испорчены: {w}");
    let inputs = serde_json::from_value(v["inputs"].clone()).map_err(|e| bad(&e.to_string()))?;
    let mut pages = Pages::new();
    for (n, kinds) in v["pages"].as_object().ok_or_else(|| bad("нет pages"))? {
        let mut m = Kinds::new();
        for (k, i) in kinds.as_object().ok_or_else(|| bad(n))? {
            let l: Vec<String> = serde_json::from_value(i["lines"].clone()).map_err(|e| bad(&format!("{n} · {k}: {e}")))?;
            if i["sha256"] != json!(hash(&l)) {
                return Err(bad(&format!("{n} · {k}: строки не сходятся с sha256")));
            }
            m.insert(k.clone(), l);
        }
        pages.insert(n.clone(), m);
    }
    Ok((inputs, pages))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pages(text: &str) -> Pages {
        let l = |s: &str| s.split('\n').map(str::to_string).collect::<Vec<_>>();
        Pages::from([("a.html".into(), Kinds::from([("text".into(), l(text)), ("net".into(), l("GET /a\nHost: x"))]))])
    }

    #[test]
    fn spoiled_output_names_page_kind_and_place() {
        assert!(compare(&pages("один\nдва"), &pages("один\nдва")).is_empty());
        let d = compare(&pages("один\nдва"), &pages("один\nдво"));
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].text(), "a.html · text: строка 2, знак 3: ожидалось «два», получено «дво»");
        let d = compare(&pages("a\nb"), &pages("a\r\nb"));
        assert!(d[0].what.contains("a\\r"), "{}", d[0].what);
        assert!(compare(&pages("a\nb"), &pages("a"))[0].what.contains("конец вывода"));
        assert_eq!(compare(&pages("a"), &Pages::new()).len(), 2, "пропавшая страница красная");
        assert_eq!(compare(&Pages::new(), &pages("a")).len(), 2, "лишняя страница красная");
        assert_ne!(total(&pages("a")), total(&pages("b")));
    }

    #[test]
    fn spoiled_expectation_is_refused() {
        let inputs = BTreeMap::from([("p".to_string(), "1".to_string())]);
        let t = pretty(&expected_json(&inputs, &pages("один\nдва")));
        let (i, p) = parse_expected(&t).unwrap();
        assert_eq!((i, compare(&p, &pages("один\nдва")).len()), (inputs, 0));
        assert!(parse_expected(&t.replace("два", "двa")).unwrap_err().contains("a.html · text"));
        let sha = hash(&["один".into(), "два".into()]);
        assert!(parse_expected(&t.replace(&sha, &"0".repeat(64))).is_err());
    }

    #[test]
    fn only_server_port_is_removed() {
        assert_eq!(strip_port("http://127.0.0.1:4000/a 127.0.0.1:40001 :4000", 4000), "http://127.0.0.1:<порт>/a 127.0.0.1:<порт>1 :4000");
        let j = journal(vec!["GET /b\nX: 1".into(), "GET /a\nB: 1\nA: 2".into(), "GET /b\nX: 1".into()], 1);
        assert_eq!(j, ["GET /a", "B: 1", "A: 2", "", "GET /b", "X: 1", "", "GET /b", "X: 1", ""]);
    }

    /// Поток zlib одним блоком без сжатия.
    fn stored(b: &[u8]) -> Vec<u8> {
        let n = u16::try_from(b.len()).unwrap();
        let s = b.iter().fold((1u32, 0u32), |(a, c), x| (a + u32::from(*x), c + a + u32::from(*x)));
        [&[0x78, 1, 1][..], &n.to_le_bytes(), &(!n).to_le_bytes(), b, &(((s.1 % 65521) << 16) | (s.0 % 65521)).to_be_bytes()].concat()
    }

    #[test]
    fn inflate_fixed_and_dynamic_blocks() {
        // сжато zlib 1.3 (уровень 9): фиксированный и динамический коды
        let hex = |s: &str| (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect::<Vec<_>>();
        let fixed = hex("78012b482cca2ca95428183e1400c23a51af");
        assert_eq!(inflate_zlib(&fixed).unwrap(), "parity ".repeat(30).into_bytes());
        let dynamic = hex(
            "78daddcec70a83300000d05fe9d1e2880b830b47e2c0a8445c71e0a85e7a93d24bffbe9f51e8e95ddfb5bf9eefcfedfa1f38\
             80f97951a9e7a67b8eb3154333e51a3a1a733d008a50a54cdd66addd0868e097424b99d291720b55c5ed9183064f33e2b3a9\
             667363abc1f26276f953cd345e465cdfdf2355822514157cb6edc3174f108beb01bb24aa404f995ca7d9e8f09c5e40d9c8e4\
             6dd72bcf8997d4c3cc91803b2421394810335b14cc36b0f118408b48d37047d24fda5fea43a3db",
        );
        let mut want = "parity ".repeat(30).into_bytes();
        want.extend((0..300u32).map(|i| u8::try_from((i * i * 7 + i / 3) % 61 + 40).unwrap()));
        assert_eq!(inflate_zlib(&dynamic).unwrap(), want);
        for i in 2..dynamic.len() {
            let mut bad = dynamic.clone();
            bad[i] ^= 4;
            assert_ne!(inflate_zlib(&bad).as_ref(), Some(&want), "байт {i}");
            assert_eq!(inflate_zlib(&dynamic[..i]), None);
        }
    }

    fn png(w: u32, h: u32, rows: &[u8]) -> Vec<u8> {
        let mut ihdr = [w.to_be_bytes(), h.to_be_bytes()].concat();
        ihdr.extend([8, 2, 0, 0, 0]);
        let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
        for (t, b) in [(b"IHDR", ihdr), (b"IDAT", stored(rows)), (b"IEND", Vec::new())] {
            v.extend(u32::try_from(b.len()).unwrap().to_be_bytes());
            v.extend(t);
            v.extend(b);
            v.extend([0; 4]);
        }
        v
    }

    #[test]
    fn png_filters_and_first_pixel() {
        // одни и те же пиксели всеми фильтрами
        let px: [[u8; 6]; 5] = [[1, 2, 3, 10, 20, 30], [5, 5, 5, 6, 7, 8], [9, 1, 200, 4, 250, 3], [0, 0, 1, 2, 2, 2], [7, 8, 9, 7, 8, 9]];
        let mut rows = Vec::new();
        for (y, r) in px.iter().enumerate() {
            rows.push(u8::try_from(y).unwrap());
            for x in 0..6 {
                let l = if x >= 3 { r[x - 3] } else { 0 };
                let u = if y > 0 { px[y - 1][x] } else { 0 };
                let ul = if x >= 3 && y > 0 { px[y - 1][x - 3] } else { 0 };
                let p = [0, l, u, u8::midpoint(l, u), paeth(l, u, ul)][y];
                rows.push(r[x].wrapping_sub(p));
            }
        }
        let a = Image::decode(&png(2, 5, &rows)).unwrap();
        assert_eq!(a.px, px.concat());
        let mut b = Image::decode(&png(2, 5, &rows)).unwrap();
        assert_eq!(a.diff(&b), None);
        b.px[2 * 6 + 3] ^= 1;
        assert!(b.diff(&a).unwrap().starts_with("пиксель 1,2: [4, 250, 3] ≠ [5, 250, 3], всего пикселей 1"));
        assert_ne!(a.tiles(), b.tiles());
        assert!(Image::decode(&png(3, 5, &rows)).is_err());
    }

    #[test]
    fn image_diff_names_tile() {
        let l = |s: &[&str]| s.iter().map(ToString::to_string).collect::<Vec<_>>();
        assert_eq!(first_diff("image", &l(&["s", "a b c", "d e f"]), &l(&["s", "a b c", "d e x"])), "плитка x=128 y=64 (64 px)");
    }

    #[test]
    fn change_below_first_screen_is_red() {
        let mut a = Image { w: 70, h: 1000, bpp: 3, px: vec![255; 70 * 1000 * 3] };
        a.px[0] = 0;
        let mut b = Image { px: a.px.clone(), ..a };
        b.px[(900 * 70 + 65) * 3] = 0;
        let p = |i: &Image| Pages::from([("a.html".into(), Kinds::from([("image".into(), i.tiles())]))]);
        let d: Vec<String> = compare(&p(&a), &p(&b)).iter().map(Diff::text).collect();
        assert_eq!(d, ["a.html · image: плитка x=64 y=896 (64 px)"]);
    }

    /// Ожидания сняты со страниц целиком: высота короткой страницы — окно, длинные выше него.
    #[test]
    fn expected_images_are_whole_pages() {
        let (_, p) = parse_expected(&std::fs::read_to_string(expected_path()).unwrap()).unwrap();
        let h = |k: &Kinds| k.get("image").map(|l| l[0].split([',', 'x']).nth(1).unwrap().parse::<u32>().unwrap());
        let window = p.values().filter_map(h).min().unwrap();
        for n in ["geom/32-long-page.html", "parity/intl.html"] {
            assert!(h(&p[n]).unwrap() > window, "{n} снята одним экраном");
        }
        assert_eq!(hollow(&p), Vec::<String>::new());
    }

    #[test]
    fn empty_output_and_changes_are_named() {
        let l = |s: &str| vec![s.to_string()];
        let k = |t: &str, d: &str, i: &str| Pages::from([("a.html".into(), Kinds::from([("text".into(), l(t)), ("dom".into(), l(d)), ("image".into(), l(i))]))]);
        let full = k("a", "<html><body class=x><p>a</p></body></html>", "1x1, каналов 4, плитка 64");
        assert_eq!(hollow(&full), Vec::<String>::new());
        let none = k(" ", "<html><head></head><body></body></html>", "1x1, каналов 4, плитка 64, одноцветный");
        assert_eq!(hollow(&none), ["a.html · dom", "a.html · image", "a.html · text"]);
        assert_eq!(hollow(&k("a", "", "1x1")), ["a.html · dom"]);
        assert_eq!(changed(&full, &full), Vec::<String>::new());
        let mut new = none.clone();
        new.get_mut("a.html").unwrap().remove("dom");
        new.insert("b.html".into(), Kinds::from([("net".into(), l("GET /"))]));
        assert_eq!(changed(&full, &new), ["a.html: dom (убран), image, text", "b.html: net (новый)"]);
    }

    #[test]
    fn renamed_font_keeps_other_tables() {
        let f = read(&root().join(HOST_FONT)).unwrap();
        let g = rename_font(&f, "Times New Roman").unwrap();
        assert_eq!(g, rename_font(&f, "Times New Roman").unwrap());
        assert!(g.windows(8).any(|w| w == b"\0T\0i\0m\0e"));
        assert_eq!(g[..12], f[..12]);
        assert!(rename_font(b"abc", "x").is_err());
    }

    #[test]
    fn arguments() {
        let p = |a: &[&str]| parse_args(&a.iter().map(ToString::to_string).collect::<Vec<_>>());
        assert!(p(&["--update", "--page", "x"]).is_err());
        assert!(p(&["--update", "/x/untra.exe"]).is_err());
        assert!(p(&["--update", "/x/untra"]).is_err(), "ожидания снимает только своя сборка");
        assert!(p(&["--bogus"]).is_err());
        assert_eq!(p(&["/x/untra", "--page", "net"]).unwrap().page.as_deref(), Some("net"));
    }

    #[test]
    fn values_script_exclusions_are_found() {
        assert!(values_script().is_ok());
    }
}
