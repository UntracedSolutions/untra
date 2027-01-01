//! Какие файлы инструмент `upload` отдаёт странице: обычные файлы одного каталога. Просьбу агенту может подсказать сама
//! страница, поэтому граница — здесь, на настоящем пути, а не в описании инструмента.

use std::path::{Component, Path, PathBuf};

/// Каталог, файлы которого можно отдать странице (`untra mcp --upload-dir`).
pub struct UploadDir {
    root: PathBuf,
    denied: Vec<PathBuf>,
}

impl UploadDir {
    /// Каталог из `--upload-dir`.
    pub fn new(dir: &Path) -> Result<UploadDir, String> {
        let root = dir.canonicalize().map_err(|e| format!("{}: {e}", dir.display()))?;
        if !root.is_dir() {
            return Err(format!("{}: not a directory", dir.display()));
        }
        Ok(UploadDir { root, denied: Vec::new() })
    }

    /// Рабочий каталог сервера. Корень, домашний каталог, каталоги над ним и скрытые не годятся: клиент запускает сервер
    /// где придётся, и пользователь их не называл.
    pub fn working() -> Result<UploadDir, String> {
        let home = ["HOME", "USERPROFILE"].iter().filter_map(std::env::var_os).filter(|h| !h.is_empty()).map(PathBuf::from).collect();
        Self::default_at(&std::env::current_dir().map_err(|e| format!("working directory: {e}"))?, home)
    }

    fn default_at(dir: &Path, home: Vec<PathBuf>) -> Result<UploadDir, String> {
        let d = Self::new(dir)?;
        let over_home = home.iter().any(|h| h.canonicalize().is_ok_and(|h| h.starts_with(&d.root)));
        if d.root.parent().is_none() || over_home || hidden(&d.root) {
            return Err(format!("the server runs in {}, files are not taken from there", dir.display()));
        }
        Ok(d)
    }

    /// Файл или каталог, который не отдаётся, хотя и лежит внутри: сессия с cookies, пароль прокси.
    pub fn deny(mut self, path: &Path) -> UploadDir {
        self.denied.push(path.to_path_buf());
        self
    }

    /// Настоящие пути файлов `asked` (относительные — от каталога). Чужой путь и отсутствующий файл — одна ошибка: по
    /// ответу не узнать, что лежит вне каталога.
    pub(crate) fn files(&self, asked: &[String]) -> Result<Vec<String>, String> {
        asked.iter().map(|p| self.file(p)).collect()
    }

    fn file(&self, asked: &str) -> Result<String, String> {
        let real = self.root.join(asked).canonicalize().ok();
        let Some((real, inner)) = real.as_ref().and_then(|r| Some((r, r.strip_prefix(&self.root).ok()?))) else {
            return Err(format!("{asked}: no such file in {} (set by untra mcp --upload-dir)", self.root.display()));
        };
        if hidden(inner) {
            return Err(format!("{asked}: hidden files are not uploaded"));
        }
        if self.denied.iter().any(|d| d.canonicalize().is_ok_and(|d| real.starts_with(d))) {
            return Err(format!("{asked}: session and password files are not uploaded"));
        }
        if !real.is_file() {
            return Err(format!("{asked}: not a regular file"));
        }
        real.to_str().map(String::from).ok_or_else(|| format!("{asked}: the path is not valid UTF-8"))
    }
}

/// Есть ли в пути имя с точки (`.env`, `.ssh`).
fn hidden(path: &Path) -> bool {
    path.components().any(|c| matches!(c, Component::Normal(n) if n.as_encoded_bytes().starts_with(b".")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Каталог теста без точки в имени; удаляется с концом теста.
    struct Dir(PathBuf);
    impl Dir {
        fn new(name: &str) -> Dir {
            let d = std::env::temp_dir().join(format!("untra-upload-{name}-{}", std::process::id()));
            std::fs::create_dir_all(d.join("in/sub")).unwrap();
            for f in ["out.txt", "in/a.txt", "in/sub/b.txt", "in/.env"] {
                std::fs::write(d.join(f), f).unwrap();
            }
            Dir(d.canonicalize().unwrap())
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn ask(u: &UploadDir, p: &str) -> Result<String, String> {
        u.files(&[p.to_string()]).map(|v| v[0].clone())
    }

    #[test]
    fn only_regular_visible_files_of_the_directory_are_given() {
        let d = Dir::new("files");
        let u = UploadDir::new(&d.0.join("in")).unwrap();
        let real = |p: &str| d.0.join(p).to_str().unwrap().to_string();
        assert_eq!(ask(&u, "a.txt"), Ok(real("in/a.txt")));
        assert_eq!(ask(&u, "sub/../sub/b.txt"), Ok(real("in/sub/b.txt")));
        assert_eq!(ask(&u, &real("in/a.txt")), Ok(real("in/a.txt")));
        // Чужой файл и отсутствующий неотличимы.
        for p in ["../out.txt".to_string(), real("out.txt"), "none.txt".to_string(), "../none.txt".to_string()] {
            assert!(ask(&u, &p).unwrap_err().contains("no such file in"), "{p}");
        }
        assert!(ask(&u, ".env").unwrap_err().contains("hidden"));
        for p in ["sub", ""] {
            assert!(ask(&u, p).unwrap_err().contains("not a regular file"), "{p}");
        }
        assert!(u.files(&["a.txt".into(), "../out.txt".into()]).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn links_are_judged_by_what_they_point_to() {
        let d = Dir::new("links");
        for (to, name) in [("../out.txt", "out"), (".env", "env"), ("a.txt", "fine")] {
            std::os::unix::fs::symlink(to, d.0.join("in").join(name)).unwrap();
        }
        let u = UploadDir::new(&d.0.join("in")).unwrap();
        assert!(ask(&u, "out").unwrap_err().contains("no such file in"));
        assert!(ask(&u, "env").unwrap_err().contains("hidden"));
        assert!(ask(&u, "fine").unwrap().ends_with("a.txt"));
    }

    #[test]
    fn denied_files_stay_even_inside_the_directory() {
        let d = Dir::new("denied");
        let u = UploadDir::new(&d.0).unwrap().deny(&d.0.join("in/sub")).deny(&d.0.join("out.txt"));
        for p in ["in/sub/b.txt", "out.txt"] {
            assert!(ask(&u, p).unwrap_err().contains("session and password"), "{p}");
        }
        assert!(ask(&u, "in/a.txt").is_ok());
    }

    #[test]
    fn default_directory_is_not_the_root_or_home_or_hidden() {
        let d = Dir::new("default");
        let at = |p: &Path, home: &Path| UploadDir::default_at(p, vec![home.to_path_buf()]).is_ok();
        let (root, home) = (d.0.ancestors().last().unwrap(), d.0.join("in"));
        assert!(!at(root, &home) && !at(&d.0, &home) && !at(&home, &home));
        assert!(at(&home.join("sub"), &home));
        std::fs::create_dir(d.0.join("in/.ssh")).unwrap();
        assert!(!at(&d.0.join("in/.ssh"), &home));
        // Скрытый каталог, названный в `--upload-dir`, годится.
        assert!(UploadDir::new(&d.0.join("in/.ssh")).is_ok());
        assert!(UploadDir::new(&d.0.join("out.txt")).is_err() && UploadDir::new(&d.0.join("none")).is_err());
    }
}
