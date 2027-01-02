//! Ворота `./x sites`: «работает так же» на обычных сайтах. Эталонный Chrome один раз грузит
//! сайт и пишет ответы сети в архив (`record`); затем Chrome и untra гоняются из архива через
//! локальный прокси воспроизведения (CONNECT + свой CA), наблюдения сравниваются. Вне ratchet.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{File, TryLockError};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair, PublicKeyData,
    KeyUsagePurpose,
};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use untra_profile::{Profile, derive};

use crate::Out;
use crate::collect::{self, Chrome};

const SITES_TOML: &str = include_str!("../sites/sites.toml");
const OBSERVE_JS: &str = include_str!("../sites/observe.js");
const BASE: &str = "/Volumes/Untra/tmp/sites";
/// Каталог архивов windows-x64 внутри `BASE` (по сайту на подкаталог); linux-архивы лежат в `BASE/<сайт>`.
const WIN_ARCHIVES: &str = "archives-windows-x64";
/// Предел ожидания untra, если у эталона нет `settle_ms` (старые наблюдения).
const SETTLE_DEFAULT_MS: u64 = 5000;
/// Сколько ждать блокировку сайта, занятую другим запуском; дальше — отказ.
const LOCK_WAIT: Duration = Duration::from_secs(10);

/// Платформа ворот windows-x64: Chrome снимается настоящим chrome.exe (CfT, мост ADR 076), а не локальным Linux.
fn win_gate() -> bool {
    collect::gate_platform() == collect::WIN_PLATFORM
}

/// Суффикс файлов наблюдений платформы: на windows-x64 они лежат рядом с linux, не затирая их.
fn plat_suffix() -> String {
    if win_gate() { format!("-{}", collect::WIN_PLATFORM) } else { String::new() }
}

/// Условия обеих сторон — из профиля, с которым идёт untra.
pub(crate) fn ref_conditions() -> Result<Profile, String> {
    let p = collect::ref_profile();
    let t = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    untra_profile::load(&t).map_err(|e| format!("{}: {e}", p.display()))
}

/// Что должна увидеть страница (порядок — как `view` в observe.js), последним — заголовок Accept-Language.
pub(crate) fn expected_view(p: &Profile) -> Vec<(&'static str, Value)> {
    let s = &p.screen;
    vec![
        ("ширина окна", json!(s.window.inner_width)),
        ("высота окна", json!(s.window.inner_height)),
        ("DPR", json!(s.device_pixel_ratio)),
        ("ширина экрана", json!(s.width)),
        ("высота экрана", json!(s.height)),
        ("язык", json!(derive::navigator_language(p))),
        ("часовой пояс", json!(p.locale.timezone)),
        ("платформа", json!(derive::navigator_platform(p.meta.os.family, p.meta.os.arch))),
        ("UA", json!(p.net.user_agent)),
        ("языки", json!(p.locale.languages.join(","))),
        ("Accept-Language", json!(p.net.accept_language)),
    ]
}

/// Несовпадение условий страницы с профилем: сравнение бессмысленно, это ошибка запуска, а не строка таблицы.
pub(crate) fn check_view(who: &str, obs: &Value, p: &Profile) -> Result<(), String> {
    let mut bad = Vec::new();
    for (i, (name, want)) in expected_view(p).into_iter().enumerate() {
        let got = if name == "Accept-Language" { &obs["accept_language"] } else { &obs["view"][i] };
        let same = match (want.as_f64(), got.as_f64()) {
            (Some(a), Some(b)) => a == b,
            _ => want == *got,
        };
        if !same {
            bad.push(format!("{name}: {got} вместо {want}"));
        }
    }
    if bad.is_empty() { Ok(()) } else { Err(format!("{who}: условия не совпали с профилем ({})", bad.join("; "))) }
}

/// Ожидание обеих сторон: Chrome — `load` и тишина сети `QUIET_WINDOWS` окон по 0,5 с, untra —
/// пустой цикл событий; предел один и тот же.
const LIMIT_S: u64 = 20;
const QUIET_WINDOWS: u32 = 4;
const NOT_FOUND: &str = "untra-sites: нет в архиве";

mod probe;
pub(crate) mod show;

// ---------- список сайтов ----------

pub(crate) struct Site {
    pub(crate) name: String,
    pub(crate) url: String,
    selectors: Vec<String>,
    scenario: String,
    pub(crate) skip: Option<String>,
}

pub(crate) fn load_sites() -> Result<Vec<Site>, String> {
    let t: toml::Table = SITES_TOML.parse().map_err(|e| format!("sites.toml: {e}"))?;
    let list = t.get("site").and_then(|v| v.as_array()).ok_or("sites.toml: нет [[site]]")?;
    let mut out = Vec::new();
    for s in list {
        let get = |k: &str| s.get(k).and_then(|v| v.as_str()).map(str::to_string);
        out.push(Site {
            name: get("name").ok_or("sites.toml: нет name")?,
            url: get("url").ok_or("sites.toml: нет url")?,
            selectors: s
                .get("selectors")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                .unwrap_or_default(),
            scenario: get("scenario").ok_or("sites.toml: нет scenario")?,
            skip: get("skip"),
        });
    }
    Ok(out)
}

/// Где лежат архив и эталонное наблюдение сайта на платформе ворот.
struct Dirs {
    /// Архив, который пишет `sites record`.
    cur: PathBuf,
    /// Временные каталоги записи, свои у каждой платформы: брошенный `old` возвращается на место `cur`.
    old: PathBuf,
    new: PathBuf,
    /// Наблюдение Chrome.
    obs: PathBuf,
    /// Только windows-x64: общий (linux) архив, пока своего нет.
    common: Option<PathBuf>,
    /// `old` linux-записи: в её каталоге лежат и наблюдения windows-x64.
    linux_old: PathBuf,
    /// Файл блокировки сайта, один на обе платформы: наблюдения windows-x64 лежат в каталоге linux-архива.
    lock: PathBuf,
    lock_wait: Duration,
}

impl Dirs {
    fn at(base: &Path, name: &str, win: bool) -> Dirs {
        let (plat, common) = (if win { collect::WIN_PLATFORM } else { "linux" }, base.join(name));
        let side = |kind: &str| base.join(format!(".{kind}-{plat}-{name}"));
        let obs = common.join(if win { format!("chrome-{plat}.json") } else { "chrome.json".into() });
        let cur = if win { base.join(WIN_ARCHIVES).join(name) } else { common.clone() };
        let (linux_old, lock) = (base.join(format!(".old-linux-{name}")), base.join(format!(".lock-{name}")));
        Dirs { cur, old: side("old"), new: side("new"), obs, common: win.then_some(common), linux_old, lock, lock_wait: LOCK_WAIT }
    }
    /// Архив для воспроизведения. Свой архив, оставшийся только в `old`, общим не подменяется: чтение откажет.
    fn arch(&self) -> &Path {
        let own = || self.cur.join("archive.json").exists();
        match &self.common {
            // второй раз — на случай замены, которая закончилась между двумя первыми проверками
            Some(c) if !own() && !self.old.exists() && !own() => c,
            _ => &self.cur,
        }
    }
    fn restore(&self) -> Result<(), String> {
        restore_old(&self.cur, &self.old)
    }
    fn lock(&self) -> Result<File, String> {
        lock_site(&self.lock, self.lock_wait)
    }
    /// Оставшаяся прежняя копия, если она есть: для сообщения о пропавшем наблюдении.
    fn leftover(&self) -> String {
        let old = [&self.old, &self.linux_old].into_iter().find(|p| p.exists());
        old.map_or_else(String::new, |p| format!("; осталась прежняя копия: {}", p.display()))
    }
}

/// Исключительная блокировка сайта до закрытия файла. Занята дольше `wait` — отказ.
fn lock_site(path: &Path, wait: Duration) -> Result<File, String> {
    let e = |x: std::io::Error| format!("блокировка {}: {x}", path.display());
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).map_err(e)?;
    }
    let f = File::options().create(true).truncate(false).write(true).open(path).map_err(e)?;
    let end = Instant::now() + wait;
    loop {
        match f.try_lock() {
            Ok(()) => return Ok(f),
            Err(TryLockError::WouldBlock) if Instant::now() < end => std::thread::sleep(Duration::from_millis(50)),
            Err(TryLockError::WouldBlock) => {
                return Err(format!("архив занят другим запуском ./x sites, повторите позже (блокировка {})", path.display()));
            }
            Err(TryLockError::Error(x)) => return Err(e(x)),
        }
    }
}

impl Site {
    fn dir(&self) -> PathBuf {
        Path::new(BASE).join(&self.name)
    }
    fn dirs(&self) -> Dirs {
        Dirs::at(Path::new(BASE), &self.name, win_gate())
    }
    /// Архив для воспроизведения: на windows-x64 — собственный, если записан, иначе общий (linux).
    pub(super) fn arch_dir(&self) -> PathBuf {
        self.dirs().arch().to_path_buf()
    }
    fn expr(&self) -> String {
        self.expr_with(OBSERVE_JS)
    }
    fn expr_with(&self, observe_js: &str) -> String {
        format!(
            "({observe_js})({}, async function(waitFor){{ {} }})",
            json!(self.selectors),
            self.scenario
        )
    }
}

// ---------- архив ----------

pub(crate) struct Entry {
    pub(crate) method: String,
    pub(crate) url: String,
    pub(crate) status: u16,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
    /// Сбой сети, которого Chrome достиг при записи (`Network.loadingFailed`, ответа сервера нет): воспроизводится он же.
    error: Option<String>,
    /// Кто сделал запрос (тип инициатора и скрипт); нужен только при сверке сеансов записи, в архив не пишется.
    by: String,
}

#[derive(Default)]
pub(crate) struct Archive {
    pub(crate) main: String,
    pub(crate) entries: Vec<Entry>,
    /// Образцы «МЕТОД адрес», где `~` стоит только на позициях, различавшихся между двумя сеансами записи.
    volatile: Vec<String>,
    /// «МЕТОД адрес» запросов Chrome в проверочном воспроизведении при записи, которых нет в архиве: свидетели
    /// образцов (`proven_pattern`), ответов у них нет.
    seen: Vec<String>,
}

fn strip_fragment(u: &str) -> &str {
    u.split('#').next().unwrap_or(u)
}

/// Адрес без строки запроса: в ней бывают идентификаторы, в сообщения она не идёт.
fn bare(u: &str) -> &str {
    u.split(['?', '#']).next().unwrap_or(u)
}

impl Archive {
    fn save(&self, dir: &Path) -> Result<(), String> {
        let _ = std::fs::remove_dir_all(dir.join("b"));
        std::fs::create_dir_all(dir.join("b")).map_err(|e| e.to_string())?;
        let mut list = Vec::new();
        for (i, e) in self.entries.iter().enumerate() {
            std::fs::write(dir.join("b").join(i.to_string()), &e.body).map_err(|x| x.to_string())?;
            list.push(json!({"method": e.method, "url": e.url, "status": e.status, "headers": e.headers, "body": i, "error": e.error}));
        }
        let v = json!({"main": self.main, "entries": list, "volatile": self.volatile, "seen": self.seen});
        std::fs::write(dir.join("archive.json"), collect::pretty(&v)).map_err(|e| e.to_string())?;
        scrub_dirs(&[dir.to_path_buf()]).map(|_| ())
    }

    pub(crate) fn load(dir: &Path) -> Result<Archive, String> {
        let text = std::fs::read_to_string(dir.join("archive.json"))
            .map_err(|e| format!("нет архива {} ({e}); сначала ./x sites record", dir.display()))?;
        let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        let mut a = Archive {
            main: v["main"].as_str().unwrap_or("").to_string(),
            entries: Vec::new(),
            volatile: v["volatile"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect(),
            seen: v["seen"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect(),
        };
        for e in v["entries"].as_array().ok_or("архив: нет entries")? {
            let headers = e["headers"]
                .as_array()
                .map(|h| {
                    h.iter()
                        .filter_map(|p| Some((p[0].as_str()?.to_string(), p[1].as_str()?.to_string())))
                        .collect()
                })
                .unwrap_or_default();
            let error = e["error"].as_str().map(str::to_string);
            // прежняя запись принимала блокировку самим Chrome (ORB, отмена) за сбой сети; ответа сервера в ней нет
            if error.as_deref().is_some_and(|x| !is_network_failure(x)) {
                continue;
            }
            let url = e["url"].as_str().unwrap_or("").to_string();
            let n = e["body"].as_u64().ok_or(format!("{}: у ответа {} нет тела", dir.display(), bare(&url)))?;
            let file = dir.join("b").join(n.to_string());
            a.entries.push(Entry {
                method: e["method"].as_str().unwrap_or("GET").to_string(),
                url,
                status: e["status"].as_u64().unwrap_or(200) as u16,
                headers,
                body: std::fs::read(&file).map_err(|x| format!("тело ответа {}: {x}", file.display()))?,
                error,
                by: String::new(),
            });
        }
        let pats = std::mem::take(&mut a.volatile);
        a.volatile = pats.into_iter().filter(|p| proven_pattern(&a, p)).collect();
        Ok(a)
    }
}

fn path_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let rest = rest.find('/').map_or("", |i| &rest[i..]);
    rest.split(['?', '#']).next().unwrap_or("")
}

fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split(['/', ':', '?']).next().unwrap_or("")
}

/// Собственные запросы Chrome (время, проверка связи, обновления): к странице не относятся.
const CHROME_INTERNAL: &[&str] = &[
    "clients2.google.com",
    "www.google.com",
    "connectivitycheck.gstatic.com",
    "update.googleapis.com",
    "optimizationguide-pa.googleapis.com",
    "safebrowsing.googleapis.com",
    "content-autofill.googleapis.com",
    "accounts.google.com",
    "edgedl.me.gvt1.com",
    "redirector.gvt1.com",
];

/// Метка вида «случайный идентификатор»: UUID или шестнадцатеричная строка от 32 знаков.
fn is_random_id(t: &str) -> bool {
    let hex = |s: &str| s.bytes().all(|b| b.is_ascii_hexdigit());
    let uuid = t.len() == 36 && t.split('-').map(str::len).eq([8, 4, 4, 4, 12]) && t.split('-').all(hex);
    uuid || (t.len() >= 32 && hex(t))
}

/// Адрес по позициям: метки узла, сегменты пути, пары запроса (значение — `None`, если нет `=`).
struct Parts {
    scheme: String,
    host: Vec<String>,
    path: Vec<String>,
    query: Vec<(String, Option<String>)>,
}

fn parts(url: &str) -> Parts {
    let url = strip_fragment(url);
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let (rest, q) = rest.split_once('?').map_or((rest, None), |(a, b)| (a, Some(b)));
    let (host, path) = rest.split_once('/').map_or((rest, ""), |(h, p)| (h, p));
    Parts {
        scheme: scheme.to_string(),
        host: host.split('.').map(str::to_string).collect(),
        path: path.split('/').map(str::to_string).collect(),
        query: q
            .map(|q| q.split('&').map(|p| p.split_once('=').map_or((p.to_string(), None), |(k, v)| (k.to_string(), Some(v.to_string())))).collect())
            .unwrap_or_default(),
    }
}

impl Parts {
    fn render(&self) -> String {
        let mut s = format!("{}://{}/{}", self.scheme, self.host.join("."), self.path.join("/"));
        if !self.query.is_empty() {
            let q: Vec<String> = self.query.iter().map(|(k, v)| v.as_ref().map_or(k.clone(), |v| format!("{k}={v}"))).collect();
            s.push('?');
            s.push_str(&q.join("&"));
        }
        s
    }
    fn same_shape(&self, o: &Parts) -> bool {
        self.scheme == o.scheme
            && self.host.len() == o.host.len()
            && self.path.len() == o.path.len()
            && self.query.len() == o.query.len()
            && self.query.iter().zip(&o.query).all(|(a, b)| a.0 == b.0 && a.1.is_some() == b.1.is_some())
    }
}

/// Значение, которое само выглядит одноразовым: идентификатор, время, случайное число или длинный набор с цифрами.
/// Короткое слово или номер (`page=1`) — нет; адрес, путь и текст (`is_text`) — тоже нет: они называют ресурс.
fn is_nonce(v: &str) -> bool {
    let v = percent_decode(v);
    let digits = v.bytes().filter(u8::is_ascii_digit).count();
    is_random_id(&v) || (digits >= 7 && v.bytes().all(|b| b.is_ascii_digit() || b == b'.')) || (v.len() >= 16 && digits > 0 && !is_text(&v))
}

/// `%XX` → байт; неверные последовательности остаются как есть.
fn percent_decode(v: &str) -> String {
    let b = v.as_bytes();
    let hex = |i: usize| b.get(i).and_then(|c| char::from(*c).to_digit(16));
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        match (b[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Раскодированное значение — адрес, путь или текст: `://`, `/` в начале, пробел, не-ASCII, либо слово от четырёх букв
/// одного регистра (первая может быть заглавной) между знаками. Ошибка в эту сторону оставляет запрос промахом.
fn is_text(v: &str) -> bool {
    let word = |w: &str| w.len() >= 4 && w.bytes().all(|b| b.is_ascii_alphabetic()) && w.bytes().skip(1).all(|b| b.is_ascii_lowercase());
    v.contains("://") || v.starts_with('/') || !v.bytes().all(|b| b.is_ascii_graphic()) || v.split(|c: char| !c.is_ascii_alphanumeric()).any(word)
}

/// Метка пары запроса, которой у того же запроса может не быть (в ключе образца).
const OPTIONAL: &str = "~?";
/// Столько пар запроса может отсутствовать у одного из двух адресов того же запроса.
const MAX_OPTIONAL: usize = 2;

/// Образец по двум адресам, записанным в разных сеансах: `~` только там, где они различаются. Метка узла и сегмент
/// пути — только случайные идентификаторы. Значение параметра — одноразовое (`is_nonce`); прочие различия (счётчик
/// миллисекунд в маяке) допустимы, лишь когда тот же запрос опознан не меньше чем по двум одноразовым позициям.
/// Пара, которая есть только у одного из адресов (не больше двух, порядок остальных тот же), становится
/// необязательной (`~?ключ`) — и тоже лишь при двух одноразовых позициях.
/// Возвращает образец и число различий; `None`, если адреса — не один и тот же запрос.
fn diff_pattern(a: &str, b: &str) -> Option<(String, usize)> {
    let (pa, pb) = (parts(a), parts(b));
    if pa.same_shape(&pb) {
        return diff_parts(&pa, &pb, 1).map(|(p, n)| (p.render(), n));
    }
    let (long, short) = if pa.query.len() > pb.query.len() { (pa, pb) } else { (pb, pa) };
    let extra = long.query.len() - short.query.len();
    if extra == 0 || extra > MAX_OPTIONAL {
        return None;
    }
    let (mut kept, mut missing) = (Vec::new(), Vec::new());
    for (i, q) in long.query.iter().enumerate() {
        match short.query.get(kept.len()) {
            Some(s) if s.0 == q.0 => kept.push(q.clone()),
            _ => missing.push((i, q.clone())),
        }
    }
    if kept.len() != short.query.len() {
        return None;
    }
    let reduced = Parts { scheme: long.scheme, host: long.host, path: long.path, query: kept };
    if !reduced.same_shape(&short) {
        return None;
    }
    let (mut out, n) = diff_parts(&reduced, &short, 2)?;
    for (i, (k, v)) in missing {
        out.query.insert(i, (format!("{OPTIONAL}{k}"), v));
    }
    Some((out.render(), n + extra))
}

/// Различия двух адресов одной формы; `min` — сколько одноразовых позиций нужно, чтобы опознать запрос.
fn diff_parts(pa: &Parts, pb: &Parts, min: usize) -> Option<(Parts, usize)> {
    let mut out = Parts { scheme: pa.scheme.clone(), host: Vec::new(), path: Vec::new(), query: Vec::new() };
    let (mut nonce, mut weak) = (0, 0);
    let mut tok = |x: &str, y: &str| -> Option<String> {
        if x == y {
            return Some(x.to_string());
        }
        nonce += 1;
        (is_random_id(x) && is_random_id(y)).then(|| "~".to_string())
    };
    for (x, y) in pa.host.iter().zip(&pb.host) {
        out.host.push(tok(x, y)?);
    }
    for (x, y) in pa.path.iter().zip(&pb.path) {
        out.path.push(tok(x, y)?);
    }
    for (x, y) in pa.query.iter().zip(&pb.query) {
        let v = match (&x.1, &y.1) {
            (Some(m), Some(n)) if m != n => {
                if is_nonce(m) && is_nonce(n) {
                    nonce += 1;
                } else {
                    weak += 1;
                }
                Some("~".to_string())
            }
            (v, _) => v.clone(),
        };
        out.query.push((x.0.clone(), v));
    }
    let need = if weak > 0 { min.max(2) } else { min };
    (nonce >= need).then_some((out, nonce + weak))
}

/// Позиции образца, не заданные дословно: `~` в метке узла, сегменте пути или значении и необязательные пары.
/// Позиция — вид, ключ и номер среди одноимённых.
fn wildcards(p: &Parts) -> BTreeSet<(char, String, usize)> {
    let mut out = BTreeSet::new();
    for (i, t) in p.host.iter().enumerate().filter(|(_, t)| *t == "~") {
        out.insert(('h', t.clone(), i));
    }
    for (i, t) in p.path.iter().enumerate().filter(|(_, t)| *t == "~") {
        out.insert(('p', t.clone(), i));
    }
    let mut nth: HashMap<&str, usize> = HashMap::new();
    for (k, v) in &p.query {
        let key = k.strip_prefix(OPTIONAL).unwrap_or(k);
        let n = nth.entry(key).or_insert(0);
        if v.as_deref() == Some("~") {
            out.insert(('q', key.to_string(), *n));
        }
        if k.starts_with(OPTIONAL) {
            out.insert(('o', key.to_string(), *n));
        }
        *n += 1;
    }
    out
}

/// Расширяет `p` позициями `w`, доказанными другим образцом того же запроса.
fn widen(p: &mut Parts, w: &BTreeSet<(char, String, usize)>) {
    for (i, t) in p.host.iter_mut().enumerate() {
        if w.contains(&('h', "~".to_string(), i)) {
            *t = "~".to_string();
        }
    }
    for (i, t) in p.path.iter_mut().enumerate() {
        if w.contains(&('p', "~".to_string(), i)) {
            *t = "~".to_string();
        }
    }
    let mut nth: HashMap<String, usize> = HashMap::new();
    for (k, v) in &mut p.query {
        let key = k.strip_prefix(OPTIONAL).unwrap_or(k).to_string();
        let n = nth.entry(key.clone()).or_insert(0);
        if v.is_some() && w.contains(&('q', key.clone(), *n)) {
            *v = Some("~".to_string());
        }
        if w.contains(&('o', key.clone(), *n)) {
            *k = format!("{OPTIONAL}{key}");
        }
        *n += 1;
    }
}

/// Образцы архива, разобранные для сопоставления.
#[derive(Default)]
struct Vols(Vec<(String, String, Parts)>);

impl Vols {
    fn new(pats: &[String]) -> Vols {
        let mut v: Vec<(String, String, Parts)> =
            pats.iter().filter_map(|p| p.split_once(' ').map(|(m, u)| (m.to_string(), p.clone(), parts(u)))).collect();
        // сначала самый общий: запросы одного вида должны приходить к одному образцу
        v.sort_by_cached_key(|x| std::cmp::Reverse(wildcards(&x.2).len()));
        Vols(v)
    }
    /// Образец, под который подходит запрос: все позиции равны, кроме `~` (там — случайный идентификатор / любое значение запроса).
    fn find(&self, method: &str, url: &str) -> Option<&str> {
        let u = parts(url);
        self.0.iter().find(|(m, _, p)| m == method && matches_pattern(p, &u)).map(|(_, t, _)| t.as_str())
    }
}

fn matches_pattern(p: &Parts, u: &Parts) -> bool {
    let tok = |a: &String, b: &String| a == b || (a == "~" && is_random_id(b));
    if p.scheme != u.scheme
        || p.host.len() != u.host.len()
        || p.path.len() != u.path.len()
        || !p.host.iter().zip(&u.host).all(|(a, b)| tok(a, b))
        || !p.path.iter().zip(&u.path).all(|(a, b)| tok(a, b))
    {
        return false;
    }
    let mut rest = u.query.iter().peekable();
    for (k, v) in &p.query {
        let key = k.strip_prefix(OPTIONAL).unwrap_or(k);
        let same = |x: &&(String, Option<String>)| x.0 == key && x.1.is_some() == v.is_some() && (x.1 == *v || v.as_deref() == Some("~"));
        if rest.next_if(same).is_none() && !k.starts_with(OPTIONAL) {
            return false;
        }
    }
    rest.next().is_none()
}

/// Тот же инициатор в двух сеансах: тот же тип, а скрипт — тот же или отличается только случайными
/// позициями (документ на поддомене-uuid, новом на каждую загрузку: его подресурсы иначе не сопоставить).
fn same_initiator(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (a.split_once(' '), b.split_once(' ')) {
        (Some((ta, ua)), Some((tb, ub))) => ta == tb && !ua.is_empty() && diff_pattern(ua, ub).is_some(),
        _ => false,
    }
}

/// Образцы по двум сеансам записи: адреса, которые есть только в одном из них, попарно (метод, вид).
fn volatile_patterns(a: &Archive, b: &Archive) -> Vec<String> {
    let key = |e: &Entry| format!("{} {}", e.method, strip_fragment(&e.url));
    let mut left_b: Vec<&Entry> = Vec::new();
    let mut count: HashMap<String, usize> = HashMap::new();
    for e in &a.entries {
        *count.entry(key(e)).or_insert(0) += 1;
    }
    for e in &b.entries {
        match count.get_mut(&key(e)) {
            Some(n) if *n > 0 => *n -= 1,
            _ => left_b.push(e),
        }
    }
    let mut left_a: Vec<&Entry> = Vec::new();
    let mut countb: HashMap<String, usize> = HashMap::new();
    for e in &b.entries {
        *countb.entry(key(e)).or_insert(0) += 1;
    }
    for e in &a.entries {
        match countb.get_mut(&key(e)) {
            Some(n) if *n > 0 => *n -= 1,
            _ => left_a.push(e),
        }
    }
    // один и тот же запрос — тот же метод, вид адреса и инициатор; из нескольких кандидатов — с наименьшим числом различий
    let mut pairs = Vec::new();
    for (i, ea) in left_a.iter().enumerate() {
        for (j, eb) in left_b.iter().enumerate() {
            if ea.method == eb.method
                && same_initiator(&ea.by, &eb.by)
                && let Some((p, n)) = diff_pattern(&ea.url, &eb.url)
            {
                pairs.push((n, i.abs_diff(j), i, j, format!("{} {p}", ea.method)));
            }
        }
    }
    pairs.sort();
    let (mut used_a, mut used_b) = (BTreeSet::new(), BTreeSet::new());
    let mut out: BTreeSet<String> = BTreeSet::new();
    for (_, _, i, j, p) in pairs {
        if !used_a.contains(&i) && !used_b.contains(&j) {
            used_a.insert(i);
            used_b.insert(j);
            out.insert(p);
        }
    }
    out.into_iter().collect()
}

/// Образец действителен, только если каждую его недословную позицию показала пара настоящих запросов того же вида:
/// ответы архива и свидетели `seen` (архивы, записанные по прежнему правилу, могли содержать лишние `~`).
fn proven_pattern(a: &Archive, pat: &str) -> bool {
    let Some((_, url)) = pat.split_once(' ') else { return false };
    let want = wildcards(&parts(url));
    let one = Vols::new(&[pat.to_string()]);
    let seen = a.seen.iter().filter_map(|r| r.split_once(' '));
    let list: Vec<(&str, &str)> =
        a.entries.iter().map(|e| (e.method.as_str(), e.url.as_str())).chain(seen).filter(|(m, u)| one.find(m, u).is_some()).collect();
    let mut got = BTreeSet::new();
    for (i, x) in list.iter().enumerate() {
        for y in &list[i + 1..] {
            if let Some((p, _)) = diff_pattern(x.1, y.1) {
                got.extend(wildcards(&parts(&p)));
            }
        }
    }
    !want.is_empty() && want.is_subset(&got)
}

/// Значения пар запроса по ключу и номеру среди одноимённых (как в `wildcards`).
fn values(p: &Parts) -> HashMap<(&str, usize), &str> {
    let mut nth: HashMap<&str, usize> = HashMap::new();
    let mut out = HashMap::new();
    for (k, v) in &p.query {
        let n = nth.entry(k).or_insert(0);
        out.insert((k.as_str(), *n), v.as_deref().unwrap_or(""));
        *n += 1;
    }
    out
}

/// Образцы по проверочному воспроизведению: запрос Chrome без ответа в архиве и ближайший записанный запрос того же
/// метода, инициатора и типа (`by`: запрос → его инициаторы). К различиям этой пары добавляются позиции, уже доказанные
/// для него сеансами записи; различие не одноразовых значений, которого записи не доказали (`en=scroll`), — другой
/// запрос: он остаётся промахом.
fn replay_patterns(a: &Archive, miss: &BTreeSet<String>, by: &Value) -> Vec<(String, String)> {
    let known = Vols::new(&a.volatile);
    let mut out = Vec::new();
    for r in miss {
        let Some((m, u)) = r.split_once(' ') else { continue };
        let own = str_set(&by[r]);
        let missed = parts(u);
        let best = a
            .entries
            .iter()
            .filter(|e| e.method == m && own.iter().any(|b| same_initiator(&e.by, b)))
            .filter_map(|e| {
                let (p, n) = diff_pattern(&e.url, u)?;
                let (mut p, target) = (parts(&p), parts(&e.url));
                let proven: Vec<_> = known.0.iter().filter(|(km, _, k)| km == m && matches_pattern(k, &target)).map(|x| wildcards(&x.2)).collect();
                let (x, y) = (values(&target), values(&missed));
                let nonce = |w: &(char, String, usize)| {
                    let at = (w.1.as_str(), w.2);
                    w.0 != 'q' || matches!((x.get(&at), y.get(&at)), (Some(x), Some(y)) if is_nonce(x) && is_nonce(y))
                };
                if !wildcards(&p).iter().all(|w| nonce(w) || proven.iter().any(|k| k.contains(w))) {
                    return None;
                }
                proven.iter().for_each(|k| widen(&mut p, k));
                Some((n, p))
            })
            .min_by_key(|x| x.0);
        if let Some((_, p)) = best {
            out.push((format!("{m} {}", p.render()), r.clone()));
        }
    }
    out
}

/// Индексы записей по ключу `МЕТОД url`; запасной путь — образцы изменчивых позиций (`vol`).
struct Index {
    exact: HashMap<String, Vec<usize>>,
    vol: Vec<(String, Vec<usize>)>,
    pats: Vols,
}

impl Index {
    fn new(a: &Archive) -> Index {
        let mut ix = Index { exact: HashMap::new(), vol: Vec::new(), pats: Vols::new(&a.volatile) };
        for (i, e) in a.entries.iter().enumerate() {
            ix.exact.entry(format!("{} {}", e.method, strip_fragment(&e.url))).or_default().push(i);
        }
        for (_, text, _) in &ix.pats.0 {
            let one = Vols::new(std::slice::from_ref(text));
            let list: Vec<usize> = a.entries.iter().enumerate().filter(|(_, e)| one.find(&e.method, &e.url).is_some()).map(|(i, _)| i).collect();
            ix.vol.push((text.clone(), list));
        }
        ix
    }

    /// Ключ очереди и записи под запрос: точный адрес, иначе образец позиций, различавшихся между двумя сеансами записи Chrome.
    fn list(&self, method: &str, url: &str) -> Option<(String, &[usize])> {
        let m = if method == "HEAD" { "GET" } else { method };
        let key = format!("{m} {}", strip_fragment(url));
        if let Some(l) = self.exact.get(&key) {
            return Some((key, l));
        }
        let pat = self.pats.find(m, url)?;
        self.vol.iter().find(|(t, _)| t == pat).map(|(t, l)| (t.clone(), l.as_slice()))
    }
}

// ---------- прокси воспроизведения ----------

struct State {
    archive: Archive,
    index: Index,
    seen: Mutex<HashMap<String, usize>>,
    issuer: Mutex<Issuer<'static, KeyPair>>,
    certs: Mutex<HashMap<String, Arc<ServerConfig>>>,
    /// DER корневого CA: уходит в цепочке, иначе Chrome не видит его ключ в `spki-list`.
    ca_der: rustls::pki_types::CertificateDer<'static>,
    log: Mutex<Vec<(String, bool)>>,
    /// Accept-Language запроса главного документа.
    accept_language: Mutex<Option<String>>,
    /// Сторона Chrome: его собственные запросы (проверка связи, обновления) не считаются запросами страницы. У untra такого исключения нет.
    chrome_side: bool,
}

pub(crate) struct Replay {
    pub(crate) port: u16,
    pub(crate) ca_pem: String,
    spki_b64: String,
    st: Arc<State>,
}

impl Replay {
    /// (метод+URL, промах) в порядке прихода; запрос иконки вкладки не считается.
    pub(crate) fn requests(&self) -> Vec<(String, bool)> {
        self.st.log.lock().map(|l| l.clone()).unwrap_or_default()
    }
}

impl Replay {
    pub(crate) fn accept_language(&self) -> Option<String> {
        self.st.accept_language.lock().ok().and_then(|a| a.clone())
    }
}

/// Секунды от 1970 из даты HTTP (`Sun, 06 Nov 1994 08:49:37 GMT`, у cookie бывает `06-Nov-1994`).
fn http_secs(s: &str) -> Option<i64> {
    let t: Vec<&str> = s.split_once(',')?.1.split([' ', '-', ':']).filter(|x| !x.is_empty()).collect();
    let [d, m, y, hh, mm, ss, "GMT"] = t[..] else { return None };
    let n = |x: &str| x.parse::<i64>().ok();
    let m = MONTHS.iter().position(|x| x.eq_ignore_ascii_case(m))? as i64 + 1;
    let y = n(y).filter(|y| (1970..=9999).contains(y))? - i64::from(m <= 2);
    let days = y * 365 + y / 4 - y / 100 + y / 400 + (153 * ((m + 9) % 12) + 2) / 5 + n(d)? - 1 - 719_468;
    Some(days * 86_400 + n(hh)? * 3600 + n(mm)? * 60 + n(ss)?)
}

fn http_date(secs: i64) -> String {
    let (days, t) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = (mp + 2) % 12 + 1;
    let y = era * 400 + yoe + i64::from(m <= 2);
    let wd = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][days.rem_euclid(7) as usize];
    format!("{wd}, {:02} {} {y} {:02}:{:02}:{:02} GMT", doy - (153 * mp + 2) / 5 + 1, MONTHS[m as usize - 1], t / 3600, t / 60 % 60, t % 60)
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// Переносит даты ответов архива ко времени воспроизведения: иначе через `max-age` после записи кэш обеих сторон ведёт себя
/// не так, как при записи (ответы сразу устаревшие), а cookie с близким `expires` не ставятся. Время записи — самый поздний
/// `Date` архива (у ответов из CDN он старше записи; даты позже `now` больше чем на сутки — неверные часы сервера).
/// Сдвиг один на весь архив, промежутки между датами прежние.
fn shift_dates(a: &mut Archive, now: i64) {
    let dates = a.entries.iter().flat_map(|e| &e.headers).filter(|(k, _)| k.eq_ignore_ascii_case("date"));
    let Some(rec) = dates.filter_map(|(_, v)| http_secs(v)).filter(|d| *d <= now + 86_400).max() else { return };
    let by = now - rec;
    if by <= 0 {
        return;
    }
    // четырёхзначный год — предел записи даты: «навсегда» остаётся как есть
    let moved = |v: &str| http_secs(v).map(|t| t + by).filter(|t| *t < 253_402_300_800).map(http_date);
    for e in &mut a.entries {
        let own = e.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("date")).and_then(|(_, v)| http_secs(v)).unwrap_or(rec);
        for (k, v) in &mut e.headers {
            match k.to_ascii_lowercase().as_str() {
                "date" | "expires" | "last-modified" => {
                    if let Some(n) = moved(v) {
                        *v = n;
                    }
                }
                "set-cookie" => {
                    // прошедшая к своему ответу дата — удаление cookie, она остаётся прошедшей
                    let shift = |p: &str| {
                        let (n, d) = p.split_once('=')?;
                        http_secs(d.trim()).filter(|t| n.trim().eq_ignore_ascii_case("expires") && *t > own)?;
                        Some(format!("{n}={}", moved(d.trim())?))
                    };
                    *v = v.split(';').map(|p| shift(p).unwrap_or_else(|| p.to_string())).collect::<Vec<_>>().join(";");
                }
                _ => {}
            }
        }
    }
}

pub(crate) fn start_replay(mut archive: Archive, chrome_side: bool) -> Result<Replay, String> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|e| e.to_string())?;
    shift_dates(&mut archive, now.as_secs() as i64);
    let key = KeyPair::generate().map_err(|e| e.to_string())?;
    let mut p = CertificateParams::new(Vec::<String>::new()).map_err(|e| e.to_string())?;
    p.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    p.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    p.distinguished_name.push(DnType::CommonName, "untra sites CA");
    let ca = p.self_signed(&key).map_err(|e| e.to_string())?;
    let spki_b64 = crate::trap::b64(&Sha256::digest(key.subject_public_key_info()));
    let st = Arc::new(State {
        index: Index::new(&archive),
        archive,
        seen: Mutex::default(),
        issuer: Mutex::new(Issuer::new(p, key)),
        certs: Mutex::default(),
        ca_der: ca.der().clone(),
        log: Mutex::default(),
        accept_language: Mutex::default(),
        chrome_side,
    });
    let l = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let port = l.local_addr().map_err(|e| e.to_string())?.port();
    // прокси слушает в WSL; chrome.exe видит его на 127.0.0.1 Windows после проброса порта
    collect::win_wait_listen_for(port, chrome_side && win_gate())?;
    let s2 = st.clone();
    std::thread::spawn(move || {
        for c in l.incoming().flatten() {
            let s = s2.clone();
            std::thread::spawn(move || {
                let _ = conn(c, &s);
            });
        }
    });
    Ok(Replay { port, ca_pem: ca.pem(), spki_b64, st })
}

fn tls_config(st: &State, host: &str) -> Result<Arc<ServerConfig>, String> {
    if let Some(c) = st.certs.lock().map_err(|e| e.to_string())?.get(host) {
        return Ok(c.clone());
    }
    let key = KeyPair::generate().map_err(|e| e.to_string())?;
    let mut p = CertificateParams::new(vec![host.to_string()]).map_err(|e| e.to_string())?;
    p.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    let cert = {
        let issuer = st.issuer.lock().map_err(|e| e.to_string())?;
        p.signed_by(&key, &issuer).map_err(|e| e.to_string())?
    };
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut cfg = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .and_then(|b| {
            b.with_no_client_auth().with_single_cert(
                vec![cert.der().clone(), st.ca_der.clone()],
                PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der())),
            )
        })
        .map_err(|e| e.to_string())?;
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    let cfg = Arc::new(cfg);
    st.certs.lock().map_err(|e| e.to_string())?.insert(host.to_string(), cfg.clone());
    Ok(cfg)
}

struct Head {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
}

impl Head {
    fn get(&self, k: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v.as_str())
    }
}

fn read_head<R: BufRead>(r: &mut R) -> Result<Head, String> {
    let mut line = String::new();
    loop {
        line.clear();
        if r.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
            return Err("eof".into());
        }
        if !line.trim().is_empty() {
            break;
        }
    }
    let mut it = line.split_whitespace();
    let method = it.next().ok_or("пустая строка запроса")?.to_string();
    let target = it.next().ok_or("нет цели")?.to_string();
    let mut headers = Vec::new();
    loop {
        line.clear();
        if r.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
            return Err("eof".into());
        }
        let l = line.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    Ok(Head { method, target, headers })
}

fn skip_body<R: BufRead>(r: &mut R, h: &Head) -> Result<(), String> {
    let e = |x: std::io::Error| x.to_string();
    if h.get("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked")) {
        loop {
            let mut l = String::new();
            r.read_line(&mut l).map_err(e)?;
            let n = usize::from_str_radix(l.trim().split(';').next().unwrap_or("0"), 16).map_err(|x| x.to_string())?;
            let mut buf = vec![0u8; n + 2];
            r.read_exact(&mut buf).map_err(e)?;
            if n == 0 {
                return Ok(());
            }
        }
    }
    let n: u64 = h.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    std::io::copy(&mut r.take(n), &mut std::io::sink()).map(|_| ()).map_err(e)
}

fn reason(s: u16) -> &'static str {
    match s {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        206 => "Partial Content",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        410 => "Gone",
        416 => "Range Not Satisfiable",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "OK",
    }
}

/// Заголовки, которые сервер воспроизведения пишет сам или которые мешают воспроизведению.
const DROPPED: &[&str] = &[
    "content-length",
    "content-encoding",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "strict-transport-security",
    "alt-svc",
    "proxy-connection",
];

fn respond<W: Write>(w: &mut W, status: u16, headers: &[(String, String)], body: &[u8], head_only: bool) -> std::io::Result<()> {
    let mut o = format!("HTTP/1.1 {status} {}\r\n", reason(status));
    for (k, v) in headers {
        if !DROPPED.contains(&k.to_ascii_lowercase().as_str()) {
            o.push_str(&format!("{k}: {v}\r\n"));
        }
    }
    o.push_str(&format!("content-length: {}\r\nconnection: keep-alive\r\n\r\n", body.len()));
    // одной записью: заголовок отдельным пакетом задерживал бы тело (алгоритм Нейгла и отложенный ACK)
    let mut o = o.into_bytes();
    if !head_only {
        o.extend_from_slice(body);
    }
    w.write_all(&o)?;
    w.flush()
}

/// Сбой сети — то, что случилось до ответа сервера. Отмена самой страницей, ORB, CORS, CSP и прочие блокировки
/// браузера — не сбой: Chrome при воспроизведении повторит их сам по ответу сервера.
fn is_network_failure(err: &str) -> bool {
    err.starts_with("net::ERR_") && err != "net::ERR_ABORTED" && err != "net::ERR_FAILED" && !err.starts_with("net::ERR_BLOCKED_BY_")
}

/// Причина `Fetch.failRequest`, дающая в Chrome ровно записанную ошибку.
fn fail_reason(err: &str) -> Option<&'static str> {
    Some(match err {
        "net::ERR_TIMED_OUT" => "TimedOut",
        "net::ERR_ACCESS_DENIED" => "AccessDenied",
        "net::ERR_CONNECTION_CLOSED" => "ConnectionClosed",
        "net::ERR_CONNECTION_RESET" => "ConnectionReset",
        "net::ERR_CONNECTION_REFUSED" => "ConnectionRefused",
        "net::ERR_CONNECTION_ABORTED" => "ConnectionAborted",
        "net::ERR_CONNECTION_FAILED" => "ConnectionFailed",
        "net::ERR_NAME_NOT_RESOLVED" => "NameNotResolved",
        "net::ERR_INTERNET_DISCONNECTED" => "InternetDisconnected",
        "net::ERR_ADDRESS_UNREACHABLE" => "AddressUnreachable",
        _ => return None,
    })
}

/// Записанные сбои сети на стороне Chrome: запросы к этим адресам останавливаются доменом Fetch и получают ту же ошибку.
struct Fails<'a> {
    rp: &'a Replay,
    done: BTreeSet<String>,
}

impl<'a> Fails<'a> {
    fn start(ch: &mut Chrome, sid: &str, rp: &'a Replay) -> Result<Fails<'a>, String> {
        let a = &rp.st.archive;
        let mut pats = BTreeSet::new();
        for e in a.entries.iter().filter(|e| e.error.as_deref().and_then(fail_reason).is_some()) {
            let esc = strip_fragment(&e.url).replace('\\', "\\\\").replace('*', "\\*").replace('?', "\\?");
            pats.insert(esc);
            if let Some(p) = rp.st.index.pats.find(&e.method, &e.url) {
                let u = p.split_once(' ').map_or(p, |(_, u)| u);
                pats.insert(u.replace('\\', "\\\\").replace('*', "\\*").replace('?', "\\?").replace('~', "*"));
            }
        }
        if !pats.is_empty() {
            let list: Vec<Value> = pats.iter().map(|p| json!({"urlPattern": p, "requestStage": "Request"})).collect();
            ch.call("Fetch.enable", json!({"patterns": list}), Some(sid), 10)?;
        }
        Ok(Fails { rp, done: BTreeSet::new() })
    }

    fn any(&self) -> bool {
        self.rp.st.archive.entries.iter().any(|e| e.error.is_some())
    }

    /// Отвечает на остановленные запросы, пришедшие с прошлого раза.
    fn serve(&mut self, ch: &mut Chrome, sid: &str) -> Result<(), String> {
        let paused: Vec<(String, String, String)> = ch
            .events
            .iter()
            .filter(|e| e["method"] == "Fetch.requestPaused")
            .filter_map(|e| {
                let p = &e["params"];
                Some((p["requestId"].as_str()?.to_string(), p["request"]["method"].as_str()?.to_string(), p["request"]["url"].as_str()?.to_string()))
            })
            .filter(|(id, _, _)| !self.done.contains(id))
            .collect();
        for (id, m, u) in paused {
            let st = &self.rp.st;
            let reason = peek(st, &m, &u).and_then(|i| st.archive.entries[i].error.as_deref()).and_then(fail_reason);
            match reason {
                Some(r) => {
                    lookup(st, &m, &u);
                    if let Ok(mut l) = st.log.lock() {
                        l.push((format!("{m} {}", strip_fragment(&u)), false));
                    }
                    ch.call("Fetch.failRequest", json!({"requestId": id, "errorReason": r}), Some(sid), 10)?;
                }
                None => {
                    ch.call("Fetch.continueRequest", json!({"requestId": id}), Some(sid), 10)?;
                }
            }
            self.done.insert(id);
        }
        Ok(())
    }
}

/// `Chrome::pump`, во время которого остановленные запросы получают записанные сбои.
fn pump(ch: &mut Chrome, sid: &str, fails: &mut Option<Fails>, dur: Duration) -> Result<(), String> {
    let end = Instant::now() + dur;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(());
        }
        match fails {
            Some(f) if f.any() => {
                ch.pump(left.min(Duration::from_millis(50)));
                f.serve(ch, sid)?;
            }
            _ => ch.pump(left),
        }
    }
}

/// Записанные сбои, которые Chrome при воспроизведении увидел иначе: «адрес: было → стало».
fn fail_mismatch(a: &Archive, events: &[Value]) -> Vec<String> {
    let mut url: HashMap<&str, (&str, &str)> = HashMap::new();
    let mut out = BTreeSet::new();
    let ix = Index::new(a);
    for e in events {
        let p = &e["params"];
        let id = p["requestId"].as_str().unwrap_or("");
        match e["method"].as_str().unwrap_or("") {
            "Network.requestWillBeSent" => {
                url.insert(id, (p["request"]["method"].as_str().unwrap_or(""), p["request"]["url"].as_str().unwrap_or("")));
            }
            "Network.loadingFailed" => {
                let Some((m, u)) = url.get(id) else { continue };
                let list: Vec<&str> = ix.list(m, u).iter().flat_map(|(_, l)| l.iter()).filter_map(|i| a.entries[*i].error.as_deref()).collect();
                let got = p["errorText"].as_str().unwrap_or("");
                if !list.is_empty() && !list.contains(&got) {
                    out.insert(format!("{}: {} → {got}", bare(u), list[0]));
                }
            }
            _ => {}
        }
    }
    out.into_iter().collect()
}

/// Ответ, который достанется следующему такому запросу; очередь повторов не сдвигается.
fn peek(st: &State, method: &str, url: &str) -> Option<usize> {
    let (key, list) = st.index.list(method, url)?;
    let n = st.seen.lock().ok()?.get(&key).copied().unwrap_or(0);
    list.get(n.min(list.len().checked_sub(1)?)).copied()
}

fn lookup(st: &State, method: &str, url: &str) -> Option<usize> {
    let i = peek(st, method, url)?;
    let (key, _) = st.index.list(method, url)?;
    *st.seen.lock().ok()?.entry(key).or_insert(0) += 1;
    Some(i)
}

/// Ответ на `Range`: статус, заголовки, тело.
type Ranged = (u16, Vec<(String, String)>, Vec<u8>);

/// Запрос части ответа (RFC 9110 §14): `Range: bytes=…` к записанному полному ответу, если сам сервер при записи сообщал поддержку
/// диапазонов (`Accept-Ranges: bytes`, либо ответ 206, покрывающий весь ресурс). Возвращает 206 с `Content-Range` и нужным куском
/// или 416 с `Content-Range: bytes */длина`. `None` — заголовок игнорируется и отдаётся записанный ответ: нет поддержки при записи,
/// не GET, несколько диапазонов, непонятная или перевёрнутая запись (§14.2 велит её игнорировать), `If-Range` не совпал с записанным валидатором.
fn ranged(h: &Head, e: &Entry) -> Option<Ranged> {
    if h.method != "GET" {
        return None;
    }
    let spec = h.get("range")?.trim().strip_prefix("bytes=")?.trim();
    let hv = |n: &str| e.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| v.as_str());
    if let Some(ir) = h.get("if-range")
        && !(hv("etag") == Some(ir.trim()) && !ir.trim().starts_with("W/") || hv("last-modified") == Some(ir.trim()))
    {
        return None;
    }
    let total = e.body.len() as u64;
    match e.status {
        200 if hv("accept-ranges").is_some_and(|v| v.to_ascii_lowercase().contains("bytes")) => {}
        206 => {
            // записан ответ на запрос части: полным он считается, только если покрывает весь ресурс
            let cr = hv("content-range")?.strip_prefix("bytes ")?;
            let (r, t) = cr.split_once('/')?;
            let (a, b) = r.split_once('-')?;
            if (a.trim().parse::<u64>().ok()?, b.trim().parse::<u64>().ok()?, t.trim().parse::<u64>().ok()?) != (0, total.checked_sub(1)?, total) {
                return None;
            }
        }
        _ => return None,
    }
    if spec.contains(',') {
        return None;
    }
    let (a, b) = spec.split_once('-')?;
    let (a, b) = (a.trim(), b.trim());
    let bounds = match (a.is_empty(), b.is_empty()) {
        (false, _) => {
            let first: u64 = a.parse().ok()?;
            let last = if b.is_empty() { u64::MAX } else { b.parse().ok()? };
            if last < first {
                return None;
            }
            (first < total).then(|| (first, last.min(total - 1)))
        }
        (true, false) => {
            let n: u64 = b.parse().ok()?;
            (n > 0 && total > 0).then(|| (total.saturating_sub(n), total - 1))
        }
        (true, true) => return None,
    };
    let mut headers: Vec<(String, String)> = e.headers.iter().filter(|(k, _)| !k.eq_ignore_ascii_case("content-range")).cloned().collect();
    Some(match bounds {
        Some((first, last)) => {
            headers.push(("content-range".into(), format!("bytes {first}-{last}/{total}")));
            (206, headers, e.body[first as usize..=last as usize].to_vec())
        }
        None => {
            headers.push(("content-range".into(), format!("bytes */{total}")));
            (416, headers, Vec::new())
        }
    })
}

fn handle<S: Read + Write>(r: &mut BufReader<S>, h: &Head, base: Option<&str>, st: &State) -> Result<(), String> {
    skip_body(r, h)?;
    let url = match base {
        Some(b) => format!("{b}{}", h.target),
        None => h.target.clone(),
    };
    let head_only = h.method == "HEAD";
    let w = r.get_mut();
    let io = |e: std::io::Error| e.to_string();
    let hit = lookup(st, &h.method, &url);
    if strip_fragment(&url) == strip_fragment(&st.archive.main)
        && let (Some(l), Ok(mut a)) = (h.get("accept-language"), st.accept_language.lock())
    {
        a.get_or_insert(l.to_string());
    }
    let internal = st.chrome_side
        && CHROME_INTERNAL.contains(&host_of(&url))
        && !st.archive.entries.iter().any(|e| host_of(&e.url) == host_of(&url) && path_of(&e.url) == path_of(&url));
    if !internal
        && let Ok(mut l) = st.log.lock()
    {
        l.push((format!("{} {}", h.method, strip_fragment(&url)), hit.is_none() && h.method != "OPTIONS"));
    }
    match hit {
        // у Chrome записанную ошибку ставит `Fails`; сюда доходят untra (для страницы это тот же сбой сети)
        // и ошибки, которых в протоколе Chrome нет, — их совпадение проверяет `fail_mismatch`
        Some(i) if st.archive.entries[i].error.is_some() => Err(format!("сбой при записи: {}", st.archive.entries[i].error.as_deref().unwrap_or(""))),
        Some(i) => {
            let e = &st.archive.entries[i];
            match ranged(h, e) {
                Some((status, headers, body)) => respond(w, status, &headers, &body, head_only).map_err(io),
                None => respond(w, e.status, &e.headers, &e.body, head_only).map_err(io),
            }
        }
        None if h.method == "OPTIONS" => {
            let origin = h.get("origin").unwrap_or("*").to_string();
            let mut hs = vec![
                ("access-control-allow-origin".to_string(), origin),
                ("access-control-allow-credentials".to_string(), "true".to_string()),
                ("access-control-allow-methods".to_string(), h.get("access-control-request-method").unwrap_or("GET").to_string()),
                ("access-control-max-age".to_string(), "0".to_string()),
            ];
            if let Some(v) = h.get("access-control-request-headers") {
                hs.push(("access-control-allow-headers".to_string(), v.to_string()));
            }
            respond(w, 204, &hs, b"", false).map_err(io)
        }
        None => respond(w, 404, &[("content-type".to_string(), "text/plain".to_string())], NOT_FOUND.as_bytes(), head_only).map_err(io),
    }
}

fn serve_loop<S: Read + Write>(mut r: BufReader<S>, base: Option<&str>, st: &State) -> Result<(), String> {
    loop {
        let h = read_head(&mut r)?;
        handle(&mut r, &h, base, st)?;
        if h.get("connection").is_some_and(|v| v.eq_ignore_ascii_case("close")) {
            return Ok(());
        }
    }
}

fn conn(tcp: TcpStream, st: &State) -> Result<(), String> {
    tcp.set_read_timeout(Some(Duration::from_secs(60))).map_err(|e| e.to_string())?;
    tcp.set_nodelay(true).map_err(|e| e.to_string())?;
    let mut r = BufReader::new(tcp);
    loop {
        let h = read_head(&mut r)?;
        if h.method != "CONNECT" {
            handle(&mut r, &h, None, st)?;
            continue;
        }
        let (host, port) = h.target.rsplit_once(':').ok_or("CONNECT без порта")?;
        let (host, port) = (host.trim_matches(['[', ']']).to_ascii_lowercase(), port.to_string());
        let mut tcp = r.into_inner();
        tcp.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").map_err(|e| e.to_string())?;
        if port == "80" {
            return serve_loop(BufReader::new(tcp), Some(&format!("http://{host}")), st);
        }
        let base = if port == "443" { format!("https://{host}") } else { format!("https://{host}:{port}") };
        let tls = StreamOwned::new(ServerConnection::new(tls_config(st, &host)?).map_err(|e| e.to_string())?, tcp);
        return serve_loop(BufReader::new(tls), Some(&base), st);
    }
}

// ---------- Chrome ----------

pub(crate) fn b64_decode(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => continue,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

pub(crate) fn chrome_flags(proxy: Option<&Replay>, p: &Profile) -> Vec<String> {
    let mut v = vec![
        "--headless=new".to_string(),
        format!("--window-size={},{}", p.screen.window.inner_width, p.screen.window.inner_height),
        format!("--force-device-scale-factor={}", p.screen.device_pixel_ratio),
        "--disable-background-networking".to_string(),
        "--disable-component-update".to_string(),
        format!("--lang={}", derive::navigator_language(p)),
        // вложенные кадры другого сайта остаются в процессе страницы: их запросы видны в её Network и попадают в архив
        "--disable-site-isolation-trials".to_string(),
        "--disable-features=IsolateOrigins,site-per-process".to_string(),
    ];
    if let Some(r) = proxy {
        v.push(format!("--proxy-server=http://127.0.0.1:{}", r.port));
        v.push("--proxy-bypass-list=<-loopback>".to_string());
        v.push(format!("--ignore-certificate-errors-spki-list={}", r.spki_b64));
    }
    v
}

fn start_chrome(proxy: Option<&Replay>) -> Result<(Chrome, String), String> {
    let c = collect::cfg()?;
    let win = win_gate();
    let bin = collect::chrome_bin_for(&c, win)?;
    let p = ref_conditions()?;
    let mut flags = chrome_flags(proxy, &p);
    // запросы самого браузера (loadNetworkResource) и SharedWorker не видят Emulation.setUserAgentOverride страницы
    flags.push(format!("--user-agent={}", p.net.user_agent));
    let refs: Vec<&str> = flags.iter().map(String::as_str).collect();
    let mut ch = Chrome::start_args_for(&bin, &refs, win)?;
    ch.keep_events = true;
    // под нагрузкой хоста первый ответ Chrome приходит через десятки секунд
    ch.call("Browser.getVersion", json!({}), None, 120)?;
    let mut target = None;
    for _ in 0..40 {
        let t = ch.call("Target.getTargets", json!({}), None, 30)?;
        target = t["targetInfos"]
            .as_array()
            .and_then(|a| a.iter().find(|i| i["type"] == "page"))
            .and_then(|i| i["targetId"].as_str().map(str::to_string));
        if target.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let target = target.ok_or("нет страницы about:blank")?;
    let a = ch.call("Target.attachToTarget", json!({"targetId": target, "flatten": true}), None, 30)?;
    let sid = a["sessionId"].as_str().ok_or("нет sessionId")?.to_string();
    for m in ["Network.enable", "Page.enable", "Runtime.enable", "Log.enable"] {
        let p = if m == "Network.enable" {
            json!({"maxTotalBufferSize": 200_000_000, "maxResourceBufferSize": 50_000_000})
        } else {
            json!({})
        };
        ch.call(m, p, Some(&sid), 20)?;
    }
    // запись: запросы выделенных и общих воркеров идут в их сессиях — подключить, иначе в архиве их нет
    if proxy.is_none() {
        ch.attach_workers = true;
        let filter = json!([{"type": "worker"}, {"type": "shared_worker"}, {"type": "service_worker"}, {"exclude": true}]);
        ch.call("Target.setAutoAttach", json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true, "filter": filter}), Some(&sid), 10)?;
    }
    ch.call(
        "Emulation.setDeviceMetricsOverride",
        json!({"width": p.screen.window.inner_width, "height": p.screen.window.inner_height, "deviceScaleFactor": p.screen.device_pixel_ratio,
            "mobile": false, "screenWidth": p.screen.width, "screenHeight": p.screen.height}),
        Some(&sid),
        10,
    )?;
    ch.call("Emulation.setTimezoneOverride", json!({"timezoneId": p.locale.timezone}), Some(&sid), 10)?;
    ch.call("Emulation.setLocaleOverride", json!({"locale": derive::navigator_language(&p)}), Some(&sid), 10)?;
    // headless-Chrome называет себя HeadlessChrome; запись и воспроизведение идут с UA профиля, как untra:
    // иначе скрипт сайта, ветвящийся по UA, при записи делает другие запросы, и в архиве их нет
    ch.call("Emulation.setUserAgentOverride", ua_override(&p), Some(&sid), 10)?;
    Ok((ch, sid))
}

pub(crate) fn ua_override(p: &Profile) -> Value {
    let full = &p.meta.chrome_version;
    let h = &p.net.client_hints;
    let brands = derive::user_agent_data_brands(derive::chrome_major(full).unwrap_or(0), p.meta.browser.brand.as_deref());
    let list: Vec<Value> = brands.iter().map(|(b, v)| json!({"brand": b, "version": v})).collect();
    // без списка Chrome с `--user-agent` отдаёт `fullVersionList` пустым (`uafvl` в маяках gtag); список — из того же
    // помощника профиля, что и заголовок `Sec-CH-UA-Full-Version-List`
    let header = derive::sec_ch_ua_full_version_list(derive::chrome_major(full).unwrap_or(0), p.meta.browser.brand.as_deref(), full);
    let full_list = crate::fpcheck::parse_brand_list(&header);
    json!({
        "userAgent": p.net.user_agent,
        "acceptLanguage": p.locale.languages.join(","),
        "platform": derive::navigator_platform(p.meta.os.family, p.meta.os.arch),
        "userAgentMetadata": {
            "brands": list, "fullVersionList": full_list, "fullVersion": full, "platform": h.platform, "platformVersion": h.platform_version,
            "architecture": h.architecture, "model": h.model, "mobile": h.mobile, "bitness": h.bitness, "wow64": h.wow64,
        },
    })
}

/// Навигация и ожидание: событие `load`, затем тишина в сети (4 окна по 0,5 с), не дольше предела.
fn navigate(ch: &mut Chrome, sid: &str, url: &str, fails: &mut Option<Fails>) -> Result<(bool, u64), String> {
    ch.events.clear();
    ch.call("Page.navigate", json!({"url": url}), Some(sid), 30)?;
    let start = Instant::now();
    let (mut loaded, mut quiet) = (false, 0);
    let mut loaded_at = None;
    while start.elapsed() < Duration::from_secs(LIMIT_S) {
        let before = ch.events.iter().filter(|e| is_net(e)).count();
        pump(ch, sid, fails, Duration::from_millis(500))?;
        let now = ch.events.iter().filter(|e| is_net(e)).count();
        loaded |= ch.events.iter().any(|e| e["method"] == "Page.loadEventFired");
        if loaded && loaded_at.is_none() {
            loaded_at = Some(Instant::now() - Duration::from_millis(500));
        }
        quiet = if now == before { quiet + 1 } else { 0 };
        if loaded && quiet >= QUIET_WINDOWS {
            return Ok((true, settle_ms(loaded_at)));
        }
    }
    Ok((loaded, settle_ms(loaded_at)))
}

/// Сколько прошло от `load` до остановки: столько же ждёт untra после загрузки.
fn settle_ms(loaded_at: Option<Instant>) -> u64 {
    loaded_at.map_or(0, |t| u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX))
}

fn is_net(e: &Value) -> bool {
    e["method"].as_str().is_some_and(|m| m.starts_with("Network."))
}

fn header_pairs(h: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(o) = h.as_object() {
        for (k, v) in o {
            for line in v.as_str().unwrap_or("").split('\n') {
                out.push((k.clone(), line.to_string()));
            }
        }
    }
    out
}

/// Заголовки с адресом клиента: по ним адрес узнаётся, чтобы убрать его и из тел.
const CLIENT_IP_HEADERS: &[&str] = &[
    "x-client-ip", "x-proxy-origin", "x-real-ip", "x-forwarded-for", "x-forwarded", "forwarded", "cf-connecting-ip", "true-client-ip",
    "x-appengine-user-ip", "x-azure-clientip", "fastly-client-ip",
];
/// Заголовки, описывающие клиента: страна, ближайший к нему узел сети доставки, номер его запроса.
const CLIENT_HEADERS: &[&str] = &[
    "cf-ipcountry", "cf-ray", "cdn-requestcountrycode", "cdn-requestid", "cdn-edgestorageid", "x-amz-cf-pop", "x-amz-cf-id", "x-amzn-requestid",
    "x-amzn-trace-id", "x-amz-apigw-id", "x-served-by", "x-github-edge-region", "x-github-request-id", "x-request-id", "request-id",
    "an-x-request-uuid", "atl-request-id", "atl-traceid", "x-fastly-request-id", "fastly-debug-states", "x-nf-request-id", "x-npr-trace-id",
    "x-cloud-trace-context", "x-guploader-uploadid", "x-vercel-id", "x-fb-debug", "x-fb-connection-quality", "x-analytics",
];
const CLIENT_HEADER_PREFIXES: &[&str] = &["x-vercel-ip-", "x-geo", "cloudfront-viewer-"];
/// Cookie с геоданными или постоянным идентификатором клиента — полные имена: функциональные cookie остаются.
const CLIENT_COOKIES: &[&str] = &[
    "geoip", "geodata", "countrycode", "statecode", "wmf-uniq", "wmf-last-access", "wmf-last-access-global", "wmf-dp", "wbdfch", "ide", "nid", "a3",
    "bito", "_octo", "uuid2",
];
/// После этих меток в теле стоит адрес клиента (страницы ошибок, ответы «кто я»).
const BODY_IP_MARKS: &[&str] = &[
    "Request from ", "IP address:", "Your IP:", "id=\"cf-footer-ip\">", "\"ip\"", "\"clientIp\"", "\"clientIP\"", "\"client_ip\"", "\"ipAddress\"",
    "\"ip_address\"", "\"origin\"",
];

fn is_client_header(k: &str, v: &str) -> bool {
    let k = k.to_ascii_lowercase();
    if k == "set-cookie" || k == "cookie" {
        let name = v.split('=').next().unwrap_or("").trim().to_ascii_lowercase();
        return CLIENT_COOKIES.contains(&name.as_str());
    }
    CLIENT_IP_HEADERS.contains(&k.as_str()) || CLIENT_HEADERS.contains(&k.as_str()) || CLIENT_HEADER_PREFIXES.iter().any(|p| k.starts_with(p))
}

/// Публичный адрес (частные, служебные и документационные — не сведения о клиенте).
fn public_ip(s: &str) -> bool {
    match s.parse::<IpAddr>() {
        Ok(IpAddr::V4(a)) => {
            let o = a.octets();
            !(a.is_private() || a.is_loopback() || a.is_link_local() || a.is_documentation() || a.is_broadcast() || a.is_multicast())
                && o[0] != 0
                && !(o[0] == 100 && (64..128).contains(&o[1]))
        }
        Ok(IpAddr::V6(a)) => a.segments()[0] & 0xe000 == 0x2000 && !(a.segments()[0] == 0x2001 && a.segments()[1] == 0xdb8),
        Err(_) => false,
    }
}

/// Публичные адреса в строке (с портом или без).
fn ips_in(s: &str) -> Vec<String> {
    s.split(|c: char| !(c.is_ascii_hexdigit() || c == '.' || c == ':'))
        .map(|x| if x.contains('.') && !x.starts_with(':') { x.split(':').next().unwrap_or(x) } else { x })
        .map(|x| x.trim_end_matches('.'))
        .filter(|x| public_ip(x))
        .map(str::to_string)
        .collect()
}

/// Позиции `needle` в `hay`.
fn find_all<'a>(hay: &'a [u8], needle: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    let first = needle.first().copied();
    hay.iter().enumerate().filter(move |(i, b)| Some(**b) == first && hay[*i..].starts_with(needle)).map(|(i, _)| i)
}

fn learn_body_ips(body: &[u8], ips: &mut BTreeSet<String>) {
    for m in BODY_IP_MARKS {
        for at in find_all(body, m.as_bytes()) {
            let rest = &body[at + m.len()..];
            let skip = rest.iter().take(8).take_while(|b| b.is_ascii_whitespace() || b":\"'".contains(b)).count();
            let tok: Vec<u8> = rest[skip..].iter().take(45).copied().take_while(|b| b.is_ascii_hexdigit() || *b == b'.' || *b == b':').collect();
            ips.extend(ips_in(&String::from_utf8_lossy(&tok)));
        }
    }
}

/// Заменяет адрес клиента (и его запись через дефисы или `%3A`) на документационный; `None` — адреса нет.
fn neutral_ip(text: &[u8], ip: &str) -> Option<Vec<u8>> {
    let pairs: Vec<(String, String)> = if ip.contains(':') {
        let n = "2001:db8::1";
        vec![(ip.into(), n.into()), (ip.replace(':', "%3A"), n.replace(':', "%3A")), (ip.replace(':', "%3a"), n.replace(':', "%3a"))]
    } else {
        vec![(ip.into(), "192.0.2.1".into()), (ip.replace('.', "-"), "192-0-2-1".into())]
    };
    let mut cur: Option<Vec<u8>> = None;
    for (from, to) in pairs {
        let src = cur.as_deref().unwrap_or(text);
        let v6 = ip.contains(':');
        let part = |b: u8| if v6 { b.is_ascii_hexdigit() || b == b':' } else { b.is_ascii_digit() };
        let hits: Vec<usize> = find_all(src, from.as_bytes())
            .filter(|i| !(*i > 0 && part(src[i - 1])) && !src.get(i + from.len()).is_some_and(|b| part(*b)))
            .collect();
        if hits.is_empty() {
            continue;
        }
        let (mut out, mut at) = (Vec::with_capacity(src.len()), 0);
        for h in hits {
            out.extend_from_slice(&src[at..h]);
            out.extend_from_slice(to.as_bytes());
            at = h + from.len();
        }
        out.extend_from_slice(&src[at..]);
        cur = Some(out);
    }
    cur
}

/// Ответ «где клиент» в JSON (`"geo":{"country":…}`): страна заменяется на страну языка эталона.
fn neutral_geo(body: &[u8]) -> Option<Vec<u8>> {
    let key = b"\"geo\":";
    if body.first() != Some(&b'{') {
        return None;
    }
    let at = find_all(body, key).next()? + key.len();
    let end = at + body[at..].iter().position(|b| *b == b'}')? + 1;
    let mut v: Value = serde_json::from_slice(&body[at..end]).ok()?;
    let o = v.as_object_mut()?;
    for (k, x) in [("country", "United States"), ("country_iso", "US")] {
        if o.get(k).is_some_and(Value::is_string) {
            o.insert(k.into(), json!(x));
        }
    }
    let new = [&body[..at], v.to_string().as_bytes(), &body[end..]].concat();
    (new != body).then_some(new)
}

fn files_under(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    for e in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let p = e.map_err(|e| e.to_string())?.path();
        if p.is_dir() { files_under(&p, out)? } else { out.push(p) }
    }
    Ok(())
}

/// Убирает сведения о клиенте из архивов `dirs`: заголовки, cookie, адрес клиента во всех файлах. Адреса, узнанные в одном
/// архиве, убираются из всех. Значения нигде не печатаются. Возвращает (убрано заголовков, изменено файлов).
fn scrub_dirs(dirs: &[PathBuf]) -> Result<(usize, usize), String> {
    let read = |p: &Path| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    let mut ips: BTreeSet<String> = BTreeSet::new();
    let mut files = Vec::new();
    let mut headers = 0;
    let mut changed: BTreeSet<PathBuf> = BTreeSet::new();
    let mut archives = Vec::new();
    for dir in dirs {
        files_under(dir, &mut files)?;
        let path = dir.join("archive.json");
        let v: Value = serde_json::from_slice(&read(&path)?).map_err(|e| format!("{}: {e}", path.display()))?;
        for h in v["entries"].as_array().into_iter().flatten().flat_map(|e| e["headers"].as_array().into_iter().flatten()) {
            if CLIENT_IP_HEADERS.contains(&h[0].as_str().unwrap_or("").to_ascii_lowercase().as_str()) {
                ips.extend(ips_in(h[1].as_str().unwrap_or("")));
            }
        }
        archives.push((path, v));
    }
    for f in files.iter().filter(|f| f.parent().is_some_and(|p| p.ends_with("b"))) {
        learn_body_ips(&read(f)?, &mut ips);
    }
    for (path, mut v) in archives {
        let mut n = 0;
        for h in v["entries"].as_array_mut().into_iter().flatten().filter_map(|e| e["headers"].as_array_mut()) {
            let before = h.len();
            h.retain(|p| !is_client_header(p[0].as_str().unwrap_or(""), p[1].as_str().unwrap_or("")));
            n += before - h.len();
        }
        if n > 0 {
            headers += n;
            replace_file(&path, collect::pretty(&v).as_bytes())?;
            changed.insert(path);
        }
    }
    for f in files {
        let src = read(&f)?;
        let mut cur = neutral_geo(&src);
        for ip in &ips {
            if let Some(n) = neutral_ip(cur.as_deref().unwrap_or(&src), ip) {
                cur = Some(n);
            }
        }
        if let Some(n) = cur {
            replace_file(&f, &n)?;
            changed.insert(f);
        }
    }
    Ok((headers, changed.len()))
}

/// Пишет файл рядом и ставит на место: обрыв не оставляет половины файла.
fn replace_file(path: &Path, data: &[u8]) -> Result<(), String> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let res = std::fs::write(&tmp, data).and_then(|()| std::fs::rename(&tmp, path));
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res.map_err(|e| format!("{}: {e}", path.display()))
}

/// Файл блокировки сайта, которому принадлежит каталог архива `dir` (сам архив, `.old…` или `.new…` любой платформы).
fn lock_of(dir: &Path) -> PathBuf {
    let root = dir.parent().unwrap_or(Path::new(""));
    let base = if root.ends_with(WIN_ARCHIVES) { root.parent().unwrap_or(root) } else { root };
    let full = dir.file_name().unwrap_or_default().to_string_lossy();
    let name = match full.strip_prefix(".old-").or_else(|| full.strip_prefix(".new-")) {
        Some(n) => ["linux-", "windows-x64-"].iter().find_map(|p| n.strip_prefix(p)).unwrap_or(n),
        None => &*full,
    };
    base.join(format!(".lock-{name}"))
}

/// `./x sites scrub [каталог…]`: вычищает сведения о клиенте из уже записанных архивов (по умолчанию — архивы сайтов).
fn do_scrub(out: &mut Out, roots: &[PathBuf]) -> bool {
    scrub_roots(out, roots, LOCK_WAIT)
}

fn scrub_roots(out: &mut Out, roots: &[PathBuf], wait: Duration) -> bool {
    let mut dirs = Vec::new();
    for root in roots {
        match std::fs::read_dir(root) {
            Ok(rd) => dirs.extend(rd.flatten().map(|e| e.path()).filter(|p| p.join("archive.json").exists())),
            Err(e) => {
                out.line(format!("{}: {e}", root.display()));
                return false;
            }
        }
    }
    // все сразу: адрес клиента, найденный в одном архиве, убирается из всех
    let names: BTreeSet<PathBuf> = dirs.iter().map(|d| lock_of(d)).collect();
    let _locks: Vec<File> = match names.iter().map(|p| lock_site(p, wait)).collect() {
        Ok(l) => l,
        Err(e) => {
            out.line(format!("scrub: ОШИБКА {e}; ничего не изменено"));
            return false;
        }
    };
    // пока ждали, замена могла убрать `.old` или `.new`
    dirs.retain(|d| d.join("archive.json").exists());
    match scrub_dirs(&dirs) {
        Ok((h, f)) => {
            out.line(format!("scrub: архивов {}, убрано заголовков {h}, изменено файлов {f}", dirs.len()));
            if f > 0 {
                out.line("scrub: эталоны изменённых архивов непригодны, переснять: ./x sites chrome".to_string());
            }
            true
        }
        Err(e) => {
            out.line(format!("scrub: ОШИБКА {e}"));
            false
        }
    }
}

/// Сколько раз записывается страница: отложенные запросы (ленивые картинки, предзагрузка, маяки)
/// зависят от времени, архив берёт объединение сеансов.
const RECORD_PASSES: usize = 2;
const VERIFY_PASSES: usize = 2;
/// Хвост после сценария у обеих сторон: Chrome крутит цикл `pump`, Untra — `--after-eval-ms`.
/// Три секунды: за 300 мс ленивые картинки, запрошенные прокруткой сценария, не успевали уйти в сеть (wiki-cat: 15–20 из 20).
const TAIL_MS: u64 = 3000;
/// Внешний срок процесса untra. Внутри: ожидание `load` (`--timeout-ms`, `LIMIT_S`), окно `--idle-ms` от `load`
/// (не больше `LIMIT_S`), своё ожидание `--eval` (30 с) и хвост.
const RUN_LIMIT_S: u64 = 150;
const _: () = assert!(RUN_LIMIT_S * 1000 > 2 * LIMIT_S * 1000 + 30_000 + TAIL_MS);

/// Тишина в сети после действий сценария: те же окна, что и после `load`, но не меньше хвоста наблюдения — иначе запрос
/// по таймеру в хвосте не попал бы в архив.
fn wait_quiet(ch: &mut Chrome) {
    let start = Instant::now();
    let mut quiet = 0;
    let tail = Duration::from_millis(TAIL_MS);
    while (quiet < QUIET_WINDOWS || start.elapsed() < tail) && start.elapsed() < Duration::from_secs(LIMIT_S) {
        let before = ch.events.iter().filter(|e| is_net(e)).count();
        ch.pump(Duration::from_millis(500));
        quiet = if ch.events.iter().filter(|e| is_net(e)).count() == before { quiet + 1 } else { 0 };
    }
}

/// Ответ без тела по протоколу.
fn bodyless(method: &str, status: u16) -> bool {
    matches!(method, "HEAD" | "OPTIONS") || matches!(status, 204 | 205 | 300..=399)
}

fn main_frame(ch: &mut Chrome, sid: &str) -> Result<String, String> {
    let tree = ch.call("Page.getFrameTree", json!({}), Some(sid), 20)?;
    Ok(tree["frameTree"]["frame"]["id"].as_str().ok_or("нет главного кадра")?.to_string())
}

/// Статус последнего ответа главного документа.
fn main_status(events: &[Value], frame: &str) -> Option<u64> {
    let is_main = |e: &&Value| e["method"] == "Network.responseReceived" && e["params"]["type"] == "Document" && e["params"]["frameId"] == frame;
    events.iter().rev().find(is_main).and_then(|e| e["params"]["response"]["status"].as_u64())
}

/// Запрос ресурса самим браузером (без CORS и ORB): статус, заголовки, тело (нет при статусе ошибки).
type Loaded = (u16, Vec<(String, String)>, Option<Vec<u8>>);

/// То же, но тело больше `max` байт — ошибка (чтение прекращается).
fn load_resource_limited(ch: &mut Chrome, sid: &str, frame: &str, url: &str, lim: Limit) -> Result<Loaded, String> {
    let p = json!({"frameId": frame, "url": url, "options": {"disableCache": true, "includeCredentials": true}});
    // сам вызов отвечает, когда сеть закончила ответ: поток без конца до срока не доживёт, и ждать его дольше срока незачем
    let wait = lim.until.map_or(30, |t| (t.saturating_duration_since(Instant::now()).as_secs() + 1).min(30));
    let r = ch.call("Network.loadNetworkResource", p, Some(sid), wait).map_err(|e| {
        if lim.until.is_some_and(|t| Instant::now() >= t) { format!("ответ не закончился в срок ({e})") } else { e }
    })?;
    let res = &r["resource"];
    let status = res["httpStatusCode"].as_u64().and_then(|s| u16::try_from(s).ok());
    let status = status.ok_or_else(|| res["netErrorName"].as_str().unwrap_or("ответа нет").to_string())?;
    let Some(stream) = res["stream"].as_str() else {
        return if status >= 400 { Ok((status, header_pairs(&res["headers"]), None)) } else { Err(format!("статус {status}, тела нет")) };
    };
    let mut body = Vec::new();
    loop {
        let c = ch.call("IO.read", json!({"handle": stream}), Some(sid), 30)?;
        let chunk = c["data"].as_str().unwrap_or("");
        if c["base64Encoded"] == json!(true) {
            body.extend(b64_decode(chunk));
        } else {
            body.extend(chunk.as_bytes());
        }
        if body.len() > lim.max {
            let _ = ch.call("IO.close", json!({"handle": stream}), Some(sid), 10);
            return Err(format!("тело больше {} МиБ, не записывается", lim.max >> 20));
        }
        if lim.until.is_some_and(|t| Instant::now() > t) && c["eof"] != json!(true) {
            let _ = ch.call("IO.close", json!({"handle": stream}), Some(sid), 10);
            return Err("ответ не закончился в срок".to_string());
        }
        if c["eof"] == json!(true) {
            break;
        }
    }
    ch.call("IO.close", json!({"handle": stream}), Some(sid), 10)?;
    Ok((status, header_pairs(&res["headers"]), Some(body)))
}

/// Инициатор запроса по `Network.requestWillBeSent`: тип инициатора и тип запроса, затем скрипт (без строки запроса) —
/// по нему опознаётся тот же запрос в другом сеансе.
fn initiator(p: &Value) -> String {
    let i = &p["initiator"];
    let url = i["stack"]["callFrames"][0]["url"].as_str().or(i["url"].as_str()).unwrap_or("");
    format!("{}/{} {}", i["type"].as_str().unwrap_or(""), p["type"].as_str().unwrap_or(""), bare(url))
}

/// Тело, которое при записи ещё дочитывается, не больше этого (32 МиБ): при воспроизведении тело целиком держится
/// в памяти; крупнее — заметка, а не запись.
const PENDING_BODY_MAX: usize = 32 << 20;
/// То же для медиа: плеер читает лишь начало и обрывает запрос, а при воспроизведении нужен весь файл под его `Range`.
const MEDIA_BODY_MAX: usize = 128 << 20;

/// Общий срок на один повтор незавершённого запроса: поток без конца (long-poll, крошки без `eof`) запись не подвесит.
const PENDING_RETRY_TIMEOUT: Duration = Duration::from_secs(60);

/// Предел чтения тела: размер и момент, после которого чтение прекращается.
#[derive(Clone, Copy)]
struct Limit {
    max: usize,
    until: Option<Instant>,
}

const NO_LIMIT: Limit = Limit { max: usize::MAX, until: None };

/// Забирает из событий Chrome готовые ответы, которых ещё нет в `taken`. `notes` — что в архив не попало (заполняется заново).
/// `retry` — срок одного повтора на последнем сборе: запросы, которые к этому моменту не завершились (скрипт воркера, медиа),
/// дочитываются повтором, а страница перед этим заменяется пустым документом; `None` — не последний сбор.
/// Запросы, остановленные после замены страницы, закрывает `finish_pass` по возвращённому `Paused`.
fn harvest(ch: &mut Chrome, sid: &str, frame: &str, arch: &mut Archive, taken: &mut BTreeSet<String>, notes: &mut BTreeSet<String>, retry: Option<Duration>) -> Result<Paused, String> {
    struct Req {
        method: String,
        url: String,
        kind: String,
        by: String,
        redirected: bool,
        /// сессия CDP, где шёл запрос (страница или воркер)
        sess: String,
        rid: String,
    }
    notes.clear();
    let mut cur: HashMap<String, Req> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut resp: HashMap<String, Value> = HashMap::new();
    let mut extra: HashMap<String, Value> = HashMap::new();
    let mut done: Vec<String> = Vec::new();
    let mut redirects: Vec<Entry> = Vec::new();
    let mut failed: Vec<(String, String)> = Vec::new();
    for e in ch.events.clone() {
        let p = &e["params"];
        let rid = p["requestId"].as_str().unwrap_or("");
        // номера запросов у воркера свои: ключ — сессия + номер
        let id = match e["sessionId"].as_str() {
            Some(s) if s != sid => format!("{s}/{rid}"),
            _ => rid.to_string(),
        };
        match e["method"].as_str().unwrap_or("") {
            "Network.requestWillBeSent" => {
                let rr = p.get("redirectResponse").filter(|v| v.is_object());
                if let (Some(rr), Some(q)) = (rr, cur.get(&id))
                    && taken.insert(format!("{id}#{}", q.url))
                {
                    redirects.push(Entry {
                        method: q.method.clone(),
                        url: q.url.clone(),
                        status: rr["status"].as_u64().unwrap_or(302) as u16,
                        headers: header_pairs(&rr["headers"]),
                        body: Vec::new(),
                        error: None,
                        by: q.by.clone(),
                    });
                }
                let u = p["request"]["url"].as_str().unwrap_or("");
                if u.starts_with("http://") || u.starts_with("https://") {
                    let q = Req {
                        method: p["request"]["method"].as_str().unwrap_or("GET").to_string(),
                        url: strip_fragment(u).to_string(),
                        kind: p["type"].as_str().unwrap_or("").to_string(),
                        by: initiator(p),
                        redirected: rr.is_some(),
                        sess: e["sessionId"].as_str().unwrap_or(sid).to_string(),
                        rid: rid.to_string(),
                    };
                    if !cur.contains_key(&id) {
                        order.push(id.clone());
                    }
                    cur.insert(id, q);
                }
            }
            "Network.responseReceived" => {
                resp.insert(id, p["response"].clone());
            }
            "Network.responseReceivedExtraInfo" => {
                extra.insert(id, p.clone());
            }
            "Network.loadingFinished" => done.push(id),
            "Network.loadingFailed" => failed.push((id, p["errorText"].as_str().unwrap_or("").to_string())),
            _ => {}
        }
    }
    arch.entries.extend(redirects);
    // ответ сервера, каким его видела сеть: статус и заголовки
    let answer = |id: &str, q: &Req| -> Option<(u16, Vec<(String, String)>)> {
        let full = extra.get(id).map(|x| (x["statusCode"].as_u64().unwrap_or(0), header_pairs(&x["headers"])));
        match (resp.get(id), full) {
            (Some(r), full) => {
                let own = header_pairs(&r["headers"]);
                let h = full.map(|f| f.1).filter(|f| f.len() >= own.len()).unwrap_or(own);
                Some((u16::try_from(r["status"].as_u64().unwrap_or(200)).ok()?, h))
            }
            // 3xx после перенаправления — ответ прошлого шага, а не этого адреса
            (None, Some((s, h))) if s >= 100 && !(q.redirected && (300..400).contains(&s)) => Some((u16::try_from(s).ok()?, h)),
            _ => None,
        }
    };
    for id in done.iter().filter(|id| !taken.contains(*id)).cloned().collect::<Vec<_>>() {
        let Some(q) = cur.get(&id) else { continue };
        let Some((status, headers)) = answer(&id, q) else {
            notes.insert(format!("{} {}: завершён без ответа", q.method, bare(&q.url)));
            continue;
        };
        let body = match ch.call("Network.getResponseBody", json!({"requestId": q.rid}), Some(&q.sess), 20) {
            Ok(b) if b["base64Encoded"] == json!(true) => b64_decode(b["body"].as_str().unwrap_or("")),
            Ok(b) => b["body"].as_str().unwrap_or("").as_bytes().to_vec(),
            Err(_) if bodyless(&q.method, status) => Vec::new(),
            Err(_) => {
                notes.insert(format!("{} {}: тело не получено", q.method, bare(&q.url)));
                continue;
            }
        };
        arch.entries.push(Entry { method: q.method.clone(), url: q.url.clone(), status, headers, body, error: None, by: q.by.clone() });
        taken.insert(id);
    }
    // дальше страница не нужна, а её незавершённые запросы занимают соединения, которых ждали бы повторы
    let held = order.iter().any(|id| !done.contains(id) && !failed.iter().any(|(f, _)| f == id));
    let mut paused = Paused { from: ch.events.len(), seen: ch.events.len(), ..Paused::default() };
    if retry.is_some() && held {
        // без соединений повторы могут не дойти до сервера: такой архив неполон, запись не принимается
        release_page(ch, sid, frame, &mut paused).map_err(|e| format!("архив неполон: незавершённые запросы страницы не закрыты перед повторами: {e}"))?;
    }
    for (id, err) in &failed {
        let Some(q) = cur.get(id).filter(|_| !taken.contains(id)) else { continue };
        let mut e = Entry { method: q.method.clone(), url: q.url.clone(), status: 0, headers: Vec::new(), body: Vec::new(), error: None, by: q.by.clone() };
        let got = match answer(id, q) {
            // сервер не ответил — сбой сети, он и воспроизводится
            None if is_network_failure(err) => {
                e.error = Some(err.clone());
                Ok(())
            }
            None => Err("ответа сервера нет".to_string()),
            // сервер ответил, а Chrome отменил или заблокировал (ORB, CORS): нужен сам ответ
            Some((status, headers)) => {
                (e.status, e.headers) = (status, headers);
                if bodyless(&q.method, status) {
                    Ok(())
                } else if q.method == "GET" && q.kind == "Media" {
                    // плеер оборвал чтение: тот же адрес берётся целиком; из полного ответа прокси режет `Range` (`ranged`)
                    let full = |e: &Entry| e.method == "GET" && e.url == q.url && e.error.is_none() && e.status == 200;
                    if arch.entries.iter().any(full) {
                        taken.insert(id.clone());
                        continue;
                    }
                    match retry.map(|span| Limit { max: MEDIA_BODY_MAX, until: Some(Instant::now() + span) }) {
                        None => Err("тело не получено".to_string()),
                        Some(lim) => match load_resource_limited_any_csp(ch, sid, frame, &q.url, lim) {
                            // 206 на `Range` плеера — это 200 на тот же адрес без него
                            Ok((s, h, Some(b))) if s == status || (status == 206 && s == 200) => {
                                (e.status, e.headers, e.body) = (s, h, b);
                                Ok(())
                            }
                            Ok((s, ..)) => Err(format!("тело не получено (повтор: статус {s})")),
                            Err(x) => Err(format!("тело не получено ({x})")),
                        },
                    }
                } else if q.method == "GET" {
                    match load_resource_any_csp(ch, sid, frame, &q.url) {
                        Ok((s, _, Some(b))) if s == status => {
                            e.body = b;
                            Ok(())
                        }
                        // Chrome оборвал чтение тела ответа с ошибкой (так он поступает со шрифтом): сервер ответил тем же статусом,
                        // а тела ошибки сетевой ресурс не отдаёт; тело не выдумывается — воспроизводится ответ с пустым телом
                        Ok((s, _, None)) if s == status && status >= 400 => Ok(()),
                        Ok((s, _, _)) => Err(format!("тело не получено (повтор: статус {s})")),
                        Err(x) => Err(format!("тело не получено ({x})")),
                    }
                } else {
                    Err("тело не получено".to_string())
                }
            }
        };
        match got {
            Ok(()) => {
                arch.entries.push(e);
                taken.insert(id.clone());
            }
            Err(x) => {
                notes.insert(format!("{} {}: {err}, {x}", q.method, bare(&q.url)));
            }
        }
    }
    // адреса, уже обработанные на этом сборе: у медиа часто несколько незавершённых GET одного URL, повторять надо один раз
    let mut tried: BTreeSet<String> = BTreeSet::new();
    for (id, q) in order.iter().filter_map(|id| cur.get_key_value(id)) {
        if done.contains(id) || failed.iter().any(|(f, _)| f == id) || taken.contains(id) {
            continue;
        }
        let Some(span) = retry.filter(|_| q.method == "GET") else {
            notes.insert(format!("{} {}: не завершён к концу записи", q.method, bare(&q.url)));
            continue;
        };
        // поток событий не кончается по замыслу: повтор его бы не завершил
        if q.kind == "EventSource" {
            notes.insert(format!("GET {}: не завершён к концу записи, поток событий (EventSource) не повторяется", bare(&q.url)));
            continue;
        }
        // полный ответ на этот GET уже в архиве (или только что получен для другого запроса того же адреса)
        if arch.entries.iter().any(|e| e.method == "GET" && e.url == q.url && e.error.is_none() && e.status != 206) || !tried.insert(q.url.clone()) {
            taken.insert(id.clone());
            continue;
        }
        // настоящий ответ сервера на тот же адрес: статус, заголовки и тело — как их отдаёт сеть, ничего не выдумывается
        let max = if q.kind == "Media" { MEDIA_BODY_MAX } else { PENDING_BODY_MAX };
        let lim = Limit { max, until: Some(Instant::now() + span) };
        match load_resource_limited_any_csp(ch, sid, frame, &q.url, lim) {
            Ok((status, headers, body)) if body.is_some() || status >= 400 => {
                arch.entries.push(Entry { method: q.method.clone(), url: q.url.clone(), status, headers, body: body.unwrap_or_default(), error: None, by: q.by.clone() });
                taken.insert(id.clone());
            }
            Ok((status, ..)) => {
                notes.insert(format!("GET {}: не завершён к концу записи, повтор без тела (статус {status})", bare(&q.url)));
            }
            Err(x) => {
                notes.insert(format!("GET {}: не завершён к концу записи, повтор не удался ({x})", bare(&q.url)));
            }
        }
    }
    Ok(paused)
}

/// Последние запросы сеанса — ссылки браузера — и, чем бы они ни кончились, ответ всем остановленным к этому моменту: закрытие
/// Chrome отпустило бы их на сайт.
fn finish_pass(ch: &mut Chrome, sid: &str, frame: &str, arch: &mut Archive, links: Vec<String>, mut paused: Paused, notes: &mut BTreeSet<String>) -> Result<(), String> {
    let got = fetch_browser_links(ch, sid, frame, arch, links);
    let end = Instant::now() + CANCEL_SEEN_LIMIT;
    let mut closed = answer_paused(ch, sid, frame, &mut paused);
    // событие об отмене может прийти позже ответа, что запроса уже нет
    while closed.is_ok() {
        match paused.explain(&ch.events, sid, frame) {
            Ok(with_worker) => {
                with_worker.iter().for_each(|n| eprintln!("{n}"));
                notes.extend(with_worker);
                break;
            }
            Err(e) if Instant::now() >= end => closed = Err(e),
            Err(_) => {
                ch.pump(Duration::from_millis(50));
                closed = answer_paused(ch, sid, frame, &mut paused);
            }
        }
    }
    join_errors([got, closed].into_iter().filter_map(Result::err).collect())
}

fn join_errors(errors: Vec<String>) -> Result<(), String> {
    if errors.is_empty() { Ok(()) } else { Err(errors.join("; ")) }
}

/// Загрузка с кадра страницы; если политика сайта (`default-src 'none'`) её запрещает — с пустой вкладки:
/// запрос самого браузера и ответ, который он уже получил, этой политике не подчиняются.
fn load_resource_any_csp(ch: &mut Chrome, sid: &str, frame: &str, url: &str) -> Result<Loaded, String> {
    load_resource_limited_any_csp(ch, sid, frame, url, NO_LIMIT)
}

fn load_resource_limited_any_csp(ch: &mut Chrome, sid: &str, frame: &str, url: &str, lim: Limit) -> Result<Loaded, String> {
    match load_in_own_session(ch, sid, frame, url, lim) {
        Err(e) if e.contains("CSP violation") => load_in_blank_page(ch, url, lim),
        r => r,
    }
}

/// Загрузка в отдельной сессии CDP той же страницы. Отменить `loadNetworkResource` протокол не даёт, а брошенный по сроку
/// запрос держит одно из шести соединений Chrome с этим сервером; отключение сессии закрывает и его.
fn load_in_own_session(ch: &mut Chrome, sid: &str, frame: &str, url: &str, lim: Limit) -> Result<Loaded, String> {
    let t = ch.call("Target.getTargetInfo", json!({}), Some(sid), 20)?;
    let a = ch.call("Target.attachToTarget", json!({"targetId": t["targetInfo"]["targetId"], "flatten": true}), None, 20)?;
    let own = a["sessionId"].as_str().ok_or("нет sessionId для повтора запроса")?.to_string();
    let r = load_resource_limited(ch, &own, frame, url, lim);
    if let Err(e) = ch.call("Target.detachFromTarget", json!({"sessionId": own}), None, 20) {
        eprintln!("сессия повтора {} не отключена: {e}", bare(url));
    }
    r
}

/// Сколько ждать события об отмене остановленного запроса, которого у Chrome уже нет.
const CANCEL_SEEN_LIMIT: Duration = Duration::from_secs(5);

/// Сколько один обход отвечает на запросы, которые всё прибывают: страница может повторять запрос сразу после отказа.
const ANSWER_LIMIT: Duration = Duration::from_secs(20);

/// Остановленный запрос, которого у Chrome не оказалось, когда ему отвечали впервые.
#[derive(Debug)]
struct Lost {
    /// Номер в `Network`; пуст, если `Network` в сессии отправителя не включён.
    network: String,
    url: String,
    /// Кадр или service worker, пославший запрос; у межсайтового iframe и у воркера это же — номер цели.
    sender: String,
    /// Место остановки в событиях.
    at: usize,
}

/// Запросы, остановленные перехватом `release_page`.
#[derive(Debug, Default)]
struct Paused {
    /// С какого события страницу заменяют.
    from: usize,
    /// С какого события запросы ещё без ответа.
    seen: usize,
    /// Кому ответ уже отправлен: сессия CDP и номер остановки. Второго ответа не бывает.
    answered: BTreeSet<(String, String)>,
    lost: Vec<Lost>,
}

impl Paused {
    /// Без ответа запрос кончается в Chrome, только если его отменил тот, кто его послал (`InterceptionJob::Shutdown`). Отмена
    /// должна быть видна: `Network.loadingFailed`, замена документа, который его послал, либо — у межсайтового iframe и воркера,
    /// чьих событий `Network` у записи нет, — исчезновение их цели после остановки; иначе судьба запроса неизвестна.
    /// У выделенного воркера загрузчик общий с кадром, и отправителем назван кадр. Запрос, посланный после отключения
    /// сессии воркера, событий `Network` не даёт и номера в них не имеет (`WorkerFetchContext::UpgradeResourceRequestForLoader`): след
    /// один — среди запросов страницы его нет, а её воркеры исчезли (`workers_gone`); такие — в ответе, для заметок.
    fn explain(&self, events: &[Value], sid: &str, frame: &str) -> Result<Vec<String>, String> {
        let mut with_worker = Vec::new();
        let empty = events
            .iter()
            .rev()
            .find(|e| e["method"] == "Page.frameNavigated" && e["sessionId"] == sid && e["params"]["frame"]["id"] == frame)
            .and_then(|e| e["params"]["frame"]["loaderId"].as_str());
        for Lost { network: id, url, sender, at } in &self.lost {
            let gone = !sender.is_empty() && events[*at..].iter().any(|e| e["method"] == "Target.targetDestroyed" && e["params"]["targetId"] == sender.as_str());
            let cancelled = events.iter().filter(|e| !id.is_empty() && e["params"]["requestId"] == id.as_str()).any(|e| match e["method"].as_str() {
                Some("Network.loadingFailed") => true,
                Some("Network.requestWillBeSent") => empty.is_some_and(|l| e["params"]["loaderId"] != l),
                _ => false,
            });
            let of_worker = sender == frame && !events.iter().any(|e| e["method"] == "Network.requestWillBeSent" && e["params"]["requestId"] == id.as_str());
            if gone || cancelled {
                continue;
            }
            if !(of_worker && self.workers_gone(events, frame)) {
                return Err(format!("остановленный запрос {} пропал без ответа, и отмены его не видно", bare(url)));
            }
            with_worker.push(format!("{}: остановлен при замене страницы, отменён вместе с воркером", bare(url)));
        }
        Ok(with_worker)
    }

    /// Были ли у кадра при замене страницы выделенные воркеры (и воркеры воркеров) и исчезли ли с её начала все.
    fn workers_gone(&self, events: &[Value], frame: &str) -> bool {
        let (mut alive, mut gone) = (BTreeSet::new(), false);
        for (i, e) in events.iter().enumerate() {
            let p = &e["params"];
            let info = &p["targetInfo"];
            match e["method"].as_str() {
                Some("Target.targetCreated" | "Target.attachedToTarget") if info["type"] == "worker" => {
                    let parent = info["parentId"].as_str().unwrap_or("");
                    if parent == frame || info["parentFrameId"] == frame || alive.contains(parent) {
                        alive.extend(info["targetId"].as_str());
                    }
                }
                Some("Target.targetDestroyed") => gone |= p["targetId"].as_str().is_some_and(|t| alive.remove(t)) && i >= self.from,
                _ => {}
            }
        }
        gone && alive.is_empty()
    }
}

/// Заменяет страницу пустым документом того же адреса: её незавершённые запросы закрываются и отдают соединения (Chrome
/// держит не больше шести на сервер), а кадр, источник и куки для повторов остаются прежними. До сервера не доходит ни запрос
/// документа, ни то, что страница и её воркеры шлют напоследок по HTTP (`sendBeacon`, `keepalive` из `pagehide`): перехват
/// остаётся и на время повторов — `loadNetworkResource` он не касается. Веб-сокеты домен `Fetch` не останавливает. При сбое
/// перехват выключается.
fn release_page(ch: &mut Chrome, sid: &str, frame: &str, paused: &mut Paused) -> Result<(), String> {
    // документ из service worker до перехвата не дошёл бы
    ch.call("Network.setBypassServiceWorker", json!({"bypass": true}), Some(sid), 20)?;
    let mut r = replace_page(ch, sid, frame, paused);
    if let Err(e) = &mut r {
        // выключение отпускает остановленные запросы на сайт, поэтому сначала им отказывают
        if let Err(x) = answer_paused(ch, sid, frame, paused) {
            e.push_str(&format!("; {x}"));
        }
        for s in [Some(sid), None] {
            let _ = ch.call("Fetch.disable", json!({}), s, 20);
        }
    }
    r
}

fn replace_page(ch: &mut Chrome, sid: &str, frame: &str, paused: &mut Paused) -> Result<(), String> {
    let from = paused.seen;
    // исчезновение iframe и воркеров — единственный видимый след отмены их запросов
    ch.call("Target.setDiscoverTargets", json!({"discover": true}), None, 20)?;
    // перехват страницы действует и на её выделенные воркеры: загрузчик у них общий. Перехват браузера (без сессии) — на всё,
    // что запустится после него, в том числе на общие и service-воркеры; уже работающие он не видит, их останавливает `stop_workers`
    for s in [Some(sid), None] {
        ch.call("Fetch.enable", json!({"patterns": [{"urlPattern": "*"}]}), s, 20)?;
    }
    stop_workers(ch)?;
    // именно перезагрузка: после обычного перехода прежняя страница могла бы остаться в bfcache вместе с соединениями
    ch.call("Page.reload", json!({}), Some(sid), 20)?;
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        answer_paused(ch, sid, frame, paused)?;
        if ch.events[from..].iter().any(|e| e["method"] == "Page.frameNavigated" && e["sessionId"] == sid && e["params"]["frame"]["id"] == frame) {
            return Ok(());
        }
        if Instant::now() >= end {
            return Err("нет пустого документа за 20 с".into());
        }
        ch.pump(Duration::from_millis(50));
    }
}

/// Останавливает общие и service-воркеры. Включить перехват работающему общему воркеру Chrome 157 не может: новый загрузчик в его
/// процесс не передаётся (`SharedWorkerDevToolsAgentHost::AttachSession`, crbug.com/40154954). Service worker, которого страница
/// разбудит снова, получит загрузчик уже с перехватом браузера.
fn stop_workers(ch: &mut Chrome) -> Result<(), String> {
    for id in worker_targets(ch)? {
        if let Err(e) = ch.call("Target.closeTarget", json!({"targetId": id}), None, 20)
            && worker_targets(ch)?.contains(&id)
        {
            return Err(format!("воркер страницы не остановлен: {e}"));
        }
    }
    Ok(())
}

fn worker_targets(ch: &mut Chrome) -> Result<Vec<String>, String> {
    let t = ch.call("Target.getTargets", json!({}), None, 20)?;
    let all = t["targetInfos"].as_array().ok_or("нет списка целей Chrome")?;
    Ok(all
        .iter()
        .filter(|i| i["type"] == "shared_worker" || i["type"] == "service_worker")
        .filter_map(|i| i["targetId"].as_str().map(str::to_string))
        .collect())
}

/// Отвечает на запросы, остановленные перехватом `release_page`, каждому один раз и в той сессии, где он остановлен: документу
/// страницы — пустым документом, остальным — отказом. Ответ не принят — ошибка; запрос, которого у Chrome уже нет, — в `lost`.
/// Ошибка не прерывает обход: оставшийся без ответа запрос ушёл бы на сайт при выключении перехвата.
fn answer_paused(ch: &mut Chrome, sid: &str, frame: &str, paused: &mut Paused) -> Result<(), String> {
    answer_paused_until(ch, sid, frame, paused, Instant::now() + ANSWER_LIMIT)
}

/// К сроку `end` отвечают уже остановленным, а запрос, остановленный после него, — ошибка: конца им не видно.
fn answer_paused_until(ch: &mut Chrome, sid: &str, frame: &str, paused: &mut Paused, end: Instant) -> Result<(), String> {
    let mut errors = Vec::new();
    let mut last = None;
    while let Some(e) = ch.events.get(paused.seen) {
        if last.is_none() && Instant::now() >= end {
            last = Some(ch.events.len());
        }
        if last.is_some_and(|n| paused.seen >= n) {
            if ch.events[paused.seen..].iter().any(|e| e["method"] == "Fetch.requestPaused") {
                errors.push(format!("страница шлёт запросы без остановки: за {} с отказано не всем", ANSWER_LIMIT.as_secs()));
            }
            break;
        }
        let at = paused.seen;
        paused.seen += 1;
        if e["method"] != "Fetch.requestPaused" {
            continue;
        }
        let p = e["params"].clone();
        let session = e["sessionId"].as_str().map(str::to_string);
        let url = p["request"]["url"].as_str().unwrap_or("");
        let Some(id) = p["requestId"].as_str() else {
            errors.push(format!("остановленный запрос {} без номера", bare(url)));
            continue;
        };
        // после первой ошибки запись уже не принята: важно отправить отказ, а не дождаться ответа
        let secs = |errors: &[String]| if errors.is_empty() { 20 } else { 2 };
        if !paused.answered.insert((session.clone().unwrap_or_default(), id.to_string())) {
            errors.push(format!("запрос {} остановлен второй раз под тем же номером {id}", bare(url)));
        } else if p["resourceType"] == "Document" && p["frameId"] == frame && session.as_deref() == Some(sid) {
            let empty = json!({"requestId": id, "responseCode": 200, "responseHeaders": [{"name": "content-type", "value": "text/html"}], "body": ""});
            match ch.call("Fetch.fulfillRequest", empty, Some(sid), secs(&errors)) {
                Ok(_) => continue,
                Err(e) => errors.push(format!("пустой документ вместо {} не принят: {e}", bare(url))),
            }
        }
        if let Err(e) = ch.call("Fetch.failRequest", json!({"requestId": id, "errorReason": "BlockedByClient"}), session.as_deref(), secs(&errors)) {
            if e.contains("Invalid InterceptionId") {
                let text = |v: &Value| v.as_str().unwrap_or("").to_string();
                paused.lost.push(Lost { network: text(&p["networkId"]), url: url.to_string(), sender: text(&p["frameId"]), at });
            } else {
                errors.push(format!("отказ остановленному запросу {} не принят: {e}", bare(url)));
            }
        }
    }
    join_errors(errors)
}

/// Загрузка ресурса с кадра пустой вкладки (на ней нет политики сайта); вкладка закрывается.
fn load_in_blank_page(ch: &mut Chrome, url: &str, lim: Limit) -> Result<Loaded, String> {
    let t = ch.call("Target.createTarget", json!({"url": "about:blank"}), None, 30)?;
    let target = t["targetId"].as_str().ok_or("нет targetId пустой вкладки")?.to_string();
    let r = (|| {
        let a = ch.call("Target.attachToTarget", json!({"targetId": target, "flatten": true}), None, 30)?;
        let sid = a["sessionId"].as_str().ok_or("нет sessionId пустой вкладки")?.to_string();
        let frame = main_frame(ch, &sid)?;
        load_resource_limited(ch, &sid, &frame, url, lim)
    })();
    let _ = ch.call("Target.closeTarget", json!({"targetId": target}), None, 10);
    r
}

fn browser_links(ch: &mut Chrome, sid: &str) -> Result<Vec<String>, String> {
    let js = "JSON.stringify([...document.querySelectorAll('link[rel=search]')].map(l=>l.href))";
    let r = ch.call("Runtime.evaluate", json!({"expression": js, "returnByValue": true}), Some(sid), 30)?;
    serde_json::from_str(r["result"]["value"].as_str().ok_or("список link[rel=search] не получен")?).map_err(|e| e.to_string())
}

/// Ресурсы, которые браузер берёт сам по `<link>` (описание поиска) и которых нет в событиях страницы:
/// их запрашивает сам браузер, поэтому в архив они попадают отдельным запросом из записанной страницы.
/// Адреса `links` читаются до последнего сбора: он может заменить страницу (`release_page`).
fn fetch_browser_links(ch: &mut Chrome, sid: &str, frame: &str, arch: &mut Archive, links: Vec<String>) -> Result<(), String> {
    for href in links {
        let url = strip_fragment(&href).to_string();
        if url.is_empty() || arch.entries.iter().any(|e| e.method == "GET" && e.url == url) {
            continue;
        }
        let (status, headers, body) = load_resource_any_csp(ch, sid, frame, &url).map_err(|e| format!("link[rel=search] {}: {e}", bare(&url)))?;
        // у ответа с ошибкой тело протокол не отдаёт; странице оно и не видно — запрос делает сам браузер
        arch.entries.push(Entry { method: "GET".into(), url, status, headers, body: body.unwrap_or_default(), error: None, by: String::new() });
    }
    Ok(())
}

/// Выполняет наблюдение со сценарием. Обещание ожидается одним вызовом: сценарий может уйти со страницы, и позже его
/// итог уже не спросить. Если в архиве есть сбои сети, оно опрашивается — остановленным запросам надо отвечать.
fn run_scenario(ch: &mut Chrome, sid: &str, expr: &str, fails: &mut Option<Fails>) -> Result<Value, String> {
    if !fails.as_ref().is_some_and(Fails::any) {
        let p = json!({"expression": expr, "returnByValue": true, "awaitPromise": true});
        let r = ch.call("Runtime.evaluate", p, Some(sid), 40)?;
        let v = r["result"]["value"].as_str().ok_or_else(|| format!("сценарий не вернул наблюдение: {}", short(&r.to_string(), 200)))?;
        return serde_json::from_str(v).map_err(|e| format!("наблюдение не разобрано: {e}"));
    }
    let js = format!("(()=>{{const o={{}};({}).then(v=>{{o.v=v}},e=>{{o.e=String(e)}});return o}})()", expr);
    let r = ch.call("Runtime.evaluate", json!({"expression": js}), Some(sid), 40)?;
    let oid = r["result"]["objectId"].as_str().ok_or_else(|| format!("сценарий не запустился: {}", short(&r.to_string(), 200)))?.to_string();
    let end = Instant::now() + Duration::from_secs(40);
    while Instant::now() < end {
        let p = json!({"objectId": oid, "functionDeclaration": "function(){return JSON.stringify(this)}", "returnByValue": true});
        let r = ch.call("Runtime.callFunctionOn", p, Some(sid), 40).map_err(|e| format!("сценарий прерван: {e}"))?;
        let o: Value = r["result"]["value"].as_str().and_then(|s| serde_json::from_str(s).ok()).unwrap_or(Value::Null);
        if let Some(v) = o["v"].as_str() {
            return serde_json::from_str(v).map_err(|e| format!("наблюдение не разобрано: {e}"));
        }
        if let Some(e) = o["e"].as_str() {
            return Err(format!("наблюдение: {}", short(e, 200)));
        }
        pump(ch, sid, fails, Duration::from_millis(50))?;
    }
    Err("сценарий не завершился за 40 с".into())
}

/// Страница ошибки вместо сайта записью не считается.
fn check_status(events: &[Value], frame: &str) -> Result<u64, String> {
    match main_status(events, frame) {
        Some(s) if s < 400 => Ok(s),
        Some(s) => Err(format!("главный документ: статус {s}")),
        None => Err("нет ответа главного документа".into()),
    }
}

/// Печатает, сколько занял каждый шаг: по ним видно, что растёт под нагрузкой.
fn steps(what: String) -> impl FnMut(&str) {
    let mut t = Instant::now();
    move |name| eprintln!("{what}: {name} {:.1} с", std::mem::replace(&mut t, Instant::now()).elapsed().as_secs_f64())
}

/// Один сеанс записи: загрузка, затем тот же сценарий, что выполнит наблюдение, — его запросы тоже попадают в архив.
fn record_pass(site: &Site, notes: &mut BTreeSet<String>, retry: Duration) -> Result<Archive, String> {
    let mut step = steps(format!("запись {}", site.name));
    let (mut ch, sid) = start_chrome(None)?;
    step("старт Chrome");
    let (loaded, _) = navigate(&mut ch, &sid, &site.url, &mut None)?;
    step("загрузка");
    let frame = main_frame(&mut ch, &sid)?;
    check_status(&ch.events, &frame)?;
    if !loaded {
        return Err("страница не загрузилась (нет load за 20 с)".into());
    }
    let mut arch = Archive { main: site.url.clone(), entries: Vec::new(), volatile: Vec::new(), seen: Vec::new() };
    let mut taken = BTreeSet::new();
    harvest(&mut ch, &sid, &frame, &mut arch, &mut taken, notes, None)?;
    let obs = run_scenario(&mut ch, &sid, &site.expr(), &mut None)?;
    if obs["scenario"] != json!("ok") {
        return Err(format!("сценарий Chrome не прошёл: {}", obs["scenario"].as_str().unwrap_or("?")));
    }
    wait_quiet(&mut ch);
    step("сбор, сценарий и тишина");
    check_status(&ch.events, &frame)?;
    let links = browser_links(&mut ch, &sid)?;
    let paused = harvest(&mut ch, &sid, &frame, &mut arch, &mut taken, notes, Some(retry))?;
    finish_pass(&mut ch, &sid, &frame, &mut arch, links, paused, notes)?;
    step("последний сбор и повторы");
    drop(ch);
    step("закрытие Chrome");
    Ok(arch)
}

/// Добавляет в `a` ответы из `b`, которых там меньше (по метод+URL): повторы одного адреса сохраняются.
fn merge_archive(a: &mut Archive, b: Archive) {
    let count = |x: &Archive, k: &str| x.entries.iter().filter(|e| format!("{} {}", e.method, e.url) == k).count();
    let mut have: HashMap<String, usize> = HashMap::new();
    for e in b.entries {
        let k = format!("{} {}", e.method, e.url);
        let n = have.entry(k.clone()).or_insert(0);
        *n += 1;
        if *n > count(a, &k) {
            a.entries.push(e);
        }
    }
}

/// Записывает сайт в каталог `dir`; возвращает число ответов и то, что в архив не попало.
fn record(site: &Site, dir: &Path) -> Result<(usize, BTreeSet<String>), String> {
    record_with(site, dir, PENDING_RETRY_TIMEOUT)
}

/// То же со сроком повтора незавершённого запроса (тесты ставят короткий).
fn record_with(site: &Site, dir: &Path, retry: Duration) -> Result<(usize, BTreeSet<String>), String> {
    let mut notes = BTreeSet::new();
    let mut arch = record_pass(site, &mut notes, retry)?;
    for n in 1..RECORD_PASSES {
        let mut more = BTreeSet::new();
        let b = record_pass(site, &mut more, retry).map_err(|e| format!("сеанс {}: {e}", n + 1))?;
        notes.extend(more);
        // позиции, различавшиеся между двумя сеансами Chrome, — единственное, что при воспроизведении сопоставляется по образцу
        let mut v: BTreeSet<String> = arch.volatile.iter().cloned().collect();
        v.extend(volatile_patterns(&arch, &b));
        arch.volatile = v.into_iter().collect();
        merge_archive(&mut arch, b);
    }
    // сбой не нужен, если тот же адрес получил настоящий ответ в другом сеансе
    let real: BTreeSet<String> = arch.entries.iter().filter(|e| e.status != 0).map(|e| format!("{} {}", e.method, e.url)).collect();
    arch.entries.retain(|e| e.status != 0 || !real.contains(&format!("{} {}", e.method, e.url)));
    if arch.entries.is_empty() {
        return Err("в архиве нет ни одного ответа".into());
    }
    arch.save(dir)?;
    // проверочные воспроизведения Chrome (как наблюдение): одноразовые позиции, сменившиеся между записью и
    // воспроизведением, — такие же образцы, как между двумя сеансами записи
    for n in 1..=VERIFY_PASSES {
        let t = Instant::now();
        let obs = observe_chrome(site, dir).map_err(|e| format!("проверочное воспроизведение: {e}"))?;
        eprintln!("запись {}: проверка {n} {:.1} с", site.name, t.elapsed().as_secs_f64());
        let found = replay_patterns(&arch, &str_set(&obs["requests"]["miss"]), &obs["requests"]["by"]);
        if found.is_empty() {
            continue;
        }
        let mut v: BTreeSet<String> = arch.volatile.iter().cloned().collect();
        let mut seen: BTreeSet<String> = arch.seen.iter().cloned().collect();
        for (p, r) in found {
            v.insert(p);
            seen.insert(r);
        }
        arch.volatile = v.into_iter().collect();
        arch.seen = seen.into_iter().collect();
        arch.save(dir)?;
    }
    Ok((arch.entries.len(), notes))
}

/// Почему эталонное наблюдение Chrome непригодно; `None` — пригодно (промахи по архиву проверяются отдельно).
fn ref_problem(o: &Value) -> Option<String> {
    if o["loaded"] != json!(true) {
        return Some("не загрузился".into());
    }
    if o["tail_ms"] != json!(TAIL_MS) {
        return Some("эталон устарел (другой хвост после сценария): снимите заново ./x sites chrome".into());
    }
    match o["status"].as_u64() {
        None => return Some("эталон устарел: снимите заново ./x sites chrome".into()),
        Some(s) if s >= 400 => return Some(format!("страница ошибки: статус главного документа {s}")),
        _ => {}
    }
    if o["scenario"] != json!("ok") {
        return Some(format!("сценарий Chrome не прошёл: {}", o["scenario"].as_str().unwrap_or("?")));
    }
    let f = str_set(&o["fail_diff"]);
    (!f.is_empty()).then(|| format!("сбой сети воспроизведён иначе: {}", miss_list(&f)))
}

/// Промахи Chrome по архиву в эталонном наблюдении: с ними эталон нестабилен.
fn ref_miss(o: &Value) -> BTreeSet<String> {
    let pats: Vec<String> = str_set(&o["requests"]["volatile"]).into_iter().collect();
    norm_set(&o["requests"]["miss"], &Vols::new(&pats))
}

/// Пометка в `archive.json`: запись поставлена с промахами Chrome (`--allow-misses`).
fn mark_miss(dir: &Path, miss: &BTreeSet<String>) -> Result<(), String> {
    let path = dir.join("archive.json");
    let e = |x: String| format!("{}: {x}", path.display());
    let text = std::fs::read_to_string(&path).map_err(|x| e(x.to_string()))?;
    let mut v: Value = serde_json::from_str(&text).map_err(|x| e(x.to_string()))?;
    v["record_miss"] = json!(miss);
    std::fs::write(&path, collect::pretty(&v)).map_err(|x| e(x.to_string()))
}

/// Промахи из пометки `record_miss` архива; без пометки — пусто.
fn record_miss(dir: &Path) -> Result<BTreeSet<String>, String> {
    let path = dir.join("archive.json");
    let text = std::fs::read_to_string(&path).map_err(|e| format!("нет архива {}: {e}", path.display()))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(str_set(&v["record_miss"]))
}

/// Отпечаток архива: `archive.json` без пометки `record_miss` и тела ответов. Наблюдение Chrome хранит его в `archive`.
fn archive_print(dir: &Path) -> Result<String, String> {
    let read = |p: PathBuf| std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()));
    let mut v: Value = serde_json::from_slice(&read(dir.join("archive.json"))?).map_err(|e| format!("{}: {e}", dir.display()))?;
    if let Some(o) = v.as_object_mut() {
        o.remove("record_miss");
    }
    let mut all = v.to_string();
    for n in v["entries"].as_array().into_iter().flatten().filter_map(|e| e["body"].as_u64()) {
        all.push_str(&collect::sha_hex(&read(dir.join("b").join(n.to_string()))?));
    }
    Ok(collect::sha_hex(all.as_bytes()))
}

/// Отпечаток того, чем снято наблюдение сайта: адрес, скрипт `observe.js`, селекторы, сценарий, версия Chrome, сроки ожидания.
fn shot_print(s: &Site, observe_js: &str, chrome: &str) -> String {
    collect::sha_hex(json!([s.url, s.expr_with(observe_js), chrome, LIMIT_S, QUIET_WINDOWS]).to_string().as_bytes())
}

/// То же для нынешних `sites.toml`, `observe.js` и Chrome. Наблюдение хранит его в `shot`.
fn site_print(s: &Site) -> Result<String, String> {
    Ok(shot_print(s, OBSERVE_JS, &collect::cfg()?.version))
}

/// Эталон сайта: наблюдение, снятое именно с нынешнего архива и нынешним сценарием, и пометка архива.
/// Архив, брошенный обрывом замены в `old`, сначала возвращается на место; всё — под блокировкой сайта.
fn load_ref(s: &Site, d: &Dirs) -> Result<Reference, String> {
    let _lock = d.lock()?;
    d.restore()?;
    read_ref(s, d)
}

/// `load_ref` для того, кто уже держит блокировку и вернул `old`.
fn read_ref(s: &Site, d: &Dirs) -> Result<Reference, String> {
    let o: Value = std::fs::read_to_string(&d.obs)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .ok_or_else(|| format!("нет эталонных наблюдений, ./x sites record {}{}", s.name, d.leftover()))?;
    let arch = d.arch();
    if o["archive"] != json!(archive_print(arch)?) {
        return Err(format!("наблюдение Chrome снято не с этого архива, переснимите: ./x sites chrome {}", s.name));
    }
    if o["shot"] != json!(site_print(s)?) {
        return Err(format!("после съёмки изменились sites.toml, observe.js или Chrome, переснимите: ./x sites chrome {}", s.name));
    }
    Ok((o, record_miss(arch)?))
}

/// Почему с эталоном нельзя сравнивать: наблюдение `o` непригодно, в нём промахи или архив помечен (`mark`).
fn ref_verdict(o: &Value, mark: &BTreeSet<String>) -> Option<String> {
    if let Some(p) = ref_problem(o) {
        return Some(p);
    }
    let miss = ref_miss(o);
    if !miss.is_empty() {
        return Some(format!("эталон нестабилен, перезапишите архив; промахи Chrome: {}", miss_list(&miss)));
    }
    (!mark.is_empty()).then(|| marked_text(mark))
}

fn marked_text(mark: &BTreeSet<String>) -> String {
    format!("архив записан с промахами Chrome (record_miss), перезапишите: ./x sites record --force; промахи: {}", miss_list(mark))
}

/// Принятая запись: промахи Chrome (не пусто — архив помечен) и замечание, если прежний архив не удалился.
type Installed = (BTreeSet<String>, Option<String>);

/// Проверяет эталонное наблюдение `o` записи `new` и ставит её на место `cur` вместе с наблюдением: оно лежит в архиве
/// (`chrome.json`) или, если задан `obs`, отдельным файлом. С промахами Chrome — только с `allow_misses` и с пометкой.
fn put_record(o: &Value, allow_misses: bool, new: &Path, cur: &Path, old: &Path, obs: Option<&Path>) -> Result<Installed, String> {
    if let Some(p) = ref_problem(o) {
        return Err(format!("при воспроизведении: {p}"));
    }
    let miss = ref_miss(o);
    if !miss.is_empty() {
        if !allow_misses {
            return Err(format!("промахи Chrome по архиву, {}: {} (--allow-misses — поставить с пометкой)", miss.len(), miss_list(&miss)));
        }
        mark_miss(new, &miss)?;
    }
    let write = |p: &Path| std::fs::write(p, collect::pretty(o)).map_err(|e| format!("{}: {e}", p.display()));
    let Some(obs) = obs else {
        write(&new.join("chrome.json"))?;
        return Ok((miss, install(new, cur, old, None)?));
    };
    if let Some(d) = obs.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    let tmp = obs.with_extension("json.new");
    let res = write(&tmp).and_then(|()| install(new, cur, old, Some((&tmp, obs))));
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    Ok((miss, res?))
}

/// Возвращает на место `cur` прежнюю запись `old`, если обрыв замены оставил её единственной копией.
/// Каталог `cur` без архива — тоже пустое место: его создаёт запись windows-x64 ради наблюдений, они переходят в `old`.
fn restore_old(cur: &Path, old: &Path) -> Result<(), String> {
    if cur.join("archive.json").exists() || !old.exists() {
        return Ok(());
    }
    let e = |x: std::io::Error| format!("прежний архив остался в {}: {x}", old.display());
    if cur.exists() {
        keep_foreign(cur, old).map_err(e)?;
        std::fs::remove_dir_all(cur).map_err(e)?;
    }
    std::fs::rename(old, cur).map_err(e)
}

/// Копирует в `new` наблюдения windows-x64 из `cur`: они лежат в каталоге linux-архива, но linux-записи не принадлежат.
fn keep_foreign(cur: &Path, new: &Path) -> std::io::Result<()> {
    let tail = format!("-{}.json", collect::WIN_PLATFORM);
    for f in std::fs::read_dir(cur)? {
        let f = f?;
        if f.file_name().to_string_lossy().ends_with(&tail) {
            std::fs::copy(f.path(), new.join(f.file_name()))?;
        }
    }
    Ok(())
}

/// Ставит принятую запись `new` на место `cur` и файл наблюдения `obs` (откуда, куда); при сбое возвращает прежнее.
/// Прежняя запись удаляется последней; не удалилась — новая уже стоит, это замечание, а не ошибка.
fn install(new: &Path, cur: &Path, old: &Path, obs: Option<(&Path, &Path)>) -> Result<Option<String>, String> {
    install_with(new, cur, old, obs, &|p| std::fs::remove_dir_all(p))
}

fn install_with(new: &Path, cur: &Path, old: &Path, obs: Option<(&Path, &Path)>, drop_old: &dyn Fn(&Path) -> std::io::Result<()>) -> Result<Option<String>, String> {
    let e = |x: std::io::Error| format!("замена архива {}: {x}", cur.display());
    restore_old(cur, old)?;
    if old.exists() {
        std::fs::remove_dir_all(old).map_err(e)?;
    }
    let had = cur.exists();
    if had {
        keep_foreign(cur, new).map_err(e)?;
        std::fs::rename(cur, old).map_err(e)?;
    }
    let back = |x: std::io::Error| match if had { std::fs::rename(old, cur) } else { Ok(()) } {
        Ok(()) => e(x),
        Err(y) => format!("{}; прежний архив остался в {}: {y}", e(x), old.display()),
    };
    std::fs::rename(new, cur).map_err(back)?;
    if let Some((from, to)) = obs
        && let Err(x) = std::fs::rename(from, to)
    {
        std::fs::rename(cur, new).map_err(|y| format!("{}; новый архив остался на месте без наблюдения: {y}", e(x.kind().into())))?;
        return Err(format!("{} (наблюдение {})", back(x), to.display()));
    }
    let left = if had { drop_old(old).err() } else { None };
    Ok(left.map(|x| format!("прежний архив не удалён, {}: {x}", old.display())))
}

fn console_text(args: &Value) -> String {
    args.as_array()
        .map(|a| {
            a.iter()
                .map(|x| match &x["value"] {
                    Value::String(s) => s.clone(),
                    Value::Null => x["description"].as_str().unwrap_or("").to_string(),
                    v => v.to_string(),
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default()
}

/// Сообщения самого браузера уровня error (CDP `Log.entryAdded`: нарушения CSP, сетевые ошибки и т. п.),
/// не вызовы `console.error` страницы.
fn browser_errors(events: &[Value]) -> BTreeSet<String> {
    events
        .iter()
        .filter(|e| e["method"] == "Log.entryAdded" && e["params"]["entry"]["level"] == "error")
        .map(|e| short(e["params"]["entry"]["text"].as_str().unwrap_or(""), BROWSER_LEN))
        .collect()
}

/// Префикс строки stderr `untra` для сообщения движка (не вызова `console.*`): признак
/// `ConsoleMessage::kind == None` в crates/page; пока cli печатает такие сообщения как `console.error:`
/// (см. harness/SPEC.md), и они попадают в «консоль».
const BROWSER_PREFIX: &str = "browser.error: ";

/// Длина сообщения браузера в наблюдении: в нём адрес со строкой запроса, до сравнения его значения маскируются (`mask_query`).
const BROWSER_LEN: usize = 1000;

/// Параметры (адрес до `?`, имя), значения которых различались между сеансами записи: `имя=~` в образцах архива, у
/// необязательной пары — `~?имя=~`.
fn volatile_params(pats: &BTreeSet<String>) -> BTreeSet<(&str, &str)> {
    let q = pats.iter().filter_map(|p| p.split_once(' ')?.1.split_once('?'));
    let pairs = q.flat_map(|(path, q)| q.split('&').map(move |kv| (path, kv.strip_prefix("~?").unwrap_or(kv))));
    pairs.filter_map(|(path, kv)| Some((path, kv.strip_suffix("=~")?))).collect()
}

/// Сообщение браузера для сравнения: в адресах текста значения параметров `vol` того же адреса заменены на `~`, остальное
/// как есть.
fn mask_query(m: &str, vol: &BTreeSet<(&str, &str)>) -> String {
    let word = |w: &str| {
        let Some((path, q)) = w.split_once('?') else { return w.to_string() };
        let pair = |kv: &str| match kv.split_once('=') {
            Some((n, _)) if vol.contains(&(path, n)) => format!("{n}=~"),
            _ => kv.to_string(),
        };
        format!("{path}?{}", q.split('&').map(pair).collect::<Vec<_>>().join("&"))
    };
    let edge = |c: char| c == '\'' || c == '"' || c.is_whitespace();
    let part = |w: &str| match w.strip_suffix(edge) {
        Some(b) => word(b) + &w[b.len()..],
        None => word(w),
    };
    short(&m.split_inclusive(edge).map(part).collect::<String>(), 160)
}

/// Разбор stderr `untra`: (ошибки консоли страницы, сообщения браузера).
fn untra_errors(err: &str) -> (BTreeSet<String>, BTreeSet<String>) {
    let (mut con, mut br) = (BTreeSet::new(), BTreeSet::new());
    for l in err.lines() {
        if let Some(t) = l.strip_prefix(BROWSER_PREFIX) {
            br.insert(short(t, BROWSER_LEN));
        } else if let Some(t) = l.strip_prefix("console.error: ") {
            con.insert(short(t, 160));
        } else if l.starts_with("Uncaught ") {
            con.insert(norm_err(l));
        }
    }
    (con, br)
}

/// Текст ошибки без «Uncaught » и «(in promise) »: у Chrome и untra они стоят по-разному.
fn norm_err(s: &str) -> String {
    let t = s.strip_prefix("Uncaught ").unwrap_or(s);
    short(t.strip_prefix("(in promise) ").unwrap_or(t), 160)
}

fn short(s: &str, n: usize) -> String {
    let one = s.lines().next().unwrap_or("").trim();
    one.chars().take(n).collect()
}

fn observe_chrome(site: &Site, dir: &Path) -> Result<Value, String> {
    let (print, shot) = (archive_print(dir)?, site_print(site)?);
    let mut o = observe_chrome_expr(site, dir, &site.expr())?;
    o["archive"] = json!(print);
    o["shot"] = json!(shot);
    Ok(o)
}

/// То же наблюдение, но со своим выражением страницы (подрежим `probe` добавляет к нему замер).
fn observe_chrome_expr(site: &Site, dir: &Path, expr: &str) -> Result<Value, String> {
    let mut step = steps(format!("наблюдение {}", site.name));
    let rp = start_replay(Archive::load(dir)?, true)?;
    step("прокси архива");
    let (mut ch, sid) = start_chrome(Some(&rp))?;
    step("старт Chrome");
    let mut fails = Some(Fails::start(&mut ch, &sid, &rp)?);
    let (loaded, settle) = navigate(&mut ch, &sid, &site.url, &mut fails)?;
    step("загрузка");
    let frame = main_frame(&mut ch, &sid)?;
    let status = main_status(&ch.events, &frame);
    let mut obs = run_scenario(&mut ch, &sid, expr, &mut fails)?;
    pump(&mut ch, &sid, &mut fails, Duration::from_millis(TAIL_MS))?;
    step("сценарий и хвост");
    obs["accept_language"] = json!(rp.accept_language());
    obs["status"] = json!(status);
    obs["tail_ms"] = json!(TAIL_MS);
    obs["fail_diff"] = json!(fail_mismatch(&rp.st.archive, &ch.events));
    check_view("Chrome", &obs, &ref_conditions()?)?;
    let mut errs = BTreeSet::new();
    for e in &ch.events {
        let p = &e["params"];
        match e["method"].as_str().unwrap_or("") {
            "Runtime.consoleAPICalled" if p["type"] == "error" => {
                errs.insert(short(&console_text(&p["args"]), 160));
            }
            "Runtime.exceptionThrown" => {
                let d = &p["exceptionDetails"];
                let t = d["exception"]["description"].as_str().or(d["text"].as_str()).unwrap_or("");
                errs.insert(norm_err(t));
            }
            _ => {}
        }
    }
    obs["browser_log"] = json!(browser_errors(&ch.events));
    let error_page = obs["url"].as_str().is_some_and(|u| u.starts_with("chrome-error:"));
    obs["loaded"] = json!(loaded && !error_page);
    obs["console"] = json!(errs);
    obs["settle_ms"] = json!(settle);
    let mut reqs = requests_json(&rp, &str_set(&obs["links"]));
    let mut types = serde_json::Map::new();
    // инициаторы промахов: по ним `replay_patterns` опознаёт запрос
    let miss = str_set(&reqs["miss"]);
    let mut by: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for e in &ch.events {
        if e["method"] == "Network.requestWillBeSent" {
            let r = &e["params"]["request"];
            if let (Some(m), Some(u), Some(t)) = (r["method"].as_str(), r["url"].as_str(), e["params"]["type"].as_str()) {
                let r = format!("{m} {}", strip_fragment(u));
                if miss.contains(&r) {
                    by.entry(r.clone()).or_default().insert(initiator(&e["params"]));
                }
                types.entry(r).or_insert(json!(t));
            }
        }
    }
    reqs["types"] = Value::Object(types);
    reqs["by"] = json!(by);
    obs["requests"] = reqs;
    drop(ch);
    step("закрытие Chrome");
    Ok(obs)
}

/// Запросы, которые делает сам браузер без команды страницы: иконка, OpenSearch. Манифест и его иконки — только по `<link>` (`links`).
fn is_browser_url(u: &str) -> bool {
    let path = u.split(['?', '#']).next().unwrap_or("");
    let file = path.rsplit('/').next().unwrap_or("");
    file == "favicon.ico" || file == "opensearch.xml"
}

fn requests_json(rp: &Replay, links: &BTreeSet<String>) -> Value {
    let mut browser_urls: BTreeSet<String> = links.clone();
    for e in &rp.st.archive.entries {
        if links.contains(strip_fragment(&e.url))
            && let Ok(m) = serde_json::from_slice::<Value>(&e.body)
        {
            for ic in m["icons"].as_array().into_iter().flatten() {
                if let Some(src) = ic["src"].as_str() {
                    browser_urls.insert(resolve_url(&e.url, src));
                }
            }
        }
    }
    let (mut set, mut miss, mut browser) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    let mut count: BTreeMap<String, usize> = BTreeMap::new();
    for (r, m) in rp.requests() {
        let url = r.split_once(' ').map_or(r.as_str(), |(_, u)| u);
        if is_browser_url(url) || browser_urls.contains(url) {
            browser.insert(r.clone());
        }
        if m {
            miss.insert(r.clone());
        }
        *count.entry(r.clone()).or_insert(0) += 1;
        set.insert(r);
    }
    json!({"all": set, "count": count, "miss": miss, "browser": browser, "volatile": rp.st.archive.volatile})
}

/// Абсолютный адрес `rel` относительно `base` (только http/https, этого хватает для иконок манифеста).
fn resolve_url(base: &str, rel: &str) -> String {
    if rel.contains("://") {
        return rel.to_string();
    }
    let (scheme, rest) = base.split_once("://").unwrap_or(("https", base));
    let host = rest.split('/').next().unwrap_or("");
    if let Some(r) = rel.strip_prefix("//") {
        return format!("{scheme}://{r}");
    }
    if let Some(r) = rel.strip_prefix('/') {
        return format!("{scheme}://{host}/{r}");
    }
    let dir = base.split(['?', '#']).next().unwrap_or("").rsplit_once('/').map_or(base, |(d, _)| d);
    format!("{dir}/{}", rel.trim_start_matches("./"))
}

// ---------- untra ----------

fn observe_untra(site: &Site, settle_ms: u64) -> Result<Value, String> {
    observe_untra_expr(site, &site.arch_dir(), settle_ms, &with_initiators(&site.expr()))
}

/// То же наблюдение, но со своим выражением страницы и каталогом архива (подрежим `probe`).
fn observe_untra_expr(site: &Site, dir: &Path, settle_ms: u64, expr: &str) -> Result<Value, String> {
    observe_untra_show(site, dir, settle_ms, expr, None)
}

/// `dump` — запуск с окном `--show` и каталогом его картинок (подрежим `show`).
fn observe_untra_show(site: &Site, dir: &Path, settle_ms: u64, expr: &str, dump: Option<&Path>) -> Result<Value, String> {
    let rp = start_replay(Archive::load(dir)?, false)?;
    // порт прокси у каждого запуска свой: `show` держит несколько запусков одного процесса сразу
    let tmp = Path::new(collect::TMP_BASE).join(format!("sites-ca-{}-{}", std::process::id(), rp.port));
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let ca = tmp.join("ca.pem");
    std::fs::write(&ca, &rp.ca_pem).map_err(|e| e.to_string())?;
    let mut cmd = Command::new(crate::untra_bin());
    cmd.arg("run").arg(&site.url);
    if let Some(d) = dump {
        show::with_show(&mut cmd, d);
    }
    let spawned = cmd
        .arg("--profile")
        .arg(collect::ref_profile())
        .arg("--ca-file")
        .arg(&ca)
        .arg("--proxy")
        .arg(format!("http://127.0.0.1:{}", rp.port))
        .args(["--after-eval-ms", &TAIL_MS.to_string()])
        .args(["--idle-from", "load", "--idle-ms", &settle_ms.clamp(2000, LIMIT_S * 1000).to_string(), "--timeout-ms", &(LIMIT_S * 1000).to_string(), "--eval"])
        .arg(expr)
        .env_remove("UNTRA_PROFILE")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(format!("запуск untra: {e}"));
        }
    };
    let (mut so, mut se) = (child.stdout.take().ok_or("stdout")?, child.stderr.take().ok_or("stderr")?);
    let t_out = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = so.read_to_string(&mut s);
        s
    });
    let t_err = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = se.read_to_string(&mut s);
        s
    });
    let end = Instant::now() + Duration::from_secs(RUN_LIMIT_S);
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break Some(s);
        }
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let (out, err) = (t_out.join().unwrap_or_default(), t_err.join().unwrap_or_default());
    let _ = std::fs::remove_dir_all(&tmp);
    let (errs, browser_log) = untra_errors(&err);
    let mut obs = parse_eval(&out).unwrap_or_else(|| json!({}));
    let ok = obs.get("nodes").is_some();
    obs["loaded"] = json!(ok);
    obs["console"] = json!(errs);
    obs["browser_log"] = json!(browser_log);
    obs["accept_language"] = json!(rp.accept_language());
    obs["requests"] = requests_json(&rp, &str_set(&obs["links"]));
    obs["exit"] = json!(exit_text(status));
    obs["stderr"] = json!(err.lines().filter(|l| l.starts_with("untra:")).take(3).collect::<Vec<_>>());
    obs["idle_warn"] = json!(idle_warning(&err));
    Ok(obs)
}

/// Выход untra в наблюдении: `Some(код)`, `None` — убит сигналом; без статуса — остановлен нами по сроку.
fn exit_text(status: Option<std::process::ExitStatus>) -> String {
    status.map_or_else(|| format!("таймаут {RUN_LIMIT_S} с"), |s| format!("{:?}", s.code()))
}

/// Почему запуск untra неудачен, хотя вывод `--eval` уже есть (он печатается до хвоста); `None` — выход 0.
/// Ненулевой код `untra run` — всегда ошибка: документ ≥ 400 (эталон с таким статусом непригоден), сбой навигации, паника.
/// Препятствие на странице код не меняет.
fn exit_problem(u: &Value) -> Option<String> {
    match u["exit"].as_str() {
        Some("Some(0)") => None,
        Some("None") => Some("убит сигналом".into()),
        Some(x) => Some(match x.strip_prefix("Some(").and_then(|c| c.strip_suffix(')')) {
            Some(c) => format!("код {c}"),
            None => x.to_string(),
        }),
        None => Some("выход неизвестен".into()),
    }
}

/// Сообщение untra «цикл событий не опустел за …» (предел исчерпан); `None` — цикл опустел.
fn idle_warning(stderr: &str) -> Option<String> {
    stderr.lines().find_map(|l| l.strip_prefix("untra: ").filter(|t| t.starts_with("цикл событий не опустел") || t.starts_with("event loop did not go idle")).map(str::to_string))
}

/// Предупреждение «страница загрузилась, но цикл событий не опустел»: не ошибка, на совпадение не влияет.
fn idle_note(u: &Value) -> Option<&str> {
    if u["loaded"] != json!(true) {
        return None;
    }
    u["idle_warn"].as_str()
}

/// Причина предупреждения по тексту untra: «…: очередь занята (…)» или «…: таймер через N мс (…)».
/// Только разбивка отчёта; на сравнение не влияет. Строка без причины (старый бинарник) — третья группа.
fn idle_kind(w: &str) -> usize {
    if w.contains(": очередь занята") || w.contains(": queue busy") {
        0
    } else if w.contains(": таймер через ") || w.contains(": timer in ") {
        1
    } else {
        2
    }
}

const IDLE_KINDS: [&str; 3] = ["очередь занята", "таймер за окном", "причина не названа"];

/// Вывод `--eval`: строка JSON, возможно в кавычках (значение — строка).
fn parse_eval(out: &str) -> Option<Value> {
    let line = out.lines().rev().find(|l| !l.trim().is_empty())?.trim();
    let v: Value = serde_json::from_str(line).ok()?;
    match v {
        Value::String(s) => serde_json::from_str(&s).ok(),
        o @ Value::Object(_) => Some(o),
        _ => None,
    }
}

// ---------- сравнение ----------

fn str_set(v: &Value) -> BTreeSet<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

fn rects_diff(c: &Value, u: &Value, out: &mut Vec<String>) {
    let Some(co) = c["rects"].as_object() else { return };
    for (sel, cv) in co {
        let uv = &u["rects"][sel];
        match (cv.as_array(), uv.as_array()) {
            (Some(a), Some(b)) => {
                let moved = a.iter().zip(b).any(|(x, y)| (x.as_f64().unwrap_or(0.0) - y.as_f64().unwrap_or(0.0)).abs() > 1.0);
                if moved {
                    out.push(format!("элемент сдвинут >1px: {sel}"));
                }
            }
            (Some(_), None) => out.push(format!("элемент не найден в untra: {sel}")),
            (None, Some(_)) => out.push(format!("элемент есть только в untra: {sel}")),
            (None, None) => {}
        }
    }
}

/// «МЕТОД url», где позиции, различавшиеся между двумя сеансами записи Chrome, заменены образцом архива (`vols`).
fn norm_req(r: &str, vols: &Vols) -> String {
    let (method, url) = r.split_once(' ').unwrap_or(("", r));
    vols.find(method, url).unwrap_or(r).to_string()
}

fn norm_set(v: &Value, vols: &Vols) -> BTreeSet<String> {
    str_set(v).iter().map(|r| norm_req(r, vols)).collect()
}

/// Число запросов каждого вида (после нормализации); без `count` (старые наблюдения) — по одному на адрес.
fn norm_counts(req: &Value, vols: &Vols) -> BTreeMap<String, usize> {
    let mut out: BTreeMap<String, usize> = BTreeMap::new();
    match req["count"].as_object() {
        Some(o) => {
            for (k, n) in o {
                *out.entry(norm_req(k, vols)).or_insert(0) += usize::try_from(n.as_u64().unwrap_or(1)).unwrap_or(1);
            }
        }
        None => {
            for k in norm_set(&req["all"], vols) {
                out.insert(k, 1);
            }
        }
    }
    out
}

/// Необязательные пары образцов (`~?ключ`): (образец, ключ) → (запросов с этой парой, всего запросов по образцу).
fn optional_counts(req: &Value, vols: &Vols) -> BTreeMap<(String, String), (usize, usize)> {
    let mut out: BTreeMap<(String, String), (usize, usize)> = BTreeMap::new();
    let mut add = |r: &str, n: usize| {
        let pat = norm_req(r, vols);
        if pat == r {
            return;
        }
        let query = |r: &str| parts(r.split_once(' ').map_or(r, |(_, u)| u)).query;
        let has = query(r);
        for key in query(&pat).iter().filter_map(|(k, _)| k.strip_prefix(OPTIONAL)) {
            let c = out.entry((pat.clone(), key.to_string())).or_default();
            c.0 += if has.iter().any(|(k, _)| k == key) { n } else { 0 };
            c.1 += n;
        }
    };
    match req["count"].as_object() {
        Some(o) => o.iter().for_each(|(k, n)| add(k, usize::try_from(n.as_u64().unwrap_or(1)).unwrap_or(1))),
        None => str_set(&req["all"]).iter().for_each(|k| add(k, 1)),
    }
    out
}

/// До 10 адресов промахов эталона.
fn miss_list(miss: &BTreeSet<String>) -> String {
    let mut v: Vec<&str> = miss.iter().take(10).map(String::as_str).collect();
    if miss.len() > 10 {
        v.push("…");
    }
    v.join(", ")
}

/// `PerformanceResourceTiming.initiatorType` → тип Network; `link`, `css` и `other` тип не называют.
fn initiator_class(t: &str) -> Option<&'static str> {
    Some(match t {
        "fetch" => "Fetch",
        "xmlhttprequest" => "XHR",
        "beacon" => "Ping",
        "script" => "Script",
        "img" | "image" => "Image",
        "audio" | "video" => "Media",
        "iframe" | "frame" => "Document",
        _ => return None,
    })
}

/// Дописывает к наблюдению `initiators` — адрес → `initiatorType` из записей ресурсов страницы.
fn with_initiators(expr: &str) -> String {
    format!(
        "({expr}).then(s=>{{const o=JSON.parse(s);o.initiators={{}};for(const e of performance.getEntriesByType('resource'))o.initiators[e.name]=e.initiatorType;return JSON.stringify(o)}})"
    )
}

/// Класс запроса: тип из Network у Chrome, иначе по расширению.
fn req_class(types: &BTreeMap<String, String>, r: &str) -> String {
    if let Some(t) = types.get(r) {
        return t.clone();
    }
    let url = r.split_once(' ').map_or(r, |(_, u)| u);
    let file = url.split(['?', '#']).next().unwrap_or("").rsplit('/').next().unwrap_or("");
    let ext = file.rsplit_once('.').map_or("", |(_, e)| e);
    match ext {
        "css" => "Stylesheet",
        "js" | "mjs" => "Script",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif" | "svg" | "ico" => "Image",
        "woff" | "woff2" | "ttf" | "otf" => "Font",
        "mp4" | "webm" | "m3u8" => "Media",
        _ => "Other",
    }
    .to_string()
}

/// Одно расхождение: ключ для группировки по сайтам и пример (полный адрес и т. п.).
type Diff = (String, String);

/// Расхождения одного сайта. Страничные запросы группируются по классу и хосту, запросы браузера и
/// нестабильность эталона — отдельные классы (`[браузер]`, `[эталон]`).
fn diffs(c: &Value, u: &Value) -> Vec<Diff> {
    let mut d: Vec<Diff> = Vec::new();
    let one = |k: String| (k, String::new());
    let mut vp: BTreeSet<String> = str_set(&c["requests"]["volatile"]);
    vp.extend(str_set(&u["requests"]["volatile"]));
    let names = volatile_params(&vp);
    let masked = |v: &Value| str_set(v).iter().map(|m| mask_query(m, &names)).collect::<BTreeSet<_>>();
    let (cb, ub) = (masked(&c["browser_log"]), masked(&u["browser_log"]));
    let vols = Vols::new(&vp.iter().cloned().collect::<Vec<_>>());
    let chrome_miss = norm_set(&c["requests"]["miss"], &vols);
    let (cc, uc) = (str_set(&c["console"]), str_set(&u["console"]));
    for m in cc.difference(&uc) {
        if ub.contains(m) {
            continue;
        }
        if m.contains("Failed to fetch dynamically imported module") && chrome_miss.iter().any(|r| m.contains(r.split_once(' ').map_or(r.as_str(), |(_, u)| u))) {
            continue;
        }
        d.push(one(format!("ошибка консоли только у Chrome: {m}")));
    }
    for m in uc.difference(&cc) {
        if cb.contains(m) {
            continue;
        }
        d.push(one(format!("ошибка консоли только у untra: {m}")));
    }
    // Пока cli печатает сообщения движка как `console.error:` (признака нет), сообщение браузера
    // у одной стороны сопоставляется с такой же строкой в консоли другой; каждое сообщение
    // всё равно должно быть у обеих сторон.
    for m in cb.difference(&ub) {
        if uc.contains(m) {
            continue;
        }
        d.push(one(format!("сообщение браузера только у Chrome: {m}")));
    }
    for m in ub.difference(&cb) {
        if cc.contains(m) {
            continue;
        }
        d.push(one(format!("сообщение браузера только у untra: {m}")));
    }
    if !chrome_miss.is_empty() {
        d.push(("[эталон] нестабилен: Chrome промахнулся по архиву".to_string(), miss_list(&chrome_miss)));
    }
    let (cr, ur) = (norm_counts(&c["requests"], &vols), norm_counts(&u["requests"], &vols));
    let browser: BTreeSet<String> = norm_set(&c["requests"]["browser"], &vols).union(&norm_set(&u["requests"]["browser"], &vols)).cloned().collect();
    let mut types: BTreeMap<String, String> = c["requests"]["types"]
        .as_object()
        .map(|o| o.iter().filter_map(|(k, v)| Some((norm_req(k, &vols), v.as_str()?.to_string()))).collect())
        .unwrap_or_default();
    // запрос, которого у Chrome нет: тип — тот, что назвал сам движок untra (`initiatorType`)
    for k in norm_set(&u["requests"]["all"], &vols) {
        let method = k.split_once(' ').map_or("", |(m, _)| m);
        let own = u["initiators"].as_object().and_then(|o| o.iter().find(|(n, _)| norm_req(&format!("{method} {n}"), &vols) == k));
        if let Some(t) = own.and_then(|(_, t)| initiator_class(t.as_str()?)) {
            types.entry(k).or_insert_with(|| t.to_string());
        }
    }
    let mut req = |what: &str, r: &str, note: String| {
        let (method, url) = r.split_once(' ').unwrap_or(("GET", r));
        if browser.contains(r) {
            d.push((format!("[браузер] {what}: {}", url.split(['?', '#']).next().unwrap_or(url)), note));
        } else {
            let host = host_of(url);
            d.push((format!("запрос {what} [{}] {method} {host}", req_class(&types, r)), format!("{url}{note}")));
        }
    };
    // число запросов каждого вида: меньше у untra — «не сделан» (совсем) или «реже», больше — «лишний» или «чаще»
    let keys: BTreeSet<&String> = cr.keys().chain(ur.keys()).collect();
    for k in keys {
        let (n_c, n_u) = (cr.get(k).copied().unwrap_or(0), ur.get(k).copied().unwrap_or(0));
        let note = if n_c > 0 && n_u > 0 { format!(" (Chrome {n_c}, untra {n_u})") } else { String::new() };
        if n_c > n_u && !chrome_miss.contains(k) {
            req(if n_u == 0 { "не сделан" } else { "сделан реже" }, k, note);
        } else if n_u > n_c {
            req(if n_c == 0 { "лишний" } else { "сделан чаще" }, k, note);
        }
    }
    // пара, которую образец разрешает опустить, у сторон встречается в разной доле запросов
    let (co, uo) = (optional_counts(&c["requests"], &vols), optional_counts(&u["requests"], &vols));
    for (k, (n_c, all_c)) in &co {
        let Some((n_u, all_u)) = uo.get(k) else { continue };
        if n_c * all_u != n_u * all_c {
            let (pat, key) = k;
            let url = pat.split_once(' ').map_or(pat.as_str(), |(_, u)| u);
            let what = format!("необязательная пара запроса {key} [{}]", host_of(url));
            d.push((what, format!("{url} (с парой: Chrome {n_c} из {all_c}, untra {n_u} из {all_u})")));
        }
    }
    let (cn, un) = (c["nodes"].as_f64().unwrap_or(0.0), u["nodes"].as_f64().unwrap_or(0.0));
    let pct = (cn - un).abs() / cn.max(un).max(1.0) * 100.0;
    if pct > 5.0 {
        let b = if pct > 50.0 { ">50%" } else if pct > 20.0 { "20-50%" } else { "5-20%" };
        d.push(one(format!("узлов DOM ±{b} ({})", if un < cn { "в untra меньше" } else { "в untra больше" })));
    }
    let mut rd = Vec::new();
    rects_diff(c, u, &mut rd);
    d.extend(rd.into_iter().map(one));
    if let Some(s) = u["scenario"].as_str().filter(|s| *s != "ok") {
        d.push(one(format!("сценарий не прошёл (untra): {s}")));
    }
    if let Some(s) = c["scenario"].as_str().filter(|s| *s != "ok") {
        d.push(one(format!("сценарий не прошёл (Chrome, эталон): {s}")));
    }
    d
}

// ---------- ворота ----------

fn obs_path(site: &Site, who: &str) -> PathBuf {
    site.dir().join(format!("{who}{}.json", plat_suffix()))
}

fn pick<'a>(all: &'a [Site], names: &[String]) -> Result<Vec<&'a Site>, String> {
    if names.is_empty() {
        return Ok(all.iter().filter(|s| s.skip.is_none()).collect());
    }
    names
        .iter()
        .map(|n| all.iter().find(|s| &s.name == n).ok_or(format!("нет сайта {n} в sites.toml")))
        .collect()
}

/// Итог `sites`, `sites chrome` и `sites record`; код выхода — `code`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Clean,
    Failed,
    BadRef,
    Diffs,
}

impl Outcome {
    /// Худшее из найденного: сбой, расхождения, непригодный эталон.
    fn of(failed: usize, diffs: usize, bad_ref: usize) -> Outcome {
        match (failed, diffs, bad_ref) {
            (0, 0, 0) => Outcome::Clean,
            (0, 0, _) => Outcome::BadRef,
            (0, _, _) => Outcome::Diffs,
            _ => Outcome::Failed,
        }
    }

    /// Общий итог записи по итогам сайтов.
    fn of_records(done: &[Outcome]) -> Outcome {
        let n = |k: Outcome| done.iter().filter(|o| **o == k).count();
        Outcome::of(n(Outcome::Failed), 0, n(Outcome::BadRef))
    }

    fn code(self) -> u8 {
        match self {
            Outcome::Clean => 0,
            Outcome::Failed => 1,
            Outcome::BadRef => 2,
            Outcome::Diffs => 3,
        }
    }

    fn text(self) -> &'static str {
        match self {
            Outcome::Clean => "расхождений нет",
            Outcome::Failed => "сбой: сайт не загрузился, untra упал или ошибка запуска",
            Outcome::BadRef => "эталон непригоден или устарел",
            Outcome::Diffs => "есть расхождения",
        }
    }

    /// Ворота возвращают «да/нет» (коды 0 и 1); с остальными кодами процесс завершается здесь, после печати.
    fn finish(self, out: &mut Out) -> bool {
        match self {
            Outcome::Clean => true,
            Outcome::Failed => false,
            _ => {
                std::mem::take(out).print(50);
                std::process::exit(self.code().into())
            }
        }
    }
}

/// Флаги `sites record`: `--force` — переписать готовый архив, `--allow-misses` — поставить запись с промахами Chrome.
#[derive(Debug, PartialEq, Eq)]
struct RecordFlags {
    force: bool,
    allow_misses: bool,
}

impl RecordFlags {
    fn parse(args: &[String]) -> RecordFlags {
        let has = |f: &str| args.iter().any(|a| a == f);
        RecordFlags { force: has("--force"), allow_misses: has("--allow-misses") }
    }
}

/// Готовый архив запись без `--force` не трогает; внутри — почему его эталон непригоден.
fn already(s: &Site, d: &Dirs, flags: &RecordFlags) -> Option<Option<String>> {
    let check = || {
        let (o, mark) = read_ref(s, d)?;
        ref_verdict(&o, &mark).map_or(Ok(()), Err)?;
        check_view("Chrome", &o, &ref_conditions()?)
    };
    (d.cur.join("archive.json").exists() && !flags.force).then(|| check().err())
}

/// Запись сайта в каталог: число ответов, не попавшее в архив, наблюдение Chrome.
type Recorded = (usize, BTreeSet<String>, Value);

fn do_record(out: &mut Out, sites: &[&Site], flags: &RecordFlags) -> Outcome {
    let shoot = |s: &Site, new: &Path| {
        let (n, notes) = record(s, new)?;
        Ok((n, notes, observe_chrome(s, new)?))
    };
    record_sites(out, sites, flags, &Site::dirs, &shoot)
}

fn record_sites(out: &mut Out, sites: &[&Site], flags: &RecordFlags, dirs: &dyn Fn(&Site) -> Dirs, shoot: &dyn Fn(&Site, &Path) -> Result<Recorded, String>) -> Outcome {
    let mut done = Vec::new();
    for s in sites {
        if let Some(r) = &s.skip {
            out.line(format!("{}: запись НЕ ПРИНЯТА: в sites.toml стоит skip: {r}", s.name));
            done.push(Outcome::Failed);
            continue;
        }
        let d = dirs(s);
        // до конца записи сайта: `old` и `new` посреди замены чужими быть не должны
        let _lock = match d.lock().and_then(|l| d.restore().map(|()| l)) {
            Ok(l) => l,
            Err(e) => {
                out.line(format!("{}: ОШИБКА: {e}", s.name));
                done.push(Outcome::Failed);
                continue;
            }
        };
        if let Some(bad) = already(s, &d, flags) {
            out.line(match &bad {
                None => format!("{}: архив уже есть (--force — записать заново)", s.name),
                Some(p) => format!("{}: архив уже есть, но эталон непригоден: {p}", s.name),
            });
            done.push(if bad.is_some() { Outcome::BadRef } else { Outcome::Clean });
            continue;
        }
        let before = std::fs::read(d.cur.join("archive.json")).ok();
        let _ = std::fs::remove_dir_all(&d.new);
        let res = shoot(s, &d.new).and_then(|(n, notes, o)| {
            if let Some(p) = d.cur.parent() {
                std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
            }
            // на linux наблюдение лежит в самом архиве
            let obs = d.common.is_some().then_some(d.obs.as_path());
            let (miss, left) = put_record(&o, flags.allow_misses, &d.new, &d.cur, &d.old, obs)?;
            Ok((n, notes, o, miss, left))
        });
        match res {
            Ok((n, notes, o, miss, left)) => {
                out.line(format!("{}: записано {n} ответов, DOM {}, статус {}, промахов Chrome {}, не попало в архив {}", s.name, o["nodes"], o["status"], miss.len(), notes.len()));
                if !miss.is_empty() {
                    out.line(format!("  эталон непригоден: архив поставлен по --allow-misses с пометкой record_miss; промахи: {}", miss_list(&miss)));
                }
                if let Some(l) = left {
                    out.line(format!("  {l}"));
                }
                for x in notes.iter().take(3) {
                    out.line(format!("  {}", short(x, 200)));
                }
                done.push(if miss.is_empty() { Outcome::Clean } else { Outcome::BadRef });
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&d.new);
                let kept = if before.is_some() && before == std::fs::read(d.cur.join("archive.json")).ok() { "; прежний архив не тронут" } else { "" };
                out.line(format!("{}: запись НЕ ПРИНЯТА: {e}{kept}", s.name));
                done.push(Outcome::Failed);
            }
        }
    }
    Outcome::of_records(&done)
}

/// Эталон сайта: наблюдение Chrome и пометка архива (`record_miss`).
type Reference = (Value, BTreeSet<String>);

/// Заново снимает наблюдения Chrome из готового архива (без сети).
fn do_chrome(out: &mut Out, sites: &[&Site]) -> Outcome {
    chrome_sites(out, sites, &|s| reshoot(s, &s.dirs(), &observe_chrome))
}

fn reshoot(s: &Site, d: &Dirs, observe: &dyn Fn(&Site, &Path) -> Result<Value, String>) -> Result<Reference, String> {
    let _lock = d.lock()?;
    d.restore()?;
    let o = observe(s, d.arch())?;
    std::fs::write(&d.obs, collect::pretty(&o)).map_err(|e| e.to_string())?;
    Ok((o, record_miss(d.arch())?))
}

fn chrome_sites(out: &mut Out, sites: &[&Site], shoot: &dyn Fn(&Site) -> Result<Reference, String>) -> Outcome {
    let (mut failed, mut bad_ref) = (0, 0);
    for s in sites {
        match shoot(s) {
            Ok((o, mark)) => match ref_verdict(&o, &mark) {
                Some(p) => {
                    bad_ref += 1;
                    out.line(format!("{}: эталон непригоден: {p}", s.name));
                }
                None => out.line(format!("{}: DOM {}, сценарий {}, запросов {}", s.name, o["nodes"], o["scenario"].as_str().unwrap_or("?"), o["requests"]["all"].as_array().map_or(0, Vec::len))),
            },
            Err(e) => {
                failed += 1;
                out.line(format!("{}: ОШИБКА: {e}", s.name));
            }
        }
    }
    Outcome::of(failed, 0, bad_ref)
}

/// Строка «итог:»; нулевые счётчики не печатаются.
fn verdict_line(res: Outcome, counts: &[(&str, usize)]) -> String {
    let mut t = format!("итог: {} (код {})", res.text(), res.code());
    for (name, n) in counts.iter().filter(|(_, n)| *n > 0) {
        t.push_str(&format!("; {name} {n}"));
    }
    t
}

fn launch_error(out: &mut Out, e: &str) -> Outcome {
    out.line(format!("ОШИБКА ЗАПУСКА: {e}"));
    out.line(verdict_line(Outcome::Failed, &[]));
    Outcome::Failed
}

fn do_run(out: &mut Out, sites: &[&Site]) -> Outcome {
    let profile = match ref_conditions() {
        Ok(p) => p,
        Err(e) => return launch_error(out, &e),
    };
    let reference = |s: &Site| load_ref(s, &s.dirs());
    let intact = |s: &Site, c: &Value| same_archive(&s.dirs(), c);
    let untra = |s: &Site, settle: u64| {
        let u = observe_untra(s, settle)?;
        let _ = std::fs::write(obs_path(s, "untra"), collect::pretty(&u));
        Ok(u)
    };
    let report = Path::new(BASE).join(format!("report{}.md", plat_suffix()));
    run_sites(out, sites, &profile, &reference, &untra, &intact, &report)
}

/// На месте ли архив, с которого снято наблюдение `o`.
fn same_archive(d: &Dirs, o: &Value) -> bool {
    archive_print(d.arch()).is_ok_and(|p| o["archive"] == json!(p))
}

fn run_sites(
    out: &mut Out,
    sites: &[&Site],
    profile: &Profile,
    reference: &dyn Fn(&Site) -> Result<Reference, String>,
    untra: &dyn Fn(&Site, u64) -> Result<Value, String>,
    intact: &dyn Fn(&Site, &Value) -> bool,
    path: &Path,
) -> Outcome {
    let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut examples: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut failed = Vec::new();
    let mut crashed: Vec<String> = Vec::new();
    let mut idle_warned: Vec<(usize, String)> = Vec::new();
    let mut bad_ref: Vec<String> = Vec::new();
    // эталон, снятый в других условиях, сравнивать нельзя: ошибка до запуска, а не расхождения
    for s in sites {
        if let Ok((c, _)) = reference(s)
            && ref_problem(&c).is_none()
            && let Err(e) = check_view("Chrome", &c, profile)
        {
            return launch_error(out, &format!("{}: {e}", s.name));
        }
    }
    let mut total = 0;
    for s in sites {
        let chrome = match reference(s).and_then(|(c, mark)| ref_verdict(&c, &mark).map_or(Ok(c), Err)) {
            Ok(c) => c,
            Err(p) => {
                bad_ref.push(format!("{} ({p})", s.name));
                continue;
            }
        };
        // и здесь: при первом чтении эталон мог быть занят, а с тех пор — смениться
        if let Err(e) = check_view("Chrome", &chrome, profile) {
            return launch_error(out, &format!("{}: {e}", s.name));
        }
        let u = untra(s, chrome["settle_ms"].as_u64().unwrap_or(SETTLE_DEFAULT_MS));
        if !intact(s, &chrome) {
            bad_ref.push(format!("{} (архив сменился во время прогона, повторите)", s.name));
            continue;
        }
        total += 1;
        let u = match u {
            Ok(u) => u,
            Err(e) => {
                failed.push(format!("{}: {e}", s.name));
                continue;
            }
        };
        if u["loaded"] != json!(true) {
            failed.push(format!("{}: не загрузился ({}) {}", s.name, u["exit"].as_str().unwrap_or(""), u["stderr"]));
            continue;
        }
        if let Some(p) = exit_problem(&u) {
            crashed.push(format!("{}: {p} {}", s.name, u["stderr"]));
            continue;
        }
        if let Some(w) = idle_note(&u) {
            idle_warned.push((idle_kind(w), format!("{}: {w}", s.name)));
        }
        if let Err(e) = check_view("untra", &u, profile) {
            return launch_error(out, &format!("{}: {e}", s.name));
        }
        for (k, ex) in diffs(&chrome, &u) {
            let g = groups.entry(k.clone()).or_default();
            if !g.contains(&s.name) {
                g.push(s.name.clone());
            }
            if !ex.is_empty() {
                let e = examples.entry(k).or_default();
                if e.len() < 2 {
                    e.insert(format!("{}: {}", s.name, short(&ex, 400)));
                }
            }
        }
    }
    let mut rows: Vec<(&String, &Vec<String>)> = groups.iter().collect();
    rows.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(b.0)));
    let mut report = String::from("# Расхождения untra и Chrome (./x sites)\n");
    for (title, pred) in [
        ("Страница", (|k: &str| !k.starts_with("[браузер]") && !k.starts_with("[эталон]")) as fn(&str) -> bool),
        ("Запросы браузера (иконка, манифест, OpenSearch)", |k| k.starts_with("[браузер]")),
        ("Эталон нестабилен", |k| k.starts_with("[эталон]")),
    ] {
        report.push_str(&format!("\n## {title}\n\n| сайтов | расхождение | сайты | примеры |\n|---|---|---|---|\n"));
        for (k, v) in rows.iter().filter(|(k, _)| pred(k)) {
            let ex = examples.get(*k).map(|e| e.iter().cloned().collect::<Vec<_>>().join("<br>")).unwrap_or_default();
            report.push_str(&format!("| {} | {} | {} | {} |\n", v.len(), k.replace('|', "\\|"), v.join(", "), ex.replace('|', "\\|")));
        }
    }
    if !failed.is_empty() {
        report.push_str("\n## Не загрузились\n\n");
        for f in &failed {
            report.push_str(&format!("- {f}\n"));
        }
    }
    if !crashed.is_empty() {
        report.push_str("\n## Загрузились, но untra завершился неудачно (не сравнивались)\n\n");
        for f in &crashed {
            report.push_str(&format!("- {f}\n"));
        }
    }
    if !idle_warned.is_empty() {
        report.push_str("\n## Загрузились, но цикл событий не опустел (предупреждение)\n\n");
        for (k, name) in IDLE_KINDS.iter().enumerate() {
            let group: Vec<&String> = idle_warned.iter().filter(|(kind, _)| *kind == k).map(|(_, f)| f).collect();
            if group.is_empty() {
                continue;
            }
            report.push_str(&format!("### {name} ({})\n\n", group.len()));
            for f in group {
                report.push_str(&format!("- {f}\n"));
            }
        }
    }
    if !bad_ref.is_empty() {
        report.push_str(&format!("\n## Эталон непригоден (не сравнивались)\n\n{}\n", bad_ref.join(", ")));
    }
    let _ = std::fs::write(path, &report);
    out.line(format!(
        "sites: проверено {total}, не загрузились {}, цикл не опустел {} ({}), видов расхождений {} (полный отчёт: {})",
        failed.len(),
        idle_warned.len(),
        IDLE_KINDS
            .iter()
            .enumerate()
            .map(|(k, name)| format!("{name} {}", idle_warned.iter().filter(|(kind, _)| *kind == k).count()))
            .collect::<Vec<_>>()
            .join(", "),
        rows.len(),
        path.display()
    ));
    let res = Outcome::of(failed.len() + crashed.len(), rows.len(), bad_ref.len());
    out.line(verdict_line(
        res,
        &[("не загрузились", failed.len()), ("untra упал", crashed.len()), ("видов расхождений", rows.len()), ("эталон непригоден", bad_ref.len())],
    ));
    if !bad_ref.is_empty() {
        out.line(format!("эталон непригоден: {}", bad_ref.join(", ")));
    }
    for f in &failed {
        out.line(format!("НЕ ЗАГРУЗИЛСЯ {f}"));
    }
    for f in &crashed {
        out.line(format!("UNTRA УПАЛ (после загрузки) {f}"));
    }
    for (_, w) in &idle_warned {
        out.line(format!("ЦИКЛ НЕ ОПУСТЕЛ (загрузился) {w}"));
    }
    for (k, v) in rows.iter().take(35) {
        out.line(format!("{}x {}", v.len(), short(k, 150)));
    }
    res
}

pub fn gate(out: &mut Out, args: &[String]) -> bool {
    let all = match load_sites() {
        Ok(a) => a,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    if args.first().is_some_and(|a| a == "probe") {
        return probe::run(out, &all, &args[1..]);
    }
    if args.first().is_some_and(|a| a == "show") {
        return show::run(out, &all, &args[1..]);
    }
    let rec = args.first().is_some_and(|a| a == "record");
    let chrome = args.first().is_some_and(|a| a == "chrome");
    if args.first().is_some_and(|a| a == "scrub") {
        let mut base = vec![PathBuf::from(BASE)];
        if Path::new(BASE).join(WIN_ARCHIVES).is_dir() {
            base.push(Path::new(BASE).join(WIN_ARCHIVES));
        }
        let roots: Vec<PathBuf> = args[1..].iter().map(PathBuf::from).collect();
        return do_scrub(out, if roots.is_empty() { &base } else { &roots });
    }
    let rest: Vec<String> = args.iter().skip(usize::from(rec || chrome)).filter(|a| *a != "--force" && *a != "--allow-misses").cloned().collect();
    let sites = match pick(&all, &rest) {
        Ok(s) => s,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    if rec {
        do_record(out, &sites, &RecordFlags::parse(args)).finish(out)
    } else if chrome {
        do_chrome(out, &sites).finish(out)
    } else {
        do_run(out, &sites).finish(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID_A: &str = "5ac7abd6-315b-4672-b2e3-e149b360b620";
    const ID_B: &str = "11111111-2222-4333-8444-555555555555";

    fn entry(method: &str, url: &str, status: u16, error: Option<&str>) -> Entry {
        Entry { method: method.into(), url: url.into(), status, headers: Vec::new(), body: b"ok".to_vec(), error: error.map(str::to_string), by: String::new() }
    }

    fn archive(entries: Vec<Entry>, volatile: Vec<String>) -> Archive {
        Archive { main: "https://a.test/".into(), entries, volatile, seen: Vec::new() }
    }

    /// Один запрос к прокси воспроизведения: (первая строка ответа или пусто при обрыве).
    fn ask(rp: &Replay, url: &str, referer: bool) -> String {
        let mut c = TcpStream::connect(("127.0.0.1", rp.port)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let r = if referer { "Referer: https://a.test/\r\n" } else { "" };
        c.write_all(format!("GET {url} HTTP/1.1\r\nHost: x\r\n{r}Connection: close\r\n\r\n").as_bytes()).unwrap();
        let mut got = String::new();
        let _ = BufReader::new(c).read_line(&mut got);
        got.trim().to_string()
    }

    #[test]
    fn pattern_masks_only_differing_ids() {
        let a = format!("https://{ID_A}.cdn.test/v/{ID_A}/x.mp4?k=1");
        let b = format!("https://{ID_B}.cdn.test/v/{ID_A}/x.mp4?k=1");
        // различается только метка узла; сегмент пути, одинаковый в обоих сеансах, остаётся как есть
        assert_eq!(diff_pattern(&a, &b).unwrap().0, format!("https://~.cdn.test/v/{ID_A}/x.mp4?k=1"));
        // не идентификаторы различаются — это разные ресурсы, образца нет
        assert!(diff_pattern("https://a.test/p/1.js", "https://a.test/p/2.js").is_none());
        // одинаковые адреса образца не дают (hash содержимого остаётся)
        assert!(diff_pattern(&a, &a).is_none());
        // различающееся значение параметра — позиция образца
        assert_eq!(diff_pattern("https://a.test/c?n=1733190000001&q=x", "https://a.test/c?n=1733190000002&q=x").unwrap().0, "https://a.test/c?n=~&q=x");
        // номер страницы — другой запрос, в том числе рядом с меткой времени
        assert!(diff_pattern("https://a.test/c?page=1", "https://a.test/c?page=2").is_none());
        assert!(diff_pattern("https://a.test/c?page=1&_=1733190000001", "https://a.test/c?page=2&_=1733190000002").is_none());
        // маяк опознан по двум одноразовым значениям — счётчик миллисекунд в нём тоже меняется
        assert_eq!(
            diff_pattern("https://a.test/c?p=1733190000001&cid=123456789.17331&t=900", "https://a.test/c?p=1733190000002&cid=987654321.17332&t=1100").unwrap().0,
            "https://a.test/c?p=~&cid=~&t=~"
        );
    }

    #[test]
    fn replay_miss_becomes_pattern_with_witness() {
        let e = |u: &str| Entry { method: "GET".into(), url: u.into(), status: 200, headers: vec![], body: vec![], error: None, by: String::new() };
        let mut a = archive(vec![e("https://a.test/c?id=1111111111&x=1")], vec![]);
        let miss: BTreeSet<String> = ["GET https://a.test/c?id=2222222222&x=1".to_string(), "GET https://b.test/other".to_string()].into();
        let by = json!({"GET https://a.test/c?id=2222222222&x=1": [""], "GET https://b.test/other": [""]});
        let found = replay_patterns(&a, &miss, &by);
        assert_eq!(found, vec![("GET https://a.test/c?id=~&x=1".to_string(), "GET https://a.test/c?id=2222222222&x=1".to_string())]);
        a.volatile = vec![found[0].0.clone()];
        assert!(!proven_pattern(&a, &found[0].0), "без свидетеля образец не доказан");
        a.seen = vec![found[0].1.clone()];
        assert!(proven_pattern(&a, &found[0].0));
    }

    #[test]
    fn initiator_on_random_subdomain_is_the_same() {
        let a = "script https://3f2a9c4e-1b7d-4e8a-9c3f-2d1e0b9a8c7f.mdnplay.dev/runner.html";
        let b = "script https://7c1d2e3f-4a5b-4c6d-8e9f-0a1b2c3d4e5f.mdnplay.dev/runner.html";
        assert!(same_initiator(a, b));
        assert!(!same_initiator(a, &b.replace("script", "parser")), "другой тип — другой запрос");
        assert!(!same_initiator("script https://a.test/x.js", "script https://a.test/y.js"));
    }

    #[test]
    fn http_dates_round_trip() {
        for (s, n) in [
            ("Thu, 01 Jan 1970 00:00:00 GMT", 0),
            ("Sun, 06 Nov 1994 08:49:37 GMT", 784_111_777),
            ("Thu, 29 Feb 2024 23:59:59 GMT", 1_709_251_199),
            ("Fri, 01 Mar 2024 00:00:00 GMT", 1_709_251_200),
            ("Fri, 01 Jan 2027 00:00:00 GMT", 1_798_761_600),
        ] {
            assert_eq!(http_secs(s), Some(n), "{s}");
            assert_eq!(http_date(n), s);
        }
        assert_eq!(http_secs("Sun, 06-Nov-1994 08:49:37 GMT"), Some(784_111_777));
        assert_eq!(http_secs("0"), None);
        assert_eq!(http_secs("Sun, 06 Foo 1994 08:49:37 GMT"), None);
    }

    #[test]
    fn replay_moves_archive_dates_to_now() {
        let mut e = entry("GET", "https://a.test/", 200, None);
        let h = |k: &str, v: &str| (k.to_string(), v.to_string());
        e.headers = vec![
            h("Date", "Fri, 25 Dec 2026 10:00:00 GMT"),
            h("expires", "Fri, 25 Dec 2026 22:00:00 GMT"),
            h("last-modified", "Fri, 25 Dec 2026 09:00:00 GMT"),
            h("set-cookie", "a=1; Expires=Fri, 25 Dec 2026 10:30:00 GMT; Path=/"),
            h("set-cookie", "b=; expires=Thu, 01 Jan 1970 00:00:00 GMT"),
            h("expires", "Fri, 31 Dec 9999 23:59:59 GMT"),
            h("etag", "\"x\""),
        ];
        let mut old = entry("GET", "https://a.test/cdn.js", 200, None);
        old.headers = vec![h("date", "Thu, 24 Dec 2026 10:00:00 GMT"), h("expires", "0"), h("set-cookie", "c=1; expires=Thu, 24 Dec 2026 11:00:00 GMT")];
        let mut skewed = entry("GET", "https://b.test/", 200, None);
        skewed.headers = vec![h("date", "Fri, 01 Jan 2027 10:00:00 GMT")];
        let mut a = archive(vec![e, old, skewed], vec![]);
        shift_dates(&mut a, http_secs("Mon, 28 Dec 2026 11:00:00 GMT").unwrap());
        let v = |i: usize| a.entries[i].headers.iter().map(|(_, v)| v.as_str()).collect::<Vec<_>>();
        assert_eq!(
            v(0),
            [
                "Mon, 28 Dec 2026 11:00:00 GMT",
                "Mon, 28 Dec 2026 23:00:00 GMT",
                "Mon, 28 Dec 2026 10:00:00 GMT",
                "a=1; Expires=Mon, 28 Dec 2026 11:30:00 GMT; Path=/",
                "b=; expires=Thu, 01 Jan 1970 00:00:00 GMT",
                "Fri, 31 Dec 9999 23:59:59 GMT",
                "\"x\"",
            ]
        );
        assert_eq!(v(1), ["Sun, 27 Dec 2026 11:00:00 GMT", "0", "c=1; expires=Sun, 27 Dec 2026 12:00:00 GMT"]);
    }

    #[test]
    fn browser_messages_mask_only_proven_parameters() {
        let vol = ["GET https://ad.test/c?auid=~&en=x&~?rnd=~"];
        let obs = |m: &str| {
            let ev = json!({"method": "Log.entryAdded", "params": {"entry": {"level": "error", "text": m}}});
            json!({"requests": {"all": [], "count": {}, "miss": [], "browser": [], "types": {}, "volatile": vol}, "console": [], "browser_log": browser_errors(&[ev]), "nodes": 10})
        };
        let n = |a: &str, b: &str| diffs(&obs(a), &obs(b)).len();
        let m = |at: &str, auid: &str, en: &str| format!("Connecting to 'https://{at}?auid={auid}&en={en}' violates the policy");
        assert_eq!(n(&m("ad.test/c", "1.2", "view"), &m("ad.test/c", "345.67", "view")), 0);
        assert_eq!(n(&m("ad.test/c", "1.2", "view"), &m("ad.test/c", "1.2", "click")), 2);
        // то же имя на другом хосте или пути не доказано
        assert_eq!(n(&m("other.test/c", "1", "view"), &m("other.test/c", "2", "view")), 2);
        assert_eq!(n(&m("ad.test/d", "1", "view"), &m("ad.test/d", "2", "view")), 2);
        // необязательная пара; значения разной длины перед границей в 160 знаков
        let l = |v: &str| format!("Loading \"https://ad.test/c?rnd={v}&t={}\" is refused", "x".repeat(200));
        assert_eq!(n(&l("1"), &l("123456789")), 0);
    }

    #[test]
    fn replay_serves_shifted_dates() {
        let mut e = entry("GET", "https://a.test/", 200, None);
        e.headers = vec![("date".into(), "Fri, 25 Dec 2020 10:00:00 GMT".into())];
        let rp = start_replay(archive(vec![e], vec![]), true).unwrap();
        assert!(http_secs(&rp.st.archive.entries[0].headers[0].1).unwrap() > http_secs("Fri, 25 Dec 2020 10:00:00 GMT").unwrap() + 86_400);
    }

    #[test]
    fn volatile_from_two_sessions() {
        let a = archive(vec![entry("GET", &format!("https://{ID_A}.m.test/v.mp4"), 200, None), entry("GET", "https://m.test/same", 200, None)], vec![]);
        let b = archive(vec![entry("GET", &format!("https://{ID_B}.m.test/v.mp4"), 200, None), entry("GET", "https://m.test/same", 200, None)], vec![]);
        assert_eq!(volatile_patterns(&a, &b), vec!["GET https://~.m.test/v.mp4".to_string()]);
    }

    #[test]
    fn fallback_only_for_recognised_positions() {
        let pat = "GET https://~.m.test/v.mp4".to_string();
        let rp = start_replay(archive(vec![entry("GET", &format!("https://{ID_A}.m.test/v.mp4"), 200, None), entry("GET", "https://a.test/s?x=1", 200, None)], vec![pat]), true).unwrap();
        let st = &rp.st;
        assert!(lookup(st, "GET", &format!("https://{ID_B}.m.test/v.mp4")).is_some(), "образец с другим id");
        assert!(lookup(st, "GET", "https://a.test/s?x=1").is_some());
        assert!(lookup(st, "GET", "https://a.test/s?x=2").is_none(), "другая строка запроса — адрес, которого при записи не было");
        assert!(lookup(st, "GET", "https://a.test/s").is_none());
        assert!(lookup(st, "GET", "https://other.m.test/v.mp4").is_none(), "метка узла не идентификатор");
    }

    #[test]
    fn failure_aborts_and_unknown_is_miss() {
        let rp = start_replay(
            archive(vec![entry("GET", "http://a.test/ok", 200, None), entry("GET", "http://a.test/dead", 0, Some("net::ERR_CONNECTION_RESET"))], vec![]),
            true,
        )
        .unwrap();
        assert!(ask(&rp, "http://a.test/ok", false).contains("200"));
        assert_eq!(ask(&rp, "http://a.test/dead", false), "", "сбой записи воспроизводится обрывом соединения");
        assert!(ask(&rp, "http://a.test/unseen", false).contains("404"));
        let log = rp.requests();
        let miss = |u: &str| log.iter().find(|(r, _)| r.ends_with(u)).map(|(_, m)| *m);
        assert_eq!(miss("/ok"), Some(false));
        assert_eq!(miss("/dead"), Some(false), "доказанный сбой Chrome — не промах");
        assert_eq!(miss("/unseen"), Some(true), "запрос без записи — промах");
    }

    #[test]
    fn chrome_internal_hidden_only_on_chrome_side() {
        let url = "http://clients2.google.com/time/1/current";
        for (chrome_side, expect_logged) in [(true, false), (false, true)] {
            let rp = start_replay(archive(vec![entry("GET", "http://a.test/ok", 200, None)], vec![]), chrome_side).unwrap();
            ask(&rp, url, false);
            assert_eq!(rp.requests().iter().any(|(r, _)| r.contains("clients2.google.com")), expect_logged);
        }
    }

    #[test]
    fn browser_messages_compared_both_sides() {
        let obs = |con: &[&str], br: &[&str]| json!({"requests": {"all": [], "count": {}, "miss": [], "browser": [], "types": {}}, "console": con, "browser_log": br, "nodes": 10});
        let keys = |c: Value, u: Value| diffs(&c, &u).into_iter().map(|d| d.0).collect::<Vec<_>>();
        let m = "Loading the manifest violates default-src 'none'";
        assert!(keys(obs(&[], &[m]), obs(&[], &[m])).is_empty());
        assert!(keys(obs(&[], &[m]), obs(&[], &[])).iter().any(|k| k == &format!("сообщение браузера только у Chrome: {m}")));
        assert!(keys(obs(&[], &[]), obs(&[], &[m])).iter().any(|k| k == &format!("сообщение браузера только у untra: {m}")));
        assert!(keys(obs(&[], &[m]), obs(&[m], &[])).is_empty());
        assert!(keys(obs(&[m], &[]), obs(&[m], &[])).is_empty());
        assert!(!keys(obs(&[], &[m]), obs(&["other"], &[])).is_empty());
        assert!(keys(obs(&["boom"], &[]), obs(&[], &[])).iter().any(|k| k.starts_with("ошибка консоли только у Chrome")));
    }

    #[test]
    fn browser_messages_split_from_console() {
        let ev = |level: &str, text: &str| json!({"method": "Log.entryAdded", "params": {"entry": {"level": level, "text": text, "source": "security"}}});
        let got = browser_errors(&[ev("error", "blocked\nline2"), ev("warning", "w"), json!({"method": "Runtime.consoleAPICalled", "params": {"type": "error"}})]);
        assert_eq!(got.into_iter().collect::<Vec<_>>(), vec!["blocked".to_string()]);
        let (con, br) = untra_errors("console.error: a\nbrowser.error: b\nUncaught Error: c\nuntra: x\n");
        assert_eq!((con.len(), br.len()), (2, 1));
        assert!(br.contains("b") && con.contains("a") && con.contains("Error: c"));
    }

    #[test]
    fn request_counts_compared_by_kind() {
        let req = |n: u64| json!({"all": ["GET https://a.test/x"], "count": {"GET https://a.test/x": n}, "miss": [], "browser": [], "types": {}});
        let obs = |n: u64| json!({"requests": req(n), "console": [], "nodes": 10});
        let keys = |c: u64, u: u64| diffs(&obs(c), &obs(u)).into_iter().map(|d| d.0).collect::<Vec<_>>();
        assert!(keys(3, 3).is_empty());
        assert!(keys(3, 1).iter().any(|k| k.contains("сделан реже")));
        assert!(keys(1, 3).iter().any(|k| k.contains("сделан чаще")));
    }

    #[test]
    fn same_request_needs_same_initiator_and_best_pair() {
        let url = |p: u32, r: u64| format!("https://a.test/c?page={p}&r={r}&s=1733190000{r}");
        let a = archive(vec![entry("GET", &url(1, 1111111), 200, None), entry("GET", &url(2, 2222222), 200, None)], vec![]);
        let b = archive(vec![entry("GET", &url(2, 3333333), 200, None), entry("GET", &url(1, 4444444), 200, None)], vec![]);
        assert_eq!(volatile_patterns(&a, &b), vec!["GET https://a.test/c?page=1&r=~&s=~", "GET https://a.test/c?page=2&r=~&s=~"]);
        let mut c = archive(vec![entry("GET", &url(1, 5555555), 200, None)], vec![]);
        c.entries[0].by = "script https://a.test/other.js".into();
        assert!(volatile_patterns(&a, &c).is_empty(), "другой инициатор — другой запрос");
    }

    #[test]
    fn unproven_pattern_is_dropped_on_load() {
        let d = tmp_dir("proven");
        let a = archive(
            vec![
                entry("GET", "https://a.test/c?page=1", 200, None),
                entry("GET", "https://a.test/c?page=2", 200, None),
                entry("GET", "https://a.test/t?n=1733190000001", 200, None),
                entry("GET", "https://a.test/t?n=1733190000002", 200, None),
            ],
            vec!["GET https://a.test/c?page=~".into(), "GET https://a.test/t?n=~".into()],
        );
        a.save(&d).unwrap();
        assert_eq!(Archive::load(&d).unwrap().volatile, vec!["GET https://a.test/t?n=~".to_string()]);
        std::fs::remove_file(d.join("b/1")).unwrap();
        assert!(Archive::load(&d).is_err(), "тело без файла — ошибка, а не пустое");
        std::fs::remove_dir_all(&d).unwrap();
    }

    fn tmp_dir(name: &str) -> PathBuf {
        let d = Path::new(collect::TMP_BASE).join(format!("sites-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn network_failure_is_not_a_browser_block() {
        for e in ["net::ERR_ABORTED", "net::ERR_BLOCKED_BY_ORB", "net::ERR_BLOCKED_BY_CLIENT", "net::ERR_FAILED", ""] {
            assert!(!is_network_failure(e), "{e}");
        }
        assert!(is_network_failure("net::ERR_NAME_NOT_RESOLVED"));
        assert_eq!(fail_reason("net::ERR_NAME_NOT_RESOLVED"), Some("NameNotResolved"));
        assert_eq!(fail_reason("net::ERR_EMPTY_RESPONSE"), None);
    }

    #[test]
    fn idle_warning_is_separate_from_not_loaded() {
        let en = idle_warning("untra: x\nuntra: event loop did not go idle in 2501 ms\n");
        assert_eq!(en.as_deref(), Some("event loop did not go idle in 2501 ms"));
        let w = idle_warning("untra: x\nuntra: цикл событий не опустел за 2501 мс\n");
        assert_eq!(w.as_deref(), Some("цикл событий не опустел за 2501 мс"));
        assert_eq!(idle_warning("untra: статус документа 404\n"), None);
        let loaded = json!({"loaded": true, "idle_warn": w});
        assert_eq!(idle_note(&loaded), Some("цикл событий не опустел за 2501 мс"));
        assert_eq!(idle_note(&json!({"loaded": true, "idle_warn": null})), None);
        assert_eq!(idle_kind("цикл событий не опустел за 2500 мс: очередь занята (задач 1, микрозадач 0, загрузок 2)"), 0);
        assert_eq!(idle_kind("цикл событий не опустел за 2500 мс: таймер через 7000 мс (всего таймеров 3)"), 1);
        assert_eq!(idle_kind("цикл событий не опустел за 2501 мс"), 2);
        assert!(idle_warning("untra: цикл событий не опустел за 2500 мс: таймер через 7000 мс (всего таймеров 3)\n").is_some());
        assert_eq!(idle_note(&json!({"loaded": false, "idle_warn": "цикл событий не опустел за 1 мс"})), None);
    }

    #[test]
    fn different_failure_is_reported() {
        let a = archive(vec![entry("GET", "https://a.test/dead", 0, Some("net::ERR_CERT_DATE_INVALID"))], vec![]);
        let ev = |err: &str| {
            vec![
                json!({"method": "Network.requestWillBeSent", "params": {"requestId": "1", "request": {"method": "GET", "url": "https://a.test/dead"}}}),
                json!({"method": "Network.loadingFailed", "params": {"requestId": "1", "errorText": err}}),
            ]
        };
        assert!(fail_mismatch(&a, &ev("net::ERR_CERT_DATE_INVALID")).is_empty());
        assert_eq!(fail_mismatch(&a, &ev("net::ERR_EMPTY_RESPONSE")).len(), 1);
    }

    #[test]
    fn error_pages_and_failed_scenarios_are_rejected() {
        let o = |status: u64, sc: &str| json!({"loaded": true, "status": status, "scenario": sc, "fail_diff": [], "tail_ms": TAIL_MS});
        assert!(ref_problem(&o(200, "ok")).is_none());
        assert!(ref_problem(&o(503, "ok")).unwrap().contains("503"));
        assert!(ref_problem(&o(429, "ok")).unwrap().contains("429"));
        assert!(ref_problem(&o(200, "условие не выполнено")).unwrap().contains("сценарий"));
        assert!(ref_problem(&json!({"loaded": true, "scenario": "ok", "tail_ms": TAIL_MS})).is_some(), "наблюдение без статуса");
        let mut old = o(200, "ok");
        old["tail_ms"] = json!(300);
        assert!(ref_problem(&old).unwrap().contains("устарел"), "наблюдение с другим хвостом");
        let ev = |f: &str, s: u64| json!({"method": "Network.responseReceived", "params": {"type": "Document", "frameId": f, "response": {"status": s}}});
        assert!(check_status(&[ev("main", 200), ev("sub", 404)], "main").is_ok());
        assert!(check_status(&[ev("main", 429)], "main").unwrap_err().contains("429"));
        assert!(check_status(&[], "main").is_err());
    }

    #[test]
    fn every_outcome_has_its_own_code() {
        // сбой, расхождения, эталон непригоден
        let code = |f, d, b| Outcome::of(f, d, b).code();
        assert_eq!(code(0, 0, 0), 0, "расхождений нет");
        assert_eq!(code(1, 0, 0), 1, "не загрузился");
        assert_eq!(code(0, 0, 1), 2, "эталон непригоден");
        assert_eq!(code(0, 1, 0), 3, "расхождения");
        // худшее не прячется за остальным
        assert_eq!(code(0, 1, 1), 3);
        assert_eq!(code(1, 1, 1), 1);
    }

    fn site_a() -> Site {
        Site { name: "a".into(), url: "https://a.test/".into(), selectors: vec!["h1".into()], scenario: "return true;".into(), skip: None }
    }

    /// Наблюдение `o` с отпечатками, как его отдаёт `observe_chrome`.
    fn stamped(o: &Value, s: &Site, arch: &Path) -> Value {
        let mut o = o.clone();
        o["archive"] = json!(archive_print(arch).unwrap());
        o["shot"] = json!(site_print(s).unwrap());
        o
    }

    /// `sites record a <флаги>` в каталоге `base`; Chrome подменён: пишет архив из одного ответа и отдаёт `o`.
    fn record_a(base: &Path, win: bool, args: &[&str], o: &Value) -> (u8, String) {
        let flags = RecordFlags::parse(&args.iter().map(|x| x.to_string()).collect::<Vec<_>>());
        let mut out = Out::default();
        let shoot = |s: &Site, new: &Path| {
            archive(vec![entry("GET", "https://a.test/", 200, None)], Vec::new()).save(new)?;
            Ok((1, BTreeSet::new(), stamped(o, s, new)))
        };
        let res = record_sites(&mut out, &[&site_a()], &flags, &|s| Dirs::at(base, &s.name, win), &shoot);
        (res.code(), out.lines.join("\n"))
    }

    #[test]
    fn record_with_chrome_misses_needs_allow_misses_and_is_marked() {
        let d = tmp_dir("miss");
        let cur = d.join("a");
        std::fs::create_dir(&cur).unwrap();
        std::fs::write(cur.join("f"), "1").unwrap();
        let saved = || serde_json::from_str::<Value>(&std::fs::read_to_string(cur.join("archive.json")).unwrap()).unwrap();
        let (mut o, _) = same_pair();
        o["requests"] = json!({"miss": ["GET https://a.test/x.js"], "volatile": []});
        // --force разрешает перезапись готового архива, но не промахи
        let (code, text) = record_a(&d, false, &["--force"], &o);
        assert_eq!(code, 1, "{text}");
        assert!(text.contains("НЕ ПРИНЯТА") && text.contains("https://a.test/x.js"), "{text}");
        assert_eq!(std::fs::read_to_string(cur.join("f")).unwrap(), "1", "прежний архив цел");
        assert_eq!(record_a(&d, false, &["--force", "--allow-misses"], &o).0, 2);
        assert_eq!(saved()["record_miss"], json!(["GET https://a.test/x.js"]));
        assert_eq!(Archive::load(&cur).unwrap().entries.len(), 1, "помеченный архив читается");
        // повторная запись без --force архив не трогает, но об эталоне сообщает
        o["requests"]["miss"] = json!([]);
        let (code, text) = record_a(&d, false, &[], &o);
        assert_eq!(code, 2, "{text}");
        assert!(text.contains("эталон непригоден"), "{text}");
        assert!(saved().get("record_miss").is_some());
        // без промахов флаг не нужен и пометки нет
        assert_eq!(record_a(&d, false, &["--force"], &o).0, 0);
        assert!(saved().get("record_miss").is_none());
        assert_eq!(record_a(&d, false, &[], &o).0, 0);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn record_without_force_reports_unfit_reference() {
        for win in [false, true] {
            let d = tmp_dir(&format!("unfit-{win}"));
            let (o, _) = same_pair();
            assert_eq!(record_a(&d, win, &[], &o).0, 0);
            assert_eq!(record_a(&d, win, &[], &o).0, 0, "годный эталон");
            let obs = Dirs::at(&d, "a", win).obs;
            let good: Value = serde_json::from_str(&std::fs::read_to_string(&obs).unwrap()).unwrap();
            for (k, v) in [("archive", json!("другой")), ("shot", json!(null)), ("tail_ms", json!(300)), ("accept_language", json!("xx"))] {
                let mut bad = good.clone();
                bad[k] = v;
                std::fs::write(&obs, bad.to_string()).unwrap();
                let (code, text) = record_a(&d, win, &[], &o);
                assert_eq!(code, 2, "{k}: {text}");
                assert!(text.contains("архив уже есть, но эталон непригоден"), "{text}");
            }
            std::fs::remove_file(&obs).unwrap();
            assert_eq!(record_a(&d, win, &[], &o).0, 2, "наблюдения нет");
            std::fs::remove_dir_all(&d).unwrap();
        }
    }

    /// Обрыв замены оставил архив только в `old`: его возвращают все, кто читает эталон; общим (linux) он не подменяется.
    #[test]
    fn abandoned_old_is_returned_before_use() {
        for win in [false, true] {
            let base = tmp_dir(&format!("abandoned-{win}"));
            let (s, d) = (site_a(), Dirs::at(&base, "a", win));
            let save = |dir: &Path, url: &str| archive(vec![entry("GET", url, 200, None)], Vec::new()).save(dir).unwrap();
            let (o, _) = same_pair();
            if win {
                save(&base.join("a"), "https://a.test/linux");
                assert_eq!(d.arch(), base.join("a"), "своего архива нет — общий");
            }
            save(&d.cur, "https://a.test/own");
            let abandon = || std::fs::rename(&d.cur, &d.old).unwrap();
            let own = || Archive::load(&d.cur).is_ok_and(|a| a.entries[0].url == "https://a.test/own") && !d.old.exists();
            abandon();
            assert!(Archive::load(d.arch()).is_err(), "без возврата чтение отказывает");
            // sites chrome
            let seen = std::cell::RefCell::new(PathBuf::new());
            let r = reshoot(&s, &d, &|s, dir| {
                *seen.borrow_mut() = dir.to_path_buf();
                Ok(stamped(&o, s, dir))
            });
            assert!(r.is_ok() && own());
            assert_eq!(*seen.borrow(), d.cur);
            // sites: на linux наблюдение лежало в архиве и вернулось с ним
            abandon();
            assert!(load_ref(&s, &d).is_ok() && own());
            // sites record без --force: новая запись не нужна
            abandon();
            let mut out = Out::default();
            let flags = RecordFlags { force: false, allow_misses: false };
            let res = record_sites(&mut out, &[&s], &flags, &|s| Dirs::at(&base, &s.name, win), &|_, _| Err("запись не ожидалась".into()));
            assert_eq!(res.code(), 0, "{}", out.lines.join("\n"));
            assert!(own());
            std::fs::remove_dir_all(&base).unwrap();
        }
    }

    /// Каталог сайта без архива (его создала запись windows-x64) не мешает вернуть linux-архив и не теряет её наблюдений.
    #[test]
    fn abandoned_old_returns_over_observations_only() {
        let base = tmp_dir("obs-only");
        let (s, l, w) = (site_a(), Dirs::at(&base, "a", false), Dirs::at(&base, "a", true));
        let own = || Archive::load(&l.cur).is_ok_and(|a| a.entries[0].url == "https://a.test/own") && !l.old.exists();
        let abandon = || {
            let _ = std::fs::remove_dir_all(&l.cur);
            archive(vec![entry("GET", "https://a.test/own", 200, None)], Vec::new()).save(&l.old).unwrap();
            std::fs::write(l.old.join("chrome.json"), stamped(&same_pair().0, &s, &l.old).to_string()).unwrap();
            std::fs::write(l.old.join("chrome-windows-x64.json"), "прежнее").unwrap();
            std::fs::create_dir(&l.cur).unwrap();
            std::fs::write(&w.obs, "новое").unwrap();
        };
        let win_obs = || std::fs::read_to_string(&w.obs).unwrap();
        abandon();
        assert!(load_ref(&s, &l).is_ok() && own());
        assert_eq!(win_obs(), "новое");
        // запись не удалась — прежняя копия цела
        abandon();
        let flags = RecordFlags { force: true, allow_misses: false };
        let res = record_sites(&mut Out::default(), &[&s], &flags, &|s| Dirs::at(&base, &s.name, false), &|_, _| Err("обрыв".into()));
        assert_eq!(res.code(), 1);
        assert!(own());
        // и замена без новой записи её не удаляет
        abandon();
        assert!(install(&l.new, &l.cur, &l.old, None).is_err());
        assert!(own());
        assert_eq!(win_obs(), "новое");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn missing_observation_names_the_leftover_copy() {
        let base = tmp_dir("leftover");
        let (s, l, w) = (site_a(), Dirs::at(&base, "a", false), Dirs::at(&base, "a", true));
        let text = || load_ref(&s, &w).unwrap_err();
        assert!(text().contains("нет эталонных наблюдений") && !text().contains("прежняя копия"), "{}", text());
        // наблюдение windows-x64 осталось в прежней linux-копии
        std::fs::create_dir(&l.old).unwrap();
        assert!(text().contains(&l.old.display().to_string()), "{}", text());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn busy_site_is_refused_and_left_alone() {
        let base = tmp_dir("busy");
        let s = site_a();
        let at = |win: bool| Dirs { lock_wait: Duration::from_millis(100), ..Dirs::at(&base, "a", win) };
        let (l, w) = (at(false), at(true));
        let shot = |s: &Site, dir: &Path| Ok(stamped(&same_pair().0, s, dir));
        archive(vec![entry("GET", "https://a.test/", 200, None)], Vec::new()).save(&l.old).unwrap();
        let busy = |r: Result<Reference, String>| r.is_err_and(|e| e.contains("занят") && e.contains(".lock-a"));
        let flags = RecordFlags { force: true, allow_misses: false };
        // блокировка одна на платформы; занято — `old` никто не двигает
        let held = w.lock().unwrap();
        assert!(busy(load_ref(&s, &l)));
        assert!(busy(reshoot(&s, &l, &shot)));
        let mut out = Out::default();
        let res = record_sites(&mut out, &[&s], &flags, &|_| at(false), &|_, _| panic!("запись при занятом архиве"));
        assert_eq!(res.code(), 1);
        assert!(out.lines.join("\n").contains("занят"));
        assert!(l.old.exists() && !l.cur.exists());
        drop(held);
        // запись и пересъёмка держат её всё время съёмки, после — отпускают
        let r = reshoot(&s, &l, &|s, dir| {
            assert!(busy(load_ref(s, &w)));
            shot(s, dir)
        });
        assert!(r.is_ok());
        let res = record_sites(&mut Out::default(), &[&s], &flags, &|_| at(false), &|s, new| {
            assert!(busy(load_ref(s, &l)));
            archive(vec![entry("GET", "https://a.test/", 200, None)], Vec::new()).save(new)?;
            Ok((1, BTreeSet::new(), shot(s, new)?))
        });
        assert_eq!(res.code(), 0);
        assert!(load_ref(&s, &l).is_ok());
        // короткая занятость — ожидание, а не отказ
        let held = l.lock().unwrap();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(held);
        });
        assert!(load_ref(&s, &Dirs::at(&base, "a", false)).is_ok());
        t.join().unwrap();
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// Эталон, занятый при первом чтении, проверяется на условия профиля и при втором.
    #[test]
    fn conditions_are_checked_on_the_second_read() {
        let d = tmp_dir("second");
        let (mut c, _) = same_pair();
        c["accept_language"] = json!("xx");
        let reads = std::cell::Cell::new(0);
        let reference = |_: &Site| {
            reads.set(reads.get() + 1);
            if reads.get() == 1 { Err("архив занят".to_string()) } else { Ok((c.clone(), BTreeSet::new())) }
        };
        let mut out = Out::default();
        let started = std::cell::Cell::new(false);
        let untra = |_: &Site, _: u64| {
            started.set(true);
            Err("не должен запускаться".to_string())
        };
        let res = run_sites(&mut out, &[&site_a()], &ref_conditions().unwrap(), &reference, &untra, &|_, _| true, &d.join("r.md"));
        assert_eq!((res.code(), reads.get(), started.get()), (1, 2, false));
        assert!(out.lines.join("\n").contains("ОШИБКА ЗАПУСКА: a: Chrome"), "{}", out.lines.join("\n"));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn archive_swapped_during_the_run_is_an_unfit_reference() {
        let base = tmp_dir("swap");
        let (s, d) = (site_a(), Dirs::at(&base, "a", false));
        let save = |url: &str| archive(vec![entry("GET", url, 200, None)], Vec::new()).save(&d.cur).unwrap();
        let (c, u) = same_pair();
        // untra упал или разошёлся с эталоном — причина всё равно в подмене
        for (swap, u, want) in [(false, Ok(u.clone()), 0), (true, Ok(u), 2), (true, Err("сбой".to_string()), 2)] {
            save("https://a.test/");
            std::fs::write(&d.obs, stamped(&c, &s, &d.cur).to_string()).unwrap();
            let untra = |_: &Site, _: u64| {
                if swap {
                    save("https://a.test/new");
                }
                u.clone()
            };
            let mut out = Out::default();
            let res = run_sites(&mut out, &[&s], &ref_conditions().unwrap(), &|s| load_ref(s, &d), &untra, &|_, c| same_archive(&d, c), &base.join("r.md"));
            let text = out.lines.join("\n");
            assert_eq!(res.code(), want, "{text}");
            assert_eq!(text.contains("архив сменился во время прогона"), swap, "{text}");
        }
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn scrub_takes_the_site_lock_and_replaces_files() {
        let base = tmp_dir("scrub-lock");
        let (l, w) = (Dirs::at(&base, "a", false), Dirs::at(&base, "a", true));
        for dir in [&l.cur, &l.old, &l.new, &w.cur, &w.old, &w.new] {
            assert_eq!(lock_of(dir), l.lock, "{}", dir.display());
        }
        archive(vec![entry("GET", "https://a.test/", 200, None)], Vec::new()).save(&l.cur).unwrap();
        // save уже чистит, поэтому сведения о клиенте кладутся после него
        let (index, body) = (l.cur.join("archive.json"), l.cur.join("b").join("0"));
        let mut v: Value = serde_json::from_slice(&std::fs::read(&index).unwrap()).unwrap();
        v["entries"][0]["headers"] = json!([["cf-ray", "1-XXX"]]);
        std::fs::write(&index, v.to_string()).unwrap();
        std::fs::write(&body, r#"{"geo":{"country":"X"}}"#).unwrap();
        // вторая ссылка на прежний файл: запись поверх изменила бы и её, замена — нет
        let links = [(&index, base.join("index")), (&body, base.join("body"))];
        for (f, link) in &links {
            std::fs::hard_link(f, link).unwrap();
        }
        let read = |p: &Path| std::fs::read_to_string(p).unwrap();
        let before = links.each_ref().map(|(f, _)| read(f));
        let run = || {
            let mut out = Out::default();
            (scrub_roots(&mut out, std::slice::from_ref(&base), Duration::from_millis(100)), out.lines.join("\n"))
        };
        let held = w.lock().unwrap();
        let (ok, text) = run();
        assert!(!ok && text.contains("занят") && text.contains(".lock-a"), "{text}");
        assert_eq!(links.each_ref().map(|(f, _)| read(f)), before, "занятый архив не тронут");
        drop(held);
        let (ok, text) = run();
        assert!(ok, "{text}");
        assert!(!read(&index).contains("cf-ray") && read(&body).contains("United States"));
        assert_eq!(links.each_ref().map(|(_, link)| read(link)), before);
        assert_eq!(std::fs::read_dir(l.cur.join("b")).unwrap().count(), 1, "временных файлов нет");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn abandoned_old_belongs_to_its_platform() {
        let base = tmp_dir("platforms");
        let (l, w) = (Dirs::at(&base, "a", false), Dirs::at(&base, "a", true));
        assert!(l.old != w.old && l.new != w.new);
        // копия linux и остаток прежнего формата (платформа неизвестна) на место windows-архива не встают, и наоборот
        for (own, other) in [(&l, &w), (&w, &l)] {
            for stray in [other.old.clone(), base.join(".old-a")] {
                std::fs::create_dir_all(&stray).unwrap();
                own.restore().unwrap();
                assert!(stray.exists() && !own.cur.exists(), "{}", stray.display());
                std::fs::remove_dir_all(&stray).unwrap();
            }
        }
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn reference_depends_on_its_own_site_script() {
        let base = tmp_dir("shot");
        let mut b = site_a();
        b.name = "b".into();
        let (o, _) = same_pair();
        for s in [&site_a(), &b] {
            let d = Dirs::at(&base, &s.name, false);
            archive(vec![entry("GET", "https://a.test/", 200, None)], Vec::new()).save(&d.cur).unwrap();
            std::fs::write(&d.obs, stamped(&o, s, &d.cur).to_string()).unwrap();
        }
        let fit = |s: &Site| load_ref(s, &Dirs::at(&base, &s.name, false)).is_ok();
        assert!(fit(&site_a()) && fit(&b));
        type Edit = (&'static str, fn(&mut Site));
        let edits: [Edit; 3] =
            [("сценарий", |s| s.scenario = "return false;".into()), ("селекторы", |s| s.selectors.push("p".into())), ("адрес", |s| s.url.push('x'))];
        for (what, edit) in edits {
            let mut s = site_a();
            edit(&mut s);
            assert!(!fit(&s), "{what}");
        }
        // правка сайта a не трогает b
        assert!(fit(&b));
        let ver = collect::cfg().unwrap().version;
        assert_eq!(site_print(&b).unwrap(), shot_print(&b, OBSERVE_JS, &ver));
        assert_ne!(site_print(&b).unwrap(), shot_print(&b, "другой observe.js", &ver));
        assert_ne!(site_print(&b).unwrap(), shot_print(&b, OBSERVE_JS, "другой Chrome"));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn archive_and_observation_change_together() {
        let d = tmp_dir("together");
        let (new, cur, old, obs) = (d.join("new"), d.join("cur"), d.join("old"), d.join("o").join("chrome-w.json"));
        let o = json!({"loaded": true, "status": 200, "scenario": "ok", "fail_diff": [], "tail_ms": TAIL_MS, "requests": {}});
        let fresh = |text: &str| {
            std::fs::create_dir_all(new.join("sub")).unwrap();
            std::fs::write(new.join("sub").join("f"), text).unwrap();
        };
        let now = || std::fs::read_to_string(cur.join("sub").join("f")).unwrap();
        fresh("1");
        assert_eq!(put_record(&o, false, &new, &cur, &old, Some(&obs)), Ok((BTreeSet::new(), None)));
        assert_eq!(now(), "1");
        assert!(obs.is_file());
        // архив не встал — прежнее наблюдение цело
        std::fs::write(&obs, "прежнее").unwrap();
        assert!(put_record(&o, false, &new, &cur, &old, Some(&obs)).is_err(), "новой записи нет");
        assert_eq!((now().as_str(), std::fs::read_to_string(&obs).unwrap().as_str()), ("1", "прежнее"));
        // наблюдение не встало (на его месте каталог) — прежний архив возвращён
        fresh("2");
        let dir = d.join("o").join("busy.json");
        std::fs::create_dir_all(dir.join("x")).unwrap();
        assert!(put_record(&o, false, &new, &cur, &old, Some(&dir)).is_err());
        assert_eq!(now(), "1");
        assert!(!d.join("o").join("busy.json.new").exists());
        // прежний архив не удалился — новый стоит, это не отказ
        fresh("2");
        let left = install_with(&new, &cur, &old, None, &|_| Err(std::io::ErrorKind::PermissionDenied.into())).unwrap();
        assert!(left.unwrap().contains("не удалён"));
        assert_eq!(now(), "2");
        fresh("3");
        assert_eq!(put_record(&o, false, &new, &cur, &old, Some(&obs)), Ok((BTreeSet::new(), None)));
        assert_eq!(now(), "3");
        assert!(!old.exists());
        assert_ne!(std::fs::read_to_string(&obs).unwrap(), "прежнее");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn reference_must_be_shot_from_its_archive() {
        let d = tmp_dir("print");
        let dirs = Dirs::at(&d, "a", true);
        let (arch, obs) = (dirs.cur.clone(), dirs.obs.clone());
        std::fs::create_dir(d.join("a")).unwrap();
        let save = |url: &str| archive(vec![entry("GET", url, 200, None)], Vec::new()).save(&arch).unwrap();
        let (mut c, u) = same_pair();
        let site = site_a();
        c["shot"] = json!(site_print(&site).unwrap());
        let code = || run_sites(&mut Out::default(), &[&site], &ref_conditions().unwrap(), &|s| load_ref(s, &dirs), &|_, _| Ok(u.clone()), &|_, c| same_archive(&dirs, c), &d.join("r.md")).code();
        save("https://a.test/");
        std::fs::write(&obs, c.to_string()).unwrap();
        assert_eq!(code(), 2, "наблюдение без отпечатка");
        assert!(load_ref(&site, &dirs).is_err(), "отказ при чтении, а не после прогона untra");
        c["archive"] = json!(archive_print(&arch).unwrap());
        std::fs::write(&obs, c.to_string()).unwrap();
        assert_eq!(code(), 0);
        // обрыв между двумя заменами: архив уже новый, наблюдение прежнее
        save("https://a.test/new");
        assert_eq!(code(), 2, "другие запросы");
        save("https://a.test/");
        assert_eq!(code(), 0);
        std::fs::write(arch.join("b").join("0"), "другое").unwrap();
        assert_eq!(code(), 2, "другое тело");
        // пометка ставится после наблюдения и отпечаток не меняет: причина — сама пометка
        save("https://a.test/");
        mark_miss(&arch, &BTreeSet::from(["GET https://a.test/x".to_string()])).unwrap();
        assert_eq!(c["archive"], json!(archive_print(&arch).unwrap()));
        assert_eq!(load_ref(&site, &dirs).unwrap().1.len(), 1);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn interrupted_replace_keeps_the_only_copy() {
        let d = tmp_dir("only");
        let (new, cur, old) = (d.join("new"), d.join("cur"), d.join("old"));
        std::fs::create_dir(&old).unwrap();
        std::fs::write(old.join("f"), "1").unwrap();
        assert!(install(&new, &cur, &old, None).is_err(), "новой записи нет");
        assert_eq!(std::fs::read_to_string(cur.join("f")).unwrap(), "1", "единственная копия на месте");
        // место занято архивом — брошенный old не возвращается
        std::fs::write(cur.join("archive.json"), "{}").unwrap();
        std::fs::create_dir(&old).unwrap();
        restore_old(&cur, &old).unwrap();
        assert_eq!(std::fs::read_to_string(cur.join("f")).unwrap(), "1");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn linux_record_keeps_windows_observations() {
        let d = tmp_dir("foreign");
        let (new, cur, old) = (d.join("new"), d.join("cur"), d.join("old"));
        for p in [&new, &cur] {
            std::fs::create_dir(p).unwrap();
        }
        let win = ["chrome-windows-x64.json", "untra-windows-x64.json"];
        for f in win.iter().chain(&["chrome.json", "untra.json"]) {
            std::fs::write(cur.join(f), "прежнее").unwrap();
        }
        install(&new, &cur, &old, None).unwrap();
        assert!(!old.exists());
        for f in win {
            assert_eq!(std::fs::read_to_string(cur.join(f)).unwrap(), "прежнее", "{f}");
        }
        assert!(!cur.join("chrome.json").exists() && !cur.join("untra.json").exists(), "наблюдения linux — от прежнего архива");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn recording_a_skipped_site_is_a_failure() {
        let site = Site { name: "a".into(), url: "https://a.test/".into(), selectors: Vec::new(), scenario: String::new(), skip: Some("проверка".into()) };
        let mut out = Out::default();
        assert_eq!(do_record(&mut out, &[&site], &RecordFlags { force: true, allow_misses: false }).code(), 1);
        assert!(out.lines.join("\n").contains("НЕ ПРИНЯТА: в sites.toml стоит skip: проверка"));
    }

    /// Процесс завершается кодом итога: дочерний запуск этого же теста вызывает `finish`.
    #[test]
    fn process_exits_with_outcome_code() {
        const KEY: &str = "UNTRA_TEST_SITES_OUTCOME";
        let all = [Outcome::Clean, Outcome::Failed, Outcome::BadRef, Outcome::Diffs];
        if let Ok(n) = std::env::var(KEY) {
            let ok = all[n.parse::<usize>().unwrap()].finish(&mut Out::default());
            std::process::exit(if ok { 100 } else { 101 });
        }
        let codes = (0..all.len()).map(|n| {
            let mut c = Command::new(std::env::current_exe().unwrap());
            c.args(["--exact", "sites::tests::process_exits_with_outcome_code", "--nocapture"]).env(KEY, n.to_string());
            c.stdout(Stdio::null()).status().unwrap().code()
        });
        // 100 и 101 — `finish` вернул «да» и «нет»: такой код (0 и 1) ставит main
        assert_eq!(codes.collect::<Vec<_>>(), [Some(100), Some(101), Some(2), Some(3)]);
    }

    fn exit_status(raw: i32) -> std::process::ExitStatus {
        std::os::unix::process::ExitStatusExt::from_raw(raw)
    }

    /// Итог `./x sites` по одному сайту: эталон `c` с пометкой `mark` и наблюдение untra `u`.
    fn run_one(c: Result<Value, String>, mark: &[&str], u: &Value) -> (u8, String) {
        let d = tmp_dir(&format!("run-{:?}", std::thread::current().id()));
        let site = Site { name: "a".into(), url: "https://a.test/".into(), selectors: Vec::new(), scenario: String::new(), skip: None };
        let mark: BTreeSet<String> = mark.iter().map(|m| m.to_string()).collect();
        let mut out = Out::default();
        let res = run_sites(&mut out, &[&site], &ref_conditions().unwrap(), &|_| Ok((c.clone()?, mark.clone())), &|_, _| Ok(u.clone()), &|_, _| true, &d.join("r.md"));
        std::fs::remove_dir_all(&d).unwrap();
        (res.code(), out.lines.join("\n"))
    }

    /// Наблюдения Chrome и untra без расхождений, в условиях профиля.
    fn same_pair() -> (Value, Value) {
        let mut view: Vec<Value> = expected_view(&ref_conditions().unwrap()).into_iter().map(|(_, v)| v).collect();
        let accept = view.pop().unwrap();
        let o = json!({"loaded": true, "status": 200, "scenario": "ok", "fail_diff": [], "tail_ms": TAIL_MS, "nodes": 10, "rects": {},
            "view": view, "accept_language": accept, "requests": {}, "exit": exit_text(Some(exit_status(0))), "stderr": []});
        (o.clone(), o)
    }

    #[test]
    fn run_sorts_every_case_into_its_outcome() {
        let (c, u) = same_pair();
        let with = |o: &Value, k: &str, v: Value| {
            let mut o = o.clone();
            o[k] = v;
            o
        };
        let (code, text) = run_one(Ok(c.clone()), &[], &u);
        assert_eq!(code, 0, "{text}");
        assert!(text.contains("итог: расхождений нет (код 0)") && !text.contains("непригоден"), "{text}");
        let (code, text) = run_one(Ok(c.clone()), &[], &with(&u, "nodes", json!(100)));
        assert_eq!(code, 3, "{text}");
        assert!(text.contains("видов расхождений 1") && !text.contains("непригоден"), "{text}");
        // эталон: нет, устарел, с промахами, архив помечен (наблюдение уже без промахов)
        assert_eq!(run_one(Err("нет эталонных наблюдений".into()), &[], &u).0, 2);
        assert_eq!(run_one(Ok(with(&c, "tail_ms", json!(300))), &[], &u).0, 2);
        assert_eq!(run_one(Ok(with(&c, "requests", json!({"miss": ["GET https://a.test/x"]}))), &[], &u).0, 2);
        let (code, text) = run_one(Ok(c.clone()), &["GET https://a.test/x"], &u);
        assert_eq!(code, 2, "{text}");
        assert!(text.contains("эталон непригоден 1") && text.contains("record_miss"), "{text}");
        // untra не загрузился; условия не те
        assert_eq!(run_one(Ok(c.clone()), &[], &with(&u, "loaded", json!(false))).0, 1);
        for (c, u) in [(with(&c, "accept_language", json!("xx")), u.clone()), (c.clone(), with(&u, "accept_language", json!("xx")))] {
            let (code, text) = run_one(Ok(c), &[], &u);
            assert_eq!(code, 1, "{text}");
            assert!(text.contains("ОШИБКА ЗАПУСКА") && text.contains("итог:"), "{text}");
        }
    }

    #[test]
    fn failed_exit_after_output_is_a_failure() {
        let (c, u) = same_pair();
        // вывод --eval есть у всех: сигнал, коды 1 (документ ≥ 400, сбой навигации) и 101 (паника), наш срок
        for (status, why) in [(Some(exit_status(11)), "убит сигналом"), (Some(exit_status(1 << 8)), "код 1"), (Some(exit_status(101 << 8)), "код 101"), (None, "таймаут")] {
            let mut bad = u.clone();
            bad["exit"] = json!(exit_text(status));
            let (code, text) = run_one(Ok(c.clone()), &[], &bad);
            assert_eq!(code, 1, "{text}");
            assert!(text.contains("UNTRA УПАЛ") && text.contains(why), "{text}");
        }
        // препятствие на странице — строка в stderr, выход 0
        let mut o = u.clone();
        o["stderr"] = json!(["untra: obstacle: challenge"]);
        assert_eq!(run_one(Ok(c), &[], &o).0, 0);
    }

    #[test]
    fn reshot_reference_of_marked_archive_stays_unfit() {
        let (c, _) = same_pair();
        let site = Site { name: "a".into(), url: "https://a.test/".into(), selectors: Vec::new(), scenario: String::new(), skip: None };
        let code = |r: Result<Reference, String>| chrome_sites(&mut Out::default(), &[&site], &|_| r.clone()).code();
        assert_eq!(code(Ok((c.clone(), BTreeSet::new()))), 0);
        assert_eq!(code(Ok((c, BTreeSet::from(["GET https://a.test/x".to_string()])))), 2);
        assert_eq!(code(Err("Chrome не запустился".into())), 1);
    }

    #[test]
    fn accepted_record_replaces_old() {
        let d = tmp_dir("install");
        let (new, cur, old) = (d.join("new"), d.join("cur"), d.join("old"));
        std::fs::create_dir(&cur).unwrap();
        std::fs::write(cur.join("f"), "1").unwrap();
        assert!(install(&new, &cur, &old, None).is_err(), "новой записи нет");
        assert_eq!(std::fs::read_to_string(cur.join("f")).unwrap(), "1", "прежний архив цел");
        std::fs::create_dir(&new).unwrap();
        std::fs::write(new.join("f"), "2").unwrap();
        install(&new, &cur, &old, None).unwrap();
        assert_eq!(std::fs::read_to_string(cur.join("f")).unwrap(), "2");
        assert!(!old.exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn chrome_internal_host_and_path_present_in_archive_is_logged() {
        let a = archive(vec![entry("GET", "http://www.google.com/ccm", 200, None)], vec![]);
        let rp = start_replay(a, true).unwrap();
        ask(&rp, "http://www.google.com/ccm?other=1", false);
        assert_eq!(rp.requests(), vec![("GET http://www.google.com/ccm?other=1".to_string(), true)]);
    }

    #[test]
    fn chrome_internal_same_host_other_path_is_hidden() {
        let a = archive(vec![entry("GET", "http://www.google.com/ccm/collect?x=1", 200, None)], vec![]);
        let rp = start_replay(a, true).unwrap();
        ask(&rp, "http://www.google.com/async/folae", false);
        ask(&rp, "http://www.google.com/ccm/collect?x=2", false);
        let log = rp.requests();
        assert!(!log.iter().any(|(r, _)| r.contains("/async/folae")), "собственный запрос Chrome с другим путём скрыт");
        assert!(log.iter().any(|(r, m)| r.contains("/ccm/collect?x=2") && *m), "тот же хост и путь, что в архиве, — запрос страницы, промах виден");
    }

    #[test]
    fn client_data_is_scrubbed() {
        let d = tmp_dir("scrub");
        let h = |k: &str, v: &str| (k.to_string(), v.to_string());
        let mut a = archive(vec![entry("GET", "https://a.test/", 200, None), entry("GET", "https://a.test/w?ip=8.8.4.4", 200, None)], vec![]);
        a.entries[0].headers = vec![
            h("X-Proxy-Origin", "8.8.4.4; 8.8.4.4; 1.nginx"),
            h("set-cookie", "GeoIP=XX:YY; Path=/"),
            h("set-cookie", "sessionid=1; Path=/"),
            h("set-cookie", "velocity_uid=1; Path=/"),
            h("CF-Ray", "1-XXX"),
            h("content-type", "text/html"),
        ];
        a.entries[0].body = b"IP address: 8.8.4.4</p> Request from 2a00:1450:4001::5 via x; M18.8.4.4 host-8-8-4-4.x".to_vec();
        a.entries[1].body = br#"{"geo":{"country":"X","country_iso":"XX"},"n":1}"#.to_vec();
        a.save(&d).unwrap();
        let b = Archive::load(&d).unwrap();
        let keep = vec![h("set-cookie", "sessionid=1; Path=/"), h("set-cookie", "velocity_uid=1; Path=/"), h("content-type", "text/html")];
        assert_eq!(b.entries[0].headers, keep);
        assert_eq!(String::from_utf8_lossy(&b.entries[0].body), "IP address: 192.0.2.1</p> Request from 2001:db8::1 via x; M18.8.4.4 host-192-0-2-1.x");
        assert_eq!(b.entries[1].url, "https://a.test/w?ip=192.0.2.1");
        assert_eq!(b.entries[1].body, br#"{"geo":{"country":"United States","country_iso":"US"},"n":1}"#);
        std::fs::remove_dir_all(&d).unwrap();
    }
    /// Chrome обрывает чтение тела ответа шрифта со статусом ошибки (`ERR_ABORTED`, ответ сервера при этом пришёл):
    /// такой запрос записывается с настоящим статусом сервера, а при воспроизведении повтор не промах;
    /// адрес, которого при записи не было, остаётся промахом.
    #[test]
    fn aborted_error_response_is_recorded_not_a_miss() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        // chrome.exe видит слушатель WSL только после проброса порта (как в start_replay)
        collect::win_wait_listen_for(port, win_gate()).unwrap();
        // (путь, User-Agent) каждого запроса, как их видит сайт
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                let log = log.clone();
                std::thread::spawn(move || {
                    let mut r = BufReader::new(c);
                    let mut line = String::new();
                    let _ = r.read_line(&mut line);
                    // соединение, открытое Chrome заранее и закрытое без единого байта, — не запрос
                    if line.is_empty() {
                        return;
                    }
                    let path = line.split(' ').nth(1).unwrap_or("/").to_string();
                    let mut h = String::new();
                    let mut ua = String::new();
                    while r.read_line(&mut h).is_ok_and(|n| n > 2) {
                        if let Some((k, v)) = h.split_once(':')
                            && k.eq_ignore_ascii_case("user-agent")
                        {
                            ua = v.trim().to_string();
                        }
                        h.clear();
                    }
                    log.lock().unwrap().push((path.clone(), ua));
                    let (st, ct, body) = if path == "/" {
                        ("200 OK", "text/html", "<style>@font-face{font-family:f;src:url(/f.woff2)}body{font-family:f}</style><p>text</p><script>new SharedWorker('/w.js')</script>")
                    } else {
                        ("404 Not Found", "text/plain", "not found")
                    };
                    let _ = r.get_mut().write_all(format!("HTTP/1.1 {st}\r\ncontent-type: {ct}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes());
                });
            }
        });
        let site = Site { name: "local-aborted".into(), url: format!("http://127.0.0.1:{port}/"), selectors: Vec::new(), scenario: "return true;".into(), skip: None };
        let d = tmp_dir("aborted");
        record(&site, &d).unwrap();
        // и страница, и SharedWorker, и повтор шрифта самим браузером идут с UA профиля
        let want = ref_conditions().unwrap().net.user_agent;
        let seen = seen.lock().unwrap().clone();
        assert!(seen.iter().filter(|(p, _)| p == "/f.woff2").count() >= 2 && seen.iter().any(|(p, _)| p == "/w.js"), "{seen:?}");
        assert_eq!(seen.iter().filter(|(_, ua)| *ua != want).collect::<Vec<_>>(), Vec::<&(String, String)>::new());
        let a = Archive::load(&d).unwrap();
        let font = format!("http://127.0.0.1:{port}/f.woff2");
        let e = a.entries.iter().find(|e| e.url == font).expect("шрифт, прерванный при записи, есть в архиве");
        assert_eq!((e.status, e.error.as_deref()), (404, None));
        let rp = start_replay(a, true).unwrap();
        assert!(ask(&rp, &font, false).contains("404"));
        ask(&rp, &format!("http://127.0.0.1:{port}/unseen.woff2"), false);
        let log = rp.requests();
        assert_eq!(log.iter().find(|(r, _)| r.ends_with("/f.woff2")).map(|(_, m)| *m), Some(false));
        assert_eq!(log.iter().find(|(r, _)| r.ends_with("/unseen.woff2")).map(|(_, m)| *m), Some(true));
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Один запрос к прокси воспроизведения с заголовком Range: (статус, заголовки в нижнем регистре, тело).
    fn ask_range(rp: &Replay, url: &str, range: Option<&str>) -> (u16, Vec<(String, String)>, Vec<u8>) {
        let mut c = TcpStream::connect(("127.0.0.1", rp.port)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let r = range.map(|r| format!("Range: {r}\r\n")).unwrap_or_default();
        c.write_all(format!("GET {url} HTTP/1.1\r\nHost: x\r\n{r}Connection: close\r\n\r\n").as_bytes()).unwrap();
        let mut r = BufReader::new(c);
        let mut line = String::new();
        r.read_line(&mut line).unwrap();
        let status = line.split(' ').nth(1).unwrap().parse().unwrap();
        let mut hs = Vec::new();
        loop {
            line.clear();
            r.read_line(&mut line).unwrap();
            let Some((k, v)) = line.trim_end().split_once(':') else { break };
            hs.push((k.to_ascii_lowercase(), v.trim().to_string()));
        }
        let n: usize = hs.iter().find(|(k, _)| k == "content-length").map_or(0, |(_, v)| v.parse().unwrap());
        let mut body = vec![0; n];
        std::io::Read::read_exact(&mut r, &mut body).unwrap();
        (status, hs, body)
    }

    /// Скрипт SharedWorker (в сессии страницы у него нет `loadingFinished`) и медиа, не законченное к концу записи, попадают в архив
    /// с настоящим ответом сервера; при воспроизведении оба — не промах, а на `Range` отвечает 206/416 так, как отвечал бы сервер.
    #[test]
    fn pending_worker_script_and_media_are_recorded_ranges_replayed() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        collect::win_wait_listen_for(port, win_gate()).unwrap();
        let media: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
        let m2 = media.clone();
        // пути всех запросов, дошедших до сервера
        let hits = Arc::new(Mutex::new(Vec::<String>::new()));
        let hits2 = hits.clone();
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                let (media, hits) = (m2.clone(), hits2.clone());
                std::thread::spawn(move || {
                    let mut r = BufReader::new(c);
                    let mut line = String::new();
                    let _ = r.read_line(&mut line);
                    if line.is_empty() {
                        return;
                    }
                    let path = line.split(' ').nth(1).unwrap_or("/").to_string();
                    let mut h = String::new();
                    let mut ranged = false;
                    while r.read_line(&mut h).is_ok_and(|n| n > 2) {
                        ranged |= h.to_ascii_lowercase().starts_with("range:");
                        h.clear();
                    }
                    hits.lock().unwrap().push(path.clone());
                    let w = r.get_mut();
                    if path == "/e" || path.starts_with("/inf") {
                        // поток без конца: крошка раз в 3 с (чаще — `wait_quiet` не дождётся тишины), пока клиент не закроет соединение
                        let ct = if path == "/e" { "text/event-stream" } else { "text/plain" };
                        let crumb: &[u8] = if path == "/e" { b"data: x\n\n" } else { b"x" };
                        if w.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: {ct}\r\ncache-control: no-cache\r\nconnection: close\r\n\r\n").as_bytes()).is_err() {
                            return;
                        }
                        while w.write_all(crumb).and_then(|()| w.flush()).is_ok() {
                            std::thread::sleep(Duration::from_secs(3));
                        }
                        return;
                    }
                    if path == "/m.mp4" {
                        let head = format!("HTTP/1.1 200 OK\r\ncontent-type: video/mp4\r\naccept-ranges: bytes\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", media.len());
                        let _ = w.write_all(head.as_bytes());
                        // запросы самого медиаэлемента (с Range) к концу записи не заканчиваются, повторы записи (без Range) получают ответ целиком
                        if ranged {
                            let _ = w.write_all(&media[..100]);
                            let _ = w.flush();
                            std::thread::sleep(Duration::from_secs(60));
                        } else {
                            let _ = w.write_all(&media);
                        }
                        return;
                    }
                    // у каждого сеанса записи свой адрес бесконечного ответа: одинаковые заметки двух сеансов слились бы в одну
                    let n = hits.lock().unwrap().iter().filter(|p| *p == "/").count();
                    let html = format!("<p>t</p><script>new SharedWorker('/w.js')</script><video src=\"/m.mp4\" preload=\"auto\" muted></video><video src=\"/m.mp4#t=0\" preload=\"auto\" muted></video><script>new EventSource('/e');fetch('/inf{n}')</script>");
                    let (st, ct, body) = match path.as_str() {
                        "/" => ("200 OK", "text/html", html.as_str()),
                        "/w.js" => ("200 OK", "text/javascript", "onconnect=()=>{};"),
                        _ => ("404 Not Found", "text/plain", "not found"),
                    };
                    let _ = w.write_all(format!("HTTP/1.1 {st}\r\ncontent-type: {ct}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes());
                });
            }
        });
        let site = Site { name: "local-pending".into(), url: format!("http://127.0.0.1:{port}/"), selectors: Vec::new(), scenario: "return true;".into(), skip: None };
        let d = tmp_dir("pending");
        let (retry, d2) = (12, d.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(record_with(&site, &d2, Duration::from_secs(retry))));
        let (_, notes) = rx.recv_timeout(Duration::from_secs(120)).expect("запись не кончилась за 120 с").unwrap();
        let a = Archive::load(&d).unwrap();
        let (w, m) = (format!("http://127.0.0.1:{port}/w.js"), format!("http://127.0.0.1:{port}/m.mp4"));
        let ew = a.entries.iter().find(|e| e.url == w).unwrap_or_else(|| panic!("скрипт воркера не записан; заметки: {notes:?}"));
        assert_eq!((ew.status, ew.body.as_slice()), (200, &b"onconnect=()=>{};"[..]));
        let em = a.entries.iter().find(|e| e.url == m).unwrap_or_else(|| panic!("медиа не записано; заметки: {notes:?}"));
        assert_eq!((em.status, em.body.as_slice()), (200, media.as_slice()));
        // бесконечные потоки — только заметки, в архив не попадают; медиа — одна запись, как бы ни было запросов
        assert!(notes.iter().any(|n| n.contains("/e:") && n.contains("EventSource")), "{notes:?}");
        // бесконечный ответ не подвешивает запись: в каждом сеансе ровно один повтор, и ждали его не дольше заданного срока
        let inf: Vec<_> = notes.iter().filter(|n| n.contains("/inf")).collect();
        assert_eq!(inf.len(), RECORD_PASSES, "{notes:?}");
        let in_time = |n: &str| n.contains("в срок") && (1..=retry).any(|s| n.contains(&format!("нет ответа за {s} с")));
        assert!(inf.iter().all(|n| in_time(n)), "{notes:?}");
        // на каждый адрес — запрос страницы и не больше одного повтора
        let hits = hits.lock().unwrap().clone();
        assert!(hits.iter().filter(|p| p.starts_with("/inf")).all(|p| hits.iter().filter(|q| *q == p).count() <= 2), "{hits:?}");
        assert!(!notes.iter().any(|n| n.contains("/m.mp4") || n.contains("/w.js")), "{notes:?}");
        assert!(a.entries.iter().all(|e| !e.url.ends_with("/e") && !e.url.contains("/inf")));
        let ms: Vec<_> = a.entries.iter().filter(|e| e.url == m).map(|e| (e.status, e.body.len(), e.by.clone())).collect();
        assert_eq!(ms.len(), 1, "{ms:?}");
        let rp = start_replay(a, true).unwrap();
        assert!(ask(&rp, &w, false).contains("200"));
        let (s, hs, b) = ask_range(&rp, &m, None);
        assert_eq!((s, b.as_slice()), (200, media.as_slice()));
        assert!(!hs.iter().any(|(k, _)| k == "content-range"));
        let (s, hs, b) = ask_range(&rp, &m, Some("bytes=100-199"));
        assert_eq!((s, b.as_slice()), (206, &media[100..200]));
        assert!(hs.contains(&("content-range".into(), "bytes 100-199/1000".into())));
        let (s, hs, b) = ask_range(&rp, &m, Some("bytes=990-"));
        assert_eq!((s, b.as_slice()), (206, &media[990..]));
        assert!(hs.contains(&("content-range".into(), "bytes 990-999/1000".into())));
        let (s, _, b) = ask_range(&rp, &m, Some("bytes=-5"));
        assert_eq!((s, b.as_slice()), (206, &media[995..]));
        let (s, hs, b) = ask_range(&rp, &m, Some("bytes=5000-"));
        assert_eq!((s, b.len()), (416, 0));
        assert!(hs.contains(&("content-range".into(), "bytes */1000".into())));
        // вторая и третья выдача одного адреса — не промах
        ask(&rp, &m, false);
        assert!(rp.requests().iter().all(|(_, miss)| !miss), "{:?}", rp.requests());
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Незавершённые запросы страницы занимают все шесть соединений Chrome с сервером, седьмой ждёт в очереди: повторы всё равно
    /// доходят до сервера, в том числе после шести повторов, оборванных по сроку.
    #[test]
    fn retries_get_connections_held_by_page_and_by_timed_out_retries() {
        let port = serve(|path, _| match path {
            "/" => {
                let js = "for(let i=0;i<6;i++)fetch('/hang'+i);setTimeout(()=>fetch('/late.txt'),1000)";
                page(&format!("<p>t</p><script>{js}</script>"))
            }
            "/late.txt" => ("200 OK", "text/plain", String::new(), b"late".to_vec(), None),
            p if p.starts_with("/hang") => ("200 OK", "text/plain", String::new(), b"never whole".to_vec(), Some(5)),
            _ => not_found(),
        });
        let url = format!("http://127.0.0.1:{port}/");
        let site = Site { name: "local-held".into(), url: url.clone(), selectors: Vec::new(), scenario: "return true;".into(), skip: None };
        let d = tmp_dir("held");
        let (_, notes) = record_with(&site, &d, Duration::from_secs(3)).unwrap();
        let a = Archive::load(&d).unwrap();
        let late = a.entries.iter().find(|e| e.url == format!("{url}late.txt")).unwrap_or_else(|| panic!("/late.txt не записан; заметки: {notes:?}"));
        assert_eq!((late.status, late.body.as_slice()), (200, &b"late"[..]));
        assert!((0..6).all(|i| notes.iter().any(|n| n.contains(&format!("/hang{i}:")) && n.contains("в срок"))), "{notes:?}");
        assert!(!a.entries.iter().any(|e| e.url.contains("/hang")));
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Перед повторами страница заменяется, и то, что она шлёт на прощание, до сервера не доходит: такой запрос мог бы сменить
    /// куки или состояние, с которым отвечают на повторы.
    #[test]
    fn farewell_requests_of_replaced_page_do_not_reach_the_server() {
        let hits = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen = hits.clone();
        let port = serve(move |path, _| {
            seen.lock().unwrap().push(path.to_string());
            match path {
                "/" => {
                    let js = "fetch('/hang');const post=u=>fetch(u,{method:'POST',body:'x',keepalive:true}).catch(()=>{});\
                        addEventListener('beforeunload',()=>post('/bye-before'));\
                        addEventListener('pagehide',()=>{navigator.sendBeacon('/bye-beacon','x');post('/bye-keepalive')});\
                        addEventListener('unload',()=>navigator.sendBeacon('/bye-unload','x'))";
                    page(&format!("<p>t</p><script>{js}</script>"))
                }
                "/hang" => ("200 OK", "text/plain", String::new(), b"never whole".to_vec(), Some(5)),
                _ => not_found(),
            }
        });
        let site = Site { name: "local-bye".into(), url: format!("http://127.0.0.1:{port}/"), selectors: Vec::new(), scenario: "return true;".into(), skip: None };
        let d = tmp_dir("bye");
        let (_, notes) = record_with(&site, &d, Duration::from_secs(3)).unwrap();
        let hits = hits.lock().unwrap().clone();
        // страница и повтор в каждом сеансе: замена страницы была, а повторы перехват не задел
        assert_eq!(hits.iter().filter(|p| *p == "/hang").count(), 2 * RECORD_PASSES, "{hits:?}; заметки: {notes:?}");
        assert!(!hits.iter().any(|p| p.starts_with("/bye")), "{hits:?}");
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Вместо Chrome — готовые кадры CDP (ответы — по порядку вызовов, номера с 1); всё, что ему отправлено, — в файле `log`.
    fn canned_chrome(frames: &[Value], log: &Path) -> Chrome {
        let mut c = std::process::Command::new("/bin/sh");
        c.args(["-c", r#"for f in "$@"; do printf '%s\0' "$f"; done; cat > "$0""#]).arg(log).args(frames.iter().map(Value::to_string));
        Chrome::attach(c, "/nonexistent/ref-chrome-1-2".into(), false).unwrap()
    }

    /// Что отправлено в `canned_chrome`, когда набралось `n` сообщений (или за 10 с).
    fn sent_to_chrome(log: &Path, n: usize) -> Vec<Value> {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let s = std::fs::read_to_string(log).unwrap_or_default();
            let v: Vec<Value> = s.split('\0').filter_map(|m| serde_json::from_str(m).ok()).collect();
            if v.len() >= n || Instant::now() >= end {
                return v;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Страницу заменить не удалось: отказано всем остановленным запросам, даже если Chrome не принимает ответы подряд, и только потом
    /// выключен перехват, а запись кончается ошибкой, а не заметкой, и называет каждый сбой.
    #[test]
    fn archive_is_incomplete_if_page_was_not_released() {
        let d = tmp_dir("unreleased");
        std::fs::create_dir_all(&d).unwrap();
        let log = d.join("sent");
        let stop = |id: &str, kind: &str| {
            let request = json!({"url": format!("http://a.test/{id}")});
            json!({"method": "Fetch.requestPaused", "sessionId": "S", "params": {"requestId": id, "frameId": "F", "resourceType": kind, "request": request}})
        };
        let frames = [
            json!({"id": 1, "result": {}}),
            json!({"id": 2, "result": {}}),
            json!({"id": 3, "result": {}}),
            json!({"id": 4, "result": {}}),
            json!({"id": 5, "result": {"targetInfos": []}}),
            stop("B", "Ping"),
            stop("D", "Document"),
            stop("C", "Fetch"),
            json!({"id": 6, "error": {"message": "нет"}}),
            json!({"id": 7, "error": {"message": "отказ не принят"}}),
            json!({"id": 8, "error": {"message": "документ не принят"}}),
            json!({"id": 9, "result": {}}),
            json!({"id": 10, "result": {}}),
            json!({"id": 11, "result": {}}),
            json!({"id": 12, "result": {}}),
        ];
        let mut ch = canned_chrome(&frames, &log);
        ch.keep_events = true;
        ch.events.push(json!({"method": "Network.requestWillBeSent", "sessionId": "S", "params": {"requestId": "1", "type": "Fetch", "request": {"method": "GET", "url": "http://a.test/hang"}}}));
        let mut arch = archive(vec![], vec![]);
        let e = harvest(&mut ch, "S", "F", &mut arch, &mut BTreeSet::new(), &mut BTreeSet::new(), Some(Duration::from_secs(1))).unwrap_err();
        assert!(e.starts_with("архив неполон") && e.contains("Page.reload"), "{e}");
        assert!(e.contains("отказ не принят") && e.contains("документ не принят"), "{e}");
        let sent = sent_to_chrome(&log, 12);
        let off = sent.iter().position(|v| v["method"] == "Fetch.disable").unwrap_or_else(|| panic!("{sent:?}"));
        let failed: Vec<_> = sent[..off].iter().filter(|v| v["method"] == "Fetch.failRequest").map(|v| v["params"]["requestId"].clone()).collect();
        assert_eq!(failed, ["B", "D", "C"], "{sent:?}");
        drop(ch);
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Страница заменяется при живых воркерах: общий и service worker остановлены до перезагрузки, а запрос, остановленный перехватом
    /// браузера (события без сессии), получает отказ там же — ровно один.
    #[test]
    fn worker_requests_are_stopped_before_page_is_replaced() {
        let d = tmp_dir("workers-canned");
        let log = d.join("sent");
        let frames = [
            json!({"id": 1, "result": {}}),
            json!({"id": 2, "result": {}}),
            json!({"id": 3, "result": {}}),
            json!({"id": 4, "result": {}}),
            json!({"id": 5, "result": {"targetInfos": [
                {"targetId": "P", "type": "page"}, {"targetId": "W1", "type": "shared_worker"}, {"targetId": "W2", "type": "service_worker"}]}}),
            json!({"id": 6, "result": {"success": true}}),
            json!({"id": 7, "result": {"success": true}}),
            json!({"method": "Fetch.requestPaused", "params": {"requestId": "B", "frameId": "W2", "resourceType": "Fetch", "request": {"url": "http://a.test/bye"}}}),
            json!({"id": 8, "result": {}}),
            json!({"method": "Page.frameNavigated", "sessionId": "S", "params": {"frame": {"id": "F", "loaderId": "L2"}}}),
            json!({"id": 9, "result": {}}),
        ];
        let mut ch = canned_chrome(&frames, &log);
        ch.keep_events = true;
        let mut paused = Paused::default();
        release_page(&mut ch, "S", "F", &mut paused).unwrap();
        answer_paused(&mut ch, "S", "F", &mut paused).unwrap();
        paused.explain(&ch.events, "S", "F").unwrap();
        let sent = sent_to_chrome(&log, 9);
        drop(ch);
        let at = |m: &str, id: &str| sent.iter().position(|v| v["method"] == m && (id.is_empty() || v["params"]["targetId"] == id)).unwrap_or_else(|| panic!("{m} {id}: {sent:?}"));
        assert!(at("Target.closeTarget", "W1") < at("Page.reload", "") && at("Target.closeTarget", "W2") < at("Page.reload", ""), "{sent:?}");
        let answers: Vec<_> = sent.iter().filter(|v| v["method"] == "Fetch.failRequest").collect();
        assert_eq!(answers.len(), 1, "{sent:?}");
        assert_eq!((&answers[0]["params"]["requestId"], answers[0].get("sessionId")), (&json!("B"), None));
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Chrome не знает остановленного запроса: видна отмена — порядок, не видна — архив не принимается. Другой отказ и вторая
    /// остановка под тем же номером — ошибка сразу.
    #[test]
    fn unanswered_paused_request_is_an_error_unless_cancelled() {
        let stop = json!({"method": "Fetch.requestPaused", "sessionId": "S", "params": {"requestId": "B", "networkId": "N", "resourceType": "Fetch", "request": {"url": "http://a.test/x"}}});
        let run = |error: &str, events: &[Value]| {
            let mut ch = canned_chrome(&[1, 2].map(|id| json!({"id": id, "error": {"code": -32602, "message": error}})), Path::new("/dev/null"));
            ch.events = events.to_vec();
            let mut paused = Paused::default();
            answer_paused(&mut ch, "S", "F", &mut paused).and_then(|()| paused.explain(&ch.events, "S", "F"))
        };
        let gone = "Invalid InterceptionId.";
        let sent = json!({"method": "Network.requestWillBeSent", "sessionId": "S", "params": {"requestId": "N", "loaderId": "L1"}});
        let navigated = json!({"method": "Page.frameNavigated", "sessionId": "S", "params": {"frame": {"id": "F", "loaderId": "L2"}}});
        let failed = json!({"method": "Network.loadingFailed", "sessionId": "S", "params": {"requestId": "N", "canceled": true}});
        assert!(run(gone, &[sent.clone(), stop.clone()]).unwrap_err().contains("пропал без ответа"));
        assert!(run(gone, &[stop.clone(), navigated.clone()]).is_err(), "чей запрос, неизвестно");
        run(gone, &[sent.clone(), stop.clone(), navigated]).unwrap();
        run(gone, &[sent, stop.clone(), failed.clone()]).unwrap();
        assert!(run("Fetch domain is not enabled", &[stop.clone(), failed.clone()]).unwrap_err().contains("не принят"));
        assert!(run(gone, &[stop.clone(), stop, failed]).unwrap_err().contains("второй раз"));
        // межсайтовый iframe: событий `Network` нет, отмена видна по исчезновению его цели — его, а не чужой, и после остановки
        let stop = json!({"method": "Fetch.requestPaused", "params": {"requestId": "B", "networkId": "N", "frameId": "I", "resourceType": "Image", "request": {"url": "http://b.test/x"}}});
        let destroyed = |id: &str| json!({"method": "Target.targetDestroyed", "params": {"targetId": id}});
        run(gone, &[stop.clone(), destroyed("I")]).unwrap();
        assert!(run(gone, &[stop.clone(), destroyed("J")]).unwrap_err().contains("пропал без ответа"));
        assert!(run(gone, &[destroyed("I"), stop.clone()]).unwrap_err().contains("пропал без ответа"));
        // выделенный воркер: отправителем назван кадр страницы, номера `Network` у запроса нет
        let iframe = stop.clone();
        let stop = json!({"method": "Fetch.requestPaused", "sessionId": "S", "params": {"requestId": "B", "frameId": "F", "resourceType": "Fetch", "request": {"url": "http://a.test/x"}}});
        let worker = |id: &str, parent: &str| json!({"method": "Target.targetCreated", "params": {"targetInfo": {"targetId": id, "type": "worker", "parentId": parent}}});
        let notes = run(gone, &[worker("D", "F"), stop.clone(), destroyed("D")]).unwrap();
        assert!(notes.len() == 1 && notes[0].contains("http://a.test/x: ") && notes[0].contains("отменён вместе с воркером"), "{notes:?}");
        run(gone, &[worker("D", "F"), worker("E", "D"), destroyed("E"), destroyed("D"), stop.clone()]).unwrap();
        let mut own = stop.clone();
        own["params"]["networkId"] = json!("N");
        let sent = json!({"method": "Network.requestWillBeSent", "sessionId": "S", "params": {"requestId": "N", "loaderId": "L2"}});
        let navigated = json!({"method": "Page.frameNavigated", "sessionId": "S", "params": {"frame": {"id": "F", "loaderId": "L2"}}});
        for (why, events) in [
            ("воркеров не было", vec![stop.clone()]),
            ("воркер жив", vec![worker("D", "F"), stop.clone()]),
            ("жив второй", vec![worker("D", "F"), worker("E", "F"), stop.clone(), destroyed("D")]),
            ("воркер чужого кадра", vec![worker("D", "G"), stop.clone(), destroyed("D")]),
            ("запрос чужого кадра", vec![worker("D", "F"), iframe, destroyed("D")]),
            ("запрос самой страницы", vec![worker("D", "F"), sent, own, destroyed("D"), navigated]),
        ] {
            assert!(run(gone, &events).is_err_and(|e| e.contains("пропал без ответа")), "{why}");
        }
    }

    /// Страница повторяет запрос на каждый отказ: обход кончается по сроку ошибкой, но всем, кто остановлен к сроку, отказано.
    #[test]
    fn endless_paused_requests_end_by_deadline() {
        let d = tmp_dir("endless-paused");
        std::fs::create_dir_all(&d).unwrap();
        let log = d.join("sent");
        let stop = |n: u64| json!({"method": "Fetch.requestPaused", "sessionId": "S", "params": {"requestId": format!("R{n}"), "resourceType": "Fetch", "request": {"url": "http://a.test/again"}}});
        let frames: Vec<Value> = (1..=5).flat_map(|n| [stop(n + 2), json!({"id": n, "result": {}})]).collect();
        let mut ch = canned_chrome(&frames, &log);
        ch.keep_events = true;
        ch.events = vec![stop(1), stop(2)];
        let e = answer_paused_until(&mut ch, "S", "F", &mut Paused::default(), Instant::now()).unwrap_err();
        assert!(e.contains("без остановки"), "{e}");
        let sent: Vec<_> = sent_to_chrome(&log, 2).iter().map(|v| v["params"]["requestId"].clone()).collect();
        assert_eq!(sent, ["R1", "R2"]);
        drop(ch);
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Запрос, остановленный, пока берутся ссылки браузера, получает отказ до закрытия Chrome, даже если ссылка не получена.
    #[test]
    fn requests_paused_during_browser_links_are_refused() {
        let d = tmp_dir("late-paused");
        std::fs::create_dir_all(&d).unwrap();
        let log = d.join("sent");
        let frames = [
            json!({"method": "Fetch.requestPaused", "params": {"requestId": "B", "frameId": "W", "resourceType": "Fetch", "request": {"url": "http://a.test/late"}}}),
            json!({"id": 1, "error": {"message": "ссылки нет"}}),
            json!({"id": 2, "error": {"message": "Invalid InterceptionId."}}),
            json!({"method": "Target.targetDestroyed", "params": {"targetId": "W"}}),
        ];
        let mut ch = canned_chrome(&frames, &log);
        ch.keep_events = true;
        let e = finish_pass(&mut ch, "S", "F", &mut archive(vec![], vec![]), vec!["http://a.test/search.xml".into()], Paused::default(), &mut BTreeSet::new()).unwrap_err();
        assert!(e.contains("ссылки нет") && !e.contains("пропал"), "{e}");
        let sent = sent_to_chrome(&log, 2);
        assert_eq!((&sent[1]["method"], &sent[1]["params"]["requestId"]), (&json!("Fetch.failRequest"), &json!("B")), "{sent:?}");
        drop(ch);
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// То же для воркеров: страница на прощание просит каждого послать запрос, и ни один до сервера не доходит; до замены
    /// страницы те же воркеры запросы шлют.
    #[test]
    fn farewell_requests_of_workers_do_not_reach_the_server() {
        let hits = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen = hits.clone();
        let port = serve(move |path, _| {
            seen.lock().unwrap().push(path.to_string());
            let js = |s: &str| ("200 OK", "text/javascript", String::new(), s.as_bytes().to_vec(), None);
            match path {
                "/" => page(
                    "<p>t</p><script>const d=new Worker('/dw.js'),s=new SharedWorker('/shw.js');let v;\
                     const all=m=>{d.postMessage(m);s.port.postMessage(m);if(v)v.postMessage(m)};\
                     navigator.serviceWorker.register('/sw.js').then(()=>navigator.serviceWorker.ready).then(r=>{v=r.active;all('hi');fetch('/hang')});\
                     addEventListener('pagehide',()=>all('bye'))</script>",
                ),
                "/dw.js" => js("onmessage=e=>fetch('/'+e.data+'-dedicated',{keepalive:true})"),
                "/shw.js" => js("onconnect=c=>{c.ports[0].onmessage=e=>fetch('/'+e.data+'-shared',{keepalive:true})}"),
                "/sw.js" => js("onmessage=e=>e.waitUntil(fetch('/'+e.data+'-service'))"),
                "/hang" => ("200 OK", "text/plain", String::new(), b"never whole".to_vec(), Some(5)),
                _ => not_found(),
            }
        });
        let site = Site { name: "local-bye-workers".into(), url: format!("http://127.0.0.1:{port}/"), selectors: Vec::new(), scenario: "return true;".into(), skip: None };
        let d = tmp_dir("bye-workers");
        let (_, notes) = record_with(&site, &d, Duration::from_secs(3)).unwrap();
        let hits = hits.lock().unwrap().clone();
        assert_eq!(hits.iter().filter(|p| *p == "/hang").count(), 2 * RECORD_PASSES, "{hits:?}; заметки: {notes:?}");
        for kind in ["dedicated", "shared", "service"] {
            assert_eq!(hits.iter().filter(|p| **p == format!("/hi-{kind}")).count(), RECORD_PASSES, "{kind}: {hits:?}");
        }
        assert!(!hits.iter().any(|p| p.starts_with("/bye")), "{hits:?}");
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Межсайтовый iframe (`localhost` против `127.0.0.1`) в момент замены страницы раз за разом уходит на новый адрес, и каждый
    /// переход отменяет прежний, уже остановленный. До сервера переходы не доходят, а запись из-за их отмены не отвергается.
    #[test]
    fn cancelled_navigations_of_cross_site_iframe_keep_the_record() {
        let hits = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen = hits.clone();
        let port = serve(move |path, _| {
            seen.lock().unwrap().push(path.to_string());
            match path {
                "/" => page(
                    "<p>t</p><iframe></iframe><script>const f=document.querySelector('iframe');f.src=`http://localhost:${location.port}/frame`;\
                     fetch('/hang');addEventListener('beforeunload',()=>f.contentWindow.postMessage('go','*'))</script>",
                ),
                "/frame" => page("<p>f</p><script>let n=0;onmessage=()=>setInterval(()=>{location.href='/go'+n++},0)</script>"),
                "/hang" => ("200 OK", "text/plain", String::new(), b"never whole".to_vec(), Some(5)),
                _ => not_found(),
            }
        });
        let site = Site { name: "local-iframe".into(), url: format!("http://127.0.0.1:{port}/"), selectors: Vec::new(), scenario: "return true;".into(), skip: None };
        let d = tmp_dir("iframe");
        let (_, notes) = record_with(&site, &d, Duration::from_secs(3)).unwrap();
        let hits = hits.lock().unwrap().clone();
        assert_eq!(hits.iter().filter(|p| *p == "/hang").count(), 2 * RECORD_PASSES, "{hits:?}; заметки: {notes:?}");
        assert!(!hits.iter().any(|p| p.starts_with("/go")), "{hits:?}");
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Тело уже получено — сбой отключения сессии повтора его не отнимает.
    #[test]
    fn retry_body_survives_failed_detach() {
        let frames = [
            json!({"id": 1, "result": {"targetInfo": {"targetId": "T"}}}),
            json!({"id": 2, "result": {"sessionId": "R"}}),
            json!({"id": 3, "result": {"resource": {"httpStatusCode": 200, "headers": {}, "stream": "1"}}}),
            json!({"id": 4, "result": {"data": "late", "eof": true}}),
            json!({"id": 5, "result": {}}),
            json!({"id": 6, "error": {"message": "нет"}}),
        ];
        let mut ch = canned_chrome(&frames, Path::new("/dev/null"));
        let r = load_in_own_session(&mut ch, "S", "F", "http://a.test/late.txt", NO_LIMIT).unwrap();
        assert_eq!((r.0, r.2.as_deref()), (200, Some(&b"late"[..])));
    }

    /// Местный сервер для тестов записи: `reply(путь, был ли Range)` — статус, тип, заголовки, тело и сколько байт
    /// тела отдать перед тем, как замолчать (`None` — все).
    type Reply = (&'static str, &'static str, String, Vec<u8>, Option<usize>);

    fn serve(reply: impl Fn(&str, bool) -> Reply + Send + Sync + 'static) -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        collect::win_wait_listen_for(port, win_gate()).unwrap();
        let reply = std::sync::Arc::new(reply);
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                let reply = reply.clone();
                std::thread::spawn(move || {
                    let mut r = BufReader::new(c);
                    let mut line = String::new();
                    let _ = r.read_line(&mut line);
                    if line.is_empty() {
                        return;
                    }
                    let path = line.split(' ').nth(1).unwrap_or("/").to_string();
                    let (mut h, mut ranged) = (String::new(), false);
                    while r.read_line(&mut h).is_ok_and(|n| n > 2) {
                        ranged |= h.to_ascii_lowercase().starts_with("range:");
                        h.clear();
                    }
                    let (st, ct, extra, body, stall) = reply(&path, ranged);
                    let w = r.get_mut();
                    let head = format!("HTTP/1.1 {st}\r\ncontent-type: {ct}\r\n{extra}content-length: {}\r\nconnection: close\r\n\r\n", body.len());
                    let _ = w.write_all(head.as_bytes());
                    let _ = w.write_all(&body[..stall.unwrap_or(body.len())]).and_then(|()| w.flush());
                    if stall.is_some() {
                        std::thread::sleep(Duration::from_secs(60));
                    }
                });
            }
        });
        port
    }

    fn page(html: &str) -> Reply {
        ("200 OK", "text/html", String::new(), html.as_bytes().to_vec(), None)
    }

    fn not_found() -> Reply {
        ("404 Not Found", "text/plain", String::new(), b"not found".to_vec(), None)
    }

    /// Запрос из выделенного воркера (поиск svelte.dev) идёт в его сессии CDP — он в архиве и при воспроизведении не промах.
    #[test]
    fn dedicated_worker_fetch_is_recorded() {
        let port = serve(|path, _| match path {
            "/" => page("<p>t</p><script>new Worker('/dw.js')</script>"),
            "/dw.js" => ("200 OK", "text/javascript", String::new(), b"fetch('/content.json').then(r=>r.json())".to_vec(), None),
            "/content.json" => ("200 OK", "application/json", String::new(), b"{\"a\":1}".to_vec(), None),
            _ => not_found(),
        });
        let site = Site { name: "local-worker".into(), url: format!("http://127.0.0.1:{port}/"), selectors: Vec::new(), scenario: "return true;".into(), skip: None };
        let d = tmp_dir("worker");
        record(&site, &d).unwrap();
        let a = Archive::load(&d).unwrap();
        let url = format!("http://127.0.0.1:{port}/content.json");
        assert_eq!(a.entries.iter().find(|e| e.url == url).map(|e| e.body.as_slice()), Some(&b"{\"a\":1}"[..]));
        let o = observe_chrome(&site, &d).unwrap();
        assert_eq!(str_set(&o["requests"]["miss"]), BTreeSet::new());
        assert_eq!((&o["archive"], &o["shot"]), (&json!(archive_print(&d).unwrap()), &json!(site_print(&site).unwrap())));
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Плеер оборвал чтение видео (mdn-video): тело берётся целиком повтором, `Range` отдаётся из него.
    #[test]
    fn aborted_media_is_recorded_whole() {
        let media: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
        let m = media.clone();
        let port = serve(move |path, ranged| match path {
            "/" => page("<video src=\"/a.mp4\" preload=\"auto\" muted></video><script>setTimeout(()=>{const v=document.querySelector('video');v.removeAttribute('src');v.load()},700)</script>"),
            "/a.mp4" if ranged => ("206 Partial Content", "video/mp4", "accept-ranges: bytes\r\ncontent-range: bytes 0-999/1000\r\n".into(), m.clone(), Some(100)),
            "/a.mp4" => ("200 OK", "video/mp4", "accept-ranges: bytes\r\n".into(), m.clone(), None),
            _ => not_found(),
        });
        let scenario = "return new Promise(r=>setTimeout(()=>r(true),1500));";
        let site = Site { name: "local-media".into(), url: format!("http://127.0.0.1:{port}/"), selectors: Vec::new(), scenario: scenario.into(), skip: None };
        let d = tmp_dir("media");
        let (_, notes) = record(&site, &d).unwrap();
        let a = Archive::load(&d).unwrap();
        let url = format!("http://127.0.0.1:{port}/a.mp4");
        let e = a.entries.iter().find(|e| e.url == url).unwrap_or_else(|| panic!("медиа не записано: {notes:?}"));
        assert_eq!((e.status, e.body.as_slice()), (200, media.as_slice()));
        let rp = start_replay(a, true).unwrap();
        let (s, _, b) = ask_range(&rp, &url, Some("bytes=0-"));
        assert_eq!((s, b.as_slice()), (206, media.as_slice()));
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Маяк без одной пары при воспроизведении (`_nsi` у go.dev): два сеанса записи этого не видят, проверочное
    /// воспроизведение доказывает образец с необязательной парой; другой запрос остаётся промахом. Отличие от записи
    /// здесь — заголовок `keep-alive`, который прокси воспроизведения не повторяет.
    #[test]
    fn verification_replay_proves_optional_pair() {
        let port = serve(|path, _| match path {
            "/" => page("<p>t</p><script>fetch('/flag').then(r=>fetch('/collect?cid='+Math.floor(1e9+Math.random()*1e9)+'&_p='+Date.now()+(r.headers.has('keep-alive')?'&_nsi=1':'')+'&en=view',{method:'POST'}))</script>"),
            "/flag" => ("200 OK", "text/plain", "keep-alive: timeout=5\r\n".into(), b"f".to_vec(), None),
            _ => ("200 OK", "text/plain", String::new(), Vec::new(), None),
        });
        let site = Site { name: "local-beacon".into(), url: format!("http://127.0.0.1:{port}/"), selectors: Vec::new(), scenario: "return true;".into(), skip: None };
        let d = tmp_dir("beacon");
        record(&site, &d).unwrap();
        let a = Archive::load(&d).unwrap();
        let base = format!("http://127.0.0.1:{port}/collect?cid=1234567890&_p=1700000000000");
        let rp = start_replay(a, true).unwrap();
        for url in [format!("{base}&en=view"), format!("{base}&_nsi=1&en=view"), format!("{base}&other=1&en=view")] {
            ask_post(&rp, &url);
        }
        assert_eq!(rp.requests().iter().map(|(_, miss)| *miss).collect::<Vec<_>>(), [false, false, true], "{:?}", rp.requests());
        std::fs::remove_dir_all(&d).unwrap();
    }

    fn ask_post(rp: &Replay, url: &str) {
        let mut c = TcpStream::connect(("127.0.0.1", rp.port)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        c.write_all(format!("POST {url} HTTP/1.1\r\nHost: x\r\ncontent-length: 0\r\nConnection: close\r\n\r\n").as_bytes()).unwrap();
        let mut line = String::new();
        BufReader::new(c).read_line(&mut line).unwrap();
    }

    /// Необязательная пара — только при двух одноразовых позициях и не больше двух пар; образец расширяется позициями,
    /// доказанными сеансами записи (`gtm` у scrape-forms), и доказывается по частям.
    #[test]
    fn optional_pairs_and_widened_patterns() {
        let base = "https://a.test/c?cid=1111111111&_p=2222222222&gtm=aa&x=1";
        assert_eq!(
            diff_pattern(&format!("{base}&_nsi=1"), "https://a.test/c?cid=3333333333&_p=4444444444&gtm=aa&x=1").map(|x| x.0),
            Some("https://a.test/c?cid=~&_p=~&gtm=aa&x=1&~?_nsi=1".to_string())
        );
        assert!(diff_pattern("https://a.test/c?cid=1111111111&e=1", "https://a.test/c?cid=3333333333").is_none(), "одна одноразовая позиция");
        assert!(diff_pattern(&format!("{base}&a=1&b=1&c=1"), "https://a.test/c?cid=3333333333&_p=4444444444&gtm=aa&x=1").is_none());
        let e = |u: &str| entry("GET", u, 204, None);
        let (base, other) = (format!("{base}&s=1000000001"), "https://a.test/c?cid=5555555555&_p=6666666666&gtm=bb&x=1&s=1000000001");
        let mut a = archive(vec![e(&base), e(other)], vec![]);
        a.volatile = vec![format!("GET {}", diff_pattern(&base, other).unwrap().0)];
        let miss = "GET https://a.test/c?cid=7777777777&_p=8888888888&gtm=aa&x=1&s=1000000002".to_string();
        let found = replay_patterns(&a, &[miss.clone()].into(), &json!({(miss.clone()): [""]}));
        assert_eq!(found, vec![("GET https://a.test/c?cid=~&_p=~&gtm=~&x=1&s=~".to_string(), miss)]);
        assert!(!proven_pattern(&a, &found[0].0), "s=~ без свидетеля не доказан");
        a.seen = vec![found[0].1.clone()];
        assert!(proven_pattern(&a, &found[0].0));
        let v = Vols::new(&[a.volatile[0].clone(), found[0].0.clone()]);
        assert_eq!(v.find("GET", other), Some(found[0].0.as_str()), "сначала самый общий образец");
    }

    /// Запрос воспроизведения — тот же, что в архиве, только при том же инициаторе и типе и одноразовых различиях.
    #[test]
    fn replay_miss_of_another_request_stays_a_miss() {
        let by = |t: &str, u: &str| initiator(&json!({"type": t, "initiator": {"type": "script", "url": u}}));
        let found = |have: &str, miss: &str, who: &str| {
            let mut a = archive(vec![entry("GET", have, 200, None)], vec![]);
            a.entries[0].by = by("Fetch", "https://a.test/x.js");
            let r = format!("GET {miss}");
            replay_patterns(&a, &[r.clone()].into(), &json!({(r.as_str()): [who]})).len()
        };
        let (have, same) = ("https://a.test/c?cid=1111111111&_p=2222222222&en=view", "https://a.test/c?cid=3333333333&_p=4444444444&en=view");
        let own = by("Fetch", "https://a.test/x.js?v=2");
        assert_eq!(found(have, same, &own), 1);
        assert_eq!(found(have, same, &by("Fetch", "https://a.test/y.js")), 0, "другой скрипт");
        assert_eq!(found(have, same, &by("Image", "https://a.test/x.js")), 0, "другой тип запроса");
        assert_eq!(found(have, &same.replace("view", "scroll"), &own), 0, "другое событие");
        let img = |n: &str| format!("https://a.test/_next/image?url=%2Fimages%2F{n}&w=640&q=75");
        assert_eq!(found(&img("hero-a.png"), &img("hero-b.png"), &own), 0, "другая картинка");
    }

    #[test]
    fn encoded_address_and_text_are_not_nonces() {
        for v in ["%2Fimages%2Fhero-a.png", "https%3A%2F%2Fa.test%2Fp%2F12", "Page%20title%20number%2012", "Page+title+number+12", "hero-image-2024-12.png", "%D0%A1%D1%82%D1%80%D0%B0%D0%BD%D0%B8%D1%86%D0%B0"] {
            assert!(!is_nonce(v), "{v}");
        }
        for v in ["1733190000001", "123456789.17331", "aB3dE5gH7jK9mN1p", "aB3dE5gH%2FjK9mN1pQ%3D%3D", "0f8fad5b-d9cb-469f-a165-70867728950e"] {
            assert!(is_nonce(v), "{v}");
        }
    }

    /// Пара, которую образец разрешает опустить, у untra пропала, у Chrome есть: запросы сошлись, разница видна строкой.
    #[test]
    fn optional_pair_difference_is_reported() {
        let url = |n: u32, dt: &str| format!("GET https://a.test/c?cid={n}&_p={n}{dt}");
        let obs = |dt: &str| {
            let r = [url(1_111_111_111, dt), url(1_222_222_222, dt)];
            json!({"requests": {"all": r, "count": {(r[0].as_str()): 1, (r[1].as_str()): 1}, "miss": [], "browser": [], "types": {},
                "volatile": ["GET https://a.test/c?cid=~&_p=~&~?dt=t"]}, "nodes": 1, "rects": {}, "scenario": "ok"})
        };
        assert_eq!(diffs(&obs("&dt=t"), &obs("&dt=t")), vec![]);
        let d = diffs(&obs("&dt=t"), &obs(""));
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].0, "необязательная пара запроса dt [a.test]");
        assert!(d[0].1.ends_with("(с парой: Chrome 2 из 2, untra 0 из 2)"), "{}", d[0].1);
    }

    /// Тип запроса untra — из `initiatorType`: маяк `fetch` без расширения не «Other», а расхождение типа (XHR вместо
    /// Fetch по другому адресу) остаётся видно.
    #[test]
    fn untra_request_type_from_initiator() {
        let obs = |url: &str, types: Value, init: Value| {
            let r = format!("GET {url}");
            json!({"requests": {"all": [r], "count": {(r.clone()): 1}, "miss": [], "browser": [], "types": types}, "initiators": init, "nodes": 1, "rects": {}, "scenario": "ok"})
        };
        let c = obs("https://a.test/c?x=1", json!({"GET https://a.test/c?x=1": "Fetch"}), Value::Null);
        let u = obs("https://a.test/c?x=2", Value::Null, json!({"https://a.test/c?x=2": "xmlhttprequest"}));
        let keys: Vec<String> = diffs(&c, &u).into_iter().map(|d| d.0).collect();
        assert_eq!(keys, ["запрос не сделан [Fetch] GET a.test", "запрос лишний [XHR] GET a.test"]);
    }

    /// `fullVersionList` у эталона — из профиля, а не пустой (uafvl в маяках gtag).
    #[test]
    fn full_version_list_comes_from_profile() {
        let port = serve(|_, _| page("<p>t</p>"));
        let (mut ch, sid) = start_chrome(None).unwrap();
        navigate(&mut ch, &sid, &format!("http://127.0.0.1:{port}/"), &mut None).unwrap();
        let js = "navigator.userAgentData.getHighEntropyValues(['fullVersionList']).then(v=>v.fullVersionList.map(b=>`\"${b.brand}\";v=\"${b.version}\"`).join(', '))";
        let r = ch.call("Runtime.evaluate", json!({"expression": js, "returnByValue": true, "awaitPromise": true}), Some(&sid), 20).unwrap();
        let p = ref_conditions().unwrap();
        let full = &p.meta.chrome_version;
        let want = derive::sec_ch_ua_full_version_list(derive::chrome_major(full).unwrap(), p.meta.browser.brand.as_deref(), full);
        assert_eq!(r["result"]["value"].as_str(), Some(want.as_str()));
    }

    /// Range не применяется, если сервер при записи не сообщал поддержку диапазонов.
    #[test]
    fn range_ignored_without_recorded_support() {
        let h = |r: &str| Head { method: "GET".into(), target: "/".into(), headers: vec![("Range".into(), r.into())] };
        let e = |hs: Vec<(String, String)>| Entry { method: "GET".into(), url: "http://a.test/".into(), status: 200, headers: hs, body: vec![7; 10], error: None, by: String::new() };
        assert!(ranged(&h("bytes=0-1"), &e(Vec::new())).is_none());
        let sup = e(vec![("Accept-Ranges".into(), "bytes".into())]);
        assert_eq!(ranged(&h("bytes=2-3"), &sup).map(|r| (r.0, r.2.len())), Some((206, 2)));
        assert_eq!(ranged(&h("bytes=0-99"), &sup).map(|r| (r.0, r.2.len())), Some((206, 10)));
        // перевёрнутая и непонятная записи игнорируются (§14.2), несколько диапазонов — тоже
        assert!(ranged(&h("bytes=5-2"), &sup).is_none() && ranged(&h("bytes=a-b"), &sup).is_none() && ranged(&h("bytes=0-1,4-5"), &sup).is_none());
        assert_eq!(ranged(&h("bytes=-0"), &sup).map(|r| r.0), Some(416));
    }
}
