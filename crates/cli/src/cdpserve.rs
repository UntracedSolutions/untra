//! Серверные флаги `untra cdp` под нагрузку и снаружи: предел соединений, ready-file, токен, Origin.

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

use crate::fetch::Usage;

/// Флаги сервера (умолчания — прежнее поведение: предел `untra_cdp::MAX_CONNECTIONS`, без токена и файла готовности).
#[derive(Default)]
pub struct ServeOpts {
    max_connections: Option<usize>,
    ready_file: Option<PathBuf>,
    token_file: Option<PathBuf>,
    allow_origins: Vec<String>,
}

/// Проверенные настройки запуска.
pub struct Serve {
    pub max_connections: Option<usize>,
    pub ready_file: Option<PathBuf>,
    pub token: Option<Vec<u8>>,
    pub allow_origins: Vec<String>,
}

impl ServeOpts {
    /// Разбирает флаг, если он серверный; `Ok(false)` — не наш.
    pub fn take(&mut self, arg: &str, value: &mut dyn FnMut() -> Result<String, Usage>) -> Result<bool, Usage> {
        match arg {
            "--max-connections" => match value()?.parse::<usize>() {
                Ok(n) if n > 0 => self.max_connections = Some(n),
                _ => {
                    eprintln!("untra cdp: --max-connections: a positive integer is required");
                    return Err(Usage);
                }
            },
            "--ready-file" => self.ready_file = Some(PathBuf::from(value()?)),
            "--token-file" => self.token_file = Some(PathBuf::from(value()?)),
            "--remote-allow-origins" => self.allow_origins.extend(value()?.split(',').map(str::trim).filter(|o| !o.is_empty()).map(str::to_string)),
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Не-loopback адрес и `--remote-allow-origins=*` требуют токена (код 2); пустой файл токена — ошибка (код 2).
    pub fn resolve(self, ip: IpAddr) -> Result<Serve, Usage> {
        let token = match &self.token_file {
            Some(p) => {
                let raw = match std::fs::read(p) {
                    Ok(r) => r,
                    Err(e) => {
                        eprintln!("untra cdp: --token-file {}: {e}", p.display());
                        return Err(Usage);
                    }
                };
                let Ok(text) = String::from_utf8(raw) else {
                    eprintln!("untra cdp: --token-file {}: the file is not valid UTF-8", p.display());
                    return Err(Usage);
                };
                let t = text.trim().as_bytes().to_vec();
                if t.is_empty() {
                    eprintln!("untra cdp: --token-file {}: the file is empty", p.display());
                    return Err(Usage);
                }
                Some(t)
            }
            None => None,
        };
        if !ip.is_loopback() && token.is_none() {
            eprintln!("untra cdp: --bind {ip} is not a loopback address: --token-file <path> is required");
            return Err(Usage);
        }
        // `*` и `null` отдают управление любой странице на этой машине: `null` — это Origin песочницы
        // (`<iframe sandbox>`, `data:`), которую может открыть любой сайт. Идентификаторы случайные, но порт и
        // `Origin` уже не защита, поэтому без токена отказ.
        if let Some(o) = self.allow_origins.iter().find(|o| *o == "*" || o.eq_ignore_ascii_case("null"))
            && token.is_none()
        {
            eprintln!("untra cdp: --remote-allow-origins={o} lets any web page control the browser: --token-file <path> is required");
            return Err(Usage);
        }
        Ok(Serve { max_connections: self.max_connections, ready_file: self.ready_file, token, allow_origins: self.allow_origins })
    }
}

impl Serve {
    pub fn apply(&self, mut server: untra_cdp::Server) -> untra_cdp::Server {
        if let Some(n) = self.max_connections {
            server = server.with_max_connections(n);
        }
        if let Some(t) = &self.token {
            server = server.with_token(t.clone());
        }
        if !self.allow_origins.is_empty() {
            server = server.with_allowed_origins(&self.allow_origins);
        }
        server
    }

    /// После bind: JSON `{port, pid, ws}` рядом во временный файл, затем rename. Токена в файле нет.
    pub fn write_ready(&self, local: SocketAddr, browser_id: &str) -> Result<(), String> {
        let Some(path) = &self.ready_file else { return Ok(()) };
        let host = if local.ip().is_unspecified() { if local.is_ipv6() { "[::1]".to_string() } else { "127.0.0.1".to_string() } } else if local.is_ipv6() { format!("[{}]", local.ip()) } else { local.ip().to_string() };
        let body = serde_json::json!({
            "port": local.port(),
            "pid": std::process::id(),
            "ws": format!("ws://{host}:{}/devtools/browser/{browser_id}", local.port()),
        });
        write_atomic(path, format!("{body}\n").as_bytes()).map_err(|e| format!("--ready-file {}: {e}", path.display()))
    }
}

impl Serve {
    /// Перед bind: занимает файл готовности и удаляет оставшийся от прежнего запуска, чтобы его port/pid не приняли
    /// за готовность. Живой сервер держит `<файл>.lock` (снимает ОС и при аварии) — тогда отказ, файл не тронут.
    /// Отдельный файл, а не сам ready-file: на Windows занятый блокировкой файл не прочесть. Вернувшееся держать до выхода.
    pub fn claim_ready(&self) -> Result<Option<std::fs::File>, String> {
        let Some(p) = &self.ready_file else { return Ok(None) };
        let mut lock = p.as_os_str().to_owned();
        lock.push(".lock");
        let err = |e: std::io::Error| format!("--ready-file {}: {e}", Path::new(&lock).display());
        let f = std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(&lock).map_err(err)?;
        match f.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => return Err(format!("--ready-file {}: in use by another running server", p.display())),
            Err(std::fs::TryLockError::Error(e)) if lock_unsupported(&e) => {
                return Err(format!(
                    "--ready-file {}: the filesystem does not support file locks ({e}); put the ready file on a local filesystem",
                    p.display()
                ));
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(err(e)),
        }
        let _ = std::fs::remove_file(p);
        Ok(Some(f))
    }

    /// Путь файла готовности для удаления при выходе.
    pub fn ready_path(&self) -> Option<PathBuf> {
        self.ready_file.clone()
    }
}

/// Файловая система не умеет блокировок (`ENOLCK`, `ENOSYS`, `EOPNOTSUPP`, `Unsupported`): сетевые и FUSE-тома.
fn lock_unsupported(e: &std::io::Error) -> bool {
    #[cfg(target_os = "linux")]
    const CODES: &[i32] = &[37, 38, 95];
    #[cfg(target_os = "macos")]
    const CODES: &[i32] = &[45, 77, 78];
    #[cfg(windows)]
    const CODES: &[i32] = &[50];
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    const CODES: &[i32] = &[];
    e.kind() == std::io::ErrorKind::Unsupported || e.raw_os_error().is_some_and(|c| CODES.contains(&c))
}

/// Удаляет файл готовности, только если в нём наш pid (его мог заменить другой запуск).
pub fn remove_ready_if_own(path: &Path) {
    let own = std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .is_some_and(|v| v["pid"].as_u64() == Some(u64::from(std::process::id())));
    if own {
        let _ = std::fs::remove_file(path);
    }
}

fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let r = std::fs::write(&tmp, data).and_then(|()| std::fs::rename(&tmp, path));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn take(o: &mut ServeOpts, a: &str, v: &str) -> Result<bool, Usage> {
        o.take(a, &mut || Ok(v.to_string()))
    }

    #[test]
    fn flags_and_rules() {
        let mut o = ServeOpts::default();
        assert!(take(&mut o, "--max-connections", "3").ok().unwrap());
        assert!(take(&mut o, "--max-connections", "0").is_err());
        assert!(lock_unsupported(&std::io::Error::from_raw_os_error(if cfg!(windows) { 50 } else if cfg!(target_os = "macos") { 45 } else { 37 })) && lock_unsupported(&std::io::Error::from(std::io::ErrorKind::Unsupported)));
        assert!(!lock_unsupported(&std::io::Error::from_raw_os_error(13)));
        assert!(!take(&mut o, "--port", "1").ok().unwrap());
        assert!(take(&mut o, "--remote-allow-origins", "http://a.test, http://b.test").ok().unwrap());
        assert_eq!(o.allow_origins, ["http://a.test", "http://b.test"]);
        let s = o.resolve("127.0.0.1".parse().unwrap()).ok().unwrap();
        assert_eq!(s.max_connections, Some(3));
        assert!(ServeOpts::default().resolve("0.0.0.0".parse().unwrap()).is_err(), "без токена не-loopback — отказ");
        let mut o = ServeOpts::default();
        assert!(take(&mut o, "--remote-allow-origins", "http://a.test,*").ok().unwrap());
        assert!(o.resolve("127.0.0.1".parse().unwrap()).is_err(), "`*` без токена — отказ");
        for null in ["null", "NULL", "http://a.test, Null"] {
            let mut o = ServeOpts::default();
            assert!(take(&mut o, "--remote-allow-origins", null).ok().unwrap());
            assert!(o.resolve("127.0.0.1".parse().unwrap()).is_err(), "`{null}` без токена — отказ");
        }
    }
}
