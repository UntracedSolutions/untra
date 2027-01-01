//! Файл `storageState` в формате Playwright: cookies и `localStorage`. Значения не попадают ни в
//! ответ, ни в тексты ошибок: ошибка разбора называет только место в файле.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use untra_net::cookies::{CookieDetails, CookieInfo, CookiePartitionKey};

use crate::session::LocalStorage;

/// Предел читаемого файла.
const MAX_BYTES: u64 = 16 << 20;

#[derive(Serialize, Deserialize)]
struct State {
    #[serde(default)]
    cookies: Vec<Cookie>,
    #[serde(default)]
    origins: Vec<OriginState>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cookie {
    name: String,
    value: String,
    domain: String,
    path: String,
    /// Секунды эпохи; -1 — сессионная.
    #[serde(default = "session")]
    expires: f64,
    #[serde(default)]
    http_only: bool,
    #[serde(default)]
    secure: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    same_site: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    partition_key: Option<String>,
    #[serde(default, rename = "_crHasCrossSiteAncestor", skip_serializing_if = "Option::is_none")]
    cross_site_ancestor: Option<bool>,
}

fn session() -> f64 {
    -1.0
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OriginState {
    origin: String,
    #[serde(default)]
    local_storage: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    name: String,
    value: String,
}

fn cookie_out(c: CookieDetails) -> Option<Cookie> {
    // Разделы непрозрачных и анонимных источников не переносятся: в другом процессе их нет.
    if c.partition_key.as_ref().is_some_and(|k| !k.is_serializable()) {
        return None;
    }
    let domain = c.domain();
    Some(Cookie {
        name: c.info.name,
        value: c.info.value,
        domain,
        path: c.info.path,
        expires: c.info.expires.map_or(-1.0, |e| (e as f64 * 1e6 + f64::from(c.expires_fraction_us)) / 1e6),
        http_only: c.info.http_only,
        secure: c.info.secure,
        same_site: if c.same_site_unspecified { "Lax".into() } else { c.info.same_site },
        partition_key: c.partition_key.as_ref().map(|k| k.top_level_site.clone()),
        cross_site_ancestor: c.partition_key.map(|k| k.has_cross_site_ancestor),
    })
}

/// `None` — запись, которую Chrome `CanonicalCookie::CreateSanitizedCookie` отвергает: набор при
/// импорте имя и значение не проверяет, а они идут в заголовок `Cookie`.
fn cookie_in(c: Cookie) -> Option<CookieDetails> {
    let bad = |s: &str| s.bytes().any(|b| b.is_ascii_control() || b == b';');
    if [&c.name, &c.value, &c.domain, &c.path].iter().any(|s| bad(s))
        || c.name.contains('=')
        || (c.name.is_empty() && (c.value.is_empty() || c.value.contains('=')))
        || c.name.len() + c.value.len() > 4096
    {
        return None;
    }
    let host_only = !c.domain.starts_with('.');
    let expires = (c.expires > 0.0).then_some((c.expires * 1e6) as i64);
    let info = CookieInfo {
        name: c.name,
        value: c.value,
        domain: c.domain,
        path: c.path,
        secure: c.secure,
        http_only: c.http_only,
        same_site: c.same_site,
        expires: expires.map(|us| us / 1_000_000),
    };
    let mut d = CookieDetails::new(info, host_only);
    d.expires_fraction_us = expires.map_or(0, |us| (us % 1_000_000) as u32);
    d.partition_key = c.partition_key.map(|site| CookiePartitionKey::new(site, c.cross_site_ancestor.unwrap_or(false)));
    Some(d)
}

/// Записывает состояние в `path` через временный файл рядом; на unix права 0600.
pub(crate) fn save(path: &Path, cookies: Vec<CookieDetails>, storage: LocalStorage) -> Result<(usize, usize), String> {
    let state = State {
        cookies: cookies.into_iter().filter_map(cookie_out).collect(),
        origins: storage
            .into_iter()
            .filter(|(_, items)| !items.is_empty())
            .map(|(origin, items)| OriginState { origin, local_storage: items.into_iter().map(|(name, value)| Entry { name, value }).collect() })
            .collect(),
    };
    let counts = (state.cookies.len(), state.origins.len());
    let data = serde_json::to_vec_pretty(&state).map_err(|_| "cannot encode the storage state".to_string())?;
    write_private(path, &data)?;
    Ok(counts)
}

/// Файл, который пишет инструмент по пути от агента (`cookies save_state`, `pdf`): через временный файл
/// рядом, затем переименование (прежний файл заменяется целиком); на unix права 0600.
pub(crate) fn write_private(path: &Path, data: &[u8]) -> Result<(), String> {
    let mut part = path.as_os_str().to_owned();
    part.push(format!(".{}.part", std::process::id()));
    let part = PathBuf::from(part);
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    let written = open
        .open(&part)
        .and_then(|mut f| f.write_all(data).and_then(|()| f.sync_all()))
        .and_then(|()| std::fs::rename(&part, path));
    if let Err(e) = written {
        // Чужой файл с таким именем (`create_new` отказал) не трогаем.
        if e.kind() != std::io::ErrorKind::AlreadyExists {
            let _ = std::fs::remove_file(&part);
        }
        return Err(format!("cannot write {}: {e}", path.display()));
    }
    Ok(())
}

/// Читает файл состояния: годные cookies, число отвергнутых записей и `localStorage`.
pub(crate) fn load(path: &Path) -> Result<(Vec<CookieDetails>, usize, LocalStorage), String> {
    // Открытие FIFO ждёт писателя без предела: только обычный файл.
    let meta = std::fs::metadata(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    let mut data = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_BYTES + 1).read_to_end(&mut data))
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if data.len() as u64 > MAX_BYTES {
        return Err(format!("{} is larger than {MAX_BYTES} bytes", path.display()));
    }
    // Текст ошибки serde цитирует значения файла: наружу — только место.
    let state: State = serde_json::from_slice(&data)
        .map_err(|e| format!("{} is not a storage state file (line {}, column {})", path.display(), e.line(), e.column()))?;
    let total = state.cookies.len();
    let cookies: Vec<_> = state.cookies.into_iter().filter_map(cookie_in).collect();
    let invalid = total - cookies.len();
    Ok((
        cookies,
        invalid,
        state.origins.into_iter().map(|o| (o.origin, o.local_storage.into_iter().map(|e| (e.name, e.value)).collect())).collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookies_that_would_break_the_header_are_rejected() {
        let path = std::env::temp_dir().join(format!("untra-cookie-in-{}.json", std::process::id()));
        let bad = [("a", "1\r\nX-Evil: 1"), ("a\nb", "1"), ("a", "1\u{1}"), ("a", "1;b=2"), ("a=b", "1"), ("", ""), ("a", "\t")];
        let cookies: Vec<_> = bad
            .iter()
            .chain([&("ok", "v=1 2")])
            .map(|(n, v)| serde_json::json!({"name": n, "value": v, "domain": "a.test", "path": "/"}))
            .collect();
        std::fs::write(&path, serde_json::json!({"cookies": cookies}).to_string()).unwrap();
        let (kept, invalid, _) = load(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!((kept.len(), invalid), (1, bad.len()));
        assert_eq!(kept[0].info.name, "ok");
    }

    #[test]
    fn expires_keeps_the_fraction() {
        let path = std::env::temp_dir().join(format!("untra-cookie-expires-{}.json", std::process::id()));
        let cookie = |expires: f64| serde_json::json!({"name": "a", "value": "1", "domain": "a.test", "path": "/", "expires": expires});
        let all = [1_900_000_000.5, 1_900_000_000.0, 1_900_000_000.123_456, -1.0];
        std::fs::write(&path, serde_json::json!({"cookies": all.map(cookie)}).to_string()).unwrap();
        let (cookies, _, _) = load(&path).unwrap();
        save(&path, cookies, Default::default()).unwrap();
        let state: State = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(state.cookies.iter().map(|c| c.expires).collect::<Vec<_>>(), all);
    }

    #[cfg(unix)]
    #[test]
    fn fifo_is_refused_without_waiting_for_a_writer() {
        let path = std::env::temp_dir().join(format!("untra-fifo-{}", std::process::id()));
        assert!(std::process::Command::new("mkfifo").arg(&path).status().unwrap().success());
        let r = load(&path);
        let _ = std::fs::remove_file(&path);
        assert!(r.err().unwrap().contains("not a regular file"));
    }
}
