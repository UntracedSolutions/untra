//! Хранение cookies: замена, выборка, время доступа и вытеснение
//! (`net/cookies/cookie_monster.cc`, `cookie_base.cc`).

use std::{
    cell::Cell,
    cmp::Reverse,
    collections::{BTreeMap, HashMap},
    time::{SystemTime, UNIX_EPOCH},
};

use untra_url::Url;

use super::{
    CookieChangeCause, CookieDetails, CookieInfo, CookiePartitionKey, CookiePriority, CookieSource, SameSiteContext,
    feed::Log, scope,
};
use crate::{registrable_domain, subresource::host_ip};

/// Предел неразделённых cookies группы и сколько снимается сверх него (`kDomainMaxCookies`,
/// `kDomainPurgeCookies`).
pub(super) const DOMAIN_MAX_COOKIES: usize = 180;
pub(super) const DOMAIN_PURGE_COOKIES: usize = 30;
/// То же для всех неразделённых (`kMaxCookies`, `kPurgeCookies`).
pub(super) const MAX_COOKIES: usize = 3300;
pub(super) const PURGE_COOKIES: usize = 300;
/// Общая чистка не трогает cookies с доступом не раньше этого срока (`kSafeFromGlobalPurgeDays`).
pub(super) const SAFE_FROM_GLOBAL_PURGE_US: u64 = 30 * 24 * 60 * 60 * 1_000_000;
/// Пределы группы внутри раздела (`kPerPartitionDomainMaxCookies`,
/// `kPerPartitionDomainMaxCookieBytes`).
pub(super) const PER_PARTITION_DOMAIN_MAX_COOKIES: usize = 180;
pub(super) const PER_PARTITION_DOMAIN_MAX_COOKIE_BYTES: usize = 10240;

/// Время доступа обновляется не чаще (`kDefaultAccessUpdateThresholdSeconds`).
const ACCESS_UPDATE_US: u64 = 60 * 1_000_000;
/// Сколько cookie без `SameSite` ходит с межсайтовым POST (`kLaxAllowUnsafeMaxAge`).
const LAX_ALLOW_UNSAFE_US: u64 = 2 * 60 * 1_000_000;

/// Показание часов, микросекунды эпохи.
#[derive(Clone, Copy)]
pub(super) struct Moment(pub u64);

impl Moment {
    pub fn now() -> Self {
        let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        Self(u64::try_from(since.as_micros()).unwrap_or(u64::MAX))
    }

    /// То же число со знаком: в нём хранятся и сравниваются сроки.
    pub fn micros(self) -> i64 {
        i64::try_from(self.0).unwrap_or(i64::MAX)
    }

    #[cfg(test)]
    pub fn seconds(self) -> i64 {
        self.micros() / 1_000_000
    }

    fn since(self, us: u64) -> u64 {
        self.0.saturating_sub(us)
    }
}

/// Атрибут `SameSite` (`net::CookieSameSite`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum SameSite {
    #[default]
    Unspecified,
    None,
    Lax,
    Strict,
}

impl SameSite {
    /// `StringToCookieSameSite`; `None` — значение не из трёх известных.
    pub fn from_attribute(value: &str) -> Option<Self> {
        [Self::None, Self::Lax, Self::Strict].into_iter().find(|s| value.eq_ignore_ascii_case(s.as_str()))
    }

    /// Не указанный выдаётся как `Lax`.
    fn as_str(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Lax | Self::Unspecified => "Lax",
            Self::Strict => "Strict",
        }
    }
}

/// Хранимая cookie.
#[derive(Clone)]
pub(super) struct Cookie {
    pub name: String,
    pub value: String,
    /// Строчный, без ведущей точки.
    pub domain: String,
    pub path: String,
    pub host_only: bool,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: SameSite,
    /// Микросекунды эпохи; `None` — до конца сеанса.
    pub expires: Option<i64>,
    pub source: CookieSource,
    pub priority: CookiePriority,
    pub partition: Option<CookiePartitionKey>,
    pub times: Times,
}

/// Время создания и последнего доступа, микросекунды эпохи. Доступ меняет и чтение.
#[derive(Clone, Default)]
pub(super) struct Times {
    pub created: u64,
    pub accessed: Cell<u64>,
}

impl Cookie {
    fn is_expired(&self, now: Moment) -> bool {
        self.expires.is_some_and(|at| at <= now.micros())
    }

    /// Та же cookie внутри раздела (`CookieBase::UniqueKey`): «только хост» и доменная — разные.
    fn is_same(&self, other: &Self) -> bool {
        self.name == other.name
            && self.domain == other.domain
            && self.host_only == other.host_only
            && self.path == other.path
    }

    /// Неотличима ли для сайта тождественная cookie (`CanonicalCookie::IsWebEquivalentTo`).
    fn is_web_equivalent(&self, other: &Self) -> bool {
        (&self.value, self.secure, self.same_site, self.http_only, self.expires)
            == (&other.value, other.secure, other.same_site, other.http_only, other.expires)
    }

    /// Место строки в таблице Chrome: `host_key` (у доменной — с точкой) и остальные столбцы уникального
    /// индекса (`cookies_unique_index`); неразделённая — с пустым `top_frame_site_key`.
    fn row_key(&self) -> (String, Option<(String, bool)>, String, String, u8, i32) {
        let host_key = format!("{}{}", if self.host_only { "" } else { "." }, self.domain);
        let partition = self.partition.as_ref().map(|key| (key.top_level_site.clone(), key.has_cross_site_ancestor));
        (host_key, partition, self.name.clone(), self.path.clone(), self.source.scheme as u8, self.source.port)
    }

    /// Порядок вытеснения: давно использованные первыми (`LRACookieSorter`).
    fn age_key(&self) -> (u64, u64) {
        (self.times.accessed.get(), self.times.created)
    }

    fn size(&self) -> usize {
        self.name.len() + self.value.len()
    }

    /// `IsDomainMatch`; адрес совпадает только сам с собой.
    fn matches_host(&self, host: &str, host_is_ip: bool) -> bool {
        if self.host_only || host_is_ip { self.domain == host } else { scope::is_subdomain(host, &self.domain) }
    }

    /// `CookieBase::IncludeForRequestURL`, часть о `SameSite`.
    fn allowed_in(&self, context: SameSiteContext, now: Moment) -> bool {
        match (context, self.same_site) {
            (SameSiteContext::SameSite, _) | (_, SameSite::None) => true,
            (SameSiteContext::CrossSiteTopLevelSafe, same_site) => same_site != SameSite::Strict,
            (SameSiteContext::CrossSiteTopLevelUnsafe, SameSite::Unspecified) => {
                now.since(self.times.created) <= LAX_ALLOW_UNSAFE_US
            }
            (SameSiteContext::CrossSiteTopLevelUnsafe | SameSiteContext::CrossSite, _) => false,
        }
    }

    /// Домен, путь и `Secure` против URL (`CookieBase::IncludeForRequestURL`).
    pub fn reaches(&self, host: &str, host_is_ip: bool, path: &str, secure_origin: bool) -> bool {
        self.matches_host(host, host_is_ip) && scope::is_on_path(&self.path, path) && (secure_origin || !self.secure)
    }

    /// `HttpOnly` и `SameSite` против читателя.
    pub fn is_open_to(&self, reader: Reader, now: Moment) -> bool {
        match reader {
            Reader::Request(context) => self.allowed_in(context, now),
            Reader::Script(context) => !self.http_only && self.allowed_in(context, now),
        }
    }

    /// `InternalUpdateCookieAccessTime`.
    fn touch(&self, now: Moment) {
        if now.since(self.times.accessed.get()) >= ACCESS_UPDATE_US {
            self.times.accessed.set(now.0);
        }
    }

    /// `CookieBase::IsSetPermittedInContext`, часть о `SameSite`: межсайтовый контекст ставит только
    /// `SameSite=None`.
    pub fn may_be_set_in(&self, context: SameSiteContext) -> bool {
        context != SameSiteContext::CrossSite || self.same_site == SameSite::None
    }

    pub fn info(&self) -> CookieInfo {
        CookieInfo {
            name: self.name.clone(),
            value: self.value.clone(),
            domain: self.domain.clone(),
            path: self.path.clone(),
            secure: self.secure,
            http_only: self.http_only,
            same_site: self.same_site.as_str().to_string(),
            expires: self.expires.map(|at| at.div_euclid(1_000_000)),
        }
    }

    pub fn details(&self) -> CookieDetails {
        CookieDetails {
            info: self.info(),
            expires_fraction_us: self.expires.map_or(0, |at| at.rem_euclid(1_000_000) as u32),
            host_only: self.host_only,
            same_site_unspecified: self.same_site == SameSite::Unspecified,
            source: self.source,
            priority: self.priority,
            partition_key: self.partition.clone(),
        }
    }
}

/// Кто пишет cookie.
#[derive(Clone, Copy)]
pub(super) struct Writer {
    /// Вправе распоряжаться `Secure` cookies.
    pub secure_origin: bool,
    /// Скрипт: `HttpOnly` cookies ему недоступны.
    pub script: bool,
}

impl Writer {
    /// Отладчик и файл сессии.
    pub const TRUSTED: Self = Self { secure_origin: true, script: false };

    /// Мешает ли существующая cookie записать `new` (`MaybeDeleteEquivalentCookieAndUpdateStatus`).
    fn is_blocked_by(self, old: &Cookie, new: &Cookie) -> bool {
        // «Leave Secure Cookies Alone»: `IsEquivalentForSecureCookieMatching`.
        let shadows_secure = !self.secure_origin
            && old.secure
            && old.name == new.name
            && (scope::is_subdomain(&old.domain, &new.domain) || scope::is_subdomain(&new.domain, &old.domain))
            && scope::is_on_path(&old.path, &new.path);
        shadows_secure || (self.script && old.http_only && old.is_same(new))
    }
}

/// Кто читает cookies.
#[derive(Clone, Copy)]
pub(super) enum Reader {
    /// Запрос с данным контекстом.
    Request(SameSiteContext),
    /// `document.cookie` и `cookieStore` в документе с данным контекстом.
    Script(SameSiteContext),
}

/// Cookies по группам: группа — регистрируемый домен или, если его нет, сам домен. Порядок обхода —
/// как у `CookieMap` (`std::multimap`): группы по имени, внутри — в порядке вставки, а перезаписанная
/// cookie вставляется заново. Он виден при равных пути и времени создания ([`in_order`]).
type Groups = BTreeMap<String, Vec<Cookie>>;

/// `CookieMonster::GetKey`.
fn group_of(domain: &str) -> String {
    registrable_domain(domain).unwrap_or_else(|| domain.to_string())
}

/// `IncludeUnpartitionedCookies`: анонимный кадр видит только свой раздел.
pub(super) fn sees_unpartitioned(partition: Option<&CookiePartitionKey>) -> bool {
    partition.is_none_or(|key| key.nonce().is_none())
}

/// `CookieMonster::CookieSorter`: длинный путь раньше, при равной длине — раньше созданная, при равном
/// времени — порядок обхода хранилища (сначала неразделённые, `CookieMonster::GetAllCookies`).
fn in_order(mut cookies: Vec<&Cookie>) -> Vec<&Cookie> {
    cookies.sort_by_key(|c| (Reverse(c.path.len()), c.times.created));
    cookies
}

/// Доменная cookie на `localhost` бывает только из импорта; `*.localhost` — другие группы.
const LOCALHOST: &str = "localhost";

pub(super) struct Store {
    unpartitioned: Groups,
    partitions: BTreeMap<CookiePartitionKey, Groups>,
    /// Последнее выданное или загруженное время создания.
    last_created: u64,
    /// Не позже самого раннего доступа к неразделённой cookie (`earliest_access_time_`): пока он
    /// недавний, общей чистке делать нечего.
    earliest_access: u64,
    /// Номер последнего изменения, которое должно попасть в файл ([`Store::changes`]).
    changes: u64,
    /// Изменения для подписчиков: сюда попадает каждая вставка и каждое удаление.
    log: Log,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            unpartitioned: Groups::new(),
            partitions: BTreeMap::new(),
            last_created: 0,
            earliest_access: u64::MAX,
            changes: 0,
            log: Log::default(),
        }
    }
}

impl Store {
    /// Запись cookie (`CookieMonster::SetCanonicalCookie`): замена тождественной, у истёкшей —
    /// только удаление, затем чистка. Времена проставляются здесь.
    ///
    /// Истёкшие заранее не убираются: `MaybeDeleteEquivalentCookieAndUpdateStatus`
    /// (`cookie_monster.cc:1482`) перебирает всё, что лежит в группе, а `GarbageCollect` (:1842) идёт
    /// после вставки. Истёкшая cookie, которую ещё не вычистили чтение ([`Store::read`],
    /// [`Store::drop_expired`]) или предел, защищает `Secure` и `HttpOnly` и передаёт время создания.
    ///
    /// `false` — запись отвергнута: ей мешает существующая cookie.
    pub fn set(&mut self, mut cookie: Cookie, writer: Writer, now: Moment) -> bool {
        let created = now.0.max(self.last_created.saturating_add(1));
        self.last_created = created;
        cookie.times = Times { created, accessed: Cell::new(created) };
        let group = group_of(&cookie.domain);
        let partition = cookie.partition.clone();
        let Self { unpartitioned, partitions, log, .. } = self;
        let bucket = bucket_of(unpartitioned, partitions, partition.as_ref(), &group);
        if bucket.iter().any(|old| writer.is_blocked_by(old, &cookie)) {
            return false;
        }
        let expired = cookie.is_expired(now);
        let mut cause = CookieChangeCause::Inserted;
        if let Some(i) = bucket.iter().position(|old| old.is_same(&cookie)) {
            let old = bucket.remove(i);
            if old.value == cookie.value {
                // То же значение не омолаживает cookie.
                cookie.times.created = old.times.created;
                cause = if old.is_web_equivalent(&cookie) {
                    CookieChangeCause::InsertedNoChangeOverwrite
                } else {
                    CookieChangeCause::InsertedNoValueChangeOverwrite
                };
            }
            log.removed(old, if expired { CookieChangeCause::ExpiredOverwrite } else { CookieChangeCause::Overwrite });
        }
        if !expired {
            log.inserted(&cookie, cause);
            bucket.push(cookie);
        }
        if partition.is_some() {
            purge_partitioned(bucket, now, log);
        } else {
            purge_group(bucket, now, log);
        }
        let emptied = bucket.is_empty();
        self.changes += 1;
        if partition.is_none() {
            self.earliest_access = self.earliest_access.min(created);
            self.purge_all(now);
        }
        if emptied {
            self.drop_empty();
        }
        true
    }

    /// Изменения, ещё не розданные подписчикам.
    pub fn log(&mut self) -> &mut Log {
        &mut self.log
    }

    /// Номер последнего изменения: растёт под той же блокировкой, что и само изменение, поэтому снимок с
    /// этим номером содержит все изменения до него. Время доступа и уборка истёкших не считаются.
    pub fn changes(&self) -> u64 {
        self.changes
    }

    pub fn touch(&mut self) {
        self.changes += 1;
    }

    /// Возвращение cookies файла в порядке загрузки Chrome: база читается по ключам, а строки ключа — по
    /// `host_key` и уникальному индексу таблицы (`SQLitePersistentCookieStore::Backend::LoadCookiesForKey`).
    /// Из тождественных остаётся созданная позже, при равном времени — первая
    /// (`CookieMonster::TrimDuplicateCookiesForKey`).
    pub fn restore_all(&mut self, mut cookies: Vec<(Cookie, Times)>, now: Moment) {
        cookies.sort_by_cached_key(|(cookie, _)| cookie.row_key());
        // Тождественные в этом порядке — соседи.
        cookies.dedup_by(|next, kept| {
            let duplicate = next.0.is_same(&kept.0) && next.0.partition == kept.0.partition;
            if duplicate && next.1.created > kept.1.created {
                std::mem::swap(next, kept);
            }
            duplicate
        });
        for (cookie, times) in cookies {
            self.restore(cookie, times, now);
        }
    }

    /// Возвращение cookie с её временами: без наследования и чистки, пределы сработают
    /// при следующей записи (`CookieMonster::StoreLoadedCookies`). Истёкшая только удаляет
    /// тождественную. Подписчикам загрузка не видна (`dispatch_change = false`).
    ///
    /// Время создания новых cookies не уходит вперёд часов, даже если загруженная — из будущего
    /// (`CanonicalCookie::Create` берёт `Time::Now()`).
    fn restore(&mut self, mut cookie: Cookie, times: Times, now: Moment) {
        self.changes += 1;
        self.last_created = self.last_created.max(times.created.min(now.0));
        if cookie.partition.is_none() {
            self.earliest_access = self.earliest_access.min(times.accessed.get());
        }
        cookie.times = times;
        let group = group_of(&cookie.domain);
        let bucket = bucket_of(&mut self.unpartitioned, &mut self.partitions, cookie.partition.as_ref(), &group);
        bucket.retain(|old| !old.is_same(&cookie));
        if !cookie.is_expired(now) {
            bucket.push(cookie);
        } else if bucket.is_empty() {
            self.drop_empty();
        }
    }

    fn drop_empty(&mut self) {
        self.sweep(CookieChangeCause::Explicit, |_| false);
    }

    /// Удаление всех истёкших.
    pub fn drop_expired(&mut self, now: Moment) {
        self.sweep(CookieChangeCause::Expired, |c| c.is_expired(now));
    }

    /// Все cookies в порядке [`in_order`]; истёкшие удаляются (`CookieMonster::GetAllCookies`).
    pub fn all(&mut self, now: Moment) -> Vec<&Cookie> {
        self.drop_expired(now);
        in_order(self.live(now).collect())
    }

    /// Удаление cookies по условию.
    pub fn remove_if(&mut self, remove: impl FnMut(&Cookie) -> bool) {
        self.changes += 1;
        self.sweep(CookieChangeCause::Explicit, remove);
    }

    /// Уборка по условию вместе с опустевшими группами и разделами.
    fn sweep(&mut self, cause: CookieChangeCause, mut remove: impl FnMut(&Cookie) -> bool) {
        let Self { unpartitioned, partitions, log, .. } = self;
        let mut sweep = |groups: &mut Groups| {
            groups.retain(|_, bucket| {
                remove_from(bucket, log, cause, &mut remove);
                !bucket.is_empty()
            });
            !groups.is_empty()
        };
        sweep(unpartitioned);
        partitions.retain(|_, groups| sweep(groups));
    }

    /// Удаление группы хоста `host` среди неразделённых и в разделе `partition`.
    pub fn remove_site(&mut self, host: &str, partition: Option<&CookiePartitionKey>) {
        let group = group_of(host);
        self.changes += 1;
        let unpartitioned = sees_unpartitioned(partition).then_some(&mut self.unpartitioned);
        let own = partition.and_then(|key| self.partitions.get_mut(key));
        for groups in unpartitioned.into_iter().chain(own) {
            for cookie in groups.remove(&group).into_iter().flatten() {
                self.log.removed(cookie, CookieChangeCause::Explicit);
            }
        }
        self.drop_empty();
    }

    /// Все неистёкшие cookies всех разделов.
    pub fn live(&self, now: Moment) -> impl Iterator<Item = &Cookie> {
        let all = std::iter::once(&self.unpartitioned).chain(self.partitions.values());
        all.flat_map(BTreeMap::values).flatten().filter(move |c| !c.is_expired(now))
    }

    /// Cookies для `url` в порядке [`in_order`]. Истёкшие cookies просмотренных групп удаляются
    /// (`FindCookiesForRegistryControlledHost`, `cookie_monster.cc:1309`), время доступа прежнее.
    pub fn matching(
        &mut self,
        url: &Url,
        reader: Reader,
        partition: Option<&CookiePartitionKey>,
        now: Moment,
    ) -> Vec<&Cookie> {
        let host = url.host();
        let host_is_ip = host_ip(host).is_some();
        let secure_origin = scope::may_use_secure(url);
        let sees_unpartitioned = sees_unpartitioned(partition);
        let group = group_of(host);
        let localhost = host.ends_with(".localhost").then_some(LOCALHOST);
        let mut emptied = false;
        let unpartitioned = sees_unpartitioned.then_some(&mut self.unpartitioned);
        let own = partition.and_then(|key| self.partitions.get_mut(key));
        for groups in unpartitioned.into_iter().chain(own) {
            for name in std::iter::once(group.as_str()).chain(localhost) {
                if let Some(bucket) = groups.get_mut(name) {
                    remove_from(bucket, &mut self.log, CookieChangeCause::Expired, |c| c.is_expired(now));
                    emptied |= bucket.is_empty();
                }
            }
        }
        if emptied {
            self.drop_empty();
        }
        let unpartitioned = sees_unpartitioned.then_some(&self.unpartitioned);
        let own = partition.and_then(|key| self.partitions.get(key));
        let found = unpartitioned
            .into_iter()
            .chain(own)
            .flat_map(|groups| std::iter::once(group.as_str()).chain(localhost).filter_map(|name| groups.get(name)))
            .flatten()
            .filter(|c| c.reaches(host, host_is_ip, url.path(), secure_origin) && c.is_open_to(reader, now))
            .collect();
        in_order(found)
    }

    /// Cookies, которые видит скрипт документа `url`; чтение — доступ к ним.
    pub fn list_for_script(
        &mut self,
        url: &Url,
        context: SameSiteContext,
        partition: Option<&CookiePartitionKey>,
        now: Moment,
    ) -> Vec<&Cookie> {
        let found = self.matching(url, Reader::Script(context), partition, now);
        found.iter().for_each(|cookie| cookie.touch(now));
        found
    }

    /// Строка cookies для `url` ([`Store::matching`]); чтение — доступ к ним.
    pub fn read(&mut self, url: &Url, reader: Reader, partition: Option<&CookiePartitionKey>, now: Moment) -> String {
        let mut line = String::new();
        for cookie in self.matching(url, reader, partition, now) {
            cookie.touch(now);
            if !line.is_empty() {
                line.push_str("; ");
            }
            if !cookie.name.is_empty() {
                line.push_str(&cookie.name);
                line.push('=');
            }
            line.push_str(&cookie.value);
        }
        line
    }

    /// Общая чистка неразделённых cookies (`CookieMonster::GarbageCollect`, вторая часть): сверх
    /// предела снимаются давно использованные — сначала незащищённые, затем `Secure`.
    fn purge_all(&mut self, now: Moment) {
        let safe_from = now.since(SAFE_FROM_GLOBAL_PURGE_US);
        let count = |groups: &Groups| groups.values().map(Vec::len).sum::<usize>();
        if self.earliest_access >= safe_from || count(&self.unpartitioned) <= MAX_COOKIES {
            return;
        }
        let log = &mut self.log;
        self.unpartitioned.retain(|_, bucket| {
            remove_from(bucket, log, CookieChangeCause::Expired, |c| c.is_expired(now));
            !bucket.is_empty()
        });
        let left = count(&self.unpartitioned);
        if left > MAX_COOKIES {
            let mut old: Vec<(bool, (u64, u64), &str, usize)> = Vec::new();
            for (group, bucket) in &self.unpartitioned {
                let stale = bucket.iter().enumerate().filter(|(_, c)| c.times.accessed.get() < safe_from);
                old.extend(stale.map(|(i, c)| (c.secure, c.age_key(), group.as_str(), i)));
            }
            old.sort_unstable();
            old.truncate(left - (MAX_COOKIES - PURGE_COOKIES));
            let old: Vec<(String, usize)> = old.into_iter().map(|(_, _, group, i)| (group.to_string(), i)).collect();
            // Уходят в порядке вытеснения, оставшиеся — на прежних местах.
            let mut opened: HashMap<String, Vec<Option<Cookie>>> = HashMap::new();
            for (group, i) in old {
                let bucket = self.unpartitioned.get_mut(&group);
                let slots = opened.entry(group).or_insert_with(|| {
                    bucket.map(std::mem::take).unwrap_or_default().into_iter().map(Some).collect()
                });
                if let Some(cookie) = slots[i].take() {
                    self.log.removed(cookie, CookieChangeCause::Evicted);
                }
            }
            for (group, slots) in opened {
                self.unpartitioned.insert(group, slots.into_iter().flatten().collect());
            }
            self.unpartitioned.retain(|_, bucket| !bucket.is_empty());
        }
        let accesses = self.unpartitioned.values().flatten().map(|c| c.times.accessed.get());
        self.earliest_access = accesses.min().unwrap_or(u64::MAX);
    }
}

/// Группа раздела; заводится, если её не было.
fn bucket_of<'a>(
    unpartitioned: &'a mut Groups,
    partitions: &'a mut BTreeMap<CookiePartitionKey, Groups>,
    partition: Option<&CookiePartitionKey>,
    group: &str,
) -> &'a mut Vec<Cookie> {
    let groups = match partition {
        Some(key) => partitions.entry(key.clone()).or_default(),
        None => unpartitioned,
    };
    groups.entry(group.to_string()).or_default()
}

/// Удаление cookies группы по условию.
fn remove_from(bucket: &mut Vec<Cookie>, log: &mut Log, cause: CookieChangeCause, remove: impl FnMut(&Cookie) -> bool) {
    let mut remove = remove;
    for cookie in bucket.extract_if(.., |c| remove(c)) {
        log.removed(cookie, cause);
    }
}

/// Раунды чистки группы (`kPurgeRounds`): приоритет, сколько его cookies остаётся
/// (`kDomainCookiesQuota*`) и не трогать ли `Secure`.
const PURGE_ROUNDS: [(CookiePriority, usize, bool); 6] = [
    (CookiePriority::Low, 30, true),
    (CookiePriority::Low, 30, false),
    (CookiePriority::Medium, 50, true),
    (CookiePriority::High, 70, true),
    (CookiePriority::Medium, 50, false),
    (CookiePriority::High, 70, false),
];

/// Предел группы неразделённых cookies (`CookieMonster::GarbageCollect`, первая часть,
/// `PurgeLeastRecentMatches`); сначала уходят истёкшие.
fn purge_group(bucket: &mut Vec<Cookie>, now: Moment, log: &mut Log) {
    if bucket.len() > DOMAIN_MAX_COOKIES {
        remove_from(bucket, log, CookieChangeCause::Expired, |c| c.is_expired(now));
    }
    if bucket.len() <= DOMAIN_MAX_COOKIES {
        return;
    }
    let mut goal = bucket.len() - (DOMAIN_MAX_COOKIES - DOMAIN_PURGE_COOKIES);
    let mut left = by_age(bucket);
    let mut evicted = Vec::new();
    for (priority, quota, spare_secure) in PURGE_ROUNDS {
        let count = |secure_only: bool| {
            left.iter().map(|&i| &bucket[i]).filter(|c| c.priority == priority && (c.secure || !secure_only)).count()
        };
        let kept = if spare_secure { quota.max(count(true)) } else { quota };
        let mut budget = count(false).saturating_sub(kept).min(goal);
        goal -= budget;
        left.retain(|&i| {
            let c = &bucket[i];
            let evict = budget > 0 && c.priority == priority && !(spare_secure && c.secure);
            if evict {
                budget -= 1;
                evicted.push(i);
            }
            !evict
        });
    }
    evict(bucket, &evicted, log);
}

/// Номера cookies группы в порядке вытеснения; сама группа порядок вставки не меняет.
fn by_age(bucket: &[Cookie]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..bucket.len()).collect();
    order.sort_by_key(|&i| bucket[i].age_key());
    order
}

/// Вытесняет cookies группы с номерами `order` в этом порядке; оставшиеся — в прежнем.
fn evict(bucket: &mut Vec<Cookie>, order: &[usize], log: &mut Log) {
    let mut slots: Vec<Option<Cookie>> = std::mem::take(bucket).into_iter().map(Some).collect();
    for &i in order {
        if let Some(cookie) = slots[i].take() {
            log.removed(cookie, CookieChangeCause::Evicted);
        }
    }
    bucket.extend(slots.into_iter().flatten());
}

/// Пределы группы внутри раздела (`CookieMonster::GarbageCollectPartitionedCookies`): сначала
/// уходят истёкшие, затем давно использованные.
fn purge_partitioned(bucket: &mut Vec<Cookie>, now: Moment, log: &mut Log) {
    let is_over = |count: usize, bytes: usize| {
        count > PER_PARTITION_DOMAIN_MAX_COOKIES || bytes > PER_PARTITION_DOMAIN_MAX_COOKIE_BYTES
    };
    let total = |bucket: &[Cookie]| bucket.iter().map(Cookie::size).sum::<usize>();
    if !is_over(bucket.len(), total(bucket)) {
        return;
    }
    remove_from(bucket, log, CookieChangeCause::Expired, |c| c.is_expired(now));
    let (mut count, mut bytes) = (bucket.len(), total(bucket));
    let mut evicted = Vec::new();
    for i in by_age(bucket) {
        if !is_over(count, bytes) {
            break;
        }
        count -= 1;
        bytes -= bucket[i].size();
        evicted.push(i);
    }
    evict(bucket, &evicted, log);
}
