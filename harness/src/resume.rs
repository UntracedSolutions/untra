//! Продолжение `./x ratchet` после обрыва (решение №119 п. 5): только при заданном
//! `UNTRA_RATCHET_RESUME=<файл журнала>`. После каждого зелёного шага в журнал дописывается строка
//! `ключ \t шаг \t ГГГГ-ММ-ДД ЧЧ:ММ:СС \t секунды \t артефакт \t ok` (append + fsync); красный
//! шаг не пишется. Журнал на весь прогон под `flock`; если ключ к концу прогона сменился, а шаги
//! пропускались, итог красный. Шаг пропускается только при полном совпадении ключа: дерево HEAD, бинарники untra-harness и
//! untra, версия rustc, переменные `UNTRA_*`, `CARGO_*`, `RUST*` (кроме числа потоков и самого
//! пути журнала), список шрифтов `UNTRA_FONTS_DIR`, настройки Cargo выше корня и в `CARGO_HOME`,
//! версии cargo-nextest и cargo-deny. На дереве с правками (кроме `perf/*.json` и `perf/*.txt`)
//! журнал не читается и не пишется. perf и size читают базы из `perf/` и в журнал не входят.

use std::cell::RefCell;
use std::ffi::OsString;
use std::fs::{File, TryLockError};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};

use crate::{Out, root, target_dir, untra_bin};

const VAR: &str = "UNTRA_RATCHET_RESUME";
/// Не входят в ключ: число потоков и сам путь журнала.
const IGNORED: &[&str] = &[VAR, "CARGO_BUILD_JOBS", "RUST_TEST_THREADS"];
/// Шаги, читающие рабочий `perf/`, которого нет в ключе: выполняются всегда.
const NOT_RESUMED: &[&str] = &["perf", "size"];
/// Конец целой записи: у оборванной строки его нет.
const END: &str = "ok";

/// Составляющие ключа.
#[derive(Clone)]
struct Parts {
    tree: String,
    harness: String,
    untra: String,
    rustc: String,
    env: Vec<(OsString, OsString)>,
    fonts: String,
    cargo: String,
    nextest: String,
    deny: String,
}

impl Parts {
    fn key(&self) -> String {
        let mut h = Sha256::new();
        // длина перед каждым полем: соседние значения не склеиваются
        let mut put = |b: &[u8]| {
            h.update((b.len() as u64).to_le_bytes());
            h.update(b);
        };
        for s in [
            &self.tree, &self.harness, &self.untra, &self.rustc, &self.fonts, &self.cargo, &self.nextest,
            &self.deny,
        ] {
            put(s.as_bytes());
        }
        for (k, v) in &self.env {
            put(k.as_encoded_bytes());
            put(v.as_encoded_bytes());
        }
        hex(h)
    }
}

fn hex(h: Sha256) -> String {
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn key_env(vars: impl Iterator<Item = (OsString, OsString)>) -> Vec<(OsString, OsString)> {
    let mut v: Vec<_> = vars
        .filter(|(k, _)| {
            let k = k.to_string_lossy();
            ["UNTRA_", "CARGO_", "RUST"].iter().any(|p| k.starts_with(p)) && !IGNORED.contains(&&*k)
        })
        .collect();
    v.sort();
    v
}

fn stdout_of(cmd: &mut Command) -> Result<String, String> {
    let o = cmd.output().map_err(|e| format!("{cmd:?}: {e}"))?;
    if !o.status.success() {
        return Err(format!("{cmd:?}: код {:?}", o.status.code()));
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// Хеш дерева HEAD; ошибка, если в рабочем дереве есть правки, кроме баз и отчётов `perf/`.
fn clean_tree(dir: &Path) -> Result<String, String> {
    let git = |args: &[&str]| stdout_of(Command::new("git").arg("-C").arg(dir).args(args));
    let dirty = git(&["status", "--porcelain", "--untracked-files=normal", "--", ".", ":(exclude,glob)perf/*.json", ":(exclude,glob)perf/*.txt"])?;
    if !dirty.is_empty() {
        return Err("дерево с правками".into());
    }
    git(&["rev-parse", "HEAD^{tree}"])
}

fn file_hash(path: &Path) -> Result<String, String> {
    let err = |e: std::io::Error| format!("{}: {e}", path.display());
    let mut f = std::fs::File::open(path).map_err(err)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        match f.read(&mut buf).map_err(err)? {
            0 => return Ok(hex(h)),
            n => h.update(&buf[..n]),
        }
    }
}

/// «путь, размер, mtime» файла.
fn stamp(path: &Path) -> std::io::Result<String> {
    let m = std::fs::metadata(path)?;
    let t = m.modified()?.duration_since(UNIX_EPOCH).unwrap_or_default();
    Ok(format!("{}|{}|{}", path.display(), m.len(), t.as_nanos()))
}

/// Хеш списка файлов каталога шрифтов (имя, размер, mtime), с подкаталогами.
fn fonts_hash(dir: &Path) -> Result<String, String> {
    fn walk(dir: &Path, out: &mut Vec<String>) -> std::io::Result<()> {
        for e in std::fs::read_dir(dir)? {
            let p = e?.path();
            if p.is_dir() {
                walk(&p, out)?;
            } else {
                out.push(stamp(&p)?);
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    walk(dir, &mut files).map_err(|e| format!("шрифты {}: {e}", dir.display()))?;
    files.sort();
    let mut h = Sha256::new();
    h.update(files.join("\n"));
    Ok(hex(h))
}

/// Настройки Cargo вне репозитория (те же места, что у `tiers::outer_cargo_configs`): пути и текст.
fn cargo_configs(root: &Path, home: Option<&Path>) -> Result<String, String> {
    let dirs = root.ancestors().skip(1).map(|a| a.join(".cargo")).chain(home.map(Path::to_path_buf));
    let mut all = String::new();
    for d in dirs {
        for f in ["config.toml", "config"] {
            let p = d.join(f);
            if p.exists() {
                let text = std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
                all += &format!("{}\0{}\0{}\0", p.display(), text.len(), String::from_utf8_lossy(&text));
            }
        }
    }
    Ok(all)
}

fn current_key() -> Result<String, String> {
    let tree = clean_tree(&root())?;
    let exe = std::env::current_exe().map_err(|e| format!("путь к себе: {e}"))?;
    let fonts = match std::env::var_os("UNTRA_FONTS_DIR").filter(|v| !v.is_empty()) {
        Some(d) if Path::new(&d).is_dir() => fonts_hash(Path::new(&d))?,
        _ => String::new(),
    };
    let home = std::env::var_os("CARGO_HOME").map(PathBuf::from);
    let nextest = std::env::var("UNTRA_NEXTEST").unwrap_or_else(|_| crate::NEXTEST.into());
    let deny = home.clone().unwrap_or_default().join("bin/cargo-deny");
    // нет инструмента — его ворота красные; в ключ идёт причина
    let version = |c: &mut Command| stdout_of(c).unwrap_or_else(|e| e);
    Ok(Parts {
        cargo: cargo_configs(&root(), home.as_deref())?,
        nextest: version(Command::new(nextest).args(["nextest", "--version"])),
        deny: version(Command::new(deny).arg("--version")),
        tree,
        harness: file_hash(&exe)?,
        untra: file_hash(&untra_bin())?,
        rustc: stdout_of(Command::new("rustc").current_dir(root()).arg("-vV"))?,
        env: key_env(std::env::vars_os()),
        fonts,
    }
    .key())
}

/// Артефакт шага, нужный после ratchet: `tests` собирает тестовый бинарник cli, его запускает
/// печать linux в поезде. `None` — артефакта нет; `-` — шагу он не нужен.
fn artifact(step: &str) -> Option<String> {
    if step != "tests" {
        return Some("-".into());
    }
    cli_test_binary(&target_dir().join("debug/deps")).and_then(|p| file_hash(&p).ok())
}

/// Самый свежий `it-*` с тестом `cdp_print` (так же ищет печать поезда).
fn cli_test_binary(deps: &Path) -> Option<PathBuf> {
    let mut found: Vec<_> = std::fs::read_dir(deps)
        .ok()?
        .filter_map(Result::ok)
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.starts_with("it-") && !n.ends_with(".d")
        })
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    found.sort();
    found.into_iter().rev().map(|(_, p)| p).find(|p| {
        stdout_of(Command::new(p).arg("--list"))
            .is_ok_and(|s| s.lines().any(|l| l.starts_with("cdp_print")))
    })
}

struct Active {
    path: PathBuf,
    /// Открыт на дозапись и заблокирован до конца прогона.
    file: File,
    key: String,
    key_now: Box<dyn Fn() -> Result<String, String>>,
    artifact: fn(&str) -> Option<String>,
    skipped: RefCell<Vec<String>>,
}

// Снять явно: копия дескриптора в ещё не сделавшем exec дочернем процессе держала бы замок.
impl Drop for Active {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// Журнал прогона; без `UNTRA_RATCHET_RESUME` ничего не делает.
#[derive(Default)]
pub struct Journal(Option<Active>);

/// Открыть журнал и занять его; новый файл переживает обрыв питания только вместе с записью в каталоге.
fn lock(path: &Path) -> Result<File, String> {
    let err = |e: std::io::Error| format!("{}: {e}", path.display());
    let file = File::options().create(true).append(true).open(path).map_err(err)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            return Err(format!("{}: занят другим прогоном ratchet", path.display()));
        }
        Err(TryLockError::Error(e)) => return Err(err(e)),
    }
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    File::open(dir).and_then(|d| d.sync_all()).map_err(err)?;
    Ok(file)
}

/// `ГГГГ-ММ-ДД ЧЧ:ММ:СС`; записи другого формата не совпадают.
fn full_time(at: &str) -> bool {
    at.len() == 19
        && at.bytes().zip("0000-00-00 00:00:00".bytes()).all(|(c, m)| if m == b'0' { c.is_ascii_digit() } else { c == m })
}

impl Journal {
    /// Ошибка — журнал задан, но открыть или занять его нельзя: прогон красный.
    pub fn from_env(out: &mut Out) -> Result<Journal, String> {
        match std::env::var_os(VAR).filter(|v| !v.is_empty()) {
            Some(p) => Journal::open(out, PathBuf::from(p), Box::new(current_key), artifact),
            None => Ok(Journal::default()),
        }
    }

    fn open(
        out: &mut Out,
        path: PathBuf,
        key_now: Box<dyn Fn() -> Result<String, String>>,
        artifact: fn(&str) -> Option<String>,
    ) -> Result<Journal, String> {
        match key_now() {
            Ok(key) => {
                let file = lock(&path)?;
                Ok(Journal(Some(Active { path, file, key, key_now, artifact, skipped: RefCell::default() })))
            }
            Err(e) => {
                out.line(format!("журнал ratchet отключён: {e}"));
                Ok(Journal::default())
            }
        }
    }

    /// Шаг уже был зелёным с тем же ключом: печатает строку об этом и возвращает `true`.
    pub fn skip(&self, out: &mut Out, step: &str) -> bool {
        let Some(a) = &self.0 else { return false };
        if NOT_RESUMED.contains(&step) {
            return false;
        }
        let Ok(bytes) = std::fs::read(&a.path) else { return false };
        let text = String::from_utf8_lossy(&bytes);
        // последняя по времени запись шага; строки без конца записи и без перевода строки — обрыв
        let found = text.split_inclusive('\n').rev().filter_map(|l| l.strip_suffix('\n')).find_map(|l| {
            match l.split('\t').collect::<Vec<_>>()[..] {
                [key, name, at, _secs, art, END] if key == a.key && name == step && full_time(at) => Some((at, art)),
                _ => None,
            }
        });
        let Some((at, art)) = found else { return false };
        if (a.artifact)(step).as_deref() != Some(art) {
            return false;
        }
        a.skipped.borrow_mut().push(step.into());
        out.line(format!("{step}: зелёные (прежний прогон, {at})"));
        true
    }

    /// Записать итог шага; красный не пишется.
    pub fn record(&self, out: &mut Out, step: &str, pass: bool, secs: f64) {
        let Some(a) = &self.0 else { return };
        // дерево, бинарники или шрифты могли смениться, пока шаг шёл
        if !pass || NOT_RESUMED.contains(&step) || (a.key_now)().as_ref() != Ok(&a.key) {
            return;
        }
        let Some(art) = (a.artifact)(step) else { return };
        let at = stdout_of(Command::new("date").arg("+%Y-%m-%d %H:%M:%S")).unwrap_or_else(|e| e);
        if let Err(e) = append(&a.file, &a.path, &format!("{}\t{step}\t{at}\t{secs:.1}\t{art}\t{END}\n", a.key)) {
            out.line(format!("журнал ratchet не записан: {}: {e}", a.path.display()));
        }
    }

    /// Перед итогом: пропуски действительны, только если ключ всё ещё равен ключу старта.
    pub fn finish(&self, out: &mut Out) -> bool {
        let Some(a) = self.0.as_ref().filter(|a| !a.skipped.borrow().is_empty()) else { return true };
        let why = match (a.key_now)() {
            Ok(k) if k == a.key => return true,
            Ok(_) => "ключ сменился".into(),
            Err(e) => e,
        };
        out.line(format!("журнал ratchet: за время прогона {why} — пропущенные шаги не подтверждены"));
        false
    }

    /// Хвост итоговой строки: «, пропущено N: <шаги>»; без пропусков пуст.
    pub fn summary(&self) -> String {
        let skipped = self.0.as_ref().map(|a| a.skipped.borrow().clone()).unwrap_or_default();
        if skipped.is_empty() {
            return String::new();
        }
        format!(", пропущено {}: {}", skipped.len(), skipped.join(", "))
    }
}

fn append(mut file: &File, path: &Path, line: &str) -> std::io::Result<()> {
    // после оборванной строки запись начинается с новой
    if std::fs::read(path)?.last().is_some_and(|c| *c != b'\n') {
        file.write_all(b"\n")?;
    }
    file.write_all(line.as_bytes())?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("resume-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).expect("каталог теста");
        d
    }

    fn journal(path: &Path, key: &'static str) -> Journal {
        Journal::open(&mut Out::default(), path.to_path_buf(), Box::new(move || Ok(key.into())), |_| Some("-".into()))
            .expect("журнал")
    }

    fn parts() -> Parts {
        Parts {
            tree: "t".into(),
            harness: "h".into(),
            untra: "u".into(),
            rustc: "r".into(),
            env: vec![("UNTRA_A".into(), "1".into())],
            fonts: "f".into(),
            cargo: "c".into(),
            nextest: "n".into(),
            deny: "d".into(),
        }
    }

    #[test]
    fn every_part_changes_key() {
        let changes: [fn(&mut Parts); 11] = [
            |p| p.tree.push('x'),
            |p| p.harness.push('x'),
            |p| p.untra.push('x'),
            |p| p.rustc.push('x'),
            |p| p.fonts.push('x'),
            |p| p.cargo.push('x'),
            |p| p.nextest.push('x'),
            |p| p.deny.push('x'),
            |p| p.env[0].0.push("x"),
            |p| p.env[0].1.push("x"),
            |p| p.env.clear(),
        ];
        let base = parts().key();
        assert_eq!(base, parts().key());
        for (i, change) in changes.iter().enumerate() {
            let mut p = parts();
            change(&mut p);
            assert_ne!(p.key(), base, "составляющая {i}");
        }
    }

    #[test]
    fn env_takes_check_variables_only() {
        let names = ["UNTRA_FONTS_DIR", "CARGO_TARGET_DIR", "RUSTFLAGS", "RUSTY_V8_ARCHIVE", "HOME", VAR, "CARGO_BUILD_JOBS", "RUST_TEST_THREADS"];
        let got = key_env(names.iter().map(|n| (OsString::from(n), OsString::from("v"))));
        let got: Vec<_> = got.iter().map(|(k, _)| k.to_string_lossy().into_owned()).collect();
        assert_eq!(got, ["CARGO_TARGET_DIR", "RUSTFLAGS", "RUSTY_V8_ARCHIVE", "UNTRA_FONTS_DIR"]);
    }

    #[test]
    fn fonts_list_changes_hash() {
        let d = tmp("fonts");
        std::fs::write(d.join("a.ttf"), "1").expect("запись");
        let one = fonts_hash(&d).expect("хеш");
        std::fs::write(d.join("a.ttf"), "22").expect("запись");
        let two = fonts_hash(&d).expect("хеш");
        std::fs::write(d.join("b.ttf"), "1").expect("запись");
        let three = fonts_hash(&d).expect("хеш");
        assert!(one != two && two != three);
    }

    #[test]
    fn green_is_skipped_red_is_not_written() {
        let f = tmp("green").join("j");
        let mut out = Out::default();
        let j = journal(&f, "k1");
        j.record(&mut out, "net", false, 1.0);
        assert!(std::fs::read(&f).expect("журнал").is_empty() && !j.skip(&mut out, "net"));
        j.record(&mut out, "net", true, 1.0);
        assert!(j.skip(&mut out, "net") && !j.skip(&mut out, "own"));
        assert!(out.lines[0].starts_with("net: зелёные (прежний прогон, "), "{:?}", out.lines);
        assert_eq!(j.summary(), ", пропущено 1: net");
        drop(j);
        assert!(!journal(&f, "k2").skip(&mut out, "net"));
        assert!(!Journal::default().skip(&mut out, "net"));
    }

    #[test]
    fn torn_line_is_ignored() {
        let f = tmp("torn").join("j");
        let mut out = Out::default();
        let at = "2026-12-23 10:00:00";
        for torn in [&format!("k\tnet\t{at}\t1.0\t-"), &format!("k\tnet\t{at}\t1.0\t-\tok"), "\0\0\0", "k\tne"] {
            std::fs::write(&f, torn).expect("запись");
            let j = journal(&f, "k");
            assert!(!j.skip(&mut out, "net"), "{torn:?}");
            j.record(&mut out, "own", true, 1.0);
            assert!(j.skip(&mut out, "own"), "{torn:?}");
        }
    }

    #[test]
    fn missing_or_changed_artifact_runs_step() {
        let f = tmp("art").join("j");
        let mut out = Out::default();
        std::fs::write(&f, "k\ttests\t2026-12-23 10:00:00\t1.0\told\tok\n").expect("запись");
        for now in [|_: &str| None, |_: &str| Some("new".to_string())] {
            let j = Journal::open(&mut out, f.clone(), Box::new(|| Ok("k".into())), now).expect("журнал");
            assert!(!j.skip(&mut out, "tests"));
        }
        let j = Journal::open(&mut out, f.clone(), Box::new(|| Ok("k".into())), |_| Some("old".into())).expect("журнал");
        assert!(j.skip(&mut out, "tests"));
    }

    #[test]
    fn dirty_tree_disables_journal() {
        let d = tmp("git");
        let git = |args: &[&str]| {
            let mut c = Command::new("git");
            c.arg("-C").arg(&d).args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "core.hooksPath=/dev/null"]);
            stdout_of(c.args(args)).expect("git")
        };
        git(&["init", "-q"]);
        std::fs::create_dir(d.join("perf")).expect("perf");
        std::fs::write(d.join("a"), "1").expect("запись");
        std::fs::write(d.join("perf/base.txt"), "1").expect("запись");
        git(&["add", "."]);
        git(&["commit", "-qm", "1"]);
        let tree = clean_tree(&d).expect("чистое");
        std::fs::write(d.join("perf/base.txt"), "2").expect("запись");
        assert_eq!(clean_tree(&d), Ok(tree));
        std::fs::write(d.join("new"), "1").expect("запись");
        assert!(clean_tree(&d).is_err());
        std::fs::remove_file(d.join("new")).expect("удаление");
        std::fs::write(d.join("perf/new.rs"), "1").expect("запись");
        assert!(clean_tree(&d).is_err());
        std::fs::remove_file(d.join("perf/new.rs")).expect("удаление");
        std::fs::write(d.join("a"), "2").expect("запись");
        assert!(clean_tree(&d).is_err());
        let f = d.join("j");
        let mut out = Out::default();
        let repo = d.clone();
        let j = Journal::open(&mut out, f.clone(), Box::new(move || clean_tree(&repo)), |_| Some("-".into()))
            .expect("журнал");
        j.record(&mut out, "net", true, 1.0);
        assert!(!f.exists() && !j.skip(&mut out, "net"));
        assert!(out.lines[0].contains("дерево с правками"));
    }

    #[test]
    fn steps_reading_perf_are_never_resumed() {
        let f = tmp("perf").join("j");
        let mut out = Out::default();
        let j = journal(&f, "k");
        for step in ["size", "perf"] {
            j.record(&mut out, step, true, 0.0);
            assert_eq!(std::fs::read(&f).expect("журнал"), b"");
            std::fs::write(&f, format!("k\t{step}\t2026-12-23 10:00:00\t0.0\t-\tok\n")).expect("запись");
            assert!(!j.skip(&mut out, step));
            std::fs::write(&f, "").expect("запись");
        }
    }

    #[test]
    fn old_record_format_does_not_match() {
        let f = tmp("old").join("j");
        std::fs::write(&f, "k\tnet\t10:00\t1.0\t-\tok\n").expect("запись");
        assert!(!journal(&f, "k").skip(&mut Out::default(), "net"));
    }

    #[test]
    fn busy_journal_is_an_error() {
        let f = tmp("lock").join("j");
        let first = journal(&f, "k");
        let second = Journal::open(&mut Out::default(), f.clone(), Box::new(|| Ok("k".into())), |_| None);
        assert!(second.err().is_some_and(|e| e.contains("занят")));
        drop(first);
        journal(&f, "k");
    }

    #[test]
    fn changed_key_after_skip_is_red() {
        let d = tmp("finish");
        let (f, state) = (d.join("j"), d.join("key"));
        std::fs::write(&state, "k").expect("запись");
        let read = state.clone();
        let mut out = Out::default();
        let key = Box::new(move || std::fs::read_to_string(&read).map_err(|e| e.to_string()));
        let j = Journal::open(&mut out, f, key, |_| Some("-".into())).expect("журнал");
        j.record(&mut out, "net", true, 1.0);
        std::fs::write(&state, "k2").expect("запись");
        // без пропусков смена ключа итог не меняет
        assert!(j.finish(&mut out));
        std::fs::write(&state, "k").expect("запись");
        assert!(j.skip(&mut out, "net") && j.finish(&mut out));
        std::fs::write(&state, "k2").expect("запись");
        assert!(!j.finish(&mut out));
    }

    #[test]
    fn outer_cargo_configs_are_read() {
        let d = tmp("cargo");
        let (root, home) = (d.join("a/repo"), d.join("home"));
        std::fs::create_dir_all(d.join("a/.cargo")).expect("каталог");
        std::fs::create_dir_all(&home).expect("каталог");
        let read = || cargo_configs(&root, Some(&home)).expect("настройки");
        let none = read();
        std::fs::write(d.join("a/.cargo/config.toml"), "x").expect("запись");
        let above = read();
        std::fs::write(home.join("config"), "y").expect("запись");
        assert!(none != above && above != read());
    }
}
