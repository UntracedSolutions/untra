//! Сбор для агента: запросы с телами, консоль с местом и стеком.
//!
//! Журнал запросов сессии ведёт бэкенд; здесь — вид записей для инструментов. Консоль страниц держит
//! книга сессии ([`Book`]). Номера везде с 1, растут до конца сессии и навигацией не сбрасываются. Чего источник не сообщил, запись называет сама ([`Body::NotCollected`]).

use std::collections::{BTreeMap, VecDeque};
use std::fs::{File, Metadata};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::session::Evaluated;

/// Записей консоли в книге сессии: сверх предела старейшие забываются.
pub const BOOK_ENTRIES: usize = 5000;

/// Отказ бэкенда без сбора: что сделать, чтобы он был.
pub const NO_CAPTURE: &str = "is not collected by this page backend: start the server with --engine thread";

/// Тело запроса, ответа или кадра.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    /// Тела не было.
    None,
    /// Ещё идёт.
    Pending,
    /// Тело было или могло быть, но его нет; текст — почему.
    NotCollected(String),
    /// Байты после распаковки.
    Bytes(Arc<Vec<u8>>),
    /// Лежит в файле целиком.
    File { path: PathBuf, len: u64 },
    /// Сохранено только начало.
    Truncated { kept: Arc<Vec<u8>>, total: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequestState {
    Pending,
    Finished,
    Cancelled,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
}

/// Чем начат запрос: вид (`parser`, `script`…) и место, с 1.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Initiator {
    pub kind: String,
    pub url: Option<String>,
    pub line: Option<u32>,
    pub column: Option<u32>,
}

/// Запрос журнала сессии; шаг перенаправления — отдельная запись. `None` — не собрано.
#[derive(Clone, Debug, PartialEq)]
pub struct NetRequest {
    /// С 1, растёт до конца сессии.
    pub id: u64,
    pub redirect_from: Option<u64>,
    /// `page`, `frame N`, `worker N`.
    pub source: String,
    /// Номер вложенного кадра или воркера: оба `None` — запись бэкенда без журнала сессии.
    pub frame: Option<u64>,
    pub worker: Option<u64>,
    pub initiator: Initiator,
    pub method: String,
    pub url: String,
    pub resource_type: String,
    pub request_headers: Vec<(String, String)>,
    /// Заголовки запроса — как ушли; `false` — только те, что задал автор.
    pub headers_sent: bool,
    pub request_body: Body,
    pub response: Option<Reply>,
    pub response_body: Body,
    /// Микросекунды от эпохи Unix.
    pub started_us: u64,
    pub time_ms: Option<f64>,
    /// Этапы, мс: имя HAR и длительность.
    pub timings: Vec<(&'static str, Option<f64>)>,
    pub from_cache: bool,
    pub protocol: Option<String>,
    pub remote: Option<String>,
    pub encoded_size: Option<u64>,
    pub decoded_size: u64,
    pub state: RequestState,
    /// Число кадров WebSocket или событий EventSource.
    pub frames: u64,
}

/// Кадр WebSocket или событие EventSource.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SocketFrame {
    pub index: u64,
    pub sent: bool,
    pub opcode: u8,
    /// Имя события EventSource (без имени — `message`); у WebSocket — `None`.
    pub event: Option<String>,
    pub time_us: u64,
    pub data: Body,
}

/// Кадр стека; строка и столбец с 1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub function: String,
    pub url: String,
    pub line: u32,
    pub column: u32,
}

/// Запись консоли. Место — верхний кадр; `None` — у сообщения его нет.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleItem {
    pub id: u64,
    pub tab: u32,
    pub document: u64,
    /// `console`, `exception`, `unhandledrejection`, `browser` (сообщение самого браузера).
    pub kind: &'static str,
    /// Важность: `log`, `info`, `warn`, `error`, `debug`.
    pub level: &'static str,
    /// Вид вызова `console.*` из CDP (`warning`, `count`, `endGroup`…): он и есть `level` записи в ответе.
    pub method: Option<&'static str>,
    pub text: String,
    /// Строка 0 — известен только адрес.
    pub at: Option<Frame>,
    pub stack: Vec<Frame>,
    /// Микросекунды от эпохи Unix; `None` — страница времени не сообщила.
    pub time_us: Option<u64>,
    /// Сколько записей перед этой пропало: страница стёрла или вытеснила их раньше чтения.
    pub missed: u64,
}

/// Какие запросы нужны.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestScope {
    /// Запросы документа, открытого в текущей вкладке.
    Document,
    /// Всей сессии, новые и изменившиеся после отметки [`Requests::mark`].
    Since(u64),
}

/// Ответ [`CapturePage::requests`], записи — по номерам.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Requests {
    pub list: Vec<NetRequest>,
    /// Отметка для следующего [`RequestScope::Since`].
    pub mark: u64,
    /// Сколько запросов (документа или сессии) журнал уже вытеснил.
    pub dropped: u64,
    /// Запросы сессии после открытия документа, которых нет в `list`: других вкладок и прежних документов.
    pub others: u64,
}

fn no_world() -> Result<Evaluated, String> {
    Err("isolated worlds are not supported by this page backend".into())
}

fn no_capture<T>(what: &str) -> Result<T, String> {
    Err(format!("{what} {NO_CAPTURE}"))
}

/// Сбор у страницы. Первая половина методов — страницы вкладки, вторая — владельца вкладок, у которого
/// книга сессии; умолчания — «не ведётся».
pub trait CapturePage {
    /// Идентичность открытого документа; `Ok(None)` — бэкенд сбора не ведёт, нет страницы — ошибка.
    fn capture_document(&mut self) -> Result<Option<u64>, String> {
        Ok(None)
    }
    /// Номера в журнале сессии у запросов открытого документа (первые звенья цепочек) и сколько его запросов в
    /// журнале нет; `Ok(None)` — журнала сессии нет.
    fn document_requests(&mut self) -> Result<Option<(Vec<u64>, u64)>, String> {
        Ok(None)
    }
    /// Новые записи консоли и ошибки страниц вкладки по порядку, ушедших — тоже; номер и вкладку ставит книга.
    fn take_console(&mut self) -> Vec<ConsoleItem> {
        Vec::new()
    }
    /// Выражение агента в его изолированном мире: DOM страницы общий, глобальные имена свои, странице мир не виден.
    fn evaluate_isolated(&mut self, _expression: &str, _await_promise: bool) -> Result<Evaluated, String> {
        no_world()
    }
    /// Собственное чтение страницы сервером, в отдельном от агента мире: испорченные агентом функции ответа не меняют.
    fn read_page(&mut self, _expression: &str) -> Result<Evaluated, String> {
        no_world()
    }
    /// Скрипт агента в каждом новом документе (и кадре) до скриптов страницы, `isolated` — в мире
    /// [`CapturePage::evaluate_isolated`]; итог — номер. Открытого документа не касается.
    fn add_init_script(&mut self, _source: &str, _isolated: bool) -> Result<u64, String> {
        Err("persistent scripts are not supported by this page backend".into())
    }
    /// Снять скрипт `id`; `false` — такого нет.
    fn remove_init_script(&mut self, _id: u64) -> Result<bool, String> {
        Ok(false)
    }
    /// Вкладки, не подтвердившие постановку или снятие скрипта `id`: номер вкладки и состояние (`busy`, `no page`,
    /// `no answer`, `crashed`, `refused: <причина>`); `no page` и `crashed` — только при постановке. Зовётся сразу
    /// после успеха этих двух методов.
    fn script_unconfirmed(&mut self, _id: u64) -> Vec<(u32, String)> {
        Vec::new()
    }

    /// Запросы по порядку номеров; `Ok(None)` — журнала с номерами и телами нет.
    fn requests(&mut self, _scope: RequestScope) -> Result<Option<Requests>, String> {
        Ok(None)
    }
    /// Запрос по номеру, любой вкладки и любого документа сессии, и его кадры.
    fn request(&mut self, _id: u64) -> Result<(NetRequest, Vec<SocketFrame>), String> {
        no_capture("the request log with bodies")
    }
    /// Консоль открытого документа, с `since` — вкладки с номером больше, и счёт пропавших записей; `Ok(None)` — сбора нет.
    fn console_items(&mut self, _since: Option<u64>) -> Result<Option<(Vec<ConsoleItem>, u64)>, String> {
        Ok(None)
    }
}

/// Полная длина адреса, который журнал хранит обрезанным: длинный `data:` — начало, `…` и число байт
/// (`untra_page::NetRecord::url`); `None` — адрес целый.
pub fn cut_url(url: &str) -> Option<u64> {
    url.strip_prefix("data:")?.rsplit_once('…')?.1.parse().ok()
}

/// Адрес записи журнала (`logged`, бывает обрезан) — это `url`; фрагмент не считается.
pub fn same_url(logged: &str, url: &str) -> bool {
    let whole = |u: &str| u.split('#').next().unwrap_or_default().to_string();
    match (cut_url(logged), logged.rsplit_once('…')) {
        (Some(n), Some((start, _))) => url.len() as u64 == n && url.starts_with(start),
        _ => whole(logged) == whole(url),
    }
}

/// Адрес подходит под шаблон: с `*` — адрес целиком (`*` — любой отрезок), без неё — подстрока.
pub fn url_matches(pattern: &str, url: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or("");
    let rest: Vec<&str> = parts.collect();
    let Some((last, middle)) = rest.split_last() else { return url.contains(pattern) };
    let Some(mut left) = url.strip_prefix(first) else { return false };
    for m in middle {
        let Some(at) = left.find(m) else { return false };
        left = &left[at + m.len()..];
    }
    left.ends_with(last)
}

/// Консоль сессии: записи всех вкладок и документов с номерами.
#[derive(Default)]
pub struct Book {
    console: VecDeque<ConsoleItem>,
    last_message: u64,
    /// Забытое книгой по вкладке и документу: последний номер и счёт.
    gone: BTreeMap<(u32, u64), (u64, u64)>,
}

impl Book {
    pub fn note(&mut self, mut m: ConsoleItem) {
        // Пропавшие тоже занимают номера: по отметке `since` видно, сколько их после неё.
        self.last_message += m.missed + 1;
        m.id = self.last_message;
        self.console.push_back(m);
        if self.console.len() > BOOK_ENTRIES
            && let Some(old) = self.console.pop_front()
        {
            let gone = self.gone.entry((old.tab, old.document)).or_default();
            *gone = (old.id, gone.1 + old.missed + 1);
        }
    }

    /// Консоль документа `document` вкладки `tab` и сколько её записей пропало; с `since` — всей вкладки, номера больше.
    /// Отметка среди забытого, когда писали и другие вкладки, даёт счёт с избытком, но не с недостатком.
    pub fn console(&self, tab: u32, document: Option<u64>, since: Option<u64>) -> (Vec<ConsoleItem>, u64) {
        let wanted = |t: u32, d: u64, id: u64| t == tab && since.map_or(Some(d) == document, |s| id > s);
        let after = |id: u64, count: u64| count.min(id - since.unwrap_or(0).min(id));
        let all: Vec<ConsoleItem> = self.console.iter().filter(|m| wanted(m.tab, m.document, m.id)).cloned().collect();
        let missed: u64 = all.iter().map(|m| after(m.id - 1, m.missed)).sum();
        let gone: u64 = self.gone.iter().filter(|((t, d), (id, _))| wanted(*t, *d, *id)).map(|(_, (id, n))| after(*id, *n)).sum();
        (all, missed + gone)
    }
}

/// Каталог сессии для тел и ответов, не поместившихся в текст: свой у процесса, на unix 0700; с концом сессии удаляется.
/// Процесс, убитый без завершения, убрать его не может: остаток убирает следующий новый каталог. Живого хозяина
/// выдаёт замок ОС на файле [`LOCK`] — он снимается с гибелью процесса, а номера процессов повторяются.
pub struct SpillDir {
    path: PathBuf,
    lock: Mutex<Option<File>>,
}

/// Начало имени каталога; дальше номер процесса и время создания: имя не повторяется.
const PREFIX: &str = "untra-mcp-";
/// Файл замка в каталоге. Непустой — хозяин замок уже взял; пустой — каталог только создан.
const LOCK: &str = ".lock";

impl SpillDir {
    pub fn new() -> Result<SpillDir, String> {
        SpillDir::under(&std::env::temp_dir())
    }

    fn under(temp: &Path) -> Result<SpillDir, String> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let mut dir = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut dir, 0o700);
        let path = loop {
            let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
            let path = temp.join(format!("{PREFIX}{}-{}", std::process::id(), now + u128::from(NEXT.fetch_add(1, Ordering::Relaxed))));
            match dir.create(&path) {
                Ok(()) => break path,
                // Имя занято: чужое не берём.
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(format!("cannot create {}: {e}", path.display())),
            }
        };
        // Файловая система без замков: каталог работает, но его остаток никто не тронет.
        let lock = Mutex::new(hold(&path).ok());
        sweep(temp, &path);
        Ok(SpillDir { path, lock })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Удаляет каталог сейчас: процесс завершается сигналом, до `Drop` не дойдёт.
    pub fn remove(&self) {
        clear(&self.path, self.lock.lock().unwrap_or_else(PoisonError::into_inner).take());
    }
}

impl Drop for SpillDir {
    fn drop(&mut self) {
        self.remove();
    }
}

/// Берёт замок нового каталога; отметка в файле — только под замком.
fn hold(dir: &Path) -> std::io::Result<File> {
    let mut f = File::options().write(true).create_new(true).open(dir.join(LOCK))?;
    f.lock()?;
    f.write_all(b"1")?;
    Ok(f)
}

/// Убирает из `temp` каталоги погибших процессов. Непонятное остаётся: чужое имя, ссылка, другой владелец, нет файла
/// замка, замок занят или ещё не взят.
fn sweep(temp: &Path, own: &Path) {
    let (Ok(mine), Ok(all)) = (own.symlink_metadata(), std::fs::read_dir(temp)) else { return };
    for e in all.flatten() {
        let path = e.path();
        if path == own || !e.file_name().to_str().is_some_and(is_spill_name) {
            continue;
        }
        if path.symlink_metadata().is_ok_and(|m| m.is_dir() && same_owner(&m, &mine))
            && let Some(lock) = abandoned(&path)
        {
            clear(&path, Some(lock));
        }
    }
}

fn is_spill_name(name: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    name.strip_prefix(PREFIX).and_then(|n| n.split_once('-')).is_some_and(|(pid, at)| digits(pid) && digits(at))
}

#[cfg(unix)]
fn same_owner(a: &Metadata, b: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.uid() == b.uid()
}

/// Временный каталог Windows — у каждого пользователя свой.
#[cfg(not(unix))]
fn same_owner(_: &Metadata, _: &Metadata) -> bool {
    true
}

/// Замок каталога, хозяин которого его взял и погиб.
fn abandoned(dir: &Path) -> Option<File> {
    let path = dir.join(LOCK);
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let f = File::options().read(true).write(true).open(&path).ok()?;
    f.try_lock().ok()?;
    (f.metadata().ok()?.len() > 0).then_some(f)
}

/// Удаляет содержимое под замком, последними — файл замка и сам каталог: прерванное доделает следующий.
fn clear(dir: &Path, lock: Option<File>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if lock.is_some() && e.file_name() == LOCK {
            continue;
        }
        let path = e.path();
        let _ = if e.file_type().is_ok_and(|t| t.is_dir()) { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path) };
    }
    drop(lock);
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_patterns() {
        for (pattern, hit) in [("a.test", true), ("*/api/*", true), ("https://*.json", false), ("*.json?q=1", true), ("http://*", false), ("*", true), ("*q=2", false)] {
            assert_eq!(url_matches(pattern, "https://a.test/api/x.json?q=1"), hit, "{pattern}");
        }
        // Отрезки не перекрываются.
        assert!(!url_matches("*aba*aba", "xaba"));
    }

    fn line(tab: u32, document: u64, text: &str) -> ConsoleItem {
        ConsoleItem { id: 0, tab, document, kind: "console", level: "log", method: Some("log"), text: text.into(), at: None, stack: Vec::new(), time_us: None, missed: 0 }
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
    fn console_ids_grow_across_documents() {
        let mut b = Book::default();
        for m in [line(0, 7, "a"), line(1, 9, "other tab"), line(0, 7, "b"), line(0, 8, "c")] {
            b.note(m);
        }
        let ids = |d, since| b.console(0, d, since).0.iter().map(|m| m.id).collect::<Vec<_>>();
        assert_eq!(ids(Some(7), None), [1, 3]);
        assert_eq!(ids(Some(8), None), [4]);
        assert_eq!(ids(Some(8), Some(1)), [3, 4]);
        assert_eq!(ids(None, None), [0u64; 0]);
        for _ in 0..BOOK_ENTRIES {
            b.note(line(0, 8, "x"));
        }
        assert_eq!(b.console(0, None, Some(0)).0.len(), BOOK_ENTRIES);
        assert_eq!(b.console(0, None, Some(0)).0.last().unwrap().id, BOOK_ENTRIES as u64 + 4);
    }

    /// Забытое книгой и пропавшее у страницы — в счёте, но только своей вкладки, своего документа и после отметки.
    #[test]
    fn the_book_counts_what_is_lost() {
        let mut b = Book::default();
        let lost = |b: &Book, d, since| b.console(0, d, since).1;
        b.note(line(0, 7, "a"));
        assert_eq!(lost(&b, Some(7), None), 0);
        b.note(ConsoleItem { missed: 500, ..line(0, 7, "b") });
        assert_eq!(b.console(0, Some(7), None).0.last().unwrap().id, 502);
        assert_eq!((lost(&b, Some(7), None), lost(&b, None, Some(1)), lost(&b, None, Some(401)), lost(&b, None, Some(502))), (500, 500, 100, 0));
        for _ in 0..BOOK_ENTRIES {
            b.note(line(1, 9, "other tab"));
        }
        // Забыты обе записи и пропавшее между ними.
        assert_eq!((b.console(0, Some(7), None), lost(&b, Some(8), None), b.console(1, Some(9), None).1), ((Vec::new(), 502), 0, 0));
        b.note(line(0, 8, "c"));
        assert_eq!((lost(&b, Some(8), None), lost(&b, None, Some(0)), lost(&b, None, Some(502)), b.console(1, None, Some(0)).1), (0, 502, 0, 1));
    }

    #[test]
    fn spill_dirs_are_own_and_removed() {
        let (a, b) = (SpillDir::new().unwrap(), SpillDir::new().unwrap());
        assert_ne!(a.path(), b.path());
        let path = a.path().to_path_buf();
        std::fs::write(path.join("x"), "y").unwrap();
        drop(a);
        assert!(!path.exists() && b.path().is_dir());
    }

    /// Каталог `name` в `root`: файл тела и, если дан, файл замка с содержимым `lock`.
    fn leftover(root: &Path, name: &str, lock: Option<&str>) -> PathBuf {
        let dir = root.join(name);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("net-1-response.body"), "secret").unwrap();
        if let Some(l) = lock {
            std::fs::write(dir.join(LOCK), l).unwrap();
        }
        dir
    }

    /// Остаток погибшего убран; живой сосед, ещё не запертый, чужой и непонятный каталоги целы.
    #[test]
    fn leftovers_of_dead_processes_are_removed() {
        let root = SpillDir::new().unwrap();
        let root = root.path();
        let live = SpillDir::under(root).unwrap();
        std::fs::write(live.path().join("x"), "y").unwrap();
        let dead = leftover(root, "untra-mcp-1-2", Some("1"));
        let kept = [
            leftover(root, "untra-mcp-1-3", Some("")),
            leftover(root, "untra-mcp-1-4", None),
            leftover(root, "untra-mcp-1", Some("1")),
            leftover(root, "untra-mcp-1-x", Some("1")),
            leftover(root, "other-1-2", Some("1")),
        ];
        let next = SpillDir::under(root).unwrap();
        assert!(!dead.exists() && next.path().is_dir());
        assert!(live.path().join("x").is_file(), "каталог живого соседа");
        for k in &kept {
            assert!(k.join("net-1-response.body").is_file(), "{}", k.display());
        }
        #[cfg(unix)]
        {
            let link = root.join("untra-mcp-1-5");
            std::os::unix::fs::symlink(&kept[4], &link).unwrap();
            drop(SpillDir::under(root).unwrap());
            assert!(link.symlink_metadata().is_ok() && kept[4].join("net-1-response.body").is_file(), "по ссылке не ходим");
        }
    }
}
