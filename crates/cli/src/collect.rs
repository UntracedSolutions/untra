//! Сбор с сессии в файлы: журнал запросов (`--net-log`, NDJSON), HAR 1.2 (`--har`), консоль (`--console-log`, NDJSON) и поля
//! `requests` и `console` в `--json`. Запись — на своём потоке: страница и сеть её не ждут и о ней не знают.
//!
//! Имена полей и смысл `id` — договор форматов «СБОР»: `id` — [`NetRecord::id`], места в консоли — с 1.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};
use untra_page::{
    Body, BodyCapture, BodyLimits, ConsoleMessage, Direction, Initiator, LoggedException, NetJournal, NetRecord, NetSource, NetState, NetTimings, Page, Unread, WsFrame,
};

use crate::capture::{Marks, console_items, unread_download};
use crate::cdpnet::{base64, cdp_type, error_text, header, mime_charset};
use crate::proxy::scrub_header;
use crate::when::iso;

/// Куда писать NDJSON.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Out {
    Stdout,
    File(PathBuf),
}

/// Что собирать.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Opts {
    pub net_log: Option<Out>,
    pub bodies: bool,
    pub har: Option<PathBuf>,
    pub console_log: Option<Out>,
    pub save_page: Option<PathBuf>,
}

impl Opts {
    /// Ключ сбора и его значение; `Ok(false)` — ключ не отсюда.
    pub fn take<E>(&mut self, flag: &str, value: &mut dyn FnMut() -> Result<String, E>) -> Result<bool, E> {
        let out = |s: String| if s == "-" { Out::Stdout } else { Out::File(s.into()) };
        match flag {
            "--net-log" => self.net_log = Some(out(value()?)),
            "--console-log" => self.console_log = Some(out(value()?)),
            "--har" => self.har = Some(value()?.into()),
            "--save-page" => self.save_page = Some(value()?.into()),
            "--net-bodies" => self.bodies = true,
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub fn any(&self) -> bool {
        *self != Opts::default()
    }

    /// Строки NDJSON идут в stdout.
    pub fn to_stdout(&self) -> bool {
        [&self.net_log, &self.console_log].contains(&&Some(Out::Stdout))
    }

    /// Файлы вывода.
    fn files(&self) -> Vec<&Path> {
        let mut out: Vec<&Path> = Vec::new();
        for o in [&self.net_log, &self.console_log].into_iter().flatten() {
            if let Out::File(p) = o {
                out.push(p);
            }
        }
        out.extend(self.har.as_deref());
        out
    }

    /// Противоречия ключей; `input` — файл страницы, `other` — остальные файлы вывода команды.
    pub fn check(&self, input: Option<&Path>, other: &[&Path]) -> Result<(), String> {
        if self.bodies && self.net_log.is_none() && self.har.is_none() {
            return Err("--net-bodies needs --net-log or --har".into());
        }
        if self.har.as_deref() == Some(Path::new("-")) {
            return Err("--har needs a file name: the archive cannot go to stdout".into());
        }
        let own = self.files();
        if let Some(f) = own.iter().find(|f| input.is_some_and(|i| same_file(i, f))) {
            return Err(format!("the output {} is the input file", f.display()));
        }
        let files: Vec<&Path> = own.into_iter().chain(other.iter().copied()).collect();
        for (i, f) in files.iter().enumerate() {
            if files[..i].iter().any(|g| same_file(f, g)) {
                return Err(format!("{} is named for two outputs", f.display()));
            }
        }
        Ok(())
    }

    /// Каталог для тел больше предела памяти: рядом с файлом, который их назовёт.
    fn spill_dir(&self) -> Option<PathBuf> {
        let file = match (&self.net_log, &self.har, &self.save_page) {
            _ if !self.bodies && self.save_page.is_none() => return None,
            (Some(Out::File(p)), _, _) if self.bodies => p,
            (_, Some(p), _) if self.bodies => p,
            (_, _, Some(p)) => p,
            _ => return None,
        };
        let mut name = file.as_os_str().to_owned();
        name.push(".bodies");
        std::path::absolute(PathBuf::from(name)).ok()
    }
}

/// Один ли это файл, как бы его ни назвали; файла может ещё не быть.
fn same_file(a: &Path, b: &Path) -> bool {
    resolved(a) == resolved(b) || crate::fetch::same_file(a, b)
}

fn resolved(p: &Path) -> PathBuf {
    if let Ok(p) = p.canonicalize() {
        return p;
    }
    let p = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    match (p.parent().map(Path::canonicalize), p.file_name()) {
        (Some(Ok(dir)), Some(name)) => dir.join(name),
        _ => p,
    }
}

/// Файл только для владельца: в журнале куки и тела. Прежний файл перезаписывается, права его сужаются.
pub(crate) fn private_file(path: &Path) -> io::Result<File> {
    let f = private_options().create(true).truncate(true).open(path)?;
    // `mode` действует только на новый файл; у канала и устройства прав не меняем.
    #[cfg(unix)]
    if f.metadata()?.is_file() {
        f.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    }
    Ok(f)
}

/// То же для нового файла: занятое имя — ошибка, чужой файл и ссылка целы.
pub(crate) fn private_new(path: &Path) -> io::Result<File> {
    private_options().create_new(true).open(path)
}

fn private_options() -> std::fs::OpenOptions {
    let mut o = File::options();
    o.write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o
}

/// Каталог только для владельца.
pub(crate) fn private_dir(path: &Path) -> io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(path)
}

/// Каталог тел больше предела памяти. Бывшее в нём до запуска — чужое.
struct Spill {
    dir: PathBuf,
    /// Каталог создан этим запуском.
    made: bool,
    before: HashSet<OsString>,
}

impl Spill {
    fn open(dir: PathBuf) -> io::Result<Spill> {
        let made = !dir.exists();
        private_dir(&dir)?;
        let before = std::fs::read_dir(&dir)?.map(|e| e.map(|e| e.file_name())).collect::<io::Result<_>>()?;
        Ok(Spill { dir, made, before })
    }

    /// Удаляет тела этого запуска, кроме названных в журнале, и свой опустевший каталог.
    fn clear(&self, named: &HashSet<PathBuf>) {
        for e in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = e.file_name();
            let body = name.to_str().is_some_and(|n| n.starts_with("net-") && n.ends_with(".body"));
            if body && !self.before.contains(&name) && !named.contains(&e.path()) {
                let _ = std::fs::remove_file(e.path());
            }
        }
        if self.made {
            let _ = std::fs::remove_dir(&self.dir);
        }
    }
}

type Sink = Box<dyn Write + Send>;

fn sink(o: &Out) -> Result<Sink, String> {
    Ok(match o {
        Out::Stdout => Box::new(io::stdout()),
        Out::File(p) => Box::new(BufWriter::new(private_file(p).map_err(|e| format!("{}: {e}", p.display()))?)),
    })
}

/// Строка NDJSON целиком, со сбросом: ленту читают по мере записи.
fn line(w: &mut Sink, v: &Value) -> io::Result<()> {
    let mut text = v.to_string();
    text.push('\n');
    w.write_all(text.as_bytes())?;
    w.flush()
}

/// Сеанс журнала: у `fetch --file` — страница адреса, у остальных команд — весь запуск.
struct Run {
    number: u64,
    journal: NetJournal,
    /// Прочитано до этой ревизии журнала.
    revision: u64,
    /// Записанные запросы.
    done: HashSet<u64>,
    /// Кадры WebSocket и EventSource: номер следующего и сколько записано.
    frames: HashMap<u64, (u64, u64)>,
    /// Кадров записанных запросов, вытесненных раньше записи.
    lost_frames: u64,
    /// Тел, вытесненных раньше записи.
    lost_bodies: u64,
    /// Тел, чей файл не записан, и причина первого из них.
    unsaved: (u64, Option<String>),
}

impl Run {
    fn new(number: u64, journal: NetJournal) -> Run {
        Run { number, journal, revision: 0, done: HashSet::new(), frames: HashMap::new(), lost_frames: 0, lost_bodies: 0, unsaved: (0, None) }
    }

    /// Считает тело, которого в выводе не будет.
    fn count_body(&mut self, b: &Body) {
        match b {
            Body::Unread(Unread::Evicted) => self.lost_bodies += 1,
            Body::Unread(Unread::Spill(e)) => {
                self.unsaved.0 += 1;
                self.unsaved.1.get_or_insert_with(|| e.clone());
            }
            _ => {}
        }
    }
}

/// Байт строк консоли, ждущих записи. Запросы ждут в журнале: он ограничен сам и считает вытесненное.
const QUEUE_BYTES: usize = 64 << 20;

/// Что ждёт потока записи. Под этим замком — только перекладывание: его берут потоки страниц.
#[derive(Default)]
struct Queue {
    started: u64,
    /// Открытые сеансы; закрытый убирает поток записи.
    live: BTreeMap<u64, NetJournal>,
    /// Строки `--console-log` и их байты, вместе с теми, что пишутся сейчас.
    console: Vec<Value>,
    bytes: usize,
    /// Записей консоли, которых в выводе не будет.
    lost: u64,
    /// Консоль сеансов для `--json`.
    json: HashMap<u64, Heard>,
    /// Сеансы без страницы: дописать и забыть.
    closing: Vec<u64>,
    /// Дописать всё и закрыть файлы.
    end: bool,
    /// Процесс завершает сигнал.
    signalled: bool,
    /// Исход сбора; забирает его первый [`Capture::finish`].
    result: Option<Result<(), String>>,
}

/// Консоль сеанса для поля `console` ответа `--json`.
#[derive(Default)]
struct Heard {
    items: Vec<Value>,
    bytes: usize,
    /// Записей, которых в ответе не будет.
    lost: u64,
    /// Ответ отдан: дальше (`--show`) копить не для кого.
    answered: bool,
}

struct Shared {
    /// Тела в выводе (`--net-bodies`).
    bodies: bool,
    capture: BodyCapture,
    spill: Option<Spill>,
    /// Консоль нужна и в `--json`.
    json: bool,
    /// Есть файлы вывода; без них сбор — только поля `--json`: потока записи нет, и ждать на выходе нечего.
    writes: bool,
    /// Пишутся запросы.
    net: bool,
    /// Консоль нужна строками, и они идут в stdout.
    console: bool,
    console_stdout: bool,
    /// Недописанный архив.
    part: Option<PathBuf>,
    /// Файлы тел, названные в `--net-log`: остаются после выхода.
    named: Mutex<HashSet<PathBuf>>,
    queue: Mutex<Queue>,
    /// Поток записи закончил проход.
    turned: Condvar,
    wake: SyncSender<()>,
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        locked(&self.queue)
    }

    fn wait<'a>(&self, q: MutexGuard<'a, Queue>) -> MutexGuard<'a, Queue> {
        self.turned.wait(q).unwrap_or_else(|e| e.into_inner())
    }

    fn wake(&self) {
        let _ = self.wake.try_send(());
    }

    /// Нужна ли кому-нибудь консоль страницы: строкам `--console-log` или полю `--json`.
    fn hears(&self) -> bool {
        self.console || self.json
    }

    /// Есть ли запросы, закрытые уходом страницы, чьё пришедшее загрузчик ещё не отдал: их строки ждут его.
    fn uncounted(&self) -> bool {
        if !self.net {
            return false;
        }
        let journals: Vec<_> = self.lock().live.values().cloned().collect();
        journals.iter().any(|j| j.changes_since(0).1.iter().any(|r| uncounted(r)))
    }

    /// Тело, которое назовёт строка `--net-log`: его файл больше не журнала, вытеснение его не удалит, и на выходе он остаётся.
    /// Ответ — тело взамен: файл вытеснен раньше, чем назван.
    fn claim(&self, journal: &NetJournal, b: &Body) -> Option<Body> {
        let Body::File { path, .. } = b else { return None };
        if !self.bodies {
            return None;
        }
        if !journal.keep_file(path) {
            return Some(Body::Unread(Unread::Evicted));
        }
        // Имя — раньше строки: оборванный сбор названный файл не удалит.
        locked(&self.named).insert(path.clone());
        None
    }

    /// [`Self::claim`] для обоих тел записи.
    fn claimed(&self, journal: &NetJournal, r: Arc<NetRecord>) -> Arc<NetRecord> {
        let (request, response) = (self.claim(journal, &r.request_body), self.claim(journal, &r.response_body));
        if request.is_none() && response.is_none() {
            return r;
        }
        let mut r = (*r).clone();
        r.request_body = request.unwrap_or(r.request_body);
        r.response_body = response.unwrap_or(r.response_body);
        Arc::new(r)
    }

    /// Архив и страница тела уже вобрали; остаётся только названное в журнале.
    fn clear_spill(&self) {
        if let Some(d) = &self.spill {
            d.clear(&locked(&self.named));
        }
    }
}

/// Файлы вывода. Они у потока записи: чтение тел, base64 и сам вывод идут без замка, и читатель, который не забирает строки,
/// держит только этот поток.
struct Output {
    net: Option<Sink>,
    console: Option<Sink>,
    har: Option<crate::har::Har>,
    runs: Vec<Run>,
    /// Последний принятый сеанс.
    started: u64,
    /// Запросов, вытесненных из журналов раньше записи.
    lost: u64,
    error: Option<String>,
}

impl Output {
    /// Пишет всё поставленное в очередь и новое в журналах; `false` — сбор окончен.
    fn turn(&mut self, shared: &Shared) -> bool {
        let (console, bytes, closing, end) = {
            let mut q = shared.lock();
            if q.result.is_some() {
                return false;
            }
            for (&number, journal) in q.live.range(self.started + 1..) {
                self.started = number;
                self.runs.push(Run::new(number, journal.clone()));
            }
            (std::mem::take(&mut q.console), q.bytes, std::mem::take(&mut q.closing), q.end)
        };
        for i in 0..self.runs.len() {
            self.write_run(shared, i, false);
        }
        if let Some(w) = &mut self.console {
            for v in &console {
                keep(&mut self.error, line(w, v));
            }
        }
        drop(console);
        for number in &closing {
            if let Some(i) = self.runs.iter().position(|r| r.number == *number) {
                self.write_run(shared, i, true);
                let run = self.runs.remove(i);
                self.count_lost(&run);
            }
        }
        let result = end.then(|| self.finish(shared));
        let mut q = shared.lock();
        q.bytes -= bytes;
        for number in closing {
            q.live.remove(&number);
        }
        q.result = result;
        shared.turned.notify_all();
        !end
    }

    fn count_lost(&mut self, run: &Run) {
        if self.net.is_some() || self.har.is_some() {
            self.lost += warn_lost(run);
        }
    }

    /// Дописывает и запросы, которые завершить уже некому, и закрывает файлы.
    fn finish(&mut self, shared: &Shared) -> Result<(), String> {
        for i in 0..self.runs.len() {
            self.write_run(shared, i, true);
        }
        for run in std::mem::take(&mut self.runs) {
            self.count_lost(&run);
        }
        if let Some(h) = self.har.take() {
            keep(&mut self.error, h.finish(self.lost));
        }
        (self.net, self.console) = (None, None);
        shared.clear_spill();
        self.error.take().map_or(Ok(()), |e| Err(incomplete(&e)))
    }

    /// Новое в журнале сеанса `i`; `end` — и запросы, которые завершить уже некому.
    fn write_run(&mut self, shared: &Shared, i: usize, end: bool) {
        let Output { net, har, runs, error, .. } = self;
        let run = &mut runs[i];
        let (revision, records) = run.journal.changes_since(run.revision);
        run.revision = revision;
        // При закрытии — и записи, которые после прочитанного не менялись.
        let records = if end { run.journal.changes_since(0).1 } else { records };
        for r in records {
            if run.done.contains(&r.id) {
                continue;
            }
            // Кадры, чьи данные потеряны.
            let mut bare = Vec::new();
            let counted = net.is_some();
            if let Some(w) = net {
                let (from, written) = run.frames.entry(r.id).or_default();
                for (n, mut f) in run.journal.frames(r.id, *from) {
                    (*from, *written) = (n + 1, *written + 1);
                    f.data = shared.claim(&run.journal, &f.data).unwrap_or(f.data);
                    keep(error, line(w, &frame_json(&r, run.number, shared.bodies, &f)));
                    bare.extend(Some(f.data).filter(|b| shared.bodies && matches!(b, Body::Unread(_))));
                }
            }
            bare.iter().for_each(|b| run.count_body(b));
            let closed = end && r.state == NetState::Pending;
            if !end && (r.state == NetState::Pending || uncounted(&r)) {
                continue;
            }
            let mut r = settled(if closed { Arc::new(aborted(&r)) } else { r });
            if let Some(w) = net {
                r = shared.claimed(&run.journal, r);
                keep(error, line(w, &request_json(&r, run.number, shared.bodies)));
            }
            let mut kept = run.frames.remove(&r.id).map(|f| f.1);
            if let Some(h) = har {
                let frames = run.journal.frames(r.id, 0);
                if shared.bodies && !counted {
                    frames.iter().for_each(|(_, f)| run.count_body(&f.data));
                }
                keep(error, h.entry(&r, run.number, shared.bodies, &frames));
                kept = Some(kept.map_or(frames.len() as u64, |n| n.min(frames.len() as u64)));
            }
            run.lost_frames += kept.map_or(0, |n| r.frames.saturating_sub(n));
            if shared.bodies && (counted || har.is_some()) {
                run.count_body(&r.request_body);
                run.count_body(&r.response_body);
            }
            run.done.insert(r.id);
        }
    }
}

fn incomplete(why: &str) -> String {
    format!("the capture is incomplete: {why}")
}

/// Поток записи кончился: исход есть и тогда, когда он сломался.
struct Ended(std::sync::Weak<Shared>);

impl Drop for Ended {
    fn drop(&mut self) {
        if let Some(s) = self.0.upgrade() {
            s.lock().result.get_or_insert_with(|| Err(incomplete("the writer has stopped")));
            s.turned.notify_all();
        }
    }
}

/// Первая ошибка записи — в сообщение на выходе; страница и дальше работает.
fn keep(error: &mut Option<String>, r: io::Result<()>) {
    if let Err(e) = r {
        error.get_or_insert_with(|| e.to_string());
    }
}

/// Закрыт уходом страницы, а загрузчик пришедшее ещё не отдал: размеры и тело допишутся.
fn uncounted(r: &NetRecord) -> bool {
    r.state == NetState::Cancelled && r.response_body == Body::Unread(Unread::Pending)
}

/// Запись для вывода: исход тела не зависит от того, успел ли загрузчик закрыть его до конца сбора. Файл недокачанного тела
/// отменённого запроса не хранится — как у [`aborted`]; где тела не бывает, его и не ждали.
pub(crate) fn settled(r: Arc<NetRecord>) -> Arc<NetRecord> {
    let body = match r.response_body {
        Body::File { .. } if r.state == NetState::Cancelled => Body::Unread(Unread::Pending),
        Body::Unread(Unread::Pending) if bodiless(&r) => Body::None,
        _ => return r,
    };
    Arc::new(NetRecord { response_body: body, ..(*r).clone() })
}

/// Ответ, у которого тела нет или его не читают: `HEAD`, Fetch «null body status», нулевая длина, рукопожатие сокета,
/// предварительный запрос, перенаправление.
fn bodiless(r: &NetRecord) -> bool {
    let Some(a) = &r.response else { return false };
    r.method == "HEAD"
        || matches!(a.status, 101 | 103 | 204 | 205 | 304)
        || (matches!(a.status, 301 | 302 | 303 | 307 | 308) && header(&a.headers, "location").is_some())
        || header(&a.headers, "content-length").is_some_and(|v| v.trim() == "0")
        || matches!(r.resource_type, "websocket" | "preflight")
        || r.response_body == Body::Unread(Unread::Redirect)
}

/// Тело ответа не дошло до конца.
pub(crate) fn cut(r: &NetRecord) -> bool {
    r.response.is_some() && r.state != NetState::Finished && !bodiless(r)
}

/// Запрос, оборванный закрытием сессии.
fn aborted(r: &NetRecord) -> NetRecord {
    let time_ms = SystemTime::now().duration_since(r.started).ok().map(|d| d.as_secs_f64() * 1000.0);
    NetRecord { state: NetState::Cancelled, time_ms, ..r.clone() }
}

/// Сбор запуска: клон — тот же сбор.
#[derive(Clone)]
pub(crate) struct Capture {
    shared: Arc<Shared>,
}

impl Capture {
    /// Открывает файлы вывода и поток записи; `json` — консоль понадобится полем `--json`.
    pub fn start(o: &Opts, json: bool) -> Result<Capture, String> {
        let (capture, mut output, woken) = Capture::open(o, json)?;
        if !capture.shared.writes {
            capture.shared.lock().result = Some(Ok(()));
            return Ok(capture);
        }
        let writer = Arc::downgrade(&capture.shared);
        std::thread::Builder::new()
            .name("untra-capture".into())
            .spawn(move || {
                let _ended = Ended(writer.clone());
                while woken.recv().is_ok() {
                    let Some(s) = writer.upgrade() else { return };
                    if !output.turn(&s) {
                        return;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(capture)
    }

    /// Сбор без потока записи: `turn` зовёт вызвавший, когда разбужен.
    fn open(o: &Opts, json: bool) -> Result<(Capture, Output, Receiver<()>), String> {
        let spill = o.spill_dir().map(|d| Spill::open(d.clone()).map_err(|e| format!("{}: {e}", d.display()))).transpose()?;
        let capture = match o.bodies || o.save_page.is_some() {
            true => {
                let limits = BodyLimits { spill_dir: spill.as_ref().map(|s| s.dir.clone()), ..BodyLimits::default() };
                // Класть большие тела некуда (`--net-log -`): они остаются в памяти, до предела сессии, и идут в строку.
                let max_body = if spill.is_some() { limits.max_body } else { limits.max_session };
                BodyCapture::On(BodyLimits { max_body, ..limits })
            }
            false => BodyCapture::Off,
        };
        let output = Output {
            net: o.net_log.as_ref().map(sink).transpose()?,
            console: o.console_log.as_ref().map(sink).transpose()?,
            har: o.har.as_deref().map(crate::har::Har::create).transpose()?,
            runs: Vec::new(),
            started: 0,
            lost: 0,
            error: None,
        };
        // Место одно: разбуженный поток читает всё, что поставлено.
        let (wake, woken) = sync_channel(1);
        let shared = Shared {
            bodies: o.bodies,
            capture,
            spill,
            json,
            writes: o.any(),
            net: o.net_log.is_some() || o.har.is_some(),
            console: o.console_log.is_some(),
            console_stdout: o.console_log == Some(Out::Stdout),
            part: output.har.as_ref().map(|h| h.part().to_path_buf()),
            named: Mutex::default(),
            queue: Mutex::default(),
            turned: Condvar::new(),
            wake,
        };
        Ok((Capture { shared: Arc::new(shared) }, output, woken))
    }

    /// Новый сеанс: свой журнал, номера запросов с 1.
    pub fn session(&self) -> Session {
        let journal = NetJournal::new(self.shared.capture.clone());
        self.watch(if self.shared.hears() { journal.with_console() } else { journal })
    }

    /// Новый сеанс с журналом `journal`, который ведёт вызвавший: записано будет то же, что у [`Capture::session`].
    /// Стек консоли и ошибок ([`NetJournal::with_console`]) задаёт он же.
    pub fn watch(&self, journal: NetJournal) -> Session {
        if self.shared.net {
            let wake = self.shared.wake.clone();
            journal.set_notify(Some(Arc::new(move || _ = wake.try_send(()))));
        }
        let mut q = self.shared.lock();
        q.started += 1;
        let number = q.started;
        q.live.insert(number, journal.clone());
        Session { shared: self.shared.clone(), number, journal }
    }

    /// Дописывает остаток и закрывает файлы; ошибка — первая из случившихся. Повторный вызов ничего не делает.
    /// Без него конец архива и незавершённые запросы не записаны: на досрочных выходах его зовёт [`Guard`].
    /// Медленного читателя вывода ждёт; `settle` — срок отменённых загрузок.
    pub fn finish(&self, settle: Duration) -> Result<(), String> {
        self.end(settle, None)
    }

    /// То же по сигналу и не дольше `limit`: процесс выходит, даже если вывод никто не забирает.
    fn stop(&self, limit: Duration) -> Result<(), String> {
        self.end(SIGNALLED.min(limit), Some(Instant::now() + limit))
    }

    fn end(&self, settle: Duration, by: Option<Instant>) -> Result<(), String> {
        let s = &self.shared;
        s.lock().signalled |= by.is_some();
        let until = Instant::now() + settle;
        while s.uncounted() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut q = s.lock();
        q.end = true;
        s.wake();
        // После сигнала код выхода — его: конец команды ждёт выхода процесса.
        while q.result.is_none() || (q.signalled && by.is_none()) {
            let Some(by) = by else {
                q = s.wait(q);
                continue;
            };
            let left = by.saturating_duration_since(Instant::now());
            if left.is_zero() {
                q.result = Some(Ok(()));
                drop(q);
                if let Some(p) = &s.part {
                    let _ = std::fs::remove_file(p);
                }
                s.clear_spill();
                return Err(incomplete("its output was not taken in time"));
            }
            q = s.turned.wait_timeout(q, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        let lost = std::mem::take(&mut q.lost);
        let result = q.result.replace(Ok(())).unwrap_or(Ok(()));
        drop(q);
        if lost > 0 {
            eprintln!("untra: {lost} console messages are missing: the page cleared its console or wrote faster than it was read");
        }
        result
    }
}

/// Сколько на выходе ждать загрузок, отменённых вместе со страницей: страниц уже нет, и загрузки кончаются сами. Предел — на случай
/// застрявшего потока сети.
pub(crate) const CLOSED: Duration = Duration::from_secs(5);
/// То же по сигналу: страница ещё жива, и загрузки могут идти сколько угодно.
const SIGNALLED: Duration = Duration::from_millis(500);
/// Срок всего завершения по сигналу. Windows после закрытия консоли даёт процессу 5 с.
const STOP: Duration = Duration::from_secs(4);

/// Завершает сбор на любом выходе из команды.
pub(crate) struct Guard(pub Option<Capture>);

impl Guard {
    /// Сбор команды, которая кончается сама: Ctrl-C и SIGTERM тоже завершают его, а не бросают.
    pub fn new(capture: Option<Capture>) -> Guard {
        if let Some(c) = capture.clone().filter(|c| c.shared.writes) {
            crate::mcp::flush_on_signal(move || {
                let c = c.clone();
                let (done, ended) = sync_channel(1);
                // Сообщение — на своём потоке: stderr тоже могут не читать.
                let _ = std::thread::Builder::new().name("untra-capture-end".into()).spawn(move || {
                    if let Err(e) = c.stop(STOP) {
                        eprintln!("untra: {e}");
                    }
                    let _ = done.send(());
                });
                let _ = ended.recv_timeout(STOP + SIGNALLED);
            });
        }
        Guard(capture)
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(Err(e)) = self.0.take().map(|c| c.finish(CLOSED)) {
            eprintln!("untra: {e}");
        }
    }
}

/// Говорит о запросах, кадрах и телах, которых в выводе нет; ответ — число вытесненных запросов.
fn warn_lost(r: &Run) -> u64 {
    // Порядок важен: вытесненное между двумя чтениями не сочтётся потерянным.
    let dropped = r.journal.dropped().records;
    let live: HashSet<u64> = r.journal.changes_since(0).1.iter().map(|r| r.id).collect();
    let lost = dropped.saturating_sub(r.done.iter().filter(|id| !live.contains(id)).count() as u64);
    if lost > 0 {
        eprintln!("untra: {lost} requests were dropped from the network journal before they were written");
    }
    if r.lost_frames > 0 {
        eprintln!("untra: {} WebSocket or EventSource messages were dropped from the network journal before they were written", r.lost_frames);
    }
    if r.lost_bodies > 0 {
        eprintln!("untra: {} bodies were dropped from the network journal before they were written", r.lost_bodies);
    }
    if let (n, Some(e)) = &r.unsaved {
        eprintln!("untra: {n} bodies are missing, their files were not written: {e}");
    }
    lost
}

/// Сеанс сбора: журнал для страниц ([`untra_page::LoadOptions::net_journal`]) и их консоль.
#[derive(Clone)]
pub(crate) struct Session {
    shared: Arc<Shared>,
    number: u64,
    pub journal: NetJournal,
}

impl Session {
    /// Читатель консоли вкладки.
    pub fn tap(&self) -> Tap {
        Tap { session: self.clone(), read: Arc::default() }
    }

    /// Закрывает сеанс, когда его страницы больше нет: остаток записан, память отдана. Отменённые загрузки ждёт до [`CLOSED`].
    pub fn close(self) {
        let until = Instant::now() + CLOSED;
        while self.shared.net && self.journal.changes_since(0).1.iter().any(|r| uncounted(r)) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut q = self.shared.lock();
        q.json.remove(&self.number);
        q.closing.push(self.number);
        self.shared.wake();
        // Страницы нет, ждать можно: память сеансов не копится, если вывод забирают медленно.
        while q.result.is_none() && q.live.contains_key(&self.number) {
            q = self.shared.wait(q);
        }
        q.live.remove(&self.number);
    }

    /// Кладёт в ответ `--json` поля `requests` и `console`, а если часть записей не уцелела — `requests_dropped` и
    /// `console_dropped`. Зовут один раз: консоль после ответа не копится. Строки консоли этого ответа в stdout — раньше него.
    pub fn json(&self, answer: &mut Value) {
        // Снимок и счёт вытесненного — об одном и том же: страница `--show` ещё работает.
        let (mut records, dropped) = loop {
            let before = self.journal.dropped().records;
            let records = self.journal.changes_since(0).1;
            if self.journal.dropped().records == before {
                break (records, before);
            }
        };
        records.sort_by_key(|r| r.id);
        answer["requests"] = records.iter().map(|r| summary_json(r)).collect();
        if dropped > 0 {
            answer["requests_dropped"] = json!(dropped);
            eprintln!("untra: {dropped} requests are missing from the JSON: they were dropped from the network journal");
        }
        let mut q = self.shared.lock();
        while self.shared.console_stdout && q.bytes > 0 && q.result.is_none() {
            q = self.shared.wait(q);
        }
        let heard = q.json.insert(self.number, Heard { answered: true, ..Heard::default() }).unwrap_or_default();
        drop(q);
        answer["console"] = Value::Array(heard.items);
        if heard.lost > 0 {
            answer["console_dropped"] = json!(heard.lost);
            eprintln!("untra: {} console messages are missing from the JSON: the page cleared its console or wrote too much", heard.lost);
        }
    }

    /// Ставит записи консоли в очередь; `lost` — сколько до них пропало. Страница вывода не ждёт: сверх [`QUEUE_BYTES`] запись
    /// теряется и сочтена, у строк `--console-log` и у ответа `--json` — порознь.
    fn console(&self, mut items: Vec<Value>, lost: u64) {
        for v in &mut items {
            v["session"] = json!(self.number);
        }
        let answer = self.shared.json && !self.shared.lock().json.get(&self.number).is_some_and(|h| h.answered);
        let json = if answer { items.clone() } else { Vec::new() };
        let sizes: Vec<usize> = items.iter().map(held).collect();
        let mut q = self.shared.lock();
        if answer {
            let h = q.json.entry(self.number).or_default();
            h.lost += lost;
            for (v, size) in json.into_iter().zip(&sizes) {
                if h.bytes + size > QUEUE_BYTES {
                    h.lost += 1;
                    continue;
                }
                h.bytes += size;
                h.items.push(v);
            }
        }
        if !self.shared.console {
            return;
        }
        q.lost += lost;
        if q.end {
            return;
        }
        for (v, size) in items.into_iter().zip(sizes) {
            if q.bytes + size > QUEUE_BYTES {
                q.lost += 1;
                continue;
            }
            q.bytes += size;
            q.console.push(v);
        }
        self.shared.wake();
    }
}

/// Память значения, примерно: строки и по 64 байта на узел.
fn held(v: &Value) -> usize {
    64 + match v {
        Value::String(s) => s.len(),
        Value::Array(a) => a.iter().map(held).sum(),
        Value::Object(o) => o.iter().map(|(k, v)| k.len() + held(v)).sum(),
        Value::Null | Value::Bool(_) | Value::Number(_) => 0,
    }
}

/// Читает консоль и необработанные исключения страницы: каждую запись — один раз. Страница этого не видит: брошенное значение
/// отпускается сразу. Клон читает с того же места.
#[derive(Clone)]
pub(crate) struct Tap {
    pub session: Session,
    read: Arc<Mutex<Place>>,
}

/// Прочитанное в консоли документа: номера записей у каждого документа свои.
#[derive(Default)]
struct Place {
    document: Option<u64>,
    marks: Marks,
    message: u64,
    exception: u64,
}

/// Сколько записей пропало между прочитанной `last` и новыми: номера идут подряд с 1, а хранит страница последнюю тысячу.
pub(crate) fn missed(last: &mut u64, new: impl Iterator<Item = u64>) -> u64 {
    let mut lost = 0;
    for n in new {
        lost += n.saturating_sub(*last + 1);
        *last = n.max(*last);
    }
    lost
}

impl Tap {
    /// Записи после прочитанных, по порядку страницы; консоль не нужна — работы нет.
    pub fn read(&self, page: &Page) {
        if !self.session.shared.hears() {
            return;
        }
        let mut place = locked(&self.read);
        let document = Some(page.document_id());
        if place.document != document {
            *place = Place { document, ..Place::default() };
        }
        let (messages, thrown) = place.marks.unread(page);
        let lost = missed(&mut place.message, messages.iter().map(|m| m.seq)) + missed(&mut place.exception, thrown.iter().map(|t| t.nth));
        let items = console_lines(&messages, &thrown);
        if !items.is_empty() {
            self.session.console(items, lost);
        }
    }
}

/// Записи консоли и исключения по порядку, с уровнем и временем. Уровень — вид вызова, как в `Runtime.consoleAPICalled`.
fn console_lines(messages: &[ConsoleMessage], thrown: &[LoggedException]) -> Vec<Value> {
    let mut thrown_at = thrown.iter().map(|t| t.time);
    let mut out = Vec::new();
    for (m, mut v) in console_items(messages, thrown) {
        let (level, time) = match m {
            Some(m) => (m.kind.unwrap_or(if m.level == "warn" { "warning" } else { m.level }), Some(m.time)),
            None => ("error", thrown_at.next()),
        };
        (v["level"], v["time"]) = (json!(level), json!(time.map(iso)));
        out.push(v);
    }
    out
}

pub(crate) fn resource_type(t: &str) -> &'static str {
    match t {
        "websocket" => "WebSocket",
        "eventsource" => "EventSource",
        "preflight" => "Preflight",
        t => cdp_type(t),
    }
}

/// Текст ошибки: `net::ERR_*`, если он известен.
pub(crate) fn error(r: &NetRecord) -> Option<&str> {
    match &r.state {
        NetState::Pending | NetState::Finished => None,
        NetState::Cancelled => Some("net::ERR_ABORTED"),
        NetState::Failed(e) => Some(error_text(e)),
    }
}

/// Полная длина адреса `data:`, который журнал обрезал: `<начало>…<длина>`.
pub(crate) fn cut_url(url: &str) -> Option<u64> {
    url.strip_prefix("data:")?.rsplit_once('…')?.1.parse().ok()
}

/// Адрес записи журнала (`logged`, бывает обрезан) — это `url`; фрагмент не считается.
pub(crate) fn same_url(logged: &str, url: &str) -> bool {
    let whole = |u: &str| u.split('#').next().unwrap_or_default().to_string();
    match (cut_url(logged), logged.rsplit_once('…')) {
        (Some(n), Some((start, _))) => url.len() as u64 == n && url.starts_with(start),
        _ => whole(logged) == whole(url),
    }
}

/// Поле `urlSize` рядом с адресом, который журнал обрезал: полная длина. Содержимое `data:` — в теле ответа.
pub(crate) fn put_url_size(v: &mut Value, url: Option<&str>) {
    if let Some(n) = url.and_then(cut_url) {
        v["urlSize"] = json!(n);
    }
}

pub(crate) fn initiator_json(i: &Initiator) -> Value {
    let mut v = json!({"type": i.kind, "url": i.url, "line": i.line, "column": i.column});
    put_url_size(&mut v, i.url.as_deref());
    v
}

/// Заголовки записи; в адресах нет имени и пароля ([`scrub_header`]).
pub(crate) fn headers_json(h: &[(String, String)]) -> Value {
    h.iter().map(|(name, value)| json!({"name": name, "value": scrub_header(name, value)})).collect()
}

/// Этапы HAR; `-1` — этапа не было или он не замерен.
pub(crate) fn timings_json(t: &NetTimings) -> Value {
    let ms = |v: Option<f64>| v.map_or(json!(-1), |v| json!(v));
    json!({"blocked": ms(t.blocked), "dns": ms(t.dns), "connect": ms(t.connect), "ssl": ms(t.ssl), "send": ms(t.send), "wait": ms(t.wait), "receive": ms(t.receive)})
}

/// Байты полями `text` и `encoding`: текст — если это UTF-8.
fn put_text(v: &mut Value, bytes: &[u8]) {
    match std::str::from_utf8(bytes) {
        Ok(t) => v["text"] = json!(t),
        Err(_) => {
            v["text"] = json!(base64(bytes));
            v["encoding"] = json!("base64");
        }
    }
}

/// Тело ответа, как [`body_json`]; непрочитанное не выдаётся за пустое: размера нет.
pub(crate) fn content_json(r: &NetRecord, headers: &[(String, String)], bodies: bool, embed: bool) -> Value {
    let mut v = match unread_download(r) {
        Some(_) => body_json(&Body::Unread(Unread::Pending), None, mime(headers), bodies, embed),
        None => body_json(&r.response_body, Some(r.decoded_size), mime(headers), bodies, embed),
    };
    if bodies && cut(r) {
        v["truncated"] = json!(true);
    }
    v
}

/// Тело: `size` и `mimeType`, с `--net-bodies` — и содержимое. `embed` — тело из файла вставить (HAR файлов не знает).
pub(crate) fn body_json(b: &Body, size: Option<u64>, mime: &str, bodies: bool, embed: bool) -> Value {
    let size = match b {
        Body::Mem(d) => Some(d.len() as u64),
        Body::File { len, .. } => Some(*len),
        Body::Truncated { total, .. } => Some(*total),
        Body::None | Body::Off | Body::Unread(_) => size,
    };
    let mut v = json!({"size": size, "mimeType": mime});
    if !bodies {
        return v;
    }
    match b {
        Body::Mem(d) => put_text(&mut v, d),
        Body::File { path, .. } if embed => match std::fs::read(path) {
            Ok(d) => put_text(&mut v, &d),
            Err(e) => (v["truncated"], v["comment"]) = (json!(true), json!(format!("the body is missing: its file cannot be read: {e}"))),
        },
        Body::File { path, .. } => {
            v["file"] = json!(path.to_string_lossy());
            v["truncated"] = json!(false);
        }
        Body::Truncated { kept, .. } => {
            put_text(&mut v, kept);
            v["truncated"] = json!(true);
        }
        Body::None => v["text"] = json!(""),
        Body::Unread(Unread::Redirect) | Body::Off => {}
        Body::Unread(u) => put_unread(&mut v, u),
    }
    v
}

/// Тела нет: `truncated`, а если оно потеряно сбором — и причина.
fn put_unread(v: &mut Value, u: &Unread) {
    v["truncated"] = json!(true);
    let why = match u {
        Unread::Pending | Unread::Redirect => return,
        Unread::Evicted => "it was dropped from the network journal before it was written".to_string(),
        Unread::Spill(e) => format!("its file was not written: {e}"),
    };
    v["comment"] = json!(format!("the body is missing: {why}"));
}

pub(crate) fn mime(headers: &[(String, String)]) -> &str {
    header(headers, "content-type").unwrap_or("")
}

/// `postData`; `None` — тела у запроса не было.
pub(crate) fn post_json(r: &NetRecord, bodies: bool, embed: bool) -> Option<Value> {
    let length = header(&r.request_headers, "content-length").and_then(|v| v.trim().parse().ok());
    (r.request_body != Body::None).then(|| body_json(&r.request_body, length, mime(&r.request_headers), bodies, embed))
}

/// Строка `--net-log` о запросе.
fn request_json(r: &NetRecord, session: u64, bodies: bool) -> Value {
    let (frame, worker) = match r.source {
        NetSource::Page => (Some(untra_page::FrameId::MAIN.get()), None),
        NetSource::Frame(n) => (Some(n), None),
        NetSource::Worker(n) => (None, Some(n)),
    };
    let mut request = json!({"httpVersion": r.protocol, "headers": headers_json(&r.request_headers)});
    if let Some(p) = post_json(r, bodies, false) {
        request["postData"] = p;
    }
    let response = r.response.as_ref().map(|a| {
        json!({
            "status": a.status,
            "statusText": a.status_text,
            "httpVersion": r.protocol,
            "headers": headers_json(&a.headers),
            "content": content_json(r, &a.headers, bodies, false),
        })
    });
    let mut v = json!({
        "type": "request",
        "id": r.id,
        "session": session,
        "frame": frame,
        "worker": worker,
        "document": r.document,
        "startedDateTime": iso(r.started),
        "time": r.time_ms,
        "method": r.method,
        "url": r.url,
        "resourceType": resource_type(r.resource_type),
        "initiator": initiator_json(&r.initiator),
        "redirectFrom": r.redirect_from,
        "request": request,
        "response": response,
        "fromCache": r.from_cache,
        "error": error(r),
        "timings": timings_json(&r.timings),
        "decodedSize": r.decoded_size,
    });
    put_url_size(&mut v, Some(&r.url));
    // Неизвестного размера в записи нет.
    if let Some(n) = encoded_size(r) {
        v["encodedSize"] = json!(n);
    }
    v
}

/// Байты тела ответа на проводе; у сокета тела нет.
pub(crate) fn encoded_size(r: &NetRecord) -> Option<u64> {
    r.encoded_size.or((r.resource_type == "websocket").then_some(0))
}

/// Запрос в `--json`: без заголовков и тел; `time` — `null`, пока запрос идёт.
fn summary_json(r: &NetRecord) -> Value {
    let mut v = json!({
        "id": r.id,
        "redirectFrom": r.redirect_from,
        "startedDateTime": iso(r.started),
        "time": r.time_ms,
        "method": r.method,
        "url": r.url,
        "resourceType": resource_type(r.resource_type),
        "status": r.response.as_ref().map(|a| a.status),
        "mimeType": r.response.as_ref().map(|a| mime_charset(&a.headers).0),
        "fromCache": r.from_cache,
        "error": error(r),
        "encodedSize": encoded_size(r),
        "decodedSize": r.decoded_size,
    });
    put_url_size(&mut v, Some(&r.url));
    v
}

/// Кадр WebSocket или событие EventSource.
fn frame_json(r: &NetRecord, session: u64, bodies: bool, f: &WsFrame) -> Value {
    let mut v = json!({
        "type": r.resource_type,
        "id": r.id,
        "session": session,
        "dir": direction(f.direction),
        "opcode": f.opcode,
        "time": iso(f.time),
    });
    put_data(&mut v, f, bodies, false);
    if r.resource_type == "websocket" {
        let data: &[u8] = match &f.data {
            Body::Mem(d) if bodies => d,
            _ => &[],
        };
        put_control(&mut v, f.opcode, data);
    }
    v
}

/// Вид управляющего кадра WebSocket (RFC 6455, 5.5); у `Close` — и код с причиной, если они есть в `data`.
fn put_control(v: &mut Value, opcode: u8, data: &[u8]) {
    let kind = match opcode {
        8 => "close",
        9 => "ping",
        10 => "pong",
        _ => return,
    };
    v["control"] = json!(kind);
    if let (8, Some((code, reason))) = (opcode, data.split_first_chunk::<2>()) {
        v["code"] = json!(u16::from_be_bytes(*code));
        v["reason"] = json!(String::from_utf8_lossy(reason));
    }
}

pub(crate) fn direction(d: Direction) -> &'static str {
    match d {
        Direction::Send => "send",
        Direction::Receive => "receive",
    }
}

/// Данные кадра: имя события EventSource в `event`, `data` и `encoding` двоичных; без `--net-bodies` — `data: null`, у непрочитанных ещё и `truncated`, у потерянных — `comment`. `embed` — файл вложить, а не назвать.
pub(crate) fn put_data(v: &mut Value, f: &WsFrame, bodies: bool, embed: bool) {
    if let Some(name) = &f.event {
        v["event"] = json!(name);
    }
    v["data"] = Value::Null;
    if !bodies {
        return;
    }
    let kept = match &f.data {
        Body::Mem(d) => Some(d.to_vec()),
        Body::Truncated { kept, .. } => {
            v["truncated"] = json!(true);
            Some(kept.to_vec())
        }
        Body::File { path, .. } if embed => match std::fs::read(path) {
            Ok(d) => Some(d),
            Err(e) => {
                (v["truncated"], v["comment"]) = (json!(true), json!(format!("the body is missing: its file cannot be read: {e}")));
                None
            }
        },
        Body::File { path, .. } => {
            v["file"] = json!(path.to_string_lossy());
            None
        }
        Body::None => Some(Vec::new()),
        Body::Off => None,
        Body::Unread(u) => {
            put_unread(v, u);
            None
        }
    };
    if let Some(d) = kept {
        let mut t = json!({});
        put_text(&mut t, &d);
        v["data"] = t["text"].take();
        if t["encoding"].is_string() {
            v["encoding"] = t["encoding"].take();
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use untra_page::NetReply;

    fn list(h: &[(&str, &str)]) -> Vec<(String, String)> {
        h.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect()
    }

    /// `fetch` с телом в обе стороны.
    pub fn record() -> NetRecord {
        NetRecord {
            id: 3,
            chain: 2,
            redirect_from: Some(2),
            document: 1,
            source: NetSource::Page,
            initiator: Initiator { kind: "script", url: Some("https://h/app.js".into()), line: Some(4), column: Some(9) },
            method: "POST".into(),
            url: "https://h/api?q=1&r=a%20b".into(),
            resource_type: "fetch",
            request_headers: list(&[("Content-Type", "application/json"), ("Cookie", "a=1; b=x=y")]),
            headers_sent: true,
            request_body: Body::Mem(Arc::new(b"{\"n\":1}".to_vec())),
            response: Some(NetReply {
                status: 404,
                status_text: "Not Found".into(),
                headers: list(&[("content-type", "text/plain; charset=utf-8"), ("Set-Cookie", "s=1; Path=/; HttpOnly; Secure"), ("set-cookie", "t=2")]),
            }),
            response_body: Body::Mem(Arc::new("нет".into())),
            started: SystemTime::UNIX_EPOCH + Duration::from_millis(1_700_000_000_123),
            time_ms: Some(12.5),
            timings: NetTimings { send: Some(0.5), wait: Some(10.0), receive: Some(2.0), ..Default::default() },
            from_cache: false,
            protocol: Some("h2".into()),
            remote: Some("[::1]:443".into()),
            encoded_size: Some(40),
            decoded_size: 6,
            state: NetState::Finished,
            frames: 0,
        }
    }

    pub fn frame(opcode: u8, data: &[u8]) -> WsFrame {
        WsFrame { direction: Direction::Receive, time: SystemTime::UNIX_EPOCH, opcode, event: None, data: Body::Mem(Arc::new(data.to_vec())) }
    }

    #[test]
    fn a_request_line_has_the_agreed_fields() {
        let v = request_json(&record(), 1, true);
        assert_eq!((&v["type"], &v["id"], &v["redirectFrom"], &v["session"]), (&json!("request"), &json!(3), &json!(2), &json!(1)));
        assert_eq!(request_json(&NetRecord { document: 8, ..record() }, 1, true)["document"], 8);
        assert_eq!((&v["method"], &v["url"], &v["resourceType"]), (&json!("POST"), &json!("https://h/api?q=1&r=a%20b"), &json!("Fetch")));
        assert_eq!((&v["startedDateTime"], &v["time"]), (&json!("2023-11-14T22:13:20.123Z"), &json!(12.5)));
        assert_eq!(v["initiator"], json!({"type": "script", "url": "https://h/app.js", "line": 4, "column": 9}));
        assert_eq!(v["request"]["postData"], json!({"size": 7, "mimeType": "application/json", "text": "{\"n\":1}"}));
        assert_eq!((&v["response"]["status"], &v["response"]["statusText"]), (&json!(404), &json!("Not Found")));
        assert_eq!(v["response"]["content"], json!({"size": 6, "mimeType": "text/plain; charset=utf-8", "text": "нет"}));
        assert_eq!(v["response"]["headers"].as_array().unwrap().len(), 3, "повторённый заголовок не теряется");
        assert_eq!(v["timings"], json!({"blocked": -1, "dns": -1, "connect": -1, "ssl": -1, "send": 0.5, "wait": 10.0, "receive": 2.0}));
        assert_eq!((&v["encodedSize"], &v["decodedSize"], &v["fromCache"], &v["error"]), (&json!(40), &json!(6), &json!(false), &Value::Null));
        let first = request_json(&NetRecord { redirect_from: None, ..record() }, 1, true);
        assert!(first.as_object().unwrap().contains_key("redirectFrom") && first["redirectFrom"].is_null(), "поле есть всегда");
    }

    #[test]
    fn bodies_are_written_only_when_asked() {
        let v = request_json(&record(), 1, false);
        assert_eq!(v["request"]["postData"], json!({"size": 7, "mimeType": "application/json"}));
        assert_eq!(v["response"]["content"], json!({"size": 6, "mimeType": "text/plain; charset=utf-8"}));
        assert!(frame_json(&record(), 1, false, &frame(1, b"hi"))["data"].is_null());
    }

    #[test]
    fn a_body_says_how_it_was_kept() {
        let b = |b: Body, embed| body_json(&b, Some(9), "m", true, embed);
        assert_eq!(b(Body::Mem(Arc::new(vec![0xff, 0])), false), json!({"size": 2, "mimeType": "m", "text": "/wA=", "encoding": "base64"}));
        assert_eq!(b(Body::Truncated { kept: Arc::new(b"ab".to_vec()), total: 5 }, false), json!({"size": 5, "mimeType": "m", "text": "ab", "truncated": true}));
        assert_eq!(b(Body::None, false), json!({"size": 9, "mimeType": "m", "text": ""}));
        assert_eq!(b(Body::Unread(Unread::Pending), false), json!({"size": 9, "mimeType": "m", "truncated": true}));
        for (why, words) in [(Unread::Evicted, "dropped from the network journal"), (Unread::Spill("no space".into()), "its file was not written: no space")] {
            let v = b(Body::Unread(why.clone()), false);
            assert!(v["truncated"] == true && v["comment"].as_str().unwrap().contains(words), "{v}");
            let e = crate::har::entry_json(&NetRecord { response_body: Body::Unread(why), ..record() }, 1, true, &[]);
            assert_eq!(e["response"]["content"]["comment"], v["comment"]);
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("7");
        std::fs::write(&path, "big").unwrap();
        let file = Body::File { path: path.clone(), len: 3 };
        assert_eq!(b(file.clone(), false), json!({"size": 3, "mimeType": "m", "file": path.to_str().unwrap(), "truncated": false}));
        assert_eq!(b(file, true), json!({"size": 3, "mimeType": "m", "text": "big"}));
        let v = b(Body::File { path: dir.path().join("gone"), len: 3 }, true);
        assert!(v["truncated"] == true && v["comment"].as_str().unwrap().contains("cannot be read"), "{v}");
    }

    #[test]
    fn preflights_and_sockets_have_their_own_type() {
        let kind = |t| request_json(&NetRecord { resource_type: t, ..record() }, 1, false)["resourceType"].clone();
        assert_eq!(["preflight", "websocket", "eventsource", "document"].map(kind), ["Preflight", "WebSocket", "EventSource", "Document"]);
        let size = |t| request_json(&NetRecord { resource_type: t, encoded_size: None, ..record() }, 1, false).get("encodedSize").cloned();
        assert_eq!((size("websocket"), size("fetch")), (Some(json!(0)), None));
    }

    #[test]
    fn a_frame_line_names_its_request() {
        let ws = NetRecord { resource_type: "websocket", ..record() };
        let v = frame_json(&ws, 1, true, &frame(1, b"hi"));
        assert_eq!(v, json!({"type": "websocket", "id": 3, "session": 1, "dir": "receive", "opcode": 1, "data": "hi", "time": "1970-01-01T00:00:00.000Z"}));
        let v = frame_json(&ws, 1, true, &frame(2, &[0xff]));
        assert_eq!((&v["data"], &v["encoding"]), (&json!("/w=="), &json!("base64")));
        assert!(v.get("control").is_none());
        let v = frame_json(&ws, 1, true, &frame(8, b"\x03\xe8bye"));
        assert_eq!((&v["opcode"], &v["control"], &v["code"], &v["reason"]), (&json!(8), &json!("close"), &json!(1000), &json!("bye")));
        // Без тел — только вид кадра.
        let v = frame_json(&ws, 1, false, &frame(8, b"\x03\xe8bye"));
        assert_eq!((&v["control"], v.get("reason")), (&json!("close"), None));
        assert_eq!(frame_json(&ws, 1, true, &frame(9, b""))["control"], "ping");
        let v = frame_json(&NetRecord { resource_type: "eventsource", ..record() }, 1, false, &WsFrame { event: Some("tick".into()), ..frame(1, b"hi") });
        assert_eq!((&v["type"], &v["event"], &v["data"]), (&json!("eventsource"), &json!("tick"), &Value::Null));
    }

    #[test]
    fn a_failed_request_has_its_error() {
        let failed = NetRecord { state: NetState::Cancelled, response: None, ..record() };
        let v = request_json(&failed, 1, false);
        assert_eq!((&v["error"], &v["response"]), (&json!("net::ERR_ABORTED"), &Value::Null));
        assert_eq!(summary_json(&failed)["error"], "net::ERR_ABORTED");
        let v = summary_json(&record());
        assert_eq!((&v["id"], &v["status"], &v["mimeType"], &v["time"]), (&json!(3), &json!(404), &json!("text/plain"), &json!(12.5)));
    }

    #[test]
    fn cut_urls_are_known() {
        let full = format!("data:text/css,{}", "a".repeat(5000));
        let cut = format!("{}…{}", &full[..1024], full.len());
        assert_eq!((cut_url(&cut), cut_url(&full), cut_url("http://h/…9")), (Some(5014), None, None));
        assert!(same_url(&cut, &full) && same_url("http://h/a", "http://h/a#x"));
        assert!(!same_url(&cut, &format!("{full}a")) && !same_url(&cut, &full.replace("css", "xml")) && !same_url("http://h/a", "http://h/b"));
    }

    #[test]
    fn a_console_line_has_its_level_and_time() {
        let at = |ms| SystemTime::UNIX_EPOCH + Duration::from_millis(ms);
        let message = |seq, level, kind| ConsoleMessage {
            seq,
            level,
            kind,
            text: "m".into(),
            object: None,
            time: at(seq),
            context: None,
            stack: Vec::new(),
            console_context: None,
            worker: None,
            source: None,
            url: None,
            request: None,
        };
        let thrown = |after, order| LoggedException {
            text: "Uncaught".into(),
            rejection: false,
            line: 0,
            column: 0,
            url: String::new(),
            time: at(10 * order),
            stack: Vec::new(),
            after,
            order,
            nth: order,
        };
        let got = console_lines(&[message(1, "warn", None), message(2, "log", Some("table")), message(3, "info", None)], &[thrown(1, 1), thrown(3, 2)]);
        let seen: Vec<_> = got.iter().map(|v| (v["level"].as_str().unwrap(), v["time"].as_str().unwrap()[20..23].parse::<u64>().unwrap())).collect();
        assert_eq!(seen, [("warning", 1), ("error", 10), ("table", 2), ("info", 3), ("error", 20)]);
    }

    #[test]
    fn contradictions_are_refused() {
        let o = |a: &[(&str, &str)]| {
            let mut o = Opts::default();
            for (k, v) in a {
                assert!(o.take::<()>(k, &mut || Ok(v.to_string())).unwrap(), "{k}");
            }
            o
        };
        assert!(!Opts::default().take::<()>("--json", &mut || Err(())).unwrap());
        assert!(o(&[("--net-bodies", "")]).check(None, &[]).is_err());
        assert!(o(&[("--net-bodies", ""), ("--har", "a")]).check(None, &[]).is_ok());
        assert!(o(&[("--net-log", "-"), ("--console-log", "-")]).check(None, &[]).is_ok(), "строки различает поле type");
        assert!(o(&[("--har", "-")]).check(None, &[]).unwrap_err().contains("stdout"));
        for same in ["a", "./a", "src/../a"] {
            assert!(o(&[("--net-log", "a"), ("--har", same)]).check(None, &[]).is_err(), "{same}");
            assert!(o(&[("--net-log", "a")]).check(None, &[Path::new(same)]).is_err(), "{same}");
            assert!(o(&[("--net-log", same)]).check(Some(Path::new("a")), &[]).unwrap_err().contains("input"), "{same}");
        }
        assert!(o(&[("--net-log", "a"), ("--har", "src/a")]).check(Some(Path::new("b")), &[Path::new("c")]).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn files_are_for_the_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let old = dir.path().join("old");
        std::fs::write(&old, "before").unwrap();
        std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o644)).unwrap();
        for p in [dir.path().join("new"), old] {
            private_file(&p).unwrap();
            assert_eq!((mode(&p), std::fs::read(&p).unwrap()), (0o600, Vec::new()), "{}", p.display());
        }
        private_dir(&dir.path().join("d/e")).unwrap();
        assert_eq!(mode(&dir.path().join("d/e")), 0o700);
    }

    /// Загрузчик, который узнаёт об отмене с опозданием: `/slow` отдаёт это начало тела сразу, а счёт — через 200 мс после отмены.
    struct Late(&'static [u8]);

    impl untra_page::ResourceLoader for Late {
        fn start(&self, request: untra_page::Request, reply: untra_page::Reply) {
            let slow = request.url.path() == "/slow";
            let head = untra_page::Response {
                status: 200,
                status_text: "OK".into(),
                headers: vec![("content-type".into(), "text/html".into())],
                body: if slow { Vec::new() } else { b"<!DOCTYPE html><script>fetch('/slow')</script>".to_vec() },
                url: request.url.clone(),
                redirects: Vec::new(),
                tainting: untra_page::Tainting::Basic,
                nav: None,
            };
            if !slow {
                return reply.send(Ok(head));
            }
            let (mut sink, part) = (reply.stream(head), self.0);
            std::thread::spawn(move || {
                sink.push(part.to_vec());
                while !sink.is_cancelled() {
                    std::thread::sleep(Duration::from_millis(1));
                }
                std::thread::sleep(Duration::from_millis(200));
                sink.measured(Some(31), -1.0);
            });
        }
    }

    /// Обрезанный журналом `data:` за полный не выдаётся: рядом — полная длина. У целого адреса её нет.
    #[test]
    fn a_cut_address_is_not_given_as_whole() {
        let full = format!("data:text/css,?a=b{}", "a".repeat(3000));
        let cut = format!("{}…{}", &full[..1024], full.len());
        let r = NetRecord { url: cut.clone(), initiator: Initiator { url: Some(cut.clone()), ..Initiator::default() }, ..record() };
        let v = request_json(&r, 1, true);
        assert_eq!((&v["url"], &v["urlSize"], &v["initiator"]["urlSize"]), (&json!(cut), &json!(3018), &json!(3018)));
        assert_eq!(summary_json(&r)["urlSize"], 3018);
        let v = request_json(&record(), 1, true);
        assert!(v.get("urlSize").is_none() && v["initiator"].get("urlSize").is_none(), "{v}");

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h");
        let mut h = crate::har::Har::create(&path).unwrap();
        h.entry(&r, 1, true, &[]).unwrap();
        h.finish(0).unwrap();
        let har: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let q = &har["log"]["entries"][0]["request"];
        assert_eq!((&q["_urlSize"], &q["queryString"]), (&json!(3018), &json!([])));
        assert!(q["comment"].as_str().unwrap().contains("cut: it is 3018 bytes"), "{q}");
    }

    /// Ответы с головой в 2 МиБ и поток из восьми событий по 3 КиБ.
    struct Bulky;

    impl untra_page::ResourceLoader for Bulky {
        fn start(&self, request: untra_page::Request, reply: untra_page::Reply) {
            let (kind, body) = match request.url.path() {
                "/many" => ("text/html", "<!DOCTYPE html><script>for (let i = 0; i < 40; i++) fetch('/big' + i)</script>".to_string()),
                "/events" => ("text/html", "<!DOCTYPE html><script>new EventSource('/stream')</script>".into()),
                "/stream" => ("text/event-stream", format!("data: {}\n\n", "a".repeat(3072)).repeat(8)),
                _ => ("text/plain", String::new()),
            };
            let mut headers = vec![("content-type".to_string(), kind.to_string())];
            if request.url.path().starts_with("/big") {
                headers.push(("x-big".into(), "h".repeat(2 << 20)));
            }
            reply.send(Ok(untra_page::Response {
                status: 200,
                status_text: "OK".into(),
                headers,
                body: body.into_bytes(),
                url: request.url,
                redirects: Vec::new(),
                tainting: untra_page::Tainting::Basic,
                nav: None,
            }));
        }
    }

    /// Стек консоли и кадры ошибок стоят странице времени: берутся, только если консоль кто-то читает.
    #[test]
    fn only_a_read_console_has_its_stack() {
        let dir = tempfile::tempdir().unwrap();
        let file = |n: &str| Some(Out::File(dir.path().join(n)));
        let html = b"<script>function a() { console.log(1); throw new Error('e'); } function b() { a(); } b();</script>";
        let net = Opts { net_log: file("n"), har: Some(dir.path().join("h")), save_page: Some(dir.path().join("p")), ..Default::default() };
        for (opts, json, depth) in [(net, false, (1, 0)), (Opts { console_log: file("c"), ..Default::default() }, false, (3, 3)), (Opts::default(), true, (3, 3))] {
            let (c, _output, _woken) = Capture::open(&opts, json).unwrap();
            let journal = c.session().journal;
            let page = untra_page::Page::load_with(html, untra_page::LoadOptions { net_journal: Some(journal), ..untra_page::LoadOptions::DEFAULT }).unwrap();
            assert_eq!((page.console_log()[0].stack.len(), page.exception_log_after(0)[0].stack.len()), depth, "{json}");
        }
    }

    /// Вытесненное раньше записи не пропадает молча: число запросов — в архиве, сообщений — у их запроса.
    #[test]
    fn what_the_journal_dropped_is_told() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h");
        let (c, mut output, _woken) = Capture::open(&Opts { net_log: Some(Out::File(dir.path().join("n"))), har: Some(path.clone()), bodies: true, ..Default::default() }, false).unwrap();
        let open = |to: &str, limits: BodyLimits| {
            let journal = c.watch(NetJournal::new(BodyCapture::On(limits))).journal;
            let opts = untra_page::LoadOptions { loader: Some(Arc::new(Bulky)), net_journal: Some(journal.clone()), ..untra_page::LoadOptions::DEFAULT };
            let mut page = untra_page::Page::load_url(untra_page::Url::parse(&format!("http://a.test/{to}")).unwrap(), opts).unwrap();
            page.run_until_idle(untra_page::RunLimits { max_time: Duration::from_millis(500), ..Default::default() });
            drop(page);
            journal
        };
        let many = open("many", BodyLimits::default());
        let events = open("events", BodyLimits { max_session: 40_000, ..BodyLimits::default() });
        let stream = events.changes_since(0).1.iter().find(|r| r.resource_type == "eventsource").unwrap().clone();
        let left = events.frames(stream.id, 0).len() as u64;
        assert!(stream.frames == 8 && (1..8).contains(&left), "{left} из {}", stream.frames);
        let kept: Vec<u64> = many.changes_since(0).1.iter().map(|r| r.id).collect();
        let lost = many.dropped().records;
        assert!(lost > 0 && kept.len() as u64 + lost == 42, "документ, 40 fetch и значок: {lost} {kept:?}");

        // Поток записи не успел: первый его проход — уже после страниц.
        assert!(output.turn(&c.shared));
        for i in 0..2 {
            output.write_run(&c.shared, i, true);
        }
        let runs: Vec<_> = output.runs.iter().map(|r| (r.lost_frames, warn_lost(r))).collect();
        assert_eq!(runs, [(0, lost), (8 - left, 0)]);
        c.shared.lock().end = true;
        assert!(!output.turn(&c.shared));
        c.finish(SIGNALLED).unwrap();
        let har: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(har["log"]["comment"].as_str().unwrap().starts_with(&format!("{lost} requests are missing")), "{}", har["log"]["comment"]);
        let stream = har["log"]["entries"].as_array().unwrap().iter().find(|e| e["request"]["url"] == "http://a.test/stream").unwrap();
        assert_eq!(stream["_eventSourceMessages"].as_array().unwrap().len() as u64, left);
        assert!(stream["comment"].as_str().unwrap().starts_with(&format!("{} messages are missing", 8 - left)), "{}", stream["comment"]);
    }

    /// Без `--net-bodies` данных кадра вывод не обещает (тела собираются для `--save-page`): о незаписанном файле говорить не о чем.
    #[test]
    fn a_frame_is_missed_only_where_bodies_are_written() {
        for (bodies, har) in [(false, false), (false, true), (true, false), (true, true)] {
            let dir = tempfile::tempdir().unwrap();
            let path = |n: &str| dir.path().join(n);
            let opts = Opts { net_log: (!har).then(|| Out::File(path("n"))), har: har.then(|| path("h")), save_page: Some(path("p")), bodies, ..Default::default() };
            let (c, mut output, _woken) = Capture::open(&opts, false).unwrap();
            // На месте каталога файл: данные длиннее предела не запишутся.
            std::fs::write(path("none"), b"").unwrap();
            let limits = BodyLimits { max_body: 1024, spill_dir: Some(path("none")), ..BodyLimits::default() };
            let journal = c.watch(NetJournal::new(BodyCapture::On(limits))).journal;
            let opts = untra_page::LoadOptions { loader: Some(Arc::new(Bulky)), net_journal: Some(journal), ..untra_page::LoadOptions::DEFAULT };
            let mut page = untra_page::Page::load_url(untra_page::Url::parse("http://a.test/events").unwrap(), opts).unwrap();
            page.run_until_idle(untra_page::RunLimits { max_time: Duration::from_millis(500), ..Default::default() });
            drop(page);
            assert!(output.turn(&c.shared));
            output.write_run(&c.shared, 0, true);
            assert_eq!(output.runs[0].unsaved.0 >= 8, bodies, "{bodies} {har}: {:?}", output.runs[0].unsaved);
            assert!(bodies || output.runs[0].unsaved.0 == 0, "{har}: {:?}", output.runs[0].unsaved);
        }
    }

    /// Уход страницы закрывает запись раньше, чем загрузчик отдаёт счёт тела: строка ждёт счёта и у потока записи, и у закрытия
    /// сеанса, и у конца сбора.
    #[test]
    fn a_request_cut_by_leaving_waits_for_its_size() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("n");
        let c = Capture::start(&Opts { net_log: Some(Out::File(log.clone())), bodies: true, ..Default::default() }, false).unwrap();
        for last in ["writer", "close", "finish"] {
            let session = c.session();
            let opts = untra_page::LoadOptions { loader: Some(Arc::new(Late(b"part"))), net_journal: Some(session.journal.clone()), ..untra_page::LoadOptions::DEFAULT };
            let mut page = untra_page::Page::load_url(untra_page::Url::parse("http://a.test/").unwrap(), opts).unwrap();
            page.run_until_idle(untra_page::RunLimits { max_time: Duration::from_millis(50), ..Default::default() });
            drop(page);
            match last {
                "writer" => std::thread::sleep(Duration::from_millis(600)),
                "close" => session.close(),
                _ => c.finish(CLOSED).unwrap(),
            }
        }
        let text = std::fs::read_to_string(&log).unwrap();
        let cut: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).filter(|v: &Value| v["url"] == "http://a.test/slow").collect();
        let got: Vec<_> = cut.iter().map(|v| (v["session"].clone(), v["error"].clone(), v["encodedSize"].clone(), v["decodedSize"].clone())).collect();
        assert_eq!(got, [1, 2, 3].map(|n| (json!(n), json!("net::ERR_ABORTED"), json!(31), json!(4))));
    }

    /// Недокачанное тело больше предела памяти: закрыл ли его загрузчик до конца сбора (страница ушла) или нет (страница жива),
    /// файла не остаётся, и в журнале и архиве о теле сказано одно и то же.
    #[test]
    fn a_cut_body_ends_the_same_in_any_order() {
        static PART: [u8; 9 << 20] = [b'b'; 9 << 20];
        let ended = |leaves: bool| {
            let dir = tempfile::tempdir().unwrap();
            let (log, har) = (dir.path().join("n"), dir.path().join("h"));
            let c = Capture::start(&Opts { net_log: Some(Out::File(log.clone())), har: Some(har.clone()), bodies: true, ..Default::default() }, false).unwrap();
            let journal = c.session().journal;
            let until = |what: &str, done: &dyn Fn() -> bool| {
                let end = Instant::now() + Duration::from_secs(60);
                while !done() {
                    assert!(Instant::now() < end, "{what}");
                    std::thread::sleep(Duration::from_millis(1));
                }
            };
            let opts = untra_page::LoadOptions { loader: Some(Arc::new(Late(&PART))), net_journal: Some(journal.clone()), ..untra_page::LoadOptions::DEFAULT };
            let mut page = untra_page::Page::load_url(untra_page::Url::parse("http://a.test/").unwrap(), opts).unwrap();
            page.run_until_idle(untra_page::RunLimits { max_time: Duration::from_millis(50), ..Default::default() });
            let spill = dir.path().join("n.bodies");
            until("файл тела", &|| std::fs::read_dir(&spill).is_ok_and(|mut d| d.next().is_some()));
            let mut page = Some(page);
            if leaves {
                drop(page.take());
                until("загрузчик закрыл запись", &|| journal.changes_since(0).1.iter().any(|r| matches!(r.response_body, Body::File { .. })));
            }
            c.stop(STOP).unwrap();
            drop(page);
            let lines = std::fs::read_to_string(&log).unwrap();
            let line = lines.lines().map(|l| serde_json::from_str::<Value>(l).unwrap()).find(|v| v["url"] == "http://a.test/slow").unwrap();
            let har: Value = serde_json::from_slice(&std::fs::read(&har).unwrap()).unwrap();
            let entry = har["log"]["entries"].as_array().unwrap().iter().find(|e| e["request"]["url"] == "http://a.test/slow").unwrap();
            // Сколько пришло, у живой страницы не сочтено; остальное совпадает.
            let known = |v: &Value| {
                let mut v = v["response"]["content"].clone();
                let fields = v.as_object_mut().unwrap();
                fields.remove("size");
                // Девять мебибайт в сообщении о падении не нужны.
                fields.entry("text").and_modify(|t| *t = json!(t.as_str().map(str::len))).or_insert(Value::Null);
                v
            };
            (line["error"].clone(), known(&line), known(entry), spill.exists())
        };
        let same = (
            json!("net::ERR_ABORTED"),
            json!({"mimeType": "text/html", "text": null, "truncated": true}),
            json!({"mimeType": "text/html", "text": null, "_truncated": true, "comment": "the body is incomplete"}),
            false,
        );
        for leaves in [false, true] {
            assert_eq!(ended(leaves), same, "страница ушла: {leaves}");
        }
    }

    /// Пришедшая часть упавшего ответа остаётся и за целое тело не выдаётся; у дошедшего пометки нет.
    #[test]
    fn a_cut_body_is_not_passed_off_as_whole() {
        let file = || Body::File { path: "/b".into(), len: 3 };
        let text = || Body::Mem(Arc::new(b"ab".to_vec()));
        let content = |state: NetState, body: Body| content_json(&NetRecord { state, response_body: body, ..record() }, &[], true, false);
        let failed = || NetState::Failed("net::ERR_CONTENT_LENGTH_MISMATCH".into());
        assert_eq!(content(failed(), file()), json!({"size": 3, "mimeType": "", "file": "/b", "truncated": true}));
        for state in [failed(), NetState::Cancelled] {
            assert_eq!(content(state, text()), json!({"size": 2, "mimeType": "", "text": "ab", "truncated": true}));
        }
        assert_eq!(content(NetState::Finished, file())["truncated"], false);
        assert_eq!(content(NetState::Finished, text()).get("truncated"), None);
    }

    /// Сокет, закрытый уходом или оборванный, и прочие ответы без тела: обрывать нечего, пометки нет ни в журнале, ни в архиве.
    #[test]
    fn a_response_without_a_body_is_not_cut() {
        let of = |method: &str, status, resource_type, headers: &[(&str, &str)]| {
            let response = Some(NetReply { status, headers: list(headers), ..Default::default() });
            NetRecord { method: method.into(), resource_type, response, decoded_size: 0, ..record() }
        };
        let kinds = [
            of("GET", 101, "websocket", &[]),
            of("GET", 403, "websocket", &[]),
            of("OPTIONS", 200, "preflight", &[]),
            of("HEAD", 200, "fetch", &[]),
            of("GET", 204, "fetch", &[]),
            of("GET", 205, "fetch", &[]),
            of("GET", 304, "fetch", &[]),
            of("GET", 302, "fetch", &[("location", "/loop")]),
            of("GET", 200, "fetch", &[("content-length", "0")]),
        ];
        for r in kinds {
            // Загрузчик запись закрыл или ещё нет.
            for body in [Body::None, Body::Unread(Unread::Pending)] {
                for state in [NetState::Cancelled, NetState::Failed("net::ERR_CONNECTION_RESET".into())] {
                    let r = settled(Arc::new(NetRecord { response_body: body.clone(), state, ..r.clone() }));
                    let empty = json!({"size": 0, "mimeType": "", "text": ""});
                    let status = r.response.as_ref().unwrap().status;
                    assert_eq!(request_json(&r, 1, true)["response"]["content"], empty, "{} {status} {body:?}", r.method);
                    assert_eq!(crate::har::entry_json(&r, 1, true, &[])["response"]["content"], empty, "{} {status} {body:?}", r.method);
                }
            }
        }
        // Обычный ответ, оборванный до первого байта тела.
        let r = NetRecord { response_body: Body::None, decoded_size: 0, state: NetState::Cancelled, ..record() };
        assert_eq!(request_json(&r, 1, true)["response"]["content"]["truncated"], true);
    }

    /// Вывод стоит — очередь ограничена: лишнее сочтено, страница не ждёт. Порядок строк — порядок записей.
    #[test]
    fn a_full_queue_counts_what_it_lost() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("c");
        let (c, mut output, _woken) = Capture::open(&Opts { console_log: Some(Out::File(log.clone())), ..Default::default() }, true).unwrap();
        let session = c.session();
        let text = "a".repeat(1 << 20);
        for n in 0..70 {
            session.console(vec![json!({"n": n, "text": text})], 0);
        }
        let kept = c.shared.lock().console.len() as u64;
        assert!((60..64).contains(&kept), "{kept}");
        assert_eq!(c.shared.lock().lost, 70 - kept);
        let answer = fields(&session);
        assert_eq!((answer["console"].as_array().unwrap().len() as u64, &answer["console_dropped"]), (kept, &json!(70 - kept)), "у --json своя память, но тот же предел");
        assert!(output.turn(&c.shared));
        assert_eq!(c.shared.lock().bytes, 0);
        session.console(vec![json!({"n": 70})], 0);
        c.shared.lock().end = true;
        assert!(!output.turn(&c.shared));
        let got: Vec<u64> = std::fs::read_to_string(&log).unwrap().lines().map(|l| serde_json::from_str::<Value>(l).unwrap()["n"].as_u64().unwrap()).collect();
        assert_eq!(got, (0..kept).chain([70]).collect::<Vec<_>>());
    }

    fn fields(s: &Session) -> Value {
        let mut v = json!({});
        s.json(&mut v);
        v
    }

    /// Ответ `--json` отдан — консоль больше не копится (`--show`), а строки `--console-log` идут дальше. Пропавшее до чтения сочтено
    /// в обоих.
    #[test]
    fn an_answered_session_collects_no_more() {
        for log in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let (c, _output, _woken) = Capture::open(&Opts { console_log: log.then(|| Out::File(dir.path().join("c"))), ..Default::default() }, true).unwrap();
            let session = c.session();
            session.console(vec![json!({"n": 1})], 3);
            let v = fields(&session);
            assert_eq!((&v["console"][0]["n"], &v["console_dropped"]), (&json!(1), &json!(3)));
            session.console(vec![json!({"n": 2})], 5);
            let q = c.shared.lock();
            let kept = &q.json[&session.number];
            assert_eq!((kept.items.len(), kept.bytes, kept.lost), (0, 0, 0), "{log}");
            assert_eq!((q.console.len(), q.lost), if log { (2, 8) } else { (0, 0) });
        }
    }

    /// Запросы, вытесненные до ответа `--json`, названы в нём числом.
    #[test]
    fn json_tells_the_requests_it_lacks() {
        let c = Capture::start(&Opts::default(), true).unwrap();
        let session = c.session();
        let opts = untra_page::LoadOptions { loader: Some(Arc::new(Bulky)), net_journal: Some(session.journal.clone()), ..untra_page::LoadOptions::DEFAULT };
        let mut page = untra_page::Page::load_url(untra_page::Url::parse("http://a.test/many").unwrap(), opts).unwrap();
        page.run_until_idle(untra_page::RunLimits { max_time: Duration::from_millis(500), ..Default::default() });
        drop(page);
        let v = fields(&session);
        let (kept, lost) = (v["requests"].as_array().unwrap().len() as u64, v["requests_dropped"].as_u64().unwrap_or(0));
        assert!(lost > 0 && lost == session.journal.dropped().records && kept + lost == 42, "{kept} и {lost}");
    }

    /// Строка называет только то, что есть: файл, вытесненный раньше записи, — потеря с причиной, названный вытеснению не достаётся.
    #[test]
    fn a_named_body_file_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let (c, _output, _woken) = Capture::open(&Opts { net_log: Some(Out::File(dir.path().join("n"))), bodies: true, ..Default::default() }, false).unwrap();
        let journal = c.session().journal;
        let path = dir.path().join("7");
        let r = Arc::new(NetRecord { response_body: Body::File { path: path.clone(), len: 3 }, ..record() });
        let gone = c.shared.claimed(&journal, r.clone());
        assert_eq!((&gone.response_body, &gone.request_body), (&Body::Unread(Unread::Evicted), &r.request_body));
        assert!(locked(&c.shared.named).is_empty());
        std::fs::write(&path, "big").unwrap();
        assert!(Arc::ptr_eq(&c.shared.claimed(&journal, r.clone()), &r));
        assert!(locked(&c.shared.named).contains(&path));
        let mut run = Run::new(1, journal);
        for b in [&gone.response_body, &r.response_body, &Body::Unread(Unread::Spill("no space".into())), &Body::Unread(Unread::Spill("later".into()))] {
            run.count_body(b);
        }
        assert_eq!((run.lost_bodies, run.unsaved), (1, (2, Some("no space".to_string()))));
    }

    /// `--json` без файлов: счёта отменённых загрузок не ждут ни закрытие сеанса, ни конец, а поля на месте.
    #[test]
    fn fields_alone_wait_for_nothing() {
        let c = Capture::start(&Opts::default(), true).unwrap();
        for last in ["close", "finish"] {
            let session = c.session();
            let opts = untra_page::LoadOptions { loader: Some(Arc::new(Late(b"part"))), net_journal: Some(session.journal.clone()), ..untra_page::LoadOptions::DEFAULT };
            let mut page = untra_page::Page::load_url(untra_page::Url::parse("http://a.test/").unwrap(), opts).unwrap();
            page.run_until_idle(untra_page::RunLimits { max_time: Duration::from_millis(50), ..Default::default() });
            session.console(vec![json!({"text": last})], 0);
            drop(page);
            let v = fields(&session);
            assert!(v["requests"].as_array().unwrap().iter().any(|r| r["url"] == "http://a.test/slow"), "{v}");
            assert_eq!(v["console"], json!([{"text": last, "session": session.number}]));
            assert!(v.get("requests_dropped").is_none() && v.get("console_dropped").is_none(), "{v}");
            let journal = session.journal.clone();
            match last {
                "close" => session.close(),
                _ => c.finish(CLOSED).unwrap(),
            }
            assert!(journal.changes_since(0).1.iter().any(|r| uncounted(r)), "{last} ждал загрузчика");
        }
    }

    /// Пустой каталог больших тел не остаётся, архив целый и без единого запроса.
    #[test]
    fn an_empty_capture_leaves_whole_files() {
        let dir = tempfile::tempdir().unwrap();
        let o = Opts { net_log: Some(Out::File(dir.path().join("n"))), bodies: true, har: Some(dir.path().join("h")), ..Default::default() };
        let c = Capture::start(&o, false).unwrap();
        assert!(dir.path().join("n.bodies").is_dir() && !dir.path().join("h").exists());
        let _session = c.session();
        c.finish(SIGNALLED).unwrap();
        c.finish(SIGNALLED).unwrap();
        let har: Value = serde_json::from_slice(&std::fs::read(dir.path().join("h")).unwrap()).unwrap();
        assert_eq!(har["log"]["entries"], json!([]));
        let mut names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(names, ["h", "n"]);
    }
}
