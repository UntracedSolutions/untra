//! Файл сессии: массив JSON, по объекту на cookie. Формат общий с прежними каталогами сессий:
//! необязательных полей в них может не быть, неизвестные пропускаются. Негодная запись пропускается,
//! остальные читаются.

use std::{
    cell::Cell,
    io::{self, Write},
    path::Path,
};

use serde::{Deserialize, Serialize};

use super::{
    CookieDetails, CookieInfo, CookiePartitionKey, CookiePriority, CookieSource, CookieSourceScheme, PORT_INVALID,
    PORT_UNSPECIFIED, line, scope,
    store::{Cookie, Times},
};

/// Запись файла; порядок полей — порядок вывода.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Record {
    name: String,
    value: String,
    domain: String,
    path: String,
    secure: bool,
    http_only: bool,
    #[serde(default)]
    same_site: String,
    /// Секунды эпохи; `null` — сессионная.
    #[serde(default)]
    expires: Option<i64>,
    /// Доля секунды срока, микросекунды.
    #[serde(default, skip_serializing_if = "is_zero")]
    expires_fraction_us: u32,
    /// В старых и сторонних файлах области нет: её выдаёт только префикс имени, прочие читаются
    /// доменными (следствие — ADR 154).
    #[serde(default)]
    host_only: Option<bool>,
    /// Микросекунды эпохи; нет — запись принимается как новый импорт.
    #[serde(default)]
    creation_us: Option<u64>,
    #[serde(default)]
    last_access_us: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    same_site_unspecified: bool,
    #[serde(default)]
    source_scheme: CookieSourceScheme,
    #[serde(default = "unspecified_port")]
    source_port: i64,
    #[serde(default)]
    priority: CookiePriority,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    partition_key: Option<CookiePartitionKey>,
}

#[expect(clippy::trivially_copy_pass_by_ref, reason = "вид функции задаёт serde")]
fn is_zero(n: &u32) -> bool {
    *n == 0
}

fn unspecified_port() -> i64 {
    PORT_UNSPECIFIED.into()
}

impl Record {
    /// Мог ли такую запись дать `Set-Cookie`: файл бывает чужим или испорченным, а имя и значение
    /// уходят в заголовок как есть (`CanonicalCookie::IsCanonicalForFromStorage`; пределы длины
    /// Chrome при загрузке не проверяет). Путь не ограничен: он бывает взят из URL.
    fn is_canonical(&self) -> bool {
        line::is_canonical_pair(&self.name, &self.value)
            && scope::is_canonical_domain(&self.domain)
            && (self.path.is_empty() || self.path.starts_with('/'))
            && !line::has_control(&self.path)
    }

    /// Время создания: в его порядке cookies и лежат в файле.
    pub fn created(&self) -> Option<u64> {
        self.creation_us
    }

    /// Времена из файла; доступ без времени — равен созданию.
    pub fn times(&self) -> Option<Times> {
        let created = self.creation_us?;
        let accessed = self.last_access_us.filter(|&us| us != 0).unwrap_or(created);
        Some(Times { created, accessed: Cell::new(accessed) })
    }
}

impl From<&Cookie> for Record {
    fn from(cookie: &Cookie) -> Self {
        let CookieDetails { info, expires_fraction_us, host_only, same_site_unspecified, source, priority, partition_key } =
            cookie.details();
        Self {
            name: info.name,
            value: info.value,
            domain: info.domain,
            path: info.path,
            secure: info.secure,
            http_only: info.http_only,
            same_site: info.same_site,
            expires: info.expires,
            expires_fraction_us,
            host_only: Some(host_only),
            creation_us: Some(cookie.times.created),
            last_access_us: Some(cookie.times.accessed.get()),
            same_site_unspecified,
            source_scheme: source.scheme,
            source_port: source.port.into(),
            priority,
            partition_key,
        }
    }
}

impl From<Record> for CookieDetails {
    fn from(record: Record) -> Self {
        let host_only = record
            .host_only
            .unwrap_or_else(|| !record.domain.starts_with('.') && scope::is_host_only_name(&record.name));
        let info = CookieInfo {
            name: record.name,
            value: record.value,
            domain: record.domain,
            path: record.path,
            secure: record.secure,
            http_only: record.http_only,
            same_site: record.same_site,
            expires: record.expires,
        };
        let port = i32::try_from(record.source_port).unwrap_or(PORT_INVALID);
        let mut details = Self::new(info, host_only);
        details.expires_fraction_us = record.expires_fraction_us;
        details.same_site_unspecified |= record.same_site_unspecified;
        details.source = CookieSource::new(record.source_scheme, port);
        details.priority = record.priority;
        details.partition_key = record.partition_key;
        details
    }
}

/// Годные записи файла и число всех; нет файла — ни одной.
pub(super) fn read(path: &Path) -> io::Result<(Vec<Record>, usize)> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((Vec::new(), 0)),
        Err(e) => return Err(e),
    };
    let all: Vec<serde_json::Value> =
        serde_json::from_slice(&bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let count = all.len();
    let fit = all.into_iter().filter_map(|v| serde_json::from_value(v).ok()).filter(Record::is_canonical).collect();
    Ok((fit, count))
}

/// Запись через временный файл рядом: `path` меняется переименованием, а при ошибке цел. В файле
/// учётные данные, поэтому он и новые каталоги — только для владельца.
pub(super) fn write(path: &Path, records: &[Record]) -> io::Result<()> {
    let json = serde_json::to_vec_pretty(records)?;
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    create_private_dirs(dir)?;
    // `tempfile` создаёт файл с правами 0600 и удаляет его, если переименования не было.
    let mut file = tempfile::Builder::new().prefix(".cookies-").tempfile_in(dir)?;
    file.write_all(&json)?;
    file.persist(path)?;
    Ok(())
}

/// Недостающие каталоги — с правами 0700; существующие не меняются.
fn create_private_dirs(dir: &Path) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}
