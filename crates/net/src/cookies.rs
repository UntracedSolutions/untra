//! Хранилище cookies: одно на клиент, общее для ответов сервера, `document.cookie`, CDP и MCP
//! (ADR 154). Поведение — Chromium 157 с флагами по умолчанию (`net/cookies/`, лицензия BSD) и
//! RFC 6265bis; где перенесено правило Chromium, комментарий называет его функцию.
//!
//! Части: `line` — разбор строки `Set-Cookie`, `scope` — домен, путь и префиксы имён,
//! `store` — хранение, замена, выборка и пределы, `feed` — уведомления об изменениях, `file` — файл
//! сессии. Здесь — открытые типы и [`CookieJar`]: перевод строк, записей `cookieStore` и
//! импортированных записей в хранимую cookie.

use std::{
    path::Path,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
};

use serde::{Deserialize, Serialize};
use untra_url::{Origin, Url};

mod feed;
mod file;
mod line;
mod scope;
mod store;

#[cfg(test)]
mod acceptance;
#[cfg(test)]
mod script_tests;
#[cfg(test)]
mod tests;

#[cfg(test)]
use {
    scope::effective_domain,
    store::{
        DOMAIN_MAX_COOKIES, DOMAIN_PURGE_COOKIES, MAX_COOKIES, PER_PARTITION_DOMAIN_MAX_COOKIE_BYTES,
        PER_PARTITION_DOMAIN_MAX_COOKIES, PURGE_COOKIES, SAFE_FROM_GLOBAL_PURGE_US,
    },
};

pub use feed::{CookieChange, CookieChangeCause, CookieSubscription};

use feed::Feed;
use line::Line;
use store::{Cookie, Moment, Reader, SameSite, Store, Times, Writer};

/// Предел имени и значения вместе, байт (`ParsedCookie::kMaxCookieNamePlusValueSize`).
pub const MAX_COOKIE_NAME_PLUS_VALUE_SIZE: usize = 4096;
/// Предел значения атрибута, байт (`ParsedCookie::kMaxCookieAttributeValueSize`).
pub const MAX_COOKIE_ATTRIBUTE_VALUE_SIZE: usize = 1024;
/// Порт неизвестен (`url::PORT_UNSPECIFIED`).
pub const PORT_UNSPECIFIED: i32 = -1;
/// Порт вне диапазона (`url::PORT_INVALID`).
pub const PORT_INVALID: i32 = -2;

/// Тождество, которое нельзя получить заново: непрозрачный сайт или анонимный кадр (роль
/// `base::UnguessableToken` в ключе раздела). Живёт только в памяти и странице не видно, поэтому
/// хватает уникальности в процессе.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PartitionNonce(u64);

impl PartitionNonce {
    /// Новое тождество, не равное ни одному выданному раньше.
    pub fn new() -> Self {
        static ISSUED: AtomicU64 = AtomicU64::new(0);
        Self(ISSUED.fetch_add(1, Ordering::Relaxed))
    }

    /// Число тождества — для ключа группы соединений (`NetworkAnonymizationKey`).
    pub(crate) fn id(self) -> u64 {
        self.0
    }
}

impl Default for PartitionNonce {
    fn default() -> Self {
        Self::new()
    }
}

/// Ключ раздела cookies (CHIPS, `net::CookiePartitionKey`): сайт верхнего уровня и есть ли на
/// пути к нему межсайтовый предок. Сравниваются все составляющие, в том числе тождества; порядок — как у
/// Chrome (в нём обходятся разделы хранилища).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CookiePartitionKey {
    /// Сайт без порта (`https://example.com`); у непрозрачного — `null`.
    #[serde(rename = "topLevelSite")]
    pub top_level_site: String,
    #[serde(rename = "hasCrossSiteAncestor")]
    pub has_cross_site_ancestor: bool,
    /// Тождество непрозрачного сайта верхнего уровня.
    #[serde(skip)]
    opaque_site: Option<PartitionNonce>,
    /// Тождество анонимного (credentialless) или fenced-кадра.
    #[serde(skip)]
    nonce: Option<PartitionNonce>,
}

impl Ord for CookiePartitionKey {
    /// Порядок полей ключа Chrome: сайт (у `SchemeHostPort` порт идёт первым), nonce, предок. Непрозрачный
    /// сайт — с пустыми портом, схемой и хостом, раньше прочих.
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        fn site(key: &CookiePartitionKey) -> (i32, &str, &str, Option<PartitionNonce>) {
            let (scheme, host) = key.top_level_site.split_once("://").unwrap_or_default();
            let port = untra_url::default_port_for_scheme(scheme.as_bytes()).max(0);
            (port, scheme, host, key.opaque_site)
        }
        (site(self), self.nonce, self.has_cross_site_ancestor, &self.top_level_site).cmp(&(
            site(other),
            other.nonce,
            other.has_cross_site_ancestor,
            &other.top_level_site,
        ))
    }
}

impl PartialOrd for CookiePartitionKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl CookiePartitionKey {
    /// Ключ обычного сайта.
    pub fn new(top_level_site: impl Into<String>, has_cross_site_ancestor: bool) -> Self {
        Self { top_level_site: top_level_site.into(), has_cross_site_ancestor, opaque_site: None, nonce: None }
    }

    /// Ключ анонимного или fenced-кадра с сайтом `frame_site`: неразделённые cookies ему не видны,
    /// а каждая поставленная попадает в раздел.
    pub fn with_nonce(frame_site: impl Into<String>, nonce: PartitionNonce) -> Self {
        Self { nonce: Some(nonce), ..Self::new(frame_site, true) }
    }

    /// Ключ под верхним уровнем с непрозрачным происхождением `site`.
    pub fn opaque(site: PartitionNonce, has_cross_site_ancestor: bool) -> Self {
        Self { opaque_site: Some(site), ..Self::new("null", has_cross_site_ancestor) }
    }

    /// Ключ документа верхнего уровня; у непрозрачного происхождения — `None`.
    pub fn top_level(url: &Url) -> Option<Self> {
        crate::cache::site(&Origin::from_url(url)).map(|site| Self::new(site, false))
    }

    pub fn nonce(&self) -> Option<PartitionNonce> {
        self.nonce
    }

    pub fn is_opaque(&self) -> bool {
        self.opaque_site.is_some()
    }

    /// Можно ли писать раздел на диск (`CookiePartitionKey::IsSerializeable`).
    pub fn is_serializable(&self) -> bool {
        self.nonce.is_none() && self.opaque_site.is_none()
    }
}

/// Отношение запроса к своему сайту (`CookieOptions::SameSiteCookieContext::ContextType`);
/// вычисляет его вызывающий.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SameSiteContext {
    /// `SAME_SITE_STRICT`: запрос своего сайта.
    SameSite,
    /// `SAME_SITE_LAX`: навигация верхнего уровня с другого сайта безопасным методом.
    CrossSiteTopLevelSafe,
    /// `SAME_SITE_LAX_METHOD_UNSAFE`: то же небезопасным методом.
    CrossSiteTopLevelUnsafe,
    /// `CROSS_SITE`: прочие межсайтовые запросы.
    CrossSite,
}

/// Основные поля cookie для обмена (CDP, `storageState`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CookieInfo {
    pub name: String,
    pub value: String,
    /// Хранилище выдаёт домен строчным и без ведущей точки.
    pub domain: String,
    pub path: String,
    pub secure: bool,
    #[serde(rename = "httpOnly")]
    pub http_only: bool,
    /// `Strict`, `Lax` или `None`; пусто при импорте — не указан.
    #[serde(default, rename = "sameSite")]
    pub same_site: String,
    /// Срок, секунды эпохи; `None` — до конца сеанса.
    #[serde(default)]
    pub expires: Option<i64>,
}

/// Схема источника cookie (`net::CookieSourceScheme`, CDP `Network.CookieSourceScheme`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CookieSourceScheme {
    #[default]
    Unset,
    NonSecure,
    Secure,
}

impl CookieSourceScheme {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unset => "Unset",
            Self::NonSecure => "NonSecure",
            Self::Secure => "Secure",
        }
    }
}

/// Приоритет cookie при вытеснении (`net::CookiePriority`, CDP `Network.CookiePriority`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CookiePriority {
    Low,
    #[default]
    Medium,
    High,
}

impl CookiePriority {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
        }
    }
}

/// Откуда поставлена cookie. Сведения справочные: выборку в Chrome 157 они не ограничивают
/// (`kEnablePortBoundCookies`, `kEnableSchemeBoundCookies` выключены).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CookieSource {
    pub scheme: CookieSourceScheme,
    pub port: i32,
}

impl CookieSource {
    pub const UNSET: Self = Self { scheme: CookieSourceScheme::Unset, port: PORT_UNSPECIFIED };

    /// Порт вне 0–65535 и не −1 становится [`PORT_INVALID`]
    /// (`CookieBase::ValidateAndAdjustSourcePort`).
    pub fn new(scheme: CookieSourceScheme, port: i32) -> Self {
        let known = port == PORT_UNSPECIFIED || u16::try_from(port).is_ok();
        Self { scheme, port: if known { port } else { PORT_INVALID } }
    }

    /// Источник cookie, поставленной с `url`; `secure` — есть ли у неё атрибут `Secure`. С ним
    /// `http` на порту 80 выглядит как `https` на 443 (`CanonicalCookie::Create`,
    /// `GetAndAdjustPortForTrustworthyUrls`).
    pub fn from_url(url: &Url, secure: bool) -> Self {
        let cryptographic = scope::is_cryptographic(url);
        let port = if url.has_port() {
            i32::from(url.port())
        } else {
            untra_url::default_port_for_scheme(url.protocol().as_bytes())
        };
        let disguised = secure && port == 80 && matches!(url.protocol(), "http" | "ws");
        let scheme = if secure || cryptographic { CookieSourceScheme::Secure } else { CookieSourceScheme::NonSecure };
        Self::new(scheme, if disguised { 443 } else { port })
    }
}

impl Default for CookieSource {
    fn default() -> Self {
        Self::UNSET
    }
}

/// Полные сведения о cookie (CDP `Network.Cookie`).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CookieDetails {
    pub info: CookieInfo,
    /// Доля секунды срока сверх `info.expires`, микросекунды.
    pub expires_fraction_us: u32,
    /// Поставлена без `Domain`: видна только самому хосту.
    pub host_only: bool,
    /// `SameSite` не указан или не распознан (действует как `Lax` с послаблением на 2 минуты).
    pub same_site_unspecified: bool,
    pub source: CookieSource,
    pub priority: CookiePriority,
    /// Раздел; `None` — неразделённая.
    pub partition_key: Option<CookiePartitionKey>,
}

impl CookieDetails {
    /// Сведения с источником и приоритетом по умолчанию, вне раздела.
    pub fn new(info: CookieInfo, host_only: bool) -> Self {
        Self {
            same_site_unspecified: info.same_site.is_empty(),
            info,
            expires_fraction_us: 0,
            host_only,
            source: CookieSource::UNSET,
            priority: CookiePriority::default(),
            partition_key: None,
        }
    }

    /// Домен в записи Chrome (`CookieBase::Domain`): у доменной — с точкой впереди.
    pub fn domain(&self) -> String {
        if self.host_only { self.info.domain.clone() } else { format!(".{}", self.info.domain) }
    }
}

/// Запись `cookieStore` (`network::mojom::RestrictedCanonicalCookieParams`): всегда `Secure`, никогда не
/// `HttpOnly`, приоритет средний.
#[derive(Debug, Clone)]
pub struct ScriptCookieWrite {
    pub name: String,
    pub value: String,
    /// Атрибут `Domain`; пусто — cookie хоста.
    pub domain: String,
    /// Пусто — путь по умолчанию от URL документа.
    pub path: String,
    /// Срок, микросекунды эпохи; `None` — до конца сеанса.
    pub expires: Option<i64>,
    /// `Strict`, `Lax` или `None`.
    pub same_site: String,
    /// В раздел документа.
    pub partitioned: bool,
}

/// Путь по умолчанию для пути запроса (RFC 6265bis, «default-path»; `CanonPathWithString`).
pub fn default_cookie_path(request_path: &str) -> String {
    match request_path.rfind('/') {
        Some(end) if end > 0 && request_path.starts_with('/') => request_path[..end].to_string(),
        _ => "/".to_string(),
    }
}

/// Хранилище cookies. Каждый вызов — одна операция: другие потоки не видят её середины.
#[derive(Default)]
pub struct CookieJar {
    store: Mutex<Store>,
    feed: Arc<Feed>,
}

impl CookieJar {
    pub fn new() -> Self {
        Self::default()
    }

    /// Блокировка, пережившая чужую панику: `Store` согласован после каждого своего шага.
    fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Операция, которая может изменить cookies; подписчики узнают о ней здесь и только здесь.
    fn change<R>(&self, operation: impl FnOnce(&mut Store) -> R) -> R {
        let mut store = self.store();
        let result = operation(&mut store);
        self.feed.publish(&mut store, None);
        drop(store);
        self.feed.drain();
        result
    }

    /// То же с ответом: `done` зовётся раньше уведомлений об этой операции и после ответов и
    /// уведомлений прежних.
    fn answer<R: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut Store) -> R,
        done: impl FnOnce(R) + Send + 'static,
    ) {
        let mut store = self.store();
        let result = operation(&mut store);
        self.feed.publish(&mut store, Some(Box::new(move || done(result))));
        drop(store);
        self.feed.drain();
    }

    /// Строка `Set-Cookie` ответа с `url`; негодная молча отвергается.
    pub fn set_cookie(&self, line: &str, url: &Url) {
        self.set_cookie_partitioned(line, url, None);
    }

    /// То же в контексте с ключом раздела; `None` — раздел неизвестен.
    pub fn set_cookie_partitioned(&self, line: &str, url: &Url, partition: Option<&CookiePartitionKey>) {
        self.set_response_cookie(line, url, partition, None);
    }

    /// То же для ответа с заголовком `Date`: `server_time` — его значение, микросекунды эпохи.
    pub(crate) fn set_response_cookie(
        &self,
        line: &str,
        url: &Url,
        partition: Option<&CookiePartitionKey>,
        server_time: Option<i64>,
    ) {
        let now = Moment::now();
        let writer = Writer { secure_origin: scope::may_use_secure(url), script: false };
        if let Some(cookie) = cookie_from_line(line, url, partition, writer, now, server_time) {
            self.change(|store| store.set(cookie, writer, now));
        }
    }

    /// Запись скрипта (`document.cookie = …`): без доступа к `HttpOnly`.
    pub fn set_cookie_from_js(&self, line: &str, url: &Url) {
        self.set_cookie_from_js_partitioned(line, url, None);
    }

    /// То же в документе с ключом раздела.
    pub fn set_cookie_from_js_partitioned(&self, line: &str, url: &Url, partition: Option<&CookiePartitionKey>) {
        self.set_script_cookie(line, url, SameSiteContext::SameSite, partition);
    }

    /// То же в контексте документа `context`.
    pub(crate) fn set_script_cookie(
        &self,
        line: &str,
        url: &Url,
        context: SameSiteContext,
        partition: Option<&CookiePartitionKey>,
    ) {
        let now = Moment::now();
        let writer = Writer { secure_origin: scope::may_use_secure(url), script: true };
        if let Some(cookie) = cookie_from_line(line, url, partition, writer, now, None)
            && cookie.may_be_set_in(context)
        {
            self.change(|store| store.set(cookie, writer, now));
        }
    }

    /// Заголовок `Cookie` запроса своего сайта к `url`.
    pub fn get_cookie_header(&self, url: &Url) -> String {
        self.get_cookie_header_same_site(url)
    }

    /// То же, что [`CookieJar::get_cookie_header`].
    pub fn get_cookie_header_same_site(&self, url: &Url) -> String {
        self.get_cookie_header_in_context(url, SameSiteContext::SameSite)
    }

    /// Заголовок в контексте `context`, без разделённых cookies.
    pub fn get_cookie_header_in_context(&self, url: &Url, context: SameSiteContext) -> String {
        self.get_cookie_header_partitioned(url, context, None)
    }

    /// Заголовок в контексте `context` с cookies раздела `partition`.
    pub fn get_cookie_header_partitioned(
        &self,
        url: &Url,
        context: SameSiteContext,
        partition: Option<&CookiePartitionKey>,
    ) -> String {
        self.change(|store| store.read(url, Reader::Request(context), partition, Moment::now()))
    }

    /// Cookies, которые ушли бы в запросе своего сайта к `url`, с полными сведениями; просмотр —
    /// не доступ (`CookieManager::GetCookieList` с `CookieOptions::MakeAllInclusive`).
    pub fn cookies_for_url(&self, url: &Url, partition: Option<&CookiePartitionKey>) -> Vec<CookieDetails> {
        self.change(|store| {
            let found = store.matching(url, Reader::Request(SameSiteContext::SameSite), partition, Moment::now());
            found.into_iter().map(Cookie::details).collect()
        })
    }

    /// Значение `document.cookie`, без разделённых cookies.
    pub fn get_js_visible_cookies(&self, url: &Url) -> String {
        self.get_js_visible_cookies_partitioned(url, None)
    }

    /// Значение `document.cookie` документа с ключом раздела `partition`.
    pub fn get_js_visible_cookies_partitioned(&self, url: &Url, partition: Option<&CookiePartitionKey>) -> String {
        self.script_cookies(url, SameSiteContext::SameSite, partition)
    }

    /// То же в контексте документа `context`.
    pub(crate) fn script_cookies(
        &self,
        url: &Url,
        context: SameSiteContext,
        partition: Option<&CookiePartitionKey>,
    ) -> String {
        self.change(|store| store.read(url, Reader::Script(context), partition, Moment::now()))
    }

    /// Cookies, видимые скрипту документа, в порядке `document.cookie`
    /// (`RestrictedCookieManager::GetAllForUrl`); `name` — только с этим именем.
    pub(crate) fn list_for_script(
        &self,
        url: &Url,
        context: SameSiteContext,
        partition: Option<&CookiePartitionKey>,
        name: Option<&str>,
        done: impl FnOnce(Vec<CookieDetails>) + Send + 'static,
    ) {
        let list = |store: &mut Store| -> Vec<CookieDetails> {
            let found = store.list_for_script(url, context, partition, Moment::now());
            found.into_iter().filter(|c| name.is_none_or(|name| c.name == name)).map(Cookie::details).collect()
        };
        self.answer(list, done);
    }

    /// Запись `cookieStore` (`RestrictedCookieManager::SetCanonicalCookie`); `done(false)` — отказ.
    pub(crate) fn write_from_script(
        &self,
        url: &Url,
        context: SameSiteContext,
        partition: Option<&CookiePartitionKey>,
        write: ScriptCookieWrite,
        done: impl FnOnce(bool) + Send + 'static,
    ) {
        let now = Moment::now();
        let writer = Writer { secure_origin: scope::may_use_secure(url), script: true };
        let cookie = cookie_from_write(write, url, partition, writer, now).filter(|c| c.may_be_set_in(context));
        self.answer(|store| cookie.is_some_and(|cookie| store.set(cookie, writer, now)), done);
    }

    /// Подписка скрипта документа на изменения cookies, которые он вправе прочесть.
    pub(crate) fn subscribe(
        &self,
        url: &Url,
        context: SameSiteContext,
        partition: Option<&CookiePartitionKey>,
        on_change: Box<dyn Fn(CookieChange) + Send + Sync>,
    ) -> CookieSubscription {
        self.feed.subscribe(&mut self.store(), url, context, partition, on_change)
    }

    /// Все неистёкшие cookies: длинный путь раньше, при равной длине — раньше созданная.
    pub fn get_all_cookies(&self) -> Vec<CookieInfo> {
        self.change(|store| store.all(Moment::now()).into_iter().map(Cookie::info).collect())
    }

    /// То же с полными сведениями.
    pub fn get_all_cookie_details(&self) -> Vec<CookieDetails> {
        self.change(|store| store.all(Moment::now()).into_iter().map(Cookie::details).collect())
    }

    /// Импорт доменных cookies.
    pub fn import_cookies(&self, cookies: Vec<CookieInfo>) {
        self.import_cookies_with_scope(cookies.into_iter().map(|info| (info, false)));
    }

    /// Импорт с заданной областью: второй элемент пары — «только хост».
    pub fn import_cookies_with_scope(&self, cookies: impl IntoIterator<Item = (CookieInfo, bool)>) {
        self.import_cookie_details(cookies.into_iter().map(|(info, host_only)| CookieDetails::new(info, host_only)));
    }

    /// Импорт с полными сведениями; негодные записи пропускаются.
    pub fn import_cookie_details(&self, cookies: impl IntoIterator<Item = CookieDetails>) {
        // Итератор — чужой код: он проходит до блокировки.
        let cookies: Vec<Cookie> = cookies.into_iter().filter_map(cookie_from_details).collect();
        let now = Moment::now();
        self.change(|store| {
            for cookie in cookies {
                store.set(cookie, Writer::TRUSTED, now);
            }
        });
    }

    /// Удаление по имени во всех разделах. `domain` сравнивается точно (без поддоменов), пустой —
    /// любой; `path` `None` — любой.
    pub fn delete_cookies_filtered(&self, name: &str, domain: &str, path: Option<&str>) {
        let domain = scope::plain_domain(domain);
        self.change(|store| {
            store.remove_if(|c| {
                c.name == name && (domain.is_empty() || c.domain == domain) && path.is_none_or(|p| c.path == p)
            });
        });
    }

    /// Удаление одной cookie: имя, домен с признаком «только хост», путь и раздел — как в `cookie`
    /// (`CookieMonster::DeleteCanonicalCookie`).
    pub fn delete_cookie(&self, cookie: &CookieDetails) {
        let c = &cookie.info;
        self.change(|store| {
            store.remove_if(|o| {
                (&o.name, &o.domain, o.host_only, &o.path, &o.partition)
                    == (&c.name, &c.domain, cookie.host_only, &c.path, &cookie.partition_key)
            });
        });
    }

    /// Удаление cookies сайта `url` по `Clear-Site-Data` (`ClearSiteDataHandler`): всего
    /// регистрируемого домена хоста — неразделённых и раздела `partition`; из анонимного кадра —
    /// только раздела.
    pub(crate) fn remove_site(&self, url: &Url, partition: Option<&CookiePartitionKey>) {
        self.change(|store| store.remove_site(url.host(), partition));
    }

    /// Удаление всех cookies.
    pub fn clear(&self) {
        self.change(|store| store.remove_if(|_| true));
    }

    /// Запись всех неистёкших cookies, в том числе сессионных, в файл `path`; разделы, живущие
    /// только в памяти, не пишутся. Файл появляется целиком или остаётся прежним.
    pub fn save_to_file(&self, path: &Path) -> Result<(), std::io::Error> {
        self.save_snapshot(path).map(|_| ())
    }

    /// То же; возвращает номер последнего изменения, вошедшего в файл ([`CookieJar::changes`]).
    pub(crate) fn save_snapshot(&self, path: &Path) -> Result<u64, std::io::Error> {
        // Снимок: диск не держит блокировку.
        let (mut records, changes) = {
            let store = self.store();
            let records: Vec<file::Record> = store
                .live(Moment::now())
                .filter(|c| c.partition.as_ref().is_none_or(CookiePartitionKey::is_serializable))
                .map(file::Record::from)
                .collect();
            (records, store.changes())
        };
        records.sort_by_key(file::Record::created);
        file::write(path, &records)?;
        Ok(changes)
    }

    /// Отмечает изменение, не меняя cookies.
    pub(crate) fn touch(&self) {
        self.store().touch();
    }

    /// Номер последнего изменения хранилища.
    pub(crate) fn changes(&self) -> u64 {
        self.store().changes()
    }

    /// Добавление cookies из файла; возвращает число записей в нём, `Ok(0)` — файла нет. Негодная
    /// запись пропускается. Файл — не массив JSON: ошибка `InvalidData`, хранилище не меняется.
    pub fn load_from_file(&self, path: &Path) -> Result<usize, std::io::Error> {
        self.load_records(path).map(|(count, _)| count)
    }

    /// То же; второе число — сколько записей пропущено: следующее сохранение их сотрёт.
    pub(crate) fn load_records(&self, path: &Path) -> Result<(usize, usize), std::io::Error> {
        let (records, count) = file::read(path)?;
        let mut skipped = count - records.len();
        let now = Moment::now();
        let (mut kept, mut new) = (Vec::new(), Vec::new());
        for record in records {
            let times = record.times();
            let Some(cookie) = cookie_from_details(record.into()) else {
                skipped += 1;
                continue;
            };
            match times {
                Some(times) => kept.push((cookie, times)),
                None => new.push(cookie),
            }
        }
        self.change(|store| {
            store.restore_all(kept, now);
            // Записи без времени — новый импорт: в порядке файла.
            for cookie in new {
                store.set(cookie, Writer::TRUSTED, now);
            }
        });
        Ok((count, skipped))
    }
}

/// Cookie из строки, принятой с `url` (`CanonicalCookie::Create`); `None` — отвергнута.
fn cookie_from_line(
    line: &str,
    url: &Url,
    partition: Option<&CookiePartitionKey>,
    writer: Writer,
    now: Moment,
    server_time: Option<i64>,
) -> Option<Cookie> {
    let line = Line::parse(line)?;
    if (writer.script && line.http_only) || (line.secure && !writer.secure_origin) {
        return None;
    }
    // Без имени `=` в значении сделал бы заголовок неоднозначным.
    if line.name.is_empty() && line.value.contains('=') {
        return None;
    }
    if line.same_site == SameSite::None && !line.secure {
        return None;
    }
    let host_shape = line.path == "/" && scope::is_undomained(url, line.domain);
    if !scope::prefix_rules_hold(line.name, line.value, line.secure, line.http_only, host_shape) {
        return None;
    }
    let (domain, host_only) = scope::cookie_domain(url, line.domain)?;
    // `IsCookiePartitionedValid`: раздел требует `Secure`; раздел с nonce берёт всё.
    let partition = partition.filter(|key| line.partitioned || key.nonce.is_some());
    if partition.is_some_and(|key| key.nonce.is_none()) && !line.secure {
        return None;
    }
    let path = if line.path.starts_with('/') { line.path.to_string() } else { default_cookie_path(url.path()) };
    Some(Cookie {
        name: line.name.to_string(),
        value: line.value.to_string(),
        domain,
        path,
        host_only,
        secure: line.secure,
        http_only: line.http_only,
        same_site: line.same_site,
        expires: line.expires(now.micros(), server_time),
        source: CookieSource::from_url(url, line.secure),
        priority: line.priority,
        partition: partition.cloned(),
        times: Times::default(),
    })
}

/// Cookie из записи `cookieStore` документа `url` (`CanonicalCookie::CreateSanitizedCookie`, затем поля
/// источника из `RestrictedCookieManager::SetCanonicalCookie`); `None` — отвергнута.
fn cookie_from_write(
    write: ScriptCookieWrite,
    url: &Url,
    partition: Option<&CookiePartitionKey>,
    writer: Writer,
    now: Moment,
) -> Option<Cookie> {
    let ScriptCookieWrite { name, value, domain: attribute, path, expires, same_site, partitioned } = write;
    if !writer.secure_origin || url.host().starts_with('.') {
        return None;
    }
    if !line::is_canonical_pair(&name, &value) || name.len() + value.len() > MAX_COOKIE_NAME_PLUS_VALUE_SIZE {
        return None;
    }
    if !line::is_attribute_value(&attribute) || line::has_control(&attribute) {
        return None;
    }
    if attribute.len() > MAX_COOKIE_ATTRIBUTE_VALUE_SIZE {
        return None;
    }
    let (domain, host_only) = scope::cookie_domain(url, &attribute)?;
    let path = if path.is_empty() {
        default_cookie_path(url.path())
    } else {
        // Прочие управляющие символы пути кодируются, а не отвергаются.
        let encoded = (path.starts_with('/') && line::is_attribute_value(&path)).then(|| scope::encoded_path(url, &path))??;
        if encoded.len() > MAX_COOKIE_ATTRIBUTE_VALUE_SIZE {
            return None;
        }
        encoded
    };
    let host_shape = path == "/" && scope::is_undomained(url, &attribute);
    if !scope::prefix_rules_hold(&name, &value, true, false, host_shape) {
        return None;
    }
    Some(Cookie {
        name,
        value,
        domain,
        path,
        host_only,
        secure: true,
        http_only: false,
        same_site: SameSite::from_attribute(&same_site)?,
        expires: expires.map(|at| line::capped_expiry(at, now.micros())),
        // Источник — происхождение документа, без поправки на `Secure`.
        source: CookieSource::from_url(url, false),
        priority: CookiePriority::Medium,
        partition: partition.filter(|key| partitioned || key.nonce.is_some()).cloned(),
        times: Times::default(),
    })
}

/// Cookie из импортированной записи (ср. `CanonicalCookie::CreateSanitizedCookie`): URL нет, а
/// символы и длины проверил вызывающий. `None` — запись негодна.
fn cookie_from_details(details: CookieDetails) -> Option<Cookie> {
    let CookieDetails { info, expires_fraction_us, host_only, same_site_unspecified, source, priority, partition_key } =
        details;
    let domain = scope::plain_domain(&info.domain);
    if domain.is_empty() {
        return None;
    }
    // Публичный суффикс и IP-адрес не раздают cookies поддоменам, как бы ни были записаны.
    let forced_host_only = scope::is_host_only_domain(&domain);
    let path = if info.path.is_empty() { "/".to_string() } else { info.path };
    let undotted = !info.domain.trim_start().starts_with('.');
    let host_shape = path == "/" && (host_only || (forced_host_only && undotted));
    if !scope::prefix_rules_hold(&info.name, &info.value, info.secure, info.http_only, host_shape) {
        return None;
    }
    let attribute = info.same_site.trim();
    let same_site = if same_site_unspecified || attribute.is_empty() {
        SameSite::Unspecified
    } else {
        SameSite::from_attribute(attribute).unwrap_or(SameSite::Lax)
    };
    let needs_secure = same_site == SameSite::None || partition_key.as_ref().is_some_and(|key| key.nonce.is_none());
    if needs_secure && !info.secure {
        return None;
    }
    Some(Cookie {
        name: info.name,
        value: info.value,
        domain,
        path,
        host_only: host_only || forced_host_only,
        secure: info.secure,
        http_only: info.http_only,
        same_site,
        expires: info
            .expires
            .filter(|&at| at >= 0)
            .map(|at| at.saturating_mul(1_000_000).saturating_add(expires_fraction_us.min(999_999).into())),
        source: CookieSource::new(source.scheme, source.port),
        priority,
        partition: partition_key,
        times: Times::default(),
    })
}
