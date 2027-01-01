//! IndexedDB на диске сессии (ADR 073): `<session>/indexed_db/<источник>/<база>.idb`. Файл базы —
//! журнал кадров: заголовок (источник, имя), затем кадр на зафиксированную транзакцию (длина,
//! FNV-1a 64, изменения `untra_web::idb::Change`). Недописанный или испорченный хвост при
//! загрузке отбрасывается — транзакция либо целиком в файле, либо её нет. Разросшийся журнал
//! сжимается в снимок (один кадр образа) с атомарной заменой файла.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use untra_web::idb::{Change, DbImage, IdbBackend, MemoryIdbBackend};

use crate::{fnv64, lock, make_dir, sync_dir};

const MAGIC: &[u8; 8] = b"UNTRAID1";
const DIR: &str = "indexed_db";
const LOCK: &str = "LOCK";
/// Журнал сжимается, когда кадры после снимка больше снимка и этого порога.
const COMPACT_MIN: u64 = 1 << 20;

struct DbFile {
    /// Файл базы: `<FNV имени>.idb`, при совпадении хеша с чужим файлом — `<FNV имени>-<n>.idb`.
    path: PathBuf,
    image: DbImage,
    /// Длина целой части файла (после неё — ничего или испорченный хвост).
    len: u64,
    /// Длина снимка в начале журнала.
    base: u64,
    /// Запись не удалась и хвост не срезан: следующая фиксация переписывает файл целиком.
    broken: bool,
}

#[derive(Default)]
struct State {
    origins: HashMap<String, BTreeMap<String, DbFile>>,
    /// Файлы, дописанные без сброса на носитель (`relaxed`), и каталоги с новыми записями.
    unsynced: BTreeSet<PathBuf>,
    /// Файлы удалённых баз, которые не удалось стереть: удаление повторяется при `flush`.
    /// `Some((источник, имя))` — файл не удалось и обнулить, он воскресил бы базу после
    /// перезапуска: новая база с тем же именем не создаётся, пока он на месте.
    doomed: BTreeMap<PathBuf, Option<(String, String)>>,
}

/// Бэкенд IndexedDB на диске сессии. Каталог занят другим брокером (`LOCK`) — работает в памяти.
pub struct IdbDiskBackend {
    /// `None` — только память.
    dir: Option<PathBuf>,
    state: Mutex<State>,
    memory: MemoryIdbBackend,
    _lock: Option<File>,
}

fn origin_dir(root: &Path, origin: &str) -> PathBuf {
    root.join(format!("{:016x}", fnv64(origin.as_bytes())))
}

/// Предел суффиксов при совпадении хешей имён (подобрать столько коллизий FNV — не случайность).
const MAX_SUFFIX: u32 = 1 << 16;

/// Свободный файл для новой базы: имя файла — FNV имени базы; занятое файлом другой базы (в том
/// числе чужого источника с тем же хешем) или ждущим удаления — следующий суффикс. Существующий
/// файл никогда не перезаписывается чужой базой.
fn new_db_path(dir: &Path, name: &str, files: &BTreeMap<String, DbFile>, doomed: &BTreeMap<PathBuf, Option<(String, String)>>) -> io::Result<PathBuf> {
    let h = fnv64(name.as_bytes());
    for n in 0..MAX_SUFFIX {
        let path = dir.join(if n == 0 { format!("{h:016x}.idb") } else { format!("{h:016x}-{n}.idb") });
        if files.values().any(|f| f.path == path) || doomed.contains_key(&path) {
            continue;
        }
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(path),
            Err(e) => return Err(e),
            Ok(_) => continue,
        }
    }
    Err(io::Error::other("IndexedDB: no free database file name"))
}

fn put_bytes(out: &mut Vec<u8>, b: &[u8]) {
    out.extend((b.len() as u32).to_le_bytes());
    out.extend(b);
}

fn take_bytes(b: &[u8]) -> Option<(&[u8], &[u8])> {
    let (n, rest) = b.split_first_chunk::<4>()?;
    rest.split_at_checked(u32::from_le_bytes(*n) as usize)
}

fn header(origin: &str, name: &str) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    put_bytes(&mut out, origin.as_bytes());
    put_bytes(&mut out, name.as_bytes());
    out
}

/// Кадр: длина полезной части, её FNV-1a 64, число изменений и изменения.
fn frame(changes: &[Change]) -> Vec<u8> {
    let mut body = (changes.len() as u32).to_le_bytes().to_vec();
    for c in changes {
        c.encode_into(&mut body);
    }
    let mut out = Vec::with_capacity(body.len() + 12);
    out.extend((body.len() as u32).to_le_bytes());
    out.extend(fnv64(&body).to_le_bytes());
    out.extend(body);
    out
}

/// Разбор файла: образ, длина целой части, длина первого кадра (снимка). Чужой заголовок — `None`.
fn parse(data: &[u8], origin: &str, name: &str) -> Option<(DbImage, u64, u64)> {
    let rest = data.strip_prefix(MAGIC.as_slice())?;
    let (o, rest) = take_bytes(rest)?;
    let (n, mut rest) = take_bytes(rest)?;
    if o != origin.as_bytes() || n != name.as_bytes() {
        return None;
    }
    let mut image = DbImage::new(name);
    let mut base = 0;
    let mut len = (data.len() - rest.len()) as u64;
    while let Some(changes) = parse_frame(&mut rest) {
        for c in &changes {
            image.apply(c);
        }
        let end = (data.len() - rest.len()) as u64;
        if base == 0 {
            base = end;
        }
        len = end;
    }
    Some((image, len, base))
}

fn parse_frame(rest: &mut &[u8]) -> Option<Vec<Change>> {
    let (n, tail) = rest.split_first_chunk::<4>()?;
    let (sum, tail) = tail.split_first_chunk::<8>()?;
    let (body, tail) = tail.split_at_checked(u32::from_le_bytes(*n) as usize)?;
    if fnv64(body) != u64::from_le_bytes(*sum) {
        return None;
    }
    let (count, mut b) = body.split_first_chunk::<4>()?;
    let mut changes = Vec::new();
    for _ in 0..u32::from_le_bytes(*count) {
        let (c, r) = Change::decode(b)?;
        changes.push(c);
        b = r;
    }
    if !b.is_empty() {
        return None;
    }
    *rest = tail;
    Some(changes)
}

/// Атомарная запись файла целиком: временный (0600), `sync_all`, `rename`.
fn replace_file(path: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("idb.tmp");
    let mut opts = OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut f = opts.open(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    fs::rename(&tmp, path)
}

impl IdbDiskBackend {
    /// Открыть хранилище сессии `session_dir` (каталог `indexed_db` создаётся, 0700).
    pub fn open(session_dir: &Path) -> io::Result<Self> {
        let dir = session_dir.join(DIR);
        make_dir(&dir)?;
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(dir.join(LOCK))?;
        let lock_file = match file.try_lock() {
            Ok(()) => Some(file),
            Err(fs::TryLockError::WouldBlock) => None,
            Err(fs::TryLockError::Error(e)) => return Err(e),
        };
        Ok(Self { dir: lock_file.as_ref().map(|_| dir), state: Mutex::new(State::default()), memory: MemoryIdbBackend::new(), _lock: lock_file })
    }

    /// `false` — каталог занят другим брокером, базы только в памяти.
    pub fn persistent(&self) -> bool {
        self.dir.is_some()
    }

    fn load_origin<'a>(root: &Path, st: &'a mut State, origin: &str) -> &'a mut BTreeMap<String, DbFile> {
        st.origins.entry(origin.to_owned()).or_insert_with(|| {
            let mut dbs = BTreeMap::new();
            let Ok(entries) = fs::read_dir(origin_dir(root, origin)) else { return dbs };
            for e in entries.flatten() {
                let path = e.path();
                if path.extension().is_none_or(|x| x != "idb") {
                    continue;
                }
                let Ok(data) = fs::read(&path) else { continue };
                // Источник и имя базы — из заголовка (имя файла — лишь хеш, возможно с суффиксом);
                // файл чужого источника с тем же хешем каталога пропускается.
                let Some(name) = header_name(&data) else { continue };
                if let Some((image, len, base)) = parse(&data, origin, &name) {
                    dbs.insert(name, DbFile { path, image, len, base, broken: false });
                }
            }
            dbs
        })
    }

    fn commit_disk(&self, root: &Path, origin: &str, db: &str, changes: &[Change], strict: bool) -> io::Result<()> {
        let mut st = lock(&self.state);
        Self::load_origin(root, &mut st, origin);
        let st = &mut *st;
        let files = st.origins.get_mut(origin).expect("загружен");
        let dir = origin_dir(root, origin);
        let (rewrite, mut image, path) = match files.get(db) {
            Some(f) => (f.broken || f.len - f.base > COMPACT_MIN.max(f.base), f.image.clone(), f.path.clone()),
            None => {
                // Файл прежней базы с этим именем ещё не стёрт: новая база иначе воскресила бы
                // старую после перезапуска (две базы с одним именем).
                let stale: Vec<PathBuf> =
                    st.doomed.iter().filter(|(_, d)| d.as_ref().is_some_and(|(o, n)| o == origin && n == db)).map(|(p, _)| p.clone()).collect();
                for p in stale {
                    remove_db_file(&p)?;
                    st.doomed.remove(&p);
                }
                (true, DbImage::new(db), new_db_path(&dir, db, files, &st.doomed)?)
            }
        };
        for c in changes {
            image.apply(c);
        }
        if rewrite {
            let created = !dir.exists();
            make_dir(&dir)?;
            let mut data = header(origin, db);
            data.extend(frame(&image.to_changes()));
            replace_file(&path, &data)?;
            if strict {
                if created {
                    sync_dir(root)?;
                }
                sync_dir(&dir)?;
            } else {
                if created {
                    st.unsynced.insert(root.to_owned());
                }
                st.unsynced.insert(dir);
            }
            let len = data.len() as u64;
            files.insert(db.to_owned(), DbFile { path, image, len, base: len, broken: false });
            return Ok(());
        }
        let f = files.get_mut(db).expect("есть");
        let data = frame(changes);
        let res = (|| {
            let mut file = OpenOptions::new().write(true).open(&path)?;
            file.set_len(f.len)?;
            file.seek(SeekFrom::Start(f.len))?;
            file.write_all(&data)?;
            if strict { file.sync_data() } else { Ok(()) }
        })();
        match res {
            Ok(()) => {
                f.len += data.len() as u64;
                f.image = image;
                if !strict {
                    st.unsynced.insert(path);
                }
                Ok(())
            }
            Err(e) => {
                // Хвост срежется при следующей записи (`set_len`); файл не открылся — переписать.
                f.broken = OpenOptions::new().write(true).open(&path).and_then(|x| x.set_len(f.len)).is_err();
                Err(e)
            }
        }
    }
}

/// Удалить файл базы; уже удалённый — не ошибка.
fn remove_db_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Имя базы из заголовка файла.
fn header_name(data: &[u8]) -> Option<String> {
    let rest = data.strip_prefix(MAGIC.as_slice())?;
    let (_, rest) = take_bytes(rest)?;
    let (n, _) = take_bytes(rest)?;
    String::from_utf8(n.to_vec()).ok()
}

impl IdbBackend for IdbDiskBackend {
    fn load(&self, origin: &str) -> Vec<DbImage> {
        let Some(root) = &self.dir else { return self.memory.load(origin) };
        let mut st = lock(&self.state);
        Self::load_origin(root, &mut st, origin).values().map(|f| f.image.clone()).collect()
    }

    fn commit(&self, origin: &str, db: &str, changes: &[Change], strict: bool) -> io::Result<()> {
        match &self.dir {
            Some(root) => self.commit_disk(root, origin, db, changes, strict),
            None => self.memory.commit(origin, db, changes, strict),
        }
    }

    fn delete_database(&self, origin: &str, name: &str) {
        let Some(root) = &self.dir else { return self.memory.delete_database(origin, name) };
        let mut st = lock(&self.state);
        let Some(f) = Self::load_origin(root, &mut st, origin).remove(name) else { return };
        st.unsynced.remove(&f.path);
        // Ошибку удаления странице не сообщить (`deleteDatabase` у Chrome успешен и при сбое
        // диска): файл обнуляется (без заголовка загрузка его пропускает) и помечается, удаление
        // повторяется при `flush` и перед новой базой с тем же именем.
        if remove_db_file(&f.path).is_err() {
            let emptied = OpenOptions::new().write(true).open(&f.path).and_then(|x| {
                x.set_len(0)?;
                x.sync_all()
            });
            st.doomed.insert(f.path, emptied.is_err().then(|| (origin.to_owned(), name.to_owned())));
        }
        st.unsynced.insert(origin_dir(root, origin));
    }

    fn flush(&self) -> io::Result<()> {
        let removed = {
            let mut st = lock(&self.state);
            let mut res = Ok(());
            let doomed: Vec<PathBuf> = st.doomed.keys().cloned().collect();
            for p in doomed {
                match remove_db_file(&p) {
                    Ok(()) => {
                        st.doomed.remove(&p);
                        if let Some(dir) = p.parent() {
                            st.unsynced.insert(dir.to_owned());
                        }
                    }
                    Err(e) => res = res.and(Err(e)),
                }
            }
            res
        };
        let pending = std::mem::take(&mut lock(&self.state).unsynced);
        let res = pending.iter().try_for_each(|p| match File::open(p) {
            _ if p.is_dir() => sync_dir(p),
            Ok(f) => f.sync_all(),
            // Файл удалён после записи: сбрасывать нечего.
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        });
        if res.is_err() {
            lock(&self.state).unsynced.extend(pending);
        }
        removed.and(res)
    }
}

impl Drop for IdbDiskBackend {
    fn drop(&mut self) {
        // Закрытие брокера: ошибку сообщить некому.
        let _ = self.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::TestDir;
    use untra_web::idb::{IdbKey, KeyPath, Record};

    const O: &str = "https://a.test";

    fn put(key: f64, value: Vec<u8>) -> Change {
        Change::Put { store: 1, key: IdbKey::Number(key), record: Record { value, index_keys: vec![] } }
    }

    fn create() -> Vec<Change> {
        vec![Change::Version(1), Change::CreateStore { id: 1, name: "s".into(), key_path: KeyPath::None, auto_increment: false }]
    }

    /// Файл базы без суффикса: `<FNV источника>/<FNV имени>.idb`.
    fn first_path(dir: &TestDir, name: &str) -> PathBuf {
        origin_dir(&dir.path().join(DIR), O).join(format!("{:016x}.idb", fnv64(name.as_bytes())))
    }

    fn records_of(b: &IdbDiskBackend, name: &str) -> Vec<(IdbKey, Vec<u8>)> {
        let img = b.load(O).into_iter().find(|i| i.name == name).unwrap();
        img.stores[&1].records.iter().map(|(k, r)| (k.clone(), r.value.clone())).collect()
    }

    fn records(b: &IdbDiskBackend) -> Vec<(IdbKey, Vec<u8>)> {
        let imgs = b.load(O);
        imgs[0].stores[&1].records.iter().map(|(k, r)| (k.clone(), r.value.clone())).collect()
    }

    #[test]
    fn journal_survives_reopen_and_torn_tail() {
        let dir = TestDir::new();
        {
            let b = IdbDiskBackend::open(dir.path()).unwrap();
            assert!(b.persistent());
            assert!(!IdbDiskBackend::open(dir.path()).unwrap().persistent());
            b.commit(O, "db", &create(), false).unwrap();
            b.commit(O, "db", &[put(1.0, vec![1])], true).unwrap();
            b.commit(O, "other", &create(), false).unwrap();
        }
        let path = first_path(&dir, "db");
        // Недописанный кадр (сбой посреди записи) отбрасывается.
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(&frame(&[put(2.0, vec![2])])[..9]).unwrap();
        drop(f);
        {
            let b = IdbDiskBackend::open(dir.path()).unwrap();
            assert_eq!(records(&b), vec![(IdbKey::Number(1.0), vec![1])]);
            let mut names: Vec<String> = b.load(O).into_iter().map(|i| i.name).collect();
            names.sort();
            assert_eq!(names, ["db", "other"]);
            b.commit(O, "db", &[put(3.0, vec![3])], false).unwrap();
            b.delete_database(O, "other");
        }
        let b = IdbDiskBackend::open(dir.path()).unwrap();
        assert_eq!(records(&b), vec![(IdbKey::Number(1.0), vec![1]), (IdbKey::Number(3.0), vec![3])]);
        assert_eq!(b.load(O).len(), 1);
        assert!(b.load("https://b.test").is_empty());
    }

    #[test]
    fn journal_compacts_into_snapshot() {
        let dir = TestDir::new();
        let path = first_path(&dir, "db");
        {
            let b = IdbDiskBackend::open(dir.path()).unwrap();
            b.commit(O, "db", &create(), true).unwrap();
            for i in 0..6u8 {
                b.commit(O, "db", &[put(1.0, vec![i; 400_000])], false).unwrap();
            }
            b.flush().unwrap();
        }
        assert!(fs::metadata(&path).unwrap().len() < 1_300_000);
        let b = IdbDiskBackend::open(dir.path()).unwrap();
        assert_eq!(records(&b), vec![(IdbKey::Number(1.0), vec![5; 400_000])]);
    }

    #[test]
    fn hash_collision_never_overwrites_another_file() {
        let dir = TestDir::new();
        let odir = origin_dir(&dir.path().join(DIR), O);
        let h = fnv64(b"b");
        let a = [header(O, "a"), frame(&[create(), vec![put(1.0, vec![1])]].concat())].concat();
        let foreign = [header("https://x.test", "b"), frame(&create())].concat();
        {
            let b = IdbDiskBackend::open(dir.path()).unwrap();
            // Подобранная коллизия: база «a» лежит в файле с хешем имени «b», следующий суффикс
            // занят базой чужого источника с тем же хешем каталога.
            make_dir(&odir).unwrap();
            fs::write(odir.join(format!("{h:016x}.idb")), &a).unwrap();
            fs::write(odir.join(format!("{h:016x}-1.idb")), &foreign).unwrap();
            assert_eq!(b.load(O).into_iter().map(|i| i.name).collect::<Vec<_>>(), ["a"]);
            b.commit(O, "b", &create(), true).unwrap();
            b.commit(O, "b", &[put(2.0, vec![2])], false).unwrap();
        }
        assert_eq!(fs::read(odir.join(format!("{h:016x}.idb"))).unwrap(), a);
        assert_eq!(fs::read(odir.join(format!("{h:016x}-1.idb"))).unwrap(), foreign);
        assert!(odir.join(format!("{h:016x}-2.idb")).exists());
        let b = IdbDiskBackend::open(dir.path()).unwrap();
        let mut names: Vec<String> = b.load(O).into_iter().map(|i| i.name).collect();
        names.sort();
        assert_eq!(names, ["a", "b"]);
        assert_eq!(records_of(&b, "a"), vec![(IdbKey::Number(1.0), vec![1])]);
        assert_eq!(records_of(&b, "b"), vec![(IdbKey::Number(2.0), vec![2])]);
    }

    #[test]
    fn failed_delete_is_retried_and_blocks_recreation() {
        let dir = TestDir::new();
        let path = first_path(&dir, "db");
        {
            let b = IdbDiskBackend::open(dir.path()).unwrap();
            b.commit(O, "db", &create(), true).unwrap();
            b.commit(O, "db", &[put(1.0, vec![1])], true).unwrap();
            // Сбой удаления и обнуления: на месте файла — непустой каталог (отказ и для root).
            let saved = path.with_extension("saved");
            fs::rename(&path, &saved).unwrap();
            make_dir(&path).unwrap();
            fs::write(path.join("x"), b"").unwrap();
            b.delete_database(O, "db");
            assert!(b.load(O).is_empty());
            assert!(b.flush().is_err());
            // Новая база с тем же именем не создаётся, пока старый файл не стёрт.
            assert!(b.commit(O, "db", &create(), true).is_err());
            // Файл прежней базы снова на месте: повтор удаления при `flush` его стирает.
            fs::remove_dir_all(&path).unwrap();
            fs::rename(&saved, &path).unwrap();
            b.flush().unwrap();
            assert!(!path.exists());
        }
        let b = IdbDiskBackend::open(dir.path()).unwrap();
        assert!(b.load(O).is_empty());
        b.commit(O, "db", &create(), true).unwrap();
        assert!(path.exists());
    }
}
