//! Клиентские подсказки (Client Hints) Chrome 157: какие посылать и их
//! значения.
//!
//! По умолчанию — низкоэнтропийные (`sec-ch-ua`, `-mobile`, `-platform`,
//! `save-data`, Blink `IsClientHintSentByDefault`); прочие — только после
//! `Accept-CH` ответа навигации верхнего уровня (или перезапуска по
//! `Critical-CH`) для её происхождения. Набор хранится по происхождению
//! (`ClientHintsDelegate::PersistClientHints`), на диске сессии — рядом с
//! cookies. Значения — только из профиля; подсказка без источника в профиле
//! не посылается.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Mutex,
};

use untra_profile::{
    Profile,
    derive,
    types::{ColorScheme, EffectiveType, ReducedMotion, ReducedTransparency},
};
use untra_url::{Origin, Url};

use crate::{
    NetError, clear_site_data,
    subresource::{parse_url, potentially_trustworthy, same_origin},
};

/// Имена подсказок в порядке `network::GetClientHintToNameMap` (порядок
/// `WebClientHintsType`); номер в списке — бит в [`HintSet`].
pub(crate) const NAMES: [&str; 27] = [
    "device-memory",
    "dpr",
    "width",
    "viewport-width",
    "rtt",
    "downlink",
    "ect",
    "sec-ch-ua",
    "sec-ch-ua-arch",
    "sec-ch-ua-platform",
    "sec-ch-ua-model",
    "sec-ch-ua-mobile",
    "sec-ch-ua-full-version",
    "sec-ch-ua-platform-version",
    "sec-ch-prefers-color-scheme",
    "sec-ch-ua-bitness",
    "sec-ch-viewport-height",
    "sec-ch-device-memory",
    "sec-ch-dpr",
    "sec-ch-width",
    "sec-ch-viewport-width",
    "sec-ch-ua-full-version-list",
    "sec-ch-ua-wow64",
    "save-data",
    "sec-ch-prefers-reduced-motion",
    "sec-ch-ua-form-factors",
    "sec-ch-prefers-reduced-transparency",
];

/// Номер подсказки по имени (без учёта регистра, как `ClientHintNameComparator`).
pub(crate) fn index(name: &str) -> Option<usize> {
    NAMES.iter().position(|n| n.eq_ignore_ascii_case(name))
}

/// Набор подсказок.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct HintSet(u32);

impl HintSet {
    pub(crate) const EMPTY: HintSet = HintSet(0);

    /// Посылаемые по умолчанию (`IsClientHintSentByDefault`) — они же
    /// разрешены политикой всем происхождениям (`EnableForAll` у `ch-ua`,
    /// `ch-ua-mobile`, `ch-ua-platform`, `ch-save-data`; прочие — `EnableForSelf`).
    pub(crate) const LOW_ENTROPY: HintSet = HintSet((1 << 7) | (1 << 9) | (1 << 11) | (1 << 23));

    pub(crate) fn of(names: &[&str]) -> HintSet {
        let mut s = HintSet::EMPTY;
        for n in names {
            if let Some(i) = index(n) {
                s.0 |= 1 << i;
            }
        }
        s
    }

    pub(crate) fn contains(self, name: &str) -> bool {
        index(name).is_some_and(|i| self.0 & (1 << i) != 0)
    }

    pub(crate) fn union(self, o: HintSet) -> HintSet {
        HintSet(self.0 | o.0)
    }

    pub(crate) fn intersect(self, o: HintSet) -> HintSet {
        HintSet(self.0 & o.0)
    }

    pub(crate) fn is_subset(self, o: HintSet) -> bool {
        self.0 & !o.0 == 0
    }

    pub(crate) fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Имена в порядке [`NAMES`].
    pub(crate) fn names(self) -> impl Iterator<Item = &'static str> {
        NAMES.iter().enumerate().filter(move |(i, _)| self.0 & (1 << i) != 0).map(|(_, n)| *n)
    }
}

/// Значения подсказок из профиля; `None` — источника в профиле нет, подсказка
/// не посылается.
pub(crate) struct Values([Option<String>; 27]);

impl Values {
    /// `ua` — значения UA-подсказок (`headers::device_value`).
    pub(crate) fn new(profile: &Profile, ua: impl Fn(&str) -> Option<String>) -> Values {
        let number = |v: f64| format!("{v}");
        let nav = &profile.navigator;
        let screen = &profile.screen;
        let conn = &profile.connection;
        let mq = &profile.features.media_queries;
        let mut v: [Option<String>; 27] = Default::default();
        for (i, name) in NAMES.iter().enumerate() {
            v[i] = match *name {
                // `ApproximatedDeviceMemory` — `navigator.deviceMemory`.
                "device-memory" | "sec-ch-device-memory" => Some(number(nav.device_memory)),
                "dpr" | "sec-ch-dpr" => Some(number(screen.device_pixel_ratio)),
                // Окно просмотра кадра — `innerWidth`/`innerHeight`.
                "viewport-width" | "sec-ch-viewport-width" => Some(screen.window.inner_width.to_string()),
                "sec-ch-viewport-height" => Some(screen.window.inner_height.to_string()),
                // Сырая оценка сети (профиль); шум по хосту и соли
                // (`noisy_rtt`, `noisy_downlink`) добавляет `HintHeaders::get`.
                "rtt" => Some(conn.rtt_raw_ms.to_string()),
                "downlink" => Some(number(f64::from(conn.downlink_raw_kbps) / 1000.0)),
                "ect" => Some(
                    match conn.effective_type {
                        EffectiveType::Slow2g => "slow-2g",
                        EffectiveType::G2 => "2g",
                        EffectiveType::G3 => "3g",
                        EffectiveType::G4 => "4g",
                    }
                    .to_string(),
                ),
                "save-data" => conn.save_data.then(|| "on".to_string()),
                "sec-ch-prefers-color-scheme" => Some(
                    match mq.prefers_color_scheme {
                        ColorScheme::Light => "light",
                        ColorScheme::Dark => "dark",
                    }
                    .to_string(),
                ),
                "sec-ch-prefers-reduced-motion" => Some(
                    match mq.prefers_reduced_motion {
                        ReducedMotion::NoPreference => "no-preference",
                        ReducedMotion::Reduce => "reduce",
                    }
                    .to_string(),
                ),
                // `AddPrefersReducedTransparencyHeader`; `matchMedia` берёт то же поле.
                "sec-ch-prefers-reduced-transparency" => Some(
                    match mq.prefers_reduced_transparency {
                        ReducedTransparency::NoPreference => "no-preference",
                        ReducedTransparency::Reduce => "reduce",
                    }
                    .to_string(),
                ),
                // `GetFormFactorsClientHint`: общий вывод с `getHighEntropyValues`.
                "sec-ch-ua-form-factors" => Some(derive::sec_ch_ua_form_factors(profile.net.client_hints.mobile)),
                // Ширина ресурса известна только раскладке (`sizes`).
                "width" | "sec-ch-width" => None,
                n => ua(n),
            };
        }
        Values(v)
    }

    pub(crate) fn get(&self, name: &str) -> Option<&str> {
        index(name).and_then(|i| self.0[i].as_deref())
    }
}

/// Кто накладывает шум на `rtt`/`downlink`: у Chrome два независимых пути с общей формулой
/// множителя, но разными хешем хоста и солью (ADR 101).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Noise {
    /// Навигация — браузер (`content/browser/client_hints/client_hints.cc:72-141`): хеш
    /// `std::hash<std::string>` (CityHash64 libc++, младшие 32 бита), соль 1..=21.
    Browser,
    /// Подресурс — рендерер (`frame_fetch_context.cc:680-715` → `NetworkStateNotifier::
    /// RoundRtt/RoundMbps`, `network_state_notifier.cc:381-443`): `GetHash(host)` строки WTF
    /// (`HashString24`, 24 бита), соль 1..=20.
    Renderer,
}

/// `GetRandomMultiplier`: множитель 0.90..=1.10 от `hash(host) + salt` (`unsigned`/`uint32_t`,
/// сумма по модулю 2^32), `% 21` в обоих путях (`kMaxRandomNumbers`, `hash % 21`).
fn random_multiplier(host: &str, salt: u8, noise: Noise) -> f64 {
    const MODULUS: u32 = 21;
    let hash = match noise {
        Noise::Browser => crate::libcxx_hash::hash_string(host) as u32,
        Noise::Renderer => crate::wtf_hash::string_hash(host),
    };
    0.9 + f64::from(hash.wrapping_add(u32::from(salt)) % MODULUS) * 0.01
}

/// `RoundRtt` на сырой оценке: ×множитель, потолок 3 с, округление до 50 мс
/// (`TimeDelta::RoundToMultiple`); порядок «шум → предел → округление» одинаков в обоих путях.
pub(crate) fn noisy_rtt(host: &str, rtt_raw_ms: u32, salt: u8, noise: Noise) -> u64 {
    const MAX_US: i64 = 3_000_000;
    const GRANULARITY_US: i64 = 50_000;
    let us = ((f64::from(rtt_raw_ms) * 1000.0 * random_multiplier(host, salt, noise)) as i64).min(MAX_US);
    let shifted = us + GRANULARITY_US / 2;
    ((shifted - shifted % GRANULARITY_US) / 1000) as u64
}

/// `RoundKbpsToMbps`/`RoundMbps` на сырой оценке: ×множитель, потолок 10 Мбит/с, шаг 50 кбит/с.
pub(crate) fn noisy_downlink(host: &str, downlink_raw_kbps: u32, salt: u8, noise: Noise) -> f64 {
    const GRANULARITY_KBPS: f64 = 50.0;
    const MAX_KBPS: f64 = 10.0 * 1000.0;
    let kbps = (f64::from(downlink_raw_kbps) * random_multiplier(host, salt, noise)).min(MAX_KBPS);
    (kbps / GRANULARITY_KBPS).round() * GRANULARITY_KBPS / 1000.0
}

/// Список токенов `Accept-CH`/`Critical-CH` (`ParseClientHintsHeader`):
/// структурированный список (RFC 8941), каждый элемент — токен (параметры
/// допустимы); ошибка разбора, вложенный список или не токен — `None`
/// (заголовок не действует). Неизвестные имена пропускаются.
pub(crate) fn parse(value: &str) -> Option<HintSet> {
    let tokens = sf::list_of_tokens(value)?;
    let mut s = HintSet::EMPTY;
    for t in tokens {
        if let Some(i) = index(&t) {
            s.0 |= 1 << i;
        }
    }
    Some(s)
}

/// Подсказки ответа (`PopulateParsedHeaders`).
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ResponseHints {
    pub accept: Option<HintSet>,
    pub critical: Option<HintSet>,
}

impl ResponseHints {
    /// Из строк ответа: значения одного имени склеиваются через `, `
    /// (`GetNormalizedHeader`). `Clear-Site-Data` с `"cache"`,
    /// `"clientHints"`, `"cookies"` или `"*"` отменяет оба заголовка.
    pub(crate) fn of(lines: &[(String, String)]) -> ResponseHints {
        let joined = |name: &str| -> Option<String> {
            let vals: Vec<&str> =
                lines.iter().filter(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim_matches([' ', '\t'])).collect();
            (!vals.is_empty()).then(|| vals.join(", "))
        };
        if let Some(csd) = joined("clear-site-data")
            && csd
                .split(',')
                .map(str::trim)
                .any(|t| matches!(t, "\"cache\"" | "\"clientHints\"" | "\"cookies\"" | "\"*\""))
        {
            return ResponseHints::default();
        }
        ResponseHints {
            accept: joined("accept-ch").and_then(|v| parse(&v)),
            critical: joined("critical-ch").and_then(|v| parse(&v)),
        }
    }
}

/// Чистит ли `Clear-Site-Data` ответа подсказки: тип `"clientHints"`, `"cookies"`, `"cache"`
/// или `"*"` (clear_site_data_utils.cc:183-198), `"storage"` — нет. Разбор —
/// `ClearSiteDataHandler::ParseHeader`: значение только ASCII, элементы через запятую без
/// пробелов по краям, регистр и кавычки значимы.
pub(crate) fn clears_client_hints(lines: &[(String, String)]) -> bool {
    let values = || lines.iter().filter(|(n, _)| n.eq_ignore_ascii_case("clear-site-data")).map(|(_, v)| v.as_bytes());
    let types = [clear_site_data::CLIENT_HINTS, clear_site_data::COOKIES, clear_site_data::CACHE];
    values().all(<[u8]>::is_ascii) && types.iter().any(|t| clear_site_data::names(values(), t))
}

/// Набор `Accept-CH` по происхождению (`ClientHintsDelegate`) — общий для
/// сессии; на диске — `<session_dir>/client_hints.json` (при постоянных cookies).
pub(crate) struct Store {
    map: Mutex<BTreeMap<String, HintSet>>,
    path: Option<PathBuf>,
}

pub(crate) const FILE: &str = "client_hints.json";

impl Store {
    pub(crate) fn memory() -> Store {
        Store {
            map: Mutex::default(),
            path: None,
        }
    }

    /// Хранилище в файле `path`: читается сразу (нет файла — пусто).
    pub(crate) fn file(path: PathBuf) -> Result<Store, NetError> {
        let err = |e: String| NetError::Cookies(format!("{}: {e}", path.display()));
        let mut map = BTreeMap::new();
        if path.exists() {
            let data = std::fs::read_to_string(&path).map_err(|e| err(e.to_string()))?;
            let raw: BTreeMap<String, Vec<String>> = serde_json::from_str(&data).map_err(|e| err(e.to_string()))?;
            for (origin, names) in raw {
                let names: Vec<&str> = names.iter().map(String::as_str).collect();
                map.insert(origin, HintSet::of(&names));
            }
        }
        Ok(Store {
            map: Mutex::new(map),
            path: Some(path),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, HintSet>> {
        self.map.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Сохранённый набор происхождения `origin` (сериализация).
    pub(crate) fn get(&self, origin: &str) -> HintSet {
        self.lock().get(origin).copied().unwrap_or_default()
    }

    /// `Accept-CH` ответа заменяет набор происхождения целиком; пустой — снимает.
    pub(crate) fn set(&self, origin: &str, set: HintSet) -> Result<(), NetError> {
        let snapshot = {
            let mut m = self.lock();
            let old = m.get(origin).copied();
            if set.is_empty() {
                m.remove(origin);
            } else {
                m.insert(origin.to_string(), set);
            }
            if old.unwrap_or_default() == set {
                return Ok(());
            }
            m.clone()
        };
        match &self.path {
            Some(p) => write(p, &snapshot),
            None => Ok(()),
        }
    }
}

/// Атомарная запись (временный файл и rename, права 0600), как у cookies.
fn write(path: &Path, map: &BTreeMap<String, HintSet>) -> Result<(), NetError> {
    use std::io::Write;
    let err = |e: std::io::Error| NetError::Cookies(format!("{}: {e}", path.display()));
    let raw: BTreeMap<&str, Vec<&str>> = map.iter().map(|(o, s)| (o.as_str(), s.names().collect())).collect();
    let json = serde_json::to_string_pretty(&raw).map_err(|e| NetError::Cookies(e.to_string()))?;
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(err)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file().set_permissions(std::fs::Permissions::from_mode(0o600)).map_err(err)?;
    }
    tmp.write_all(json.as_bytes()).map_err(err)?;
    tmp.persist(path).map_err(|e| err(e.error))?;
    Ok(())
}

impl Store {
    /// Включённые для документа верхнего уровня `top`: посылаемые по умолчанию
    /// и сохранённые для его происхождения.
    pub(crate) fn enabled(&self, top: Option<&Origin>) -> HintSet {
        match top {
            Some(o) if !o.is_opaque() => HintSet::LOW_ENTROPY.union(self.get(&o.serialize())),
            _ => HintSet::LOW_ENTROPY,
        }
    }
}

/// Выражение происхождения списка разрешённых (`OriginWithPossibleWildcards`): схема,
/// хост с подстановкой `*.` (пустой при `*`), порт или `*`.
struct Pattern {
    scheme: String,
    host: Option<String>,
    host_wildcard: bool,
    port: Option<u16>,
    port_wildcard: bool,
}

impl Pattern {
    /// Сериализация `CSPSource` (`network::ToString`); иное — `None`.
    fn parse(s: &str) -> Option<Pattern> {
        let (scheme, rest) = match s.split_once("://") {
            Some(p) => p,
            None => {
                let scheme = s.strip_suffix(':')?;
                return Some(Pattern {
                    scheme: scheme.to_ascii_lowercase(),
                    host: None,
                    host_wildcard: false,
                    port: None,
                    port_wildcard: false,
                });
            }
        };
        let (host, port) = match rest.rsplit_once(':') {
            Some((h, p)) if !h.is_empty() => (h, Some(p)),
            _ => (rest, None),
        };
        let (host_wildcard, host) = match host {
            "*" => (true, String::new()),
            h => match h.strip_prefix("*.") {
                Some(h) => (true, h.to_ascii_lowercase()),
                None => (false, h.to_ascii_lowercase()),
            },
        };
        let (port, port_wildcard) = match port {
            None => (None, false),
            Some("*") => (None, true),
            Some(p) => (Some(p.parse().ok()?), false),
        };
        Some(Pattern {
            scheme: scheme.to_ascii_lowercase(),
            host: Some(host),
            host_wildcard,
            port,
            port_wildcard,
        })
    }

    /// `CheckCSPSource` в контексте `PermissionsPolicy`: без повышения схемы и порта у
    /// выражения с хостом; у одной схемы — `http:` совпадает и с `https`.
    fn matches(&self, o: &Origin) -> bool {
        let Origin::Tuple { scheme, host, port } = o else { return false };
        let Some(h) = &self.host else {
            return self.scheme == *scheme || (self.scheme == "http" && scheme == "https") || (self.scheme == "ws" && scheme == "wss");
        };
        if self.scheme != *scheme {
            return false;
        }
        let host_ok = if self.host_wildcard { h.is_empty() || host.ends_with(&format!(".{h}")) } else { host == h };
        let port_ok = self.port_wildcard
            || match self.port {
                Some(p) => p == *port,
                None => untra_url::default_port_for_scheme(scheme.as_bytes()) == i32::from(*port),
            };
        host_ok && port_ok
    }
}

/// [`crate::ClientHintsPolicy`] в виде для шагов (ADR 120).
pub(crate) struct Delegation {
    top: Origin,
    enabled: HintSet,
    /// По номеру подсказки: `None` — никому, `Some((все, выражения))`.
    allow: Vec<Option<(bool, Vec<Pattern>)>>,
}

impl Delegation {
    pub(crate) fn of(p: &crate::ClientHintsPolicy) -> Result<Delegation, NetError> {
        let mut allow: Vec<Option<(bool, Vec<Pattern>)>> = (0..NAMES.len()).map(|_| None).collect();
        for (name, al) in &p.allow {
            if let Some(i) = index(name) {
                allow[i] = Some((al.all, al.origins.iter().filter_map(|s| Pattern::parse(s)).collect()));
            }
        }
        let names: Vec<&str> = p.enabled.iter().map(String::as_str).collect();
        Ok(Delegation {
            top: crate::subresource::parse_origin(&p.top)?,
            enabled: HintSet::of(&names),
            allow,
        })
    }

    /// Подсказки, чья возможность разрешена происхождению `o`.
    fn allowed(&self, o: &Origin) -> HintSet {
        let mut s = HintSet::EMPTY;
        for (i, a) in self.allow.iter().enumerate() {
            if a.as_ref().is_some_and(|(all, list)| *all || list.iter().any(|p| p.matches(o))) {
                s.0 |= 1 << i;
            }
        }
        s
    }
}

enum Kind {
    /// Навигация верхнего уровня: включённые для происхождения URL шага, все
    /// разрешены (`AddNavigationRequestClientHintsHeaders`).
    Top,
    /// Кадр: включённые для верхнего уровня, политика разрешений родителя.
    Frame,
    /// Подресурс: подсказки исходного запроса ставит Blink; на редиректе сеть
    /// только снимает запрещённые политикой (`FindClientHintsToRemove`).
    Sub { initial: Option<HintSet> },
}

/// Выбор подсказок одного `fetch` по шагам.
pub(crate) struct Scope {
    kind: Kind,
    enabled: HintSet,
    /// Происхождение, которому политика разрешений документа даёт функции
    /// `EnableForSelf` (по умолчанию, без `allow` и `delegate-ch`): своё, и
    /// только если документ и его предки — того же происхождения, что верхний
    /// уровень (у кадра чужого происхождения функция выключена). `None` —
    /// только `EnableForAll`.
    own: Option<Origin>,
    /// Политика документа из запроса (ADR 120): вместо `own` — её списки разрешённых.
    delegation: Option<Delegation>,
}

/// Включённые: сохранённые для верхнего уровня политики и включённые ею сверх них.
fn delegated(store: &Store, d: &Delegation) -> HintSet {
    store.enabled(Some(&d.top)).union(d.enabled)
}

impl Scope {
    pub(crate) fn top() -> Scope {
        Scope {
            kind: Kind::Top,
            enabled: HintSet::EMPTY,
            own: None,
            delegation: None,
        }
    }

    /// Навигация кадра с предками `ancestors` (от родителя до верхнего уровня);
    /// `delegation` — политика верхнего уровня с контейнерной политикой кадра.
    pub(crate) fn frame(store: &Store, ancestors: &[Origin], delegation: Option<Delegation>) -> Scope {
        let top = ancestors.last();
        Scope {
            kind: Kind::Frame,
            enabled: match &delegation {
                Some(d) => delegated(store, d),
                None => store.enabled(top),
            },
            own: top.filter(|t| ancestors.iter().all(|a| same_origin(a, t))).cloned(),
            delegation,
        }
    }

    /// Подресурс документа `initiator` (ASCII-происхождение) в кадре с верхним
    /// уровнем `top` (`None` — неизвестен: только посылаемые по умолчанию).
    /// Документ кортежного происхождения не надёжного URL подсказок не
    /// посылает (`IsOriginPotentiallyTrustworthy` в `AddClientHintsIfNecessary`).
    /// `delegation` — политика документа (верхний уровень — из неё).
    pub(crate) fn subresource(
        store: &Store,
        initiator: &Origin,
        top: Option<&Origin>,
        delegation: Option<Delegation>,
    ) -> Scope {
        let insecure = match initiator {
            Origin::Tuple { .. } => !parse_url(&initiator.serialize()).is_some_and(|u| potentially_trustworthy(&u)),
            Origin::Opaque => false,
        };
        Scope {
            kind: Kind::Sub { initial: None },
            enabled: match &delegation {
                _ if insecure => HintSet::EMPTY,
                Some(d) => delegated(store, d),
                None => store.enabled(top),
            },
            own: top.filter(|t| same_origin(initiator, t)).map(|_| initiator.clone()),
            delegation,
        }
    }

    /// Подсказки шага на `url` из тех, у которых есть значение (`available`).
    /// Не надёжному URL — никаких.
    pub(crate) fn hop(&mut self, store: &Store, url: &Url, available: HintSet) -> HintSet {
        let trustworthy = potentially_trustworthy(url);
        let origin = Origin::from_url(url);
        let set = match &self.kind {
            _ if !trustworthy => HintSet::EMPTY,
            Kind::Top => store.enabled(Some(&origin)),
            Kind::Frame | Kind::Sub { initial: None } => self.enabled,
            Kind::Sub { initial: Some(i) } => *i,
        };
        let set = match &self.kind {
            Kind::Top => set,
            Kind::Frame | Kind::Sub { .. } => {
                if let Some(d) = &self.delegation {
                    set.intersect(d.allowed(&origin))
                } else if self.own.as_ref().is_some_and(|o| same_origin(&origin, o)) {
                    set
                } else {
                    set.intersect(HintSet::LOW_ENTROPY)
                }
            }
        }
        .intersect(available);
        if let Kind::Sub { initial: initial @ None } = &mut self.kind {
            *initial = Some(set);
        }
        set
    }

    /// Подсказки исходного запроса подресурса (до первого шага — пусто).
    pub(crate) fn initial(&self) -> HintSet {
        match self.kind {
            Kind::Sub { initial } => initial.unwrap_or_default(),
            Kind::Top | Kind::Frame => HintSet::EMPTY,
        }
    }
}

/// Разбор структурированных полей (RFC 8941, `net::structured_headers`):
/// только проверка списка и токены его элементов.
mod sf {
    struct P<'a> {
        s: &'a [u8],
        i: usize,
    }

    impl P<'_> {
        fn peek(&self) -> Option<u8> {
            self.s.get(self.i).copied()
        }

        fn sp(&mut self) {
            while self.peek() == Some(b' ') {
                self.i += 1;
            }
        }

        fn ows(&mut self) {
            while matches!(self.peek(), Some(b' ' | b'\t')) {
                self.i += 1;
            }
        }

        fn eat(&mut self, c: u8) -> bool {
            if self.peek() == Some(c) {
                self.i += 1;
                true
            } else {
                false
            }
        }

        /// Голое значение; `Some(Some(токен))` — токен.
        fn bare(&mut self) -> Option<Option<String>> {
            match self.peek()? {
                b'-' | b'0'..=b'9' => self.number().map(|_| None),
                b'"' => self.string().map(|_| None),
                b':' => self.bytes().map(|_| None),
                b'?' => {
                    self.i += 1;
                    match self.peek()? {
                        b'0' | b'1' => {
                            self.i += 1;
                            Some(None)
                        }
                        _ => None,
                    }
                }
                c if c.is_ascii_alphabetic() || c == b'*' => Some(Some(self.token())),
                _ => None,
            }
        }

        fn token(&mut self) -> String {
            let start = self.i;
            self.i += 1;
            while let Some(c) = self.peek() {
                if tchar(c) || c == b':' || c == b'/' {
                    self.i += 1;
                } else {
                    break;
                }
            }
            String::from_utf8_lossy(&self.s[start..self.i]).into_owned()
        }

        fn number(&mut self) -> Option<()> {
            self.eat(b'-');
            let (mut int, mut frac, mut dot) = (0usize, 0usize, false);
            if !self.peek()?.is_ascii_digit() {
                return None;
            }
            while let Some(c) = self.peek() {
                if c.is_ascii_digit() {
                    if dot { frac += 1 } else { int += 1 }
                } else if c == b'.' && !dot {
                    if int > 12 {
                        return None;
                    }
                    dot = true;
                } else {
                    break;
                }
                self.i += 1;
                if !dot && int > 15 {
                    return None;
                }
            }
            if dot && !(1..=3).contains(&frac) {
                return None;
            }
            Some(())
        }

        fn string(&mut self) -> Option<()> {
            self.i += 1;
            loop {
                match self.peek()? {
                    b'\\' => {
                        self.i += 1;
                        if !matches!(self.peek()?, b'"' | b'\\') {
                            return None;
                        }
                    }
                    b'"' => {
                        self.i += 1;
                        return Some(());
                    }
                    0x20..=0x7e => {}
                    _ => return None,
                }
                self.i += 1;
            }
        }

        fn bytes(&mut self) -> Option<()> {
            self.i += 1;
            loop {
                match self.peek()? {
                    b':' => {
                        self.i += 1;
                        return Some(());
                    }
                    c if c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/' | b'=') => self.i += 1,
                    _ => return None,
                }
            }
        }

        fn params(&mut self) -> Option<()> {
            while self.eat(b';') {
                self.sp();
                match self.peek()? {
                    c if c.is_ascii_lowercase() || c == b'*' => {}
                    _ => return None,
                }
                while let Some(c) = self.peek() {
                    if c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-' | b'.' | b'*') {
                        self.i += 1;
                    } else {
                        break;
                    }
                }
                if self.eat(b'=') {
                    self.bare()?;
                }
            }
            Some(())
        }

        /// Элемент списка; `Some(Some(токен))` — токен, `Some(None)` — иное.
        fn member(&mut self) -> Option<Option<String>> {
            if self.eat(b'(') {
                loop {
                    self.sp();
                    if self.eat(b')') {
                        self.params()?;
                        return Some(None);
                    }
                    self.bare()?;
                    self.params()?;
                    if !matches!(self.peek()?, b' ' | b')') {
                        return None;
                    }
                }
            }
            let item = self.bare()?;
            self.params()?;
            Some(item)
        }
    }

    fn tchar(c: u8) -> bool {
        c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&c)
    }

    /// Токены списка; `None` — не список или элемент не токен.
    pub(super) fn list_of_tokens(value: &str) -> Option<Vec<String>> {
        let mut p = P { s: value.as_bytes(), i: 0 };
        p.sp();
        let mut out = Vec::new();
        if p.peek().is_none() {
            return Some(out);
        }
        loop {
            out.push(p.member()??);
            p.ows();
            if p.peek().is_none() {
                return Some(out);
            }
            if !p.eat(b',') {
                return None;
            }
            p.ows();
            p.peek()?;
        }
    }
}

#[cfg(test)]
mod tests {
    /// Хеши `std::hash<std::string>` libc++ посчитаны C++ (см. `libcxx_hash`); младшие 32 бита:
    /// «» — 797982799, «a» — 3489901818, «ab» — 4090249022, «example.com» — 2073541325.
    /// Множитель = 0.9 + ((hash32 + соль) % 21) * 0.01; остатки посчитаны отдельно (python).
    #[test]
    fn multiplier_from_independent_hashes() {
        let m = |h: &str, s: u8| super::random_multiplier(h, s, Noise::Browser);
        for (host, salt, want) in [
            ("example.com", 8, 1.00),
            ("example.com", 20, 0.91),
            ("a", 1, 1.09),
            ("ab", 1, 0.90),
            ("ab", 20, 1.09),
            ("ab", 21, 1.10),
            ("", 21, 1.09),
        ] {
            assert!((m(host, salt) - want).abs() < 1e-9, "{host} {salt}");
        }
    }

    /// Множитель лежит в 0.90..=1.10 при любой соли 1..=21 и хосте.
    #[test]
    fn multiplier_stays_in_chrome_range() {
        for salt in 1..=21u8 {
            for h in ["a.test", "b.test", "example.com", "localhost", ""] {
                let v = super::random_multiplier(h, salt, Noise::Browser);
                assert!((0.9 - 1e-9..=1.1 + 1e-9).contains(&v), "{h} {salt} {v}");
            }
        }
    }

    /// `RoundRtt`: шаг 50 мс, потолок 3 с; множители — как в тесте выше.
    #[test]
    fn rtt_noise_on_raw_estimate() {
        for (host, raw, salt, want) in [
            ("example.com", 100, 8, 100),  // ×1.00
            ("a", 1000, 1, 1100),          // 1090 → 1100
            ("ab", 1000, 1, 900),          // ×0.90
            ("example.com", 1000, 20, 900), // 910 → 900
            ("ab", 275, 20, 300),          // 299.75 → 300
            ("ab", 100, 20, 100),          // 109 → 100
            ("ab", 5000, 20, 3000),        // потолок 3 с
            ("a", 0, 1, 0),
        ] {
            assert_eq!(super::noisy_rtt(host, raw, salt, Noise::Browser), want, "{host} {raw} {salt}");
        }
    }

    /// `RoundKbpsToMbps`: шаг 50 кбит/с, потолок 10 Мбит/с.
    #[test]
    fn downlink_noise_on_raw_estimate() {
        for (host, raw, salt, want) in [
            ("example.com", 1450, 8, 1.45),
            ("a", 1450, 1, 1.6),     // 1580.5 → 1600
            ("ab", 5000, 1, 4.5),    // ×0.90
            ("ab", 5000, 20, 5.45),  // ×1.09
            ("a", 20_000, 1, 10.0),  // потолок
            ("a", 0, 1, 0.0),
        ] {
            assert_eq!(super::noisy_downlink(host, raw, salt, Noise::Browser), want, "{host} {raw} {salt}");
        }
    }

    /// Подресурс (рендерер): хеш хоста — `HashString24` WTF, соль 1..=20. Хеши и всё ниже
    /// посчитаны `tests/data/wtf_hash_ref.c noise <хост> <соль> <rtt> <downlink>` (C, не Rust):
    /// a.test — 15219813, b.test — 16200440, example.com — 1367106, localhost — 7430149.
    #[test]
    fn renderer_multiplier_from_c_reference() {
        let m = |h: &str, s: u8| super::random_multiplier(h, s, Noise::Renderer);
        for (host, salt, want) in [
            ("a.test", 1, 0.91),
            ("a.test", 20, 1.10),
            ("b.test", 1, 1.02),
            ("b.test", 20, 1.00),
            ("example.com", 5, 1.01),
            ("localhost", 5, 1.08),
            ("localhost", 19, 1.01),
        ] {
            assert!((m(host, salt) - want).abs() < 1e-9, "{host} {salt}");
        }
    }

    #[test]
    fn renderer_noise_on_raw_estimate() {
        for (host, salt, rtt_raw, dl_raw, rtt, dl) in [
            ("a.test", 1, 1000, 5000, 900, 4.55),
            ("a.test", 20, 1000, 5000, 1100, 5.5),
            ("b.test", 1, 1000, 5000, 1000, 5.1),
            ("example.com", 5, 1000, 5000, 1000, 5.05),
            ("localhost", 5, 1000, 5000, 1100, 5.4),
            ("a.test", 10, 275, 1450, 300, 1.45),
            ("a.test", 10, 5000, 20_000, 3000, 10.0), // потолки 3 с и 10 Мбит/с
            ("b.test", 10, 100, 1450, 100, 1.3),
        ] {
            assert_eq!(super::noisy_rtt(host, rtt_raw, salt, Noise::Renderer), rtt, "{host} {salt}");
            assert_eq!(super::noisy_downlink(host, dl_raw, salt, Noise::Renderer), dl, "{host} {salt}");
        }
    }

    /// Те же хост и соль, но разный хеш: пути расходятся (a.test, соль 1: CityHash32 1796668880 → 0.90, WTF 15219813 → 0.91).
    #[test]
    fn paths_diverge_on_same_host_and_salt() {
        let b = super::random_multiplier("a.test", 1, Noise::Browser);
        let r = super::random_multiplier("a.test", 1, Noise::Renderer);
        assert!((b - 0.90).abs() < 1e-9 && (r - 0.91).abs() < 1e-9, "{b} {r}");
        assert!((b - r).abs() > 1e-9, "{b} {r}");
    }

    use super::*;

    /// Выражения списка разрешённых — как `CheckCSPSource` политики разрешений.
    #[test]
    fn allowlist_patterns_match_like_permissions_policy() {
        let o = |s: &str| Origin::from_url(&Url::parse(s));
        let m = |p: &str, u: &str| Pattern::parse(p).is_some_and(|p| p.matches(&o(u)));
        assert!(m("https://a.test", "https://a.test/"));
        assert!(m("https://a.test", "https://a.test:443/"));
        assert!(!m("https://a.test", "https://a.test:8443/"));
        assert!(!m("https://a.test", "http://a.test/"));
        assert!(m("https://a.test:8443", "https://a.test:8443/"));
        assert!(m("https://a.test:*", "https://a.test:8443/"));
        assert!(m("https://*.a.test", "https://x.a.test/"));
        assert!(!m("https://*.a.test", "https://a.test/"));
        assert!(m("https://*", "https://b.test/"));
        assert!(m("https:", "https://b.test:1/"));
        assert!(m("http:", "https://b.test/"));
        assert!(!m("https://a.test", "data:text/plain,x"));
    }

    #[test]
    fn parses_token_lists_like_chrome() {
        let s = parse("sec-ch-ua-arch, Sec-CH-UA-Bitness;a=1, unknown-hint").unwrap();
        assert_eq!(s.names().collect::<Vec<_>>(), ["sec-ch-ua-arch", "sec-ch-ua-bitness"]);
        assert_eq!(parse(""), Some(HintSet::EMPTY));
        assert_eq!(parse("  dpr"), Some(HintSet::of(&["dpr"])));
        // Не токен, вложенный список, хвостовая запятая — заголовок не действует.
        for bad in ["\"sec-ch-ua-arch\"", "(dpr)", "dpr,", "dpr;;", "1dpr", "dpr ,, rtt", "dpr\u{e9}"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        assert_eq!(parse("dpr;q=\"x\";v=1.5, rtt;b=?1"), Some(HintSet::of(&["dpr", "rtt"])));
    }

    #[test]
    fn clear_site_data_cancels_accept_ch() {
        let l = |extra: &str| {
            let mut v = vec![("accept-ch".to_string(), "sec-ch-ua-arch".to_string())];
            if !extra.is_empty() {
                v.push(("clear-site-data".to_string(), extra.to_string()));
            }
            ResponseHints::of(&v)
        };
        assert_eq!(l("").accept, Some(HintSet::of(&["sec-ch-ua-arch"])));
        for c in ["\"cache\"", "\"storage\", \"clientHints\"", "\"cookies\"", "\"*\""] {
            assert_eq!(l(c), ResponseHints::default(), "{c}");
        }
        assert_eq!(l("\"storage\"").accept, Some(HintSet::of(&["sec-ch-ua-arch"])));
    }

    /// Хранилище чистят `"clientHints"`, `"cookies"`, `"cache"` и `"*"` (clear_site_data_utils.cc:183-198).
    #[test]
    fn clear_site_data_types_that_clear_store() {
        let l = |v: &[&str]| v.iter().map(|v| ("Clear-Site-Data".to_string(), v.to_string())).collect::<Vec<_>>();
        for c in [&["\"clientHints\""][..], &["\"*\""], &["\"cache\"", " \"clientHints\" "], &["\"storage\",\"clientHints\""], &["\"cache\""], &["\"cookies\", \"storage\""]] {
            assert!(clears_client_hints(&l(c)), "{c:?}");
        }
        for c in [&[][..], &["\"storage\""], &["\"clienthints\""], &["clientHints"], &["\"clientHints\", \"é\""]] {
            assert!(!clears_client_hints(&l(c)), "{c:?}");
        }
    }

    #[test]
    fn joins_repeated_fields() {
        let v = vec![
            ("accept-ch".to_string(), "dpr".to_string()),
            ("Accept-CH".to_string(), "rtt".to_string()),
        ];
        assert_eq!(ResponseHints::of(&v).accept, Some(HintSet::of(&["dpr", "rtt"])));
    }

    #[test]
    fn store_replaces_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let s = Store::file(path.clone()).unwrap();
        s.set("https://a.test", HintSet::of(&["sec-ch-ua-arch", "dpr"])).unwrap();
        s.set("https://b.test", HintSet::of(&["rtt"])).unwrap();
        s.set("https://b.test", HintSet::EMPTY).unwrap();
        let again = Store::file(path).unwrap();
        assert_eq!(again.get("https://a.test"), HintSet::of(&["dpr", "sec-ch-ua-arch"]));
        assert_eq!(again.get("https://b.test"), HintSet::EMPTY);
    }
}
