//! Ответ предварительного запроса CORS и его кэш (Fetch «CORS-preflight
//! fetch», «CORS-preflight cache»; Chromium `PreflightResult`,
//! `PreflightCache`).

use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

use http::HeaderMap;

use crate::{NetError, chrome, subresource::{Preflight, cors_safelisted_method}};

/// Разрешённое ответом: методы (как есть), заголовки (строчные), учётные
/// данные и срок.
pub(crate) struct Entry {
    methods: Vec<String>,
    headers: Vec<String>,
    /// Ответ получен на запрос с `include`.
    credentials: bool,
    expires: Instant,
}

fn blocked(why: String) -> NetError {
    NetError::Blocked(format!("CORS preflight: {why}"))
}

impl Entry {
    /// Разбор ответа (после проверки CORS и статуса): `Access-Control-Allow-
    /// Methods`/`-Headers` — списки токенов через запятую (неверный токен —
    /// ошибка), `Access-Control-Max-Age` — срок.
    pub(crate) fn parse(
        headers: &HeaderMap,
        include: bool,
        table: &chrome::Preflight,
        now: Instant,
    ) -> Result<Entry, NetError> {
        Ok(Entry {
            methods: token_list(headers, "access-control-allow-methods", false)?,
            headers: token_list(headers, "access-control-allow-headers", true)?,
            credentials: include,
            expires: now + Duration::from_secs(max_age(headers, table)),
        })
    }

    /// Fetch «CORS-preflight fetch» шаги 7.5–7.7 (Chromium
    /// `PreflightResult::EnsureAllowedRequest`): метод из safelist, названный
    /// побайтно или `*` без учётных данных; каждый заголовок — названный или
    /// `*` без учётных данных (кроме `authorization`). Запись без учётных
    /// данных не годится запросу с `include`.
    ///
    /// `fresh` — проверка только что полученного ответа: `*` покрывает и
    /// `authorization` (Chrome 157: `kCorsNonWildcardRequestHeadersSupport`
    /// выключена, `preflight_result.cc`); при чтении кэша — не покрывает.
    pub(crate) fn allows(&self, need: &Preflight, include: bool, fresh: bool) -> Result<(), String> {
        if include && !self.credentials {
            return Err("cache entry without credentials".into());
        }
        let star = |list: &[String]| !include && list.iter().any(|m| m == "*");
        if !cors_safelisted_method(&need.method)
            && !self.methods.contains(&need.method)
            && !star(&self.methods)
        {
            return Err(format!("method {} is not allowed", need.method));
        }
        for name in &need.headers {
            let wildcard = star(&self.headers) && (fresh || name != "authorization");
            if !wildcard && !self.headers.iter().any(|h| h == name) {
                return Err(format!("header {name} is not allowed"));
            }
        }
        Ok(())
    }
}

/// Значения заголовка `name` через `, ` (Chromium `GetNormalizedHeader`).
fn joined(headers: &HeaderMap, name: &str) -> Option<String> {
    let mut out: Option<String> = None;
    for v in headers.get_all(name) {
        let v = String::from_utf8_lossy(v.as_bytes());
        match &mut out {
            Some(s) => {
                s.push_str(", ");
                s.push_str(&v);
            }
            None => out = Some(v.into_owned()),
        }
    }
    out
}

/// RFC 9110 `tchar`.
fn is_token(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// Список токенов через запятую: пустые пропускаются, пробелы и табуляции
/// по краям отбрасываются; не токен — ошибка; нет заголовка — пусто.
fn token_list(headers: &HeaderMap, name: &str, lower: bool) -> Result<Vec<String>, NetError> {
    let Some(value) = joined(headers, name) else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    for item in value.split(',') {
        let item = item.trim_matches(|c| c == ' ' || c == '\t');
        if item.is_empty() {
            continue;
        }
        if !is_token(item) {
            return Err(blocked(format!("invalid value of {name}: {item}")));
        }
        out.push(if lower { item.to_ascii_lowercase() } else { item.to_string() });
    }
    Ok(out)
}

/// `Access-Control-Max-Age` в секундах: нет или не целое — умолчание таблицы,
/// отрицательное — 0, больше предела — предел.
fn max_age(headers: &HeaderMap, table: &chrome::Preflight) -> u64 {
    match joined(headers, "access-control-max-age").and_then(|v| v.parse::<i64>().ok()) {
        None => table.default_max_age,
        Some(n) => u64::try_from(n).unwrap_or(0).min(table.max_max_age),
    }
}

/// Кэш предварительных запросов сессии (Chromium `PreflightCache`): разделы по
/// сайту верхнего уровня (не больше [`MAX_TOP_FRAME_SITES`], вытесняется давно
/// не бывший в деле), в разделе (происхождение, URL) → запись.
#[derive(Default)]
pub(crate) struct Cache(Mutex<Vec<(String, Site)>>);

type Site = HashMap<(String, String), Entry>;

impl Cache {
    /// Запрос можно послать без предварительного: запись раздела `top` жива и
    /// разрешает его (Chromium `PreflightCache::CheckIfRequestCanSkipPreflight`);
    /// истёкшая удаляется.
    pub(crate) fn allows(&self, top: &str, key: &(String, String), need: &Preflight, include: bool, now: Instant) -> bool {
        let mut sites = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let Some(i) = sites.iter().position(|(t, _)| t == top) else {
            return false;
        };
        // Раздел становится самым недавним; порядок остальных сохраняется.
        let used = sites.remove(i);
        sites.push(used);
        let site = &mut sites.last_mut().expect("раздел только что добавлен").1;
        match site.get(key) {
            Some(e) if e.expires <= now => {
                site.remove(key);
                false
            }
            Some(e) => e.allows(need, include, false).is_ok(),
            None => false,
        }
    }

    /// Новая запись заменяет прежнюю. URL от [`MAX_KEY_LENGTH`] байт не кладётся.
    /// В полном разделе (по [`MAX_ENTRIES_PER_SITE`]) истёкшие удаляются, затем
    /// вытесняются [`PURGE_UNIT`] записей с ближайшим сроком (Chromium — случайные;
    /// со стороны сайта неразличимо).
    pub(crate) fn insert(&self, top: &str, key: (String, String), entry: Entry, now: Instant) {
        if key.1.len() >= MAX_KEY_LENGTH {
            return;
        }
        let mut sites = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let i = match sites.iter().position(|(t, _)| t == top) {
            Some(i) => sites.remove(i),
            None => {
                if sites.len() >= MAX_TOP_FRAME_SITES {
                    sites.remove(0);
                }
                (top.to_string(), HashMap::new())
            }
        };
        sites.push(i);
        let map = &mut sites.last_mut().expect("раздел только что добавлен").1;
        if !map.contains_key(&key) && map.len() >= MAX_ENTRIES_PER_SITE {
            map.retain(|_, e| e.expires > now);
            if map.len() >= MAX_ENTRIES_PER_SITE {
                let mut by_expiry: Vec<_> = map.iter().map(|(k, e)| (e.expires, k.clone())).collect();
                by_expiry.sort();
                for (_, k) in by_expiry.into_iter().take(PURGE_UNIT) {
                    map.remove(&k);
                }
            }
        }
        map.insert(key, entry);
    }
}

/// Пределы кэша (Chromium 157 `preflight_cache.h`/`.cc`).
const MAX_TOP_FRAME_SITES: usize = 128;
const MAX_ENTRIES_PER_SITE: usize = 32;
const PURGE_UNIT: usize = 4;
const MAX_KEY_LENGTH: usize = 1024;

#[cfg(test)]
mod tests {
    use http::HeaderValue;

    use super::*;

    const TABLE: chrome::Preflight = chrome::Preflight {
        order: &[],
        accept: "*/*",
        incremental: false,
        http1_case: &[],
        default_max_age: 5,
        max_max_age: 7200,
    };

    fn map(list: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (n, v) in list {
            h.append(*n, HeaderValue::from_str(v).unwrap());
        }
        h
    }

    fn need(method: &str, headers: &[&str]) -> Preflight {
        Preflight {
            method: method.into(),
            headers: headers.iter().map(|s| s.to_string()).collect(),
            key: None,
        }
    }

    #[test]
    fn max_age_default_limit_negative() {
        let age = |v: &[&str]| {
            let list: Vec<_> = v.iter().map(|v| ("access-control-max-age", *v)).collect();
            max_age(&map(&list), &TABLE)
        };
        assert_eq!(age(&[]), 5);
        assert_eq!(age(&["x"]), 5);
        assert_eq!(age(&["600"]), 600);
        assert_eq!(age(&["86400"]), 7200);
        assert_eq!(age(&["-1"]), 0);
        assert_eq!(age(&["10", "20"]), 5, "два значения — не целое");
    }

    #[test]
    fn lists_and_rules() {
        let now = Instant::now();
        let h = map(&[
            ("access-control-allow-methods", "PUT, ,delete"),
            ("access-control-allow-headers", "X-A"),
            ("access-control-allow-headers", " x-b\t"),
        ]);
        let e = Entry::parse(&h, false, &TABLE, now).unwrap();
        assert_eq!(e.methods, ["PUT", "delete"]);
        assert_eq!(e.headers, ["x-a", "x-b"]);
        assert!(e.allows(&need("PUT", &["x-a", "x-b"]), false, true).is_ok());
        assert!(e.allows(&need("POST", &[]), false, true).is_ok(), "safelist");
        assert!(e.allows(&need("DELETE", &[]), false, true).is_err(), "метод побайтно");
        assert!(e.allows(&need("PUT", &["x-c"]), false, true).is_err());
        assert!(e.allows(&need("PUT", &[]), true, true).is_err(), "без учётных данных");
        assert!(Entry::parse(&map(&[("access-control-allow-methods", "P T")]), false, &TABLE, now).is_err());
        assert!(Entry::parse(&map(&[("access-control-allow-headers", "x:y")]), false, &TABLE, now).is_err());

        let star = Entry::parse(
            &map(&[("access-control-allow-methods", "*"), ("access-control-allow-headers", "*")]),
            true,
            &TABLE,
            now,
        )
        .unwrap();
        assert!(star.allows(&need("PATCH", &["x-a"]), false, true).is_ok());
        assert!(star.allows(&need("PATCH", &["authorization"]), false, true).is_ok(), "свежий ответ");
        assert!(star.allows(&need("PATCH", &["authorization"]), false, false).is_err(), "кэш");
        assert!(star.allows(&need("PATCH", &[]), true, true).is_err(), "`*` с учётными данными — имя");
        assert!(star.allows(&need("GET", &["x-a"]), true, true).is_err());
    }

    const TOP: &str = "https://top.test";

    #[test]
    fn cache_expiry_and_replace() {
        let now = Instant::now();
        let c = Cache::default();
        let key = ("https://a.test".to_string(), "https://b.test/".to_string());
        let h = map(&[("access-control-allow-methods", "PUT"), ("access-control-max-age", "0")]);
        c.insert(TOP, key.clone(), Entry::parse(&h, false, &TABLE, now).unwrap(), now);
        assert!(!c.allows(TOP, &key, &need("PUT", &[]), false, now), "срок 0");
        let h = map(&[("access-control-allow-methods", "PUT")]);
        c.insert(TOP, key.clone(), Entry::parse(&h, false, &TABLE, now).unwrap(), now);
        assert!(c.allows(TOP, &key, &need("PUT", &[]), false, now + Duration::from_secs(4)));
        assert!(!c.allows(TOP, &key, &need("PATCH", &[]), false, now));
        assert!(!c.allows(TOP, &key, &need("PUT", &[]), false, now + Duration::from_secs(5)));
        assert!(!c.allows(TOP, &key, &need("PUT", &[]), false, now), "истёкшая удалена");
    }

    fn put_entry(now: Instant, age: usize) -> Entry {
        let h = map(&[("access-control-allow-methods", "PUT"), ("access-control-max-age", &age.to_string())]);
        Entry::parse(&h, false, &TABLE, now).unwrap()
    }

    fn k(i: usize) -> (String, String) {
        ("https://a.test".to_string(), format!("https://b.test/{i}"))
    }

    /// Разделы по сайту верхнего уровня: одна запись под другим сайтом — промах.
    #[test]
    fn cache_is_partitioned_by_top_site() {
        let now = Instant::now();
        let c = Cache::default();
        c.insert("https://a.test", k(0), put_entry(now, 100), now);
        let put = need("PUT", &[]);
        assert!(c.allows("https://a.test", &k(0), &put, false, now));
        assert!(!c.allows("https://b.test", &k(0), &put, false, now));
    }

    #[test]
    fn cache_skips_long_urls() {
        let now = Instant::now();
        let c = Cache::default();
        let long = ("https://a.test".to_string(), format!("https://b.test/{}", "x".repeat(MAX_KEY_LENGTH)));
        c.insert(TOP, long.clone(), put_entry(now, 100), now);
        assert!(!c.allows(TOP, &long, &need("PUT", &[]), false, now));
    }

    /// Полный раздел: новая запись входит, вытесняя записи с ближайшим сроком;
    /// замена существующей ничего не вытесняет; другой раздел не затронут.
    #[test]
    fn cache_limit_evicts_soonest_within_site() {
        let now = Instant::now();
        let c = Cache::default();
        c.insert("https://other.test", k(0), put_entry(now, 1), now);
        for i in 0..MAX_ENTRIES_PER_SITE {
            c.insert(TOP, k(i), put_entry(now, i + 1), now);
        }
        let len = || c.0.lock().unwrap().iter().find(|(t, _)| t == TOP).unwrap().1.len();
        assert_eq!(len(), MAX_ENTRIES_PER_SITE);
        c.insert(TOP, k(5), put_entry(now, 2000), now);
        assert_eq!(len(), MAX_ENTRIES_PER_SITE, "замена не вытесняет");
        c.insert(TOP, k(MAX_ENTRIES_PER_SITE), put_entry(now, 3000), now);
        assert_eq!(len(), MAX_ENTRIES_PER_SITE - PURGE_UNIT + 1);
        let put = need("PUT", &[]);
        assert!(c.allows(TOP, &k(MAX_ENTRIES_PER_SITE), &put, false, now));
        assert!(c.allows(TOP, &k(5), &put, false, now), "продлённая осталась");
        assert!(!c.allows(TOP, &k(0), &put, false, now), "вытеснена");
        assert!(c.allows(TOP, &k(10), &put, false, now));
        assert!(c.allows("https://other.test", &k(0), &put, false, now), "чужой раздел цел");
    }

    /// Больше `MAX_TOP_FRAME_SITES` разделов: вытесняется давно не бывший в деле.
    #[test]
    fn cache_evicts_least_recent_site() {
        let now = Instant::now();
        let c = Cache::default();
        let put = need("PUT", &[]);
        for i in 0..MAX_TOP_FRAME_SITES {
            c.insert(&format!("https://s{i}.test"), k(0), put_entry(now, 100), now);
        }
        assert!(c.allows("https://s0.test", &k(0), &put, false, now), "s0 снова в деле");
        c.insert("https://new.test", k(0), put_entry(now, 100), now);
        assert!(c.allows("https://s0.test", &k(0), &put, false, now));
        assert!(!c.allows("https://s1.test", &k(0), &put, false, now), "s1 вытеснен");
        assert!(c.allows("https://new.test", &k(0), &put, false, now));
    }
}
