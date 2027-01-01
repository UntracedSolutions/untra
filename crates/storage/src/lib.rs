//! untra-storage: хранилища сессии на диске у брокера (ADR 008, ADR 070). Движок диска не имеет:
//! он видит бэкенд только через трейт `untra_web::StorageBackend`.
//!
//! `DiskBackend` — `localStorage`: `<session>/local_storage/`, файл на источник, сброс через
//! [`COMMIT_DELAY`] после первого изменения, по `flush` и при закрытии.
//!
//! `IdbDiskBackend` — IndexedDB: `<session>/indexed_db/`, журнал транзакций на базу (ADR 073).
#![forbid(unsafe_code)]

use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use untra_web::{OriginMap, StorageBackend};

mod idb;

pub use idb::IdbDiskBackend;

/// `kCommitDefaultDelaySecs` `StorageAreaImpl`: задержка группового сброса на диск.
pub const COMMIT_DELAY: Duration = Duration::from_secs(5);

const MAGIC: &[u8; 8] = b"UNTRALS1";
const DIR: &str = "local_storage";
const LOCK: &str = "LOCK";

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
struct DiskState {
    origins: HashMap<String, OriginMap>,
    dirty: BTreeSet<String>,
    /// Время первого несброшенного изменения.
    since: Option<Instant>,
    stop: bool,
}

struct Shared {
    /// `None` — каталог занят другим брокером: только память.
    dir: Option<PathBuf>,
    state: Mutex<DiskState>,
    wake: Condvar,
    /// Запись файлов по очереди: снимок, взятый позже, ложится на диск позже.
    io: Mutex<()>,
}

/// Бэкенд `localStorage` на диске сессии: `<session>/local_storage/`, файл на источник (формат —
/// ADR 070 п. 6), сброс через `COMMIT_DELAY` после первого изменения, по `flush` и при закрытии.
pub struct DiskBackend {
    shared: Arc<Shared>,
    writer: Option<JoinHandle<()>>,
    _lock: Option<File>,
}

fn fnv64(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// FNV-1a 64 источника: имя файла.
fn file_name(origin: &str) -> String {
    format!("{:016x}.ls", fnv64(origin.as_bytes()))
}

/// Каталог хранилища (с родителями, 0700).
fn make_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

fn put_bytes(out: &mut Vec<u8>, b: &[u8]) {
    out.extend((b.len() as u32).to_le_bytes());
    out.extend(b);
}

fn serialize(origin: &str, m: &OriginMap) -> Vec<u8> {
    let entries = m.iter();
    let mut out = Vec::with_capacity(m.used() + 16 + origin.len() + entries.len() * 8);
    out.extend(MAGIC);
    put_bytes(&mut out, origin.as_bytes());
    out.extend((entries.len() as u32).to_le_bytes());
    for (k, v) in entries {
        put_bytes(&mut out, k);
        put_bytes(&mut out, v);
    }
    out
}

/// Разбор файла; порча, лишние байты или чужой источник — `None`.
fn parse(data: &[u8], origin: &str) -> Option<Vec<(Vec<u8>, Vec<u8>)>> {
    let mut rest = data.strip_prefix(MAGIC.as_slice())?;
    let u32_le = |rest: &mut &[u8]| -> Option<usize> {
        let (n, tail) = rest.split_first_chunk::<4>()?;
        *rest = tail;
        Some(u32::from_le_bytes(*n) as usize)
    };
    let bytes = |rest: &mut &[u8], n: usize| -> Option<Vec<u8>> {
        let (b, tail) = rest.split_at_checked(n)?;
        *rest = tail;
        Some(b.to_vec())
    };
    let n = u32_le(&mut rest)?;
    if bytes(&mut rest, n)? != origin.as_bytes() {
        return None;
    }
    let count = u32_le(&mut rest)?;
    let mut entries = Vec::new();
    for _ in 0..count {
        let kn = u32_le(&mut rest)?;
        let k = bytes(&mut rest, kn)?;
        let vn = u32_le(&mut rest)?;
        entries.push((k, bytes(&mut rest, vn)?));
    }
    rest.is_empty().then_some(entries)
}

/// Атомарная замена: временный файл (0600), `sync_all`, `rename`; пустой источник — удаление.
/// Запись каталога (`rename`, удаление) закрепляет [`sync_dir`].
fn write_file(dir: &Path, origin: &str, data: Option<&[u8]>) -> io::Result<()> {
    let path = dir.join(file_name(origin));
    let Some(data) = data else {
        return match fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    };
    let tmp = path.with_extension("ls.tmp");
    let mut opts = OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut f = opts.open(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    fs::rename(&tmp, &path)
}

/// `fsync` каталога: без него `rename` после сбоя питания может не пережить перезагрузку.
fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

impl Shared {
    fn origin<'a>(&self, st: &'a mut DiskState, origin: &str) -> &'a mut OriginMap {
        st.origins.entry(origin.to_owned()).or_insert_with(|| {
            let data = self.dir.as_ref().and_then(|d| fs::read(d.join(file_name(origin))).ok());
            OriginMap::from_entries(data.and_then(|d| parse(&d, origin)).unwrap_or_default())
        })
    }

    fn touch(&self, st: &mut DiskState, origin: &str) {
        if self.dir.is_none() {
            return;
        }
        st.dirty.insert(origin.to_owned());
        if st.since.is_none() {
            st.since = Some(Instant::now());
            self.wake.notify_all();
        }
    }

    /// Вернуть источники в грязные (ошибка записи): повтор через `COMMIT_DELAY`.
    fn redirty(&self, origins: impl IntoIterator<Item = String>) {
        let mut st = lock(&self.state);
        st.dirty.extend(origins);
        st.since.get_or_insert_with(Instant::now);
    }

    /// Снимок грязных источников, запись, `fsync` каталога; при ошибке источник остаётся грязным.
    fn commit(&self) -> io::Result<()> {
        let Some(dir) = &self.dir else { return Ok(()) };
        let _io = lock(&self.io);
        let jobs: Vec<(String, Option<Vec<u8>>)> = {
            let mut st = lock(&self.state);
            st.since = None;
            let dirty = std::mem::take(&mut st.dirty);
            dirty
                .into_iter()
                .map(|o| {
                    let data = st.origins.get(&o).filter(|m| !m.is_empty()).map(|m| serialize(&o, m));
                    (o, data)
                })
                .collect()
        };
        if jobs.is_empty() {
            return Ok(());
        }
        let mut result = Ok(());
        let mut written = Vec::with_capacity(jobs.len());
        for (origin, data) in jobs {
            match write_file(dir, &origin, data.as_deref()) {
                Ok(()) => written.push(origin),
                Err(e) => {
                    self.redirty([origin]);
                    result = Err(e);
                }
            }
        }
        if !written.is_empty()
            && let Err(e) = sync_dir(dir)
        {
            self.redirty(written);
            result = Err(e);
        }
        result
    }

    fn run_writer(&self) {
        let mut st = lock(&self.state);
        while !st.stop {
            match st.since {
                None => st = self.wake.wait(st).unwrap_or_else(PoisonError::into_inner),
                Some(t) => {
                    let now = Instant::now();
                    if now >= t + COMMIT_DELAY {
                        drop(st);
                        // Ошибка оставляет источник грязным: повтор через `COMMIT_DELAY`.
                        let _ = self.commit();
                        st = lock(&self.state);
                    } else {
                        st = self.wake.wait_timeout(st, t + COMMIT_DELAY - now).unwrap_or_else(PoisonError::into_inner).0;
                    }
                }
            }
        }
    }
}

impl DiskBackend {
    /// Открыть хранилище сессии `session_dir` (каталог `local_storage` создаётся, 0700).
    /// Каталог занят другим брокером (`LOCK`) — бэкенд работает в памяти, файлы не трогает.
    pub fn open(session_dir: &Path) -> io::Result<Self> {
        let dir = session_dir.join(DIR);
        make_dir(&dir)?;
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(dir.join(LOCK))?;
        let lock_file = match file.try_lock() {
            Ok(()) => Some(file),
            Err(fs::TryLockError::WouldBlock) => None,
            Err(fs::TryLockError::Error(e)) => return Err(e),
        };
        let shared = Arc::new(Shared {
            dir: lock_file.as_ref().map(|_| dir),
            state: Mutex::new(DiskState::default()),
            wake: Condvar::new(),
            io: Mutex::new(()),
        });
        let writer = match lock_file {
            Some(_) => {
                let s = shared.clone();
                Some(std::thread::Builder::new().name("untra-local-storage".into()).spawn(move || s.run_writer())?)
            }
            None => None,
        };
        Ok(Self { shared, writer, _lock: lock_file })
    }

    /// `false` — каталог занят другим брокером, записи только в памяти.
    pub fn persistent(&self) -> bool {
        self.shared.dir.is_some()
    }
}

impl StorageBackend for DiskBackend {
    fn get_all(&self, origin: &str) -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut st = lock(&self.shared.state);
        self.shared.origin(&mut st, origin).entries()
    }
    fn put(&self, origin: &str, key: Vec<u8>, value: Vec<u8>) -> bool {
        let mut st = lock(&self.shared.state);
        let accepted = self.shared.origin(&mut st, origin).put(key, value);
        if accepted {
            self.shared.touch(&mut st, origin);
        }
        accepted
    }
    fn delete(&self, origin: &str, key: &[u8]) {
        let mut st = lock(&self.shared.state);
        if self.shared.origin(&mut st, origin).delete(key) {
            self.shared.touch(&mut st, origin);
        }
    }
    fn delete_all(&self, origin: &str) {
        let mut st = lock(&self.shared.state);
        let m = self.shared.origin(&mut st, origin);
        if !m.is_empty() {
            *m = OriginMap::default();
            self.shared.touch(&mut st, origin);
        }
    }
    fn flush(&self) -> io::Result<()> {
        self.shared.commit()
    }
}

impl Drop for DiskBackend {
    fn drop(&mut self) {
        lock(&self.shared.state).stop = true;
        self.shared.wake.notify_all();
        if let Some(w) = self.writer.take() {
            let _ = w.join();
        }
        // Закрытие брокера: ошибку сообщить некому, несброшенное теряется, как при сбое диска.
        let _ = self.shared.commit();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Временный каталог тестов (`tempfile` вне белого списка уровня, `harness/tiers.toml`).
    pub(crate) struct TestDir(PathBuf);

    impl TestDir {
        pub(crate) fn new() -> Self {
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let p = std::env::temp_dir().join(format!("untra-storage-{}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        pub(crate) fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const O: &str = "https://a.test";

    /// Строка Latin-1 в формате `kLocalStorageDetectFormat`: байт `1` и символы.
    fn latin1(s: &str) -> Vec<u8> {
        std::iter::once(1).chain(s.bytes()).collect()
    }

    #[test]
    fn disk_groups_writes_until_flush_and_is_atomic() {
        let dir = TestDir::new();
        let b = DiskBackend::open(dir.path()).unwrap();
        assert!(b.persistent());
        let file = dir.path().join(DIR).join(file_name(O));
        assert!(b.put(O, latin1("k"), latin1("v")));
        assert!(!file.exists(), "запись копится до сброса");
        b.flush().unwrap();
        assert!(file.exists());
        assert!(!file.with_extension("ls.tmp").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(fs::metadata(dir.path().join(DIR)).unwrap().permissions().mode() & 0o777, 0o700);
        }
        b.delete_all(O);
        b.flush().unwrap();
        assert!(!file.exists(), "пустой источник — файла нет");
    }

    #[test]
    fn disk_reopen_reads_back_and_rejects_corrupt_or_foreign() {
        let dir = TestDir::new();
        {
            let b = DiskBackend::open(dir.path()).unwrap();
            b.put(O, latin1("k"), latin1("v"));
            b.put("https://b.test", latin1("x"), latin1("y"));
        }
        let b = DiskBackend::open(dir.path()).unwrap();
        assert_eq!(b.get_all(O), [(latin1("k"), latin1("v"))]);
        drop(b);
        let files = dir.path().join(DIR);
        // Файл другого источника под именем `O` — чужой, читается пустым.
        fs::copy(files.join(file_name("https://b.test")), files.join(file_name(O))).unwrap();
        assert!(DiskBackend::open(dir.path()).unwrap().get_all(O).is_empty());
        // Обрезанный файл — пустой.
        let data = fs::read(files.join(file_name("https://b.test"))).unwrap();
        fs::write(files.join(file_name("https://b.test")), &data[..data.len() - 1]).unwrap();
        assert!(DiskBackend::open(dir.path()).unwrap().get_all("https://b.test").is_empty());
    }

    #[test]
    fn busy_session_dir_stays_in_memory() {
        let dir = TestDir::new();
        let first = DiskBackend::open(dir.path()).unwrap();
        first.put(O, latin1("k"), latin1("v"));
        first.flush().unwrap();
        let second = DiskBackend::open(dir.path()).unwrap();
        assert!(!second.persistent());
        assert!(second.get_all(O).is_empty(), "чужие файлы не читаются");
        second.put(O, latin1("z"), latin1("w"));
        drop(second);
        drop(first);
        let b = DiskBackend::open(dir.path()).unwrap();
        assert_eq!(b.get_all(O), [(latin1("k"), latin1("v"))]);
    }

    /// Защитный предел брокера действует и на диске: отказ — `false` для отката в движке.
    #[test]
    fn disk_put_over_limit_is_rejected() {
        let dir = TestDir::new();
        let b = DiskBackend::open(dir.path()).unwrap();
        let limit = untra_web::QUOTA + untra_web::OVER_QUOTA_ALLOWANCE;
        assert!(b.put(O, latin1("a"), vec![1; limit - 2]));
        assert!(!b.put(O, latin1("b"), vec![]));
        b.flush().unwrap();
        drop(b);
        assert_eq!(DiskBackend::open(dir.path()).unwrap().get_all(O).len(), 1);
    }
}
