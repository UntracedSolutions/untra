//! Профиль по умолчанию: без `--profile` берётся файл из каталога настроек пользователя;
//! нет файла — создаётся тем же кодом, что `untra profile new` (случайно только зерно при создании).

use std::path::{Path, PathBuf};
use untra_profile::r#gen::{self as pgen, GpuChoice, Opts};
use untra_profile::short::ShortFile;

/// Путь файла по умолчанию: Windows `%APPDATA%\untra\profile.json`, macOS
/// `~/Library/Application Support/untra/profile.json`, иначе `$XDG_CONFIG_HOME` или `~/.config`.
pub fn default_path() -> Result<PathBuf, String> {
    let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = if cfg!(windows) {
        var("APPDATA")
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|h| h.join("Library/Application Support"))
    } else {
        var("XDG_CONFIG_HOME").filter(|p| p.is_absolute()).or_else(|| var("HOME").map(|h| h.join(".config")))
    };
    let base = base.ok_or("cannot locate the user settings directory for the default profile; pass --profile <file>")?;
    Ok(base.join("untra").join("profile.json"))
}

/// Путь профиля: явный — как есть; иначе файл по умолчанию (создаётся, если его нет).
pub fn resolve(explicit: Option<PathBuf>) -> Result<PathBuf, String> {
    match explicit {
        Some(p) => Ok(p),
        None => ensure(&default_path()?),
    }
}

fn ensure(path: &Path) -> Result<PathBuf, String> {
    if path.exists() {
        return Ok(path.to_path_buf());
    }
    let opts = Opts { seed: crate::profile_cmd::os_seed(), gpu: GpuChoice::Any, lang: None, tz: None, screen: None, class: None };
    let text = pgen::generate(&opts).and_then(|p| ShortFile::of(&p)?.to_text()).map_err(|e| format!("default profile: {e}"))?;
    let seed = opts.seed;
    create_new(path, &text).map_err(|e| format!("{}: cannot create the default profile: {e}", path.display()))?;
    eprintln!("untra: created default profile {} (seed {seed})", path.display());
    Ok(path.to_path_buf())
}

/// Атомарно создаёт файл, не затирая существующий: запись во временный файл и жёсткая ссылка
/// (`link` не перезаписывает); где жёстких ссылок нет (FAT, exFAT, часть сетевых) — [`publish`].
/// Если файл успел появиться — это не ошибка, читается чужой.
fn create_new(path: &Path, text: &str) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(tmp_name());
    // Остаток прежнего процесса с тем же номером.
    let _ = std::fs::remove_file(&tmp);
    let made = write_new(&tmp, text).and_then(|()| match std::fs::hard_link(&tmp, path) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(_) => publish(&tmp, path),
        Ok(()) => Ok(()),
    });
    let _ = std::fs::remove_file(&tmp);
    made
}

fn tmp_name() -> String {
    format!(".profile.json.tmp{}", std::process::id())
}

/// Блокировка соседнего файла: снимается с закрытием, в том числе при гибели процесса. Файл остаётся:
/// удаление открыло бы гонку.
fn lock_beside(path: &Path) -> std::io::Result<std::fs::File> {
    let lock = std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(path.with_file_name(".profile.json.lock"))?;
    lock.lock()?;
    Ok(lock)
}

/// Правка существующего файла: чтение, `edit` и замена — под одной блокировкой, поэтому одновременные
/// правки не теряются, а по пути виден только целый файл. Владелец, группа, права и ссылка на файл
/// сохраняются; при ошибке `edit` или смены владельца файл не меняется.
pub(crate) fn update<E>(path: &Path, edit: impl FnOnce(&str) -> Result<String, E>) -> std::io::Result<Result<(), E>> {
    let path = std::fs::canonicalize(path)?;
    let _lock = lock_beside(&path)?;
    let text = std::fs::read_to_string(&path)?;
    let new = match edit(&text) {
        Ok(t) => t,
        Err(e) => return Ok(Err(e)),
    };
    let old = std::fs::metadata(&path)?;
    let rights = old.permissions();
    if rights.readonly() {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    let tmp = path.with_file_name(tmp_name());
    let _ = std::fs::remove_file(&tmp);
    let done = write_new(&tmp, &new)
        .and_then(|()| keep_owner(&tmp, &old))
        .and_then(|()| std::fs::set_permissions(&tmp, rights))
        .and_then(|()| std::fs::rename(&tmp, &path));
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done.map(Ok)
}

/// Отдаёт `tmp` владельцу и группе прежнего файла: после `sudo` профиль с правами 0600 иначе остался бы у root.
#[cfg(unix)]
fn keep_owner(tmp: &Path, old: &std::fs::Metadata) -> std::io::Result<()> {
    use std::os::unix::fs::{MetadataExt, fchown};
    let f = std::fs::OpenOptions::new().write(true).open(tmp)?;
    let new = f.metadata()?;
    let uid = (new.uid() != old.uid()).then(|| old.uid());
    let gid = (new.gid() != old.gid()).then(|| old.gid());
    if uid.is_none() && gid.is_none() {
        return Ok(());
    }
    fchown(&f, uid, gid).map_err(|e| std::io::Error::new(e.kind(), format!("cannot keep the owner of the file: {e}")))
}

#[cfg(not(unix))]
fn keep_owner(_: &Path, _: &std::fs::Metadata) -> std::io::Result<()> {
    Ok(())
}

/// Ставит готовый временный файл на место без жёстких ссылок: по пути `path` виден только дописанный
/// файл. `rename` затёр бы чужой, поэтому проверка и перенос — под блокировкой.
pub(crate) fn publish(tmp: &Path, path: &Path) -> std::io::Result<()> {
    let _lock = lock_beside(path)?;
    if path.try_exists()? {
        return Ok(());
    }
    std::fs::rename(tmp, path)
}

/// Пишет новый файл (только владельцу); существующий не трогает, недописанный за собой убирает.
pub(crate) fn write_new(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut f = opts.open(path)?;
    let written = f.write_all(text.as_bytes()).and_then(|()| f.sync_all());
    drop(f);
    if written.is_err() {
        let _ = std::fs::remove_file(path);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_new_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a/b/profile.json");
        create_new(&p, "first").unwrap();
        create_new(&p, "second").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "first");
        assert_eq!(std::fs::read_dir(p.parent().unwrap()).unwrap().count(), 1, "временный файл убран");
    }

    /// Жёсткая ссылка на прежний файл видит прежний текст: новый поставлен целиком, а не дописан поверх.
    #[test]
    fn update_replaces_the_file_as_a_whole() {
        let dir = tempfile::tempdir().unwrap();
        let (p, old) = (dir.path().join("p.json"), dir.path().join("old.json"));
        std::fs::write(&p, "one").unwrap();
        std::fs::hard_link(&p, &old).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&p, std::os::unix::fs::PermissionsExt::from_mode(0o640)).unwrap();
        let rights = std::fs::metadata(&p).unwrap().permissions();
        update(&p, |t| Ok::<_, ()>(format!("{t} two"))).unwrap().unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "one two");
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "one");
        assert_eq!(std::fs::metadata(&p).unwrap().permissions(), rights);
        assert_eq!(update(&p, |_| Err("no")).unwrap(), Err("no"));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "one two");
        assert!(!dir.path().join(tmp_name()).exists(), "временный файл убран");
    }

    /// Без root сменить можно только группу — на любую из своих; у процесса с одной группой проверяется лишь,
    /// что владелец, группа и права прежние.
    #[cfg(unix)]
    #[test]
    fn update_keeps_owner_group_and_rights() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt, chown};
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("p.json");
        let groups = std::process::Command::new("id").arg("-G").output().unwrap().stdout;
        for gid in String::from_utf8(groups).unwrap().split_whitespace().map(|g| g.parse().unwrap()) {
            std::fs::write(&p, "one").unwrap();
            if chown(&p, None, Some(gid)).is_err() {
                continue;
            }
            std::fs::set_permissions(&p, PermissionsExt::from_mode(0o640)).unwrap();
            let of = |p: &Path| std::fs::metadata(p).map(|m| (m.uid(), m.gid(), m.mode())).unwrap();
            // Том macOS с `noowners` принимает `chown`, не меняя группу: там сверка с тем, что отдаёт ОС; на остальных группа обязана смениться.
            let before = of(&p);
            if !cfg!(target_os = "macos") {
                assert_eq!(before.1, gid);
            }
            update(&p, |t| Ok::<_, ()>(format!("{t} two"))).unwrap().unwrap();
            assert_eq!(of(&p), before);
            assert_eq!(std::fs::read_to_string(&p).unwrap(), "one two");
        }
    }

    #[test]
    fn concurrent_updates_are_not_lost() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("p.json");
        std::fs::write(&p, "").unwrap();
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for _ in 0..20 {
                        update(&p, |t| Ok::<_, ()>(format!("{t}x"))).unwrap().unwrap();
                    }
                });
            }
        });
        assert_eq!(std::fs::read_to_string(&p).unwrap().len(), 160);
    }

    #[test]
    fn write_new_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("profile.json");
        write_new(&p, "first").unwrap();
        assert_eq!(write_new(&p, "second").unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "first");
    }

    #[test]
    fn publish_shows_only_a_complete_file_and_keeps_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("profile.json");
        let text = |i: usize| i.to_string().repeat(1 << 20);
        let start = std::sync::Barrier::new(9);
        let first = std::thread::scope(|s| {
            for i in 0..8 {
                let (p, start, tmp) = (&p, &start, dir.path().join(format!("tmp{i}")));
                s.spawn(move || {
                    write_new(&tmp, &text(i)).unwrap();
                    start.wait();
                    publish(&tmp, p).unwrap();
                });
            }
            start.wait();
            let first = loop {
                match std::fs::read_to_string(&p) {
                    Ok(t) => break t,
                    Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::NotFound),
                }
            };
            assert!((0..8).any(|i| first == text(i)), "виден недописанный файл: {} байт", first.len());
            first
        });
        assert_eq!(std::fs::read_to_string(&p).unwrap(), first, "первый файл затёрт");
    }
}
