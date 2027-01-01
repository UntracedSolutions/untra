//! Permissions Policy (ADR 036 п. 3): заголовки `Permissions-Policy` и `Feature-Policy`
//! документа, атрибут `allow` кадра, наследование от родителя (Chromium
//! `network::PermissionsPolicy`), карта имён Blink (`GetDefaultFeatureNameMap`) и умолчание
//! `unload`: у Chrome 157 stable `kDeprecateUnload` выключена, список возможностей один
//! (`GetPermissionsPolicyFeatureListUnloadAll`, ADR 153). Слушатель `unload` регистрируется, только если возможность включена
//! (Blink `EventTarget::AddEventListenerInternal`). Делегирование клиентских подсказок
//! (ADR 120): `WithClientHints` от `delegate-ch`, продвижение возможностей `ch-*` в
//! контейнерную политику кадра и политика подсказок запросов кадра и подресурса.

use crate::address;
use crate::client_hints_delegate::{HINTS, HintAllow, HintsPolicy};
use crate::node::Node;
use std::cell::RefCell;
use crate::window::Window;
use untra_bindings::{Platform, PolicyFeature};
use untra_js::{Gc, Scope};
use untra_url::{Origin, Url};

/// Происхождение для политики: непрозрачное — по тождеству, иначе — по URL происхождения.
#[derive(Clone)]
pub(crate) enum PolicyOrigin {
    Opaque(u64),
    Url(Url),
}

impl PolicyOrigin {
    fn of(cx: &mut Scope<'_, '_>, w: &Window) -> Self {
        match w.opaque(cx) {
            Some(id) => PolicyOrigin::Opaque(id),
            None => PolicyOrigin::Url(w.origin_url(cx)),
        }
    }

    /// Непрозрачное происхождение: у `file:` Chromium — кортеж, остальное — по URL.
    pub(crate) fn opaque(&self) -> bool {
        match self {
            PolicyOrigin::Opaque(_) => true,
            PolicyOrigin::Url(u) => Origin::from_url(u).is_opaque(),
        }
    }

    fn same(&self, other: &PolicyOrigin) -> bool {
        match (self, other) {
            (PolicyOrigin::Opaque(a), PolicyOrigin::Opaque(b)) => a == b,
            (PolicyOrigin::Url(a), PolicyOrigin::Url(b)) => {
                !self.opaque() && !other.opaque() && address::document_origin(a) == address::document_origin(b)
            }
            _ => false,
        }
    }

    /// `url::Origin::Serialize`: непрозрачное — «null».
    fn serialize(&self) -> String {
        match self {
            PolicyOrigin::Url(u) if !self.opaque() => address::url_origin(u),
            _ => "null".into(),
        }
    }
}

/// Chromium `CSPSource` выражения списка (`OriginWithPossibleWildcards`), без пути.
#[derive(Clone)]
struct Source {
    scheme: String,
    host: String,
    host_wildcard: bool,
    /// −1 — порт не указан (`url::PORT_UNSPECIFIED`).
    port: i32,
    port_wildcard: bool,
}

/// Chromium `ParseScheme`.
fn parse_scheme(s: &str) -> Option<String> {
    let mut c = s.chars();
    if !c.next()?.is_ascii_alphabetic() {
        return None;
    }
    c.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        .then(|| s.to_ascii_lowercase())
}

/// Chromium `ParseSource` (CSP source expression) с проверками `OriginWithPossibleWildcards::Parse`.
fn parse_source(expr: &str, attribute: bool) -> Option<Source> {
    let mut src = Source {
        scheme: String::new(),
        host: String::new(),
        host_wildcard: false,
        port: -1,
        port_wildcard: false,
    };
    let mut e = expr;
    let mut pos = e.find([':', '/']);
    if let Some(p) = pos.filter(|&p| e.as_bytes()[p] == b':') {
        if p + 1 == e.len() {
            src.scheme = parse_scheme(&e[..p])?;
            return finish(src, attribute);
        }
        if e.as_bytes()[p + 1] == b'/' {
            if e.as_bytes().get(p + 2) != Some(&b'/') {
                return None;
            }
            src.scheme = parse_scheme(&e[..p])?;
            e = &e[p + 3..];
            pos = e.find([':', '/']);
        }
    }
    // Хост: `*`, `*.` и метки из букв, цифр и `-` (пустая — только последняя).
    let mut host = &e[..pos.unwrap_or(e.len())];
    if let Some(rest) = host.strip_prefix('*') {
        src.host_wildcard = true;
        if !rest.is_empty() {
            host = rest.strip_prefix('.')?;
            if host.is_empty() {
                return None;
            }
        } else {
            host = rest;
        }
    } else if host.is_empty() {
        return None;
    }
    let labels: Vec<&str> = host.split('.').collect();
    for (i, l) in labels.iter().enumerate() {
        if (l.is_empty() && i + 1 < labels.len()) || !l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return None;
        }
    }
    src.host = host.to_ascii_lowercase();
    let Some(p) = pos else { return finish(src, attribute) };
    e = &e[p..];
    if let Some(rest) = e.strip_prefix(':') {
        let end = rest.find('/');
        let port = &rest[..end.unwrap_or(rest.len())];
        if port == "*" {
            src.port_wildcard = true;
        } else if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        } else {
            src.port = port.parse().ok()?;
        }
        match end {
            None => return finish(src, attribute),
            Some(end) => e = &rest[end..],
        }
    }
    // Путь (`ParsePath`) разбирается, но не учитывается: политика — по происхождению.
    if !e.is_empty() && !e.starts_with('/') {
        return None;
    }
    finish(src, attribute)
}

/// `OriginWithPossibleWildcards::Parse`: схема обязательна; в атрибуте (и `Feature-Policy`)
/// — хост обязателен, без подстановок в хосте и порте.
fn finish(src: Source, attribute: bool) -> Option<Source> {
    if src.scheme.is_empty() || (attribute && (src.host.is_empty() || src.port_wildcard || src.host_wildcard)) {
        return None;
    }
    Some(src)
}

/// Chromium `url::DefaultPortForScheme`.
fn default_port(scheme: &str) -> i32 {
    match scheme {
        "http" | "ws" => 80,
        "https" | "wss" => 443,
        "ftp" => 21,
        _ => -1,
    }
}

impl Source {
    /// Chromium `network::ToString(CSPSource)` (путь отброшен разбором).
    fn serialize(&self) -> String {
        if self.host.is_empty() && !self.host_wildcard {
            return format!("{}:", self.scheme);
        }
        let mut t = String::new();
        if !self.scheme.is_empty() {
            t += &self.scheme;
            t += "://";
        }
        match (self.host_wildcard, self.host.is_empty()) {
            (true, true) => t.push('*'),
            (true, false) => t += &format!("*.{}", self.host),
            _ => t += &self.host,
        }
        if self.port_wildcard {
            t += ":*";
        }
        if self.port != -1 {
            t += &format!(":{}", self.port);
        }
        t
    }

    /// Chromium `CheckCSPSource` в контексте `PermissionsPolicy` (без повышения схемы и порта).
    fn matches(&self, url: &Url) -> bool {
        let scheme = url.protocol();
        let upgrade = (self.scheme == "http" && scheme == "https") || (self.scheme == "ws" && scheme == "wss");
        if self.host.is_empty() && !self.host_wildcard {
            return self.scheme == scheme || upgrade;
        }
        if upgrade || self.scheme != scheme {
            return false;
        }
        let host = if matches!(scheme, "http" | "https" | "ws" | "wss" | "ftp" | "file") {
            url.host()
        } else {
            ""
        };
        let host_ok = if self.host_wildcard {
            self.host.is_empty() || host.ends_with(&format!(".{}", self.host))
        } else {
            host == self.host
        };
        let port = if url.has_port() { i32::from(url.port()) } else { default_port(scheme) };
        host_ok && self.port_matches(port, scheme)
    }

    /// Chromium `SourceAllowPort`; совпадение «с повышением» (80 → 443) здесь не годится.
    fn port_matches(&self, port: i32, scheme: &str) -> bool {
        if self.port_wildcard || self.port == port {
            return true;
        }
        if self.port == -1 && default_port(scheme) == port {
            return true;
        }
        if port == -1 && self.port == default_port(scheme) {
            return true;
        }
        false
    }
}

/// `OriginWithPossibleWildcards::FromOrigin`: сериализация происхождения как выражение
/// (у непрозрачного — нет).
fn source_of(o: &PolicyOrigin) -> Option<Source> {
    match o {
        PolicyOrigin::Url(u) if !o.opaque() => parse_source(&address::url_origin(u), false),
        _ => None,
    }
}

/// `std::set<OriginWithPossibleWildcards>`: порядок `CSPSource` (схема, хост, порт, путь —
/// пуст, подстановка в хосте, подстановка в порте) без повторов.
fn sort_sources(v: &mut Vec<Source>) {
    let key = |s: &Source| (s.scheme.clone(), s.host.clone(), s.port, s.host_wildcard, s.port_wildcard);
    v.sort_by_key(key);
    v.dedup_by(|a, b| key(a) == key(b));
}

/// Chromium `PermissionsPolicy::Allowlist` объявления возможности.
#[derive(Clone, Default)]
pub(crate) struct Allowlist {
    all: bool,
    self_origin: Option<PolicyOrigin>,
    opaque_src: bool,
    origins: Vec<Source>,
}

impl Allowlist {
    /// Chromium `Allowlist::Contains`.
    fn contains(&self, o: &PolicyOrigin) -> bool {
        if self.all || self.self_origin.as_ref().is_some_and(|s| s.same(o)) {
            return true;
        }
        if o.opaque() {
            return self.opaque_src;
        }
        let PolicyOrigin::Url(u) = o else { return false };
        self.origins.iter().any(|s| s.matches(u))
    }
}

/// Происхождение `'src'` атрибута `allow` (Blink `MakeOriginForPermissionsPolicy`).
enum Src {
    Opaque,
    Origin(PolicyOrigin),
}

/// Blink `ParsingContext::ParseAllowlist`: `src` — у атрибута `allow`, у заголовка нет;
/// `attribute` — синтаксис узла «атрибут» (`allow` и `Feature-Policy`).
fn parse_allowlist(items: &[String], self_origin: &PolicyOrigin, src: Option<&Src>, attribute: bool) -> Allowlist {
    let from_origin = source_of;
    let mut al = Allowlist::default();
    if items.is_empty() {
        match src {
            None => al.self_origin = Some(self_origin.clone()),
            Some(Src::Origin(o)) if !o.opaque() => al.origins.extend(from_origin(o)),
            Some(_) => al.opaque_src = true,
        }
        return al;
    }
    for item in items {
        if !item.is_ascii() {
            continue;
        }
        if item.eq_ignore_ascii_case("'self'") {
            al.self_origin = Some(self_origin.clone());
        } else if let Some(s) = src.filter(|_| item.eq_ignore_ascii_case("'src'")) {
            match s {
                Src::Origin(o) if !o.opaque() => al.origins.extend(from_origin(o)),
                _ => al.opaque_src = true,
            }
        } else if item.eq_ignore_ascii_case("'none'") {
        } else if item == "*" {
            al.all = true;
            al.opaque_src = true;
        } else if let Some(s) = parse_source(item, attribute) {
            al.origins.push(s);
        }
    }
    if al.all {
        al.origins.clear();
    }
    al
}

/// Blink `PermissionsPolicyParser` `MAX_LENGTH_PARSE` (в единицах UTF-16).
const MAX_LENGTH_PARSE: usize = 1 << 16;

/// Возможности: таблица генератора (`permissions_policy_features.json5`, порядок json5) — только
/// при сборке. Во время исполнения — её вид без указателей ([`NAMES`], [`NAME_END`], [`FLAGS`]) и
/// списки признаков ([`RUNTIME`], [`ORIGIN_TRIAL`]): сама таблица (запись — 56 байт с указателем
/// на имя) ложилась копией в перемещаемые данные (`.data.rel.ro`) каждой единицы кодогенерации, где
/// ею пользовались, а эти страницы загрузчик переписывает в каждом процессе (анонимная RSS).
const SRC: &[PolicyFeature] = untra_bindings::PERMISSIONS_POLICY_FEATURES;
/// Число возможностей.
const COUNT: usize = SRC.len();

/// Признак [`FLAGS`]: умолчание `EnableForAll` (иначе `EnableForSelf`).
const ENABLE_FOR_ALL: u8 = 1;
/// Признак [`FLAGS`]: `visibility: "IsolatedContext"`.
const ISOLATED_ONLY: u8 = 1 << 1;
/// Признак [`FLAGS`]: в `depends_on` есть признаки Blink ([`RUNTIME`]).
const HAS_RUNTIME: u8 = 1 << 2;
/// Признак [`FLAGS`]: в `depends_on` есть признаки пробной версии ([`ORIGIN_TRIAL`]).
const HAS_ORIGIN_TRIAL: u8 = 1 << 3;

/// Признаки возможностей по индексу.
static FLAGS: [u8; COUNT] = {
    let mut out = [0; COUNT];
    let mut i = 0;
    while i < COUNT {
        let f = &SRC[i];
        let mut b = 0;
        if f.enable_for_all {
            b |= ENABLE_FOR_ALL;
        }
        if f.isolated_only {
            b |= ISOLATED_ONLY;
        }
        if !f.runtime.is_empty() {
            b |= HAS_RUNTIME;
        }
        if !f.origin_trial.is_empty() {
            b |= HAS_ORIGIN_TRIAL;
        }
        out[i] = b;
        i += 1;
    }
    out
};

/// Длина всех имён подряд.
const NAMES_LEN: usize = {
    let mut n = 0;
    let mut i = 0;
    while i < COUNT {
        n += SRC[i].name.len();
        i += 1;
    }
    assert!(n <= u16::MAX as usize);
    n
};

/// Байты [`NAMES`].
const NAME_BYTES: [u8; NAMES_LEN] = {
    let mut out = [0; NAMES_LEN];
    let mut at = 0;
    let mut i = 0;
    while i < COUNT {
        let s = SRC[i].name.as_bytes();
        let mut j = 0;
        while j < s.len() {
            out[at] = s[j];
            at += 1;
            j += 1;
        }
        i += 1;
    }
    out
};

/// Имена возможностей подряд в порядке индексов; конец имени `f` — `NAME_END[f]`.
static NAMES: &str = match std::str::from_utf8(&NAME_BYTES) {
    Ok(s) => s,
    Err(_) => panic!("имена возможностей — UTF-8"),
};

/// Конец имени возможности в [`NAMES`] по индексу.
static NAME_END: [u16; COUNT] = {
    let mut out = [0; COUNT];
    let mut at = 0;
    let mut i = 0;
    while i < COUNT {
        at += SRC[i].name.len();
        out[i] = at as u16;
        i += 1;
    }
    out
};

/// Число пар «возможность, признак» в списках `runtime` (`origin_trial` — при `trial`).
const fn dep_count(trial: bool) -> usize {
    let mut n = 0;
    let mut i = 0;
    while i < COUNT {
        n += if trial { SRC[i].origin_trial.len() } else { SRC[i].runtime.len() };
        i += 1;
    }
    n
}

/// Пары «возможность, признак» списков `runtime` (`origin_trial` — при `trial`) в порядке
/// возможностей и списков.
const fn deps<const N: usize>(trial: bool) -> [(u16, &'static str); N] {
    let mut out = [(0, ""); N];
    let mut at = 0;
    let mut i = 0;
    while i < COUNT {
        let list = if trial { SRC[i].origin_trial } else { SRC[i].runtime };
        let mut j = 0;
        while j < list.len() {
            out[at] = (i as u16, list[j]);
            at += 1;
            j += 1;
        }
        i += 1;
    }
    out
}

/// Признаки Blink из `depends_on` (`runtime_to_permissions_policy_map`): (возможность, признак).
static RUNTIME: [(u16, &str); dep_count(false)] = deps(false);
/// Признаки пробных версий из `depends_on` (`pp_origin_trial_dependency_map`): (возможность, признак).
static ORIGIN_TRIAL: [(u16, &str); dep_count(true)] = deps(true);

/// Индекс возможности по имени.
fn feature_index(name: &str) -> Option<usize> {
    (0..COUNT).position(|f| feature_name(f) == name)
}

/// Chromium `PermissionsPolicyFeatureDefault`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FeatureDefault {
    All,
    Own,
}

/// Умолчание возможности `f` в списке `GetPermissionsPolicyFeatureList` (у stable при выключенной
/// `kDeprecateUnload` — `GetPermissionsPolicyFeatureListUnloadAll`: `unload` — `EnableForAll`
/// для любого хоста). Ключи командной строки (`default_value_behind_switch`) у Chrome не заданы.
fn feature_default(f: usize) -> FeatureDefault {
    if FLAGS[f] & ENABLE_FOR_ALL != 0 {
        FeatureDefault::All
    } else {
        FeatureDefault::Own
    }
}

/// Blink `CalculateCapacity` (`WTF::HashTable::ReserveCapacityForSize`).
fn hash_capacity(size: usize) -> usize {
    let mut size = size;
    let mut mask = size;
    while mask != 0 {
        size |= mask;
        mask >>= 1;
    }
    ((size + 1) * 2).max(8)
}

/// Корзина для хеша `h`: первая свободная по зондированию `WTF::HashTable` (`i += k`).
fn probe(table: &[Option<(u32, usize)>], h: u32) -> usize {
    let mask = table.len() - 1;
    let mut i = h as usize & mask;
    let mut k = 0;
    while table[i].is_some() {
        k += 1;
        i = (i + k) & mask;
    }
    i
}

/// Blink `GetDefaultFeatureNameMap(false)` (генерируемый `policy_helper.cc`): возможности без
/// `depends_on` или с признаком пробной версии — в порядке json5, затем по признакам Blink
/// (по имени признака) — возможности, чей признак включён; только `visibility: All`. Итог —
/// индексы в порядке обхода `WTF::HashMap<String, …>`: ёмкость под все возможности json5,
/// хеш `HashString24`, порядок вставки решает только при коллизиях.
fn default_name_map(enabled: impl Fn(&str) -> bool) -> Vec<usize> {
    let mut order: Vec<usize> = (0..COUNT)
        .filter(|&i| (FLAGS[i] & HAS_RUNTIME == 0 || FLAGS[i] & HAS_ORIGIN_TRIAL != 0) && FLAGS[i] & ISOLATED_ONLY == 0)
        .collect();
    let mut by_runtime: Vec<(&str, usize)> = RUNTIME.iter().map(|&(i, r)| (r, usize::from(i))).collect();
    by_runtime.sort_by(|a, b| a.0.cmp(b.0));
    order.extend(by_runtime.into_iter().filter(|(r, i)| enabled(r) && FLAGS[*i] & ISOLATED_ONLY == 0).map(|(_, i)| i));
    let mut table: Vec<Option<(u32, usize)>> = vec![None; hash_capacity(COUNT)];
    let mut count = 0;
    for i in order {
        if table.iter().flatten().any(|&(_, j)| j == i) {
            continue;
        }
        let h = crate::wtf_hash::string_hash(feature_name(i));
        let at = probe(&table, h);
        table[at] = Some((h, i));
        count += 1;
        // `HashTable::ShouldExpand` (`kMaxLoad` 2): перенос в порядке старых корзин.
        if count * 2 >= table.len() {
            let mut grown = vec![None; table.len() * 2];
            for (h, i) in table.into_iter().flatten() {
                let at = probe(&grown, h);
                grown[at] = Some((h, i));
            }
            table = grown;
        }
    }
    table.into_iter().flatten().map(|(_, i)| i).collect()
}

/// Карта имён возможностей для платформы профиля (признаки Blink — `runtime_enabled`; токенов
/// пробных версий у нас нет: `DisabledByOriginTrial` — по тому же состоянию признака).
#[derive(Clone)]
pub(crate) struct Names {
    platform: Platform,
    map: std::rc::Rc<[usize]>,
}

impl Names {
    pub(crate) fn of(platform: Platform) -> Names {
        thread_local! {
            static CACHE: std::cell::RefCell<Vec<(Platform, std::rc::Rc<[usize]>)>> =
                const { std::cell::RefCell::new(Vec::new()) };
        }
        let map = CACHE.with(|c| {
            if let Some((_, m)) = c.borrow().iter().find(|(p, _)| *p == platform) {
                return m.clone();
            }
            let m: std::rc::Rc<[usize]> =
                default_name_map(|r| untra_bindings::runtime_enabled(r, platform)).into();
            c.borrow_mut().push((platform, m.clone()));
            m
        });
        Names { platform, map }
    }

    fn of_window(w: &Window) -> Names {
        Names::of(w.profile().map_or_else(Platform::host, |p| crate::style::platform_of(p)))
    }

    /// Blink `DisabledByOriginTrial`: все признаки пробной версии возможности выключены.
    fn disabled_by_origin_trial(&self, f: usize) -> bool {
        FLAGS[f] & HAS_ORIGIN_TRIAL != 0
            && ORIGIN_TRIAL
                .iter()
                .filter(|&&(g, _)| usize::from(g) == f)
                .all(|&(_, t)| !untra_bindings::runtime_enabled(t, self.platform))
    }

    /// Blink `ParsingContext::ParseFeatureName`: известное имя, не выключенное пробной версией.
    fn parse_name(&self, name: &str) -> Option<usize> {
        let f = self.map.iter().copied().find(|&i| feature_name(i) == name)?;
        (!self.disabled_by_origin_trial(f)).then_some(f)
    }

    /// Blink `GetAvailableFeatures`: карта без выключенных пробной версией и без
    /// `IsFeatureForMeasurementOnly` (`web-share`).
    pub(crate) fn available(&self) -> impl Iterator<Item = usize> + '_ {
        self.map
            .iter()
            .copied()
            .filter(|&f| !self.disabled_by_origin_trial(f) && feature_name(f) != "web-share")
    }

    /// Blink `FeatureAvailable`.
    pub(crate) fn lookup_available(&self, name: &str) -> Option<usize> {
        self.available().find(|&f| feature_name(f) == name)
    }
}

/// Имя возможности `f`.
pub(crate) fn feature_name(f: usize) -> &'static str {
    let start = if f == 0 { 0 } else { usize::from(NAME_END[f - 1]) };
    &NAMES[start..usize::from(NAME_END[f])]
}

/// Объявления политики (Chromium `ParsedPermissionsPolicy`): возможность и её список.
type Parsed = Vec<(usize, Allowlist)>;

/// Blink `ParseFeaturePolicyToIR` + `ParsePolicyFromNode`: синтаксис `Feature-Policy` и
/// атрибута `allow` (у атрибута — одна запись без деления по запятым). Первое объявление
/// возможности — в силе; неизвестные имена пропускаются.
fn parse_feature_policy(policy: &str, self_origin: &PolicyOrigin, src: Option<&Src>, names: &Names) -> Parsed {
    let mut out = Parsed::new();
    if policy.encode_utf16().count() > MAX_LENGTH_PARSE {
        return out;
    }
    let items: Vec<&str> = match src {
        Some(_) => vec![policy],
        None => policy.split(',').filter(|s| !s.is_empty()).collect(),
    };
    for item in items {
        for entry in item.split(';').filter(|s| !s.is_empty()) {
            let mut tokens = entry.split([' ', '\t', '\n', '\x0B', '\x0C', '\r']).filter(|t| !t.is_empty());
            let Some(name) = tokens.next() else { continue };
            let Some(f) = names.parse_name(name) else { continue };
            let list: Vec<String> = tokens.map(str::to_string).collect();
            let al = parse_allowlist(&list, self_origin, src, true);
            if !out.iter().any(|(g, _)| *g == f) {
                out.push((f, al));
            }
        }
    }
    out
}

/// Blink `ParsePermissionsPolicyToIR` + `ParsePolicyFromNode`: словарь структурированного
/// заголовка (RFC 8941); ошибка разбора — объявлений нет. Элементы списка: лексемы `*` и
/// `self`, строки — выражения происхождения; прочее пропускается; пустой список — `'none'`.
fn parse_permissions_policy(policy: &str, self_origin: &PolicyOrigin, names: &Names) -> Parsed {
    let mut out = Parsed::new();
    if policy.encode_utf16().count() > MAX_LENGTH_PARSE {
        return out;
    }
    let Some(dict) = sf::dictionary(policy) else { return out };
    let item = |b: &sf::Bare| match b {
        sf::Bare::Token(t) if t == "*" => Some("*".to_string()),
        sf::Bare::Token(t) if t == "self" => Some("'self'".to_string()),
        sf::Bare::Str(s) if !s.is_empty() => Some(s.clone()),
        _ => None,
    };
    for (key, member) in dict {
        let Some(f) = names.parse_name(&key) else { continue };
        let mut list: Vec<String> = match &member {
            sf::Member::Item(b) => item(b).into_iter().collect(),
            sf::Member::Inner(v) => v.iter().filter_map(item).collect(),
        };
        if list.is_empty() {
            list.push("'none'".into());
        }
        let al = parse_allowlist(&list, self_origin, None, false);
        if !out.iter().any(|(g, _)| *g == f) {
            out.push((f, al));
        }
    }
    out
}

/// Политика документа (Chromium `network::PermissionsPolicy` без происхождения: оно — у окна).
#[derive(Clone, Default)]
pub(crate) struct Policy {
    /// `inherited_policies_` по индексу возможности; `None` — верхний уровень (все).
    inherited: Option<Vec<bool>>,
    /// `allowlists_`: объявления заголовков (у кадра заголовков нет).
    declared: Parsed,
    /// Клиентские подсказки документа (ADR 120): меняются после создания политики.
    hints: RefCell<Hints>,
}

/// Клиентские подсказки документа (Blink `ClientHintsPreferences` и замена политики
/// `SetPermissionsPolicy(WithClientHints)`).
#[derive(Clone, Default)]
struct Hints {
    /// Включённые сверх сохранённого `Accept-CH` (бит — номер в [`HINTS`]): у верхнего
    /// уровня — `<meta http-equiv>`, у кадра — по контейнерной политике при создании.
    enabled: u32,
    /// Объявления `WithClientHints` от `delegate-ch`: поверх объявлений заголовков.
    declared: Parsed,
}

impl Policy {
    /// Chromium `PermissionsPolicy::WithClientHints`: объявления `decl` заменяют прежние.
    fn with_client_hints(&mut self, decl: &Parsed) {
        for (f, al) in decl {
            match self.declared.iter_mut().find(|(g, _)| g == f) {
                Some(e) => e.1 = al.clone(),
                None => self.declared.push((*f, al.clone())),
            }
        }
    }
}

/// Политика с происхождением документа (Chromium `PermissionsPolicy::origin_`).
pub(crate) struct Bound {
    policy: Policy,
    origin: PolicyOrigin,
}

impl Bound {
    /// Политика документа окна `w`.
    fn of_window(cx: &mut Scope<'_, '_>, w: &Window) -> Bound {
        Bound::window(cx, w, true)
    }

    /// Политика документа окна `w`; `hints` — с заменами `delegate-ch` (у браузера их нет:
    /// его политика верхнего уровня задана до разбора).
    fn window(cx: &mut Scope<'_, '_>, w: &Window, hints: bool) -> Bound {
        let mut policy: Policy = w.frames_state(cx).and_then(|f| f.policy.get().cloned()).unwrap_or_default();
        if hints {
            let decl = policy.hints.borrow().declared.clone();
            policy.with_client_hints(&decl);
        }
        Bound {
            policy,
            origin: PolicyOrigin::of(cx, w),
        }
    }

    /// Chromium `GetAllowlistForFeatureIfExists`.
    fn declared_if_exists(&self, f: usize) -> Option<&Allowlist> {
        self.declared(f).filter(|_| self.inherited(f))
    }

    /// Chromium `GetAllowlistForFeature`: при запрете наследованием — пустой; объявленный;
    /// иначе по умолчанию (`EnableForSelf` — своё происхождение в списке выражений).
    fn allowlist_for_feature(&self, f: usize) -> Allowlist {
        if !self.inherited(f) {
            return Allowlist::default();
        }
        if let Some(al) = self.declared(f) {
            return al.clone();
        }
        let mut al = Allowlist::default();
        match feature_default(f) {
            FeatureDefault::All => al.all = true,
            FeatureDefault::Own => al.origins.extend(source_of(&self.origin)),
        }
        al
    }

    /// Список подсказки для сети (ADR 120): то, чему `IsFeatureEnabledForOrigin` даёт
    /// возможность `f`, кроме непрозрачных (подсказки им не посылаются).
    fn hint_allow(&self, name: &str, f: usize) -> HintAllow {
        let mut out = HintAllow { name: name.to_string(), all: false, origins: Vec::new() };
        if !self.inherited(f) {
            return out;
        }
        match self.declared(f) {
            Some(al) => {
                out.all = al.all;
                if !al.all {
                    let own = al.self_origin.as_ref().and_then(source_of);
                    out.origins = own.iter().chain(&al.origins).map(Source::serialize).collect();
                }
            }
            None => match feature_default(f) {
                FeatureDefault::All => out.all = true,
                FeatureDefault::Own => out.origins = source_of(&self.origin).iter().map(Source::serialize).collect(),
            },
        }
        out
    }

    /// `IsFeatureEnabledByInheritedPolicy`.
    fn inherited(&self, f: usize) -> bool {
        self.policy.inherited.as_ref().is_none_or(|v| v[f])
    }

    fn declared(&self, f: usize) -> Option<&Allowlist> {
        self.policy.declared.iter().find(|(g, _)| *g == f).map(|(_, al)| al)
    }

    /// Chromium `IsFeatureEnabledForOrigin`.
    pub(crate) fn enabled_for(&self, f: usize, o: &PolicyOrigin) -> bool {
        if !self.inherited(f) {
            return false;
        }
        if let Some(al) = self.declared(f) {
            return al.contains(o);
        }
        match feature_default(f) {
            FeatureDefault::All => true,
            FeatureDefault::Own => self.origin.same(o),
        }
    }

    /// Chromium `IsFeatureEnabled`.
    pub(crate) fn enabled(&self, f: usize) -> bool {
        self.enabled_for(f, &self.origin)
    }

    /// Chromium `GetFeatureValueForOrigin`: без объявления — да (умолчания `EnableForNone` в
    /// списке нет).
    fn value_for(&self, f: usize, o: &PolicyOrigin) -> bool {
        self.inherited(f) && self.declared(f).is_none_or(|al| al.contains(o))
    }

    /// Chromium `GetAllowlistForFeature`, сериализованный как в Blink
    /// `DOMFeaturePolicy::getAllowlistForFeature`: «*» или `self` и выражения происхождений.
    pub(crate) fn allowlist(&self, f: usize) -> Vec<String> {
        if !self.inherited(f) {
            return Vec::new();
        }
        if let Some(al) = self.declared(f) {
            if al.origins.is_empty() && al.all {
                return vec!["*".into()];
            }
            let own = al.self_origin.as_ref().map(PolicyOrigin::serialize);
            return own.into_iter().chain(al.origins.iter().map(Source::serialize)).collect();
        }
        match feature_default(f) {
            FeatureDefault::All => vec!["*".into()],
            // `OriginWithPossibleWildcards::FromOrigin`: у непрозрачного — пусто.
            FeatureDefault::Own => match &self.origin {
                o @ PolicyOrigin::Url(u) if !o.opaque() => {
                    parse_source(&address::url_origin(u), false).iter().map(Source::serialize).collect()
                }
                _ => Vec::new(),
            },
        }
    }
}

/// Chromium `PermissionsPolicy::CreateFromParentPolicy` + `InheritedValueForFeature`: политика
/// документа происхождения `origin` в кадре с
/// контейнерной политикой `container` у родителя `parent`; объявления заголовков — `header`.
fn create_from_parent(parent: &Bound, header: Parsed, container: &Parsed, origin: &PolicyOrigin) -> Policy {
    let mut inherited = vec![false; COUNT];
    for f in 0..COUNT {
        let on = parent.value_for(f, &parent.origin)
            && parent.value_for(f, origin)
            && match container.iter().find(|(g, _)| *g == f) {
                Some((_, al)) => al.contains(origin),
                None => match feature_default(f) {
                    FeatureDefault::All => true,
                    FeatureDefault::Own => origin.same(&parent.origin),
                },
            };
        if on {
            inherited[f] = true;
            // `kLocalNetworkAccess` наследует и `kLocalNetwork`, `kLoopbackNetwork`.
            if feature_name(f) == "local-network-access" {
                for n in ["local-network", "loopback-network"] {
                    if let Some(g) = feature_index(n) {
                        inherited[g] = true;
                    }
                }
            }
        }
    }
    Policy { inherited: Some(inherited), declared: header, hints: RefCell::default() }
}

/// Blink `ConstructContainerPolicy`: у `iframe` — атрибут `allow`, затем `allowfullscreen` и
/// `allowpaymentrequest` (`AllowFeatureEverywhereIfNotPresent`); у `frame`, `object` и `embed`
/// — `GetLegacyFramePolicies` (`fullscreen` — никому, `unload` — всем). У `iframe` в конце —
/// продвижение возможностей `ch-*` из политики окна-родителя `parent`
/// (`UpdateIFrameContainerPolicyWithDelegationSupportForClientHints`).
fn container_policy<'s>(cx: &mut Scope<'s, '_>, owner: Gc<'s, Node>, parent: &Bound, src: &Src, names: &Names) -> Parsed {
    let parent_origin = &parent.origin;
    let everywhere = || Allowlist { all: true, opaque_src: true, ..Allowlist::default() };
    if !owner.is_html_element("iframe") {
        let legacy = [("fullscreen", Allowlist::default()), ("unload", everywhere())];
        return legacy.into_iter().filter_map(|(n, al)| Some((feature_index(n)?, al))).collect();
    }
    let mut parsed = owner
        .attribute(cx, "allow")
        .map(|a| parse_feature_policy(&a, parent_origin, Some(src), names))
        .unwrap_or_default();
    for (attr, feature) in [("allowfullscreen", "fullscreen"), ("allowpaymentrequest", "payment")] {
        if owner.attribute(cx, attr).is_none() {
            continue;
        }
        if let Some(f) = feature_index(feature).filter(|f| !parsed.iter().any(|(g, _)| g == f)) {
            parsed.push((f, everywhere()));
        }
    }
    promote_client_hints(&mut parsed, parent);
    parsed
}

/// Возможности `ch-*` по одному разу (`GetPolicyFeatureToClientHintMap`).
fn hint_features() -> Vec<usize> {
    let mut out: Vec<usize> = HINTS.iter().filter_map(|(_, f)| feature_index(f)).collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Blink `UpdateIFrameContainerPolicyWithDelegationSupportForClientHints`: объявленный список
/// возможности `ch-*` у окна-родителя (с заменами `delegate-ch`) сливается с первой записью
/// контейнерной политики: `self` — родителя, `*` и непрозрачный `src` — по «или», выражения —
/// объединение (при `*` — пусто).
fn promote_client_hints(container: &mut Parsed, parent: &Bound) {
    for f in hint_features() {
        let Some(window) = parent.declared_if_exists(f) else { continue };
        let mut merged = container.iter().find(|(g, _)| *g == f).map(|(_, al)| al.clone()).unwrap_or_default();
        container.retain(|(g, _)| *g != f);
        merged.self_origin = window.self_origin.clone();
        merged.all |= window.all;
        merged.opaque_src |= window.opaque_src;
        if merged.all {
            merged.origins.clear();
        } else {
            merged.origins.extend(window.origins.iter().cloned());
            sort_sources(&mut merged.origins);
        }
        container.push((f, merged));
    }
}

/// Номера подсказок (биты [`Hints::enabled`]) возможности `f`.
fn hints_of_feature(f: usize) -> u32 {
    HINTS.iter().enumerate().filter(|(_, (_, n))| feature_index(n) == Some(f)).fold(0, |b, (i, _)| b | (1 << i))
}

/// Окно верхнего уровня цепочки `w`.
fn top_window<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Gc<'s, Window> {
    let mut top = w;
    while let Some(p) = top.parent_window(cx) {
        top = p;
    }
    top
}

/// Браузер `ClientHintsExtendedData` кадра с контейнерной политикой `container`: политика
/// верхнего уровня (без замен `delegate-ch`) с записями `ch-*` контейнера
/// (`UpdateIFramePermissionsPolicyWithDelegationSupportForClientHints`) и подсказки, чья
/// запись разрешает верхний уровень выражением (`self` не в счёт).
fn frame_hints<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Window>, container: &Parsed) -> (Bound, u32) {
    let top = top_window(cx, parent);
    with_container_hints(Bound::window(cx, &top, false), container)
}

/// Политика верхнего уровня `main` с записями `ch-*` контейнера и включённые ими подсказки.
fn with_container_hints(mut main: Bound, container: &Parsed) -> (Bound, u32) {
    let features = hint_features();
    let ch: Parsed = container.iter().filter(|(f, _)| features.contains(f)).cloned().collect();
    let mut enabled = 0;
    for (f, al) in &ch {
        if let PolicyOrigin::Url(u) = &main.origin
            && !main.origin.opaque()
            && al.origins.iter().any(|s| s.matches(u))
        {
            enabled |= hints_of_feature(*f);
        }
    }
    main.policy.with_client_hints(&ch);
    (main, enabled)
}

/// Политика подсказок запросов документа политики `b` (ADR 120) с включёнными `enabled` и
/// верхним уровнем `top`.
fn hints_policy(b: &Bound, top: &PolicyOrigin, enabled: u32) -> HintsPolicy {
    HintsPolicy {
        top: top.serialize(),
        enabled: HINTS.iter().enumerate().filter(|(i, _)| enabled & (1 << i) != 0).map(|(_, (n, _))| n.to_string()).collect(),
        allow: HINTS.iter().filter_map(|(n, f)| Some(b.hint_allow(n, feature_index(f)?))).collect(),
    }
}

/// Подсказки навигации кадра элемента `owner` в окне `parent` (браузер,
/// `ClientHintsExtendedData`): политика верхнего уровня с контейнерной политикой кадра сейчас.
pub(crate) fn frame_navigation_hints<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Window>, owner: Gc<'s, Node>) -> HintsPolicy {
    let parent_policy = Bound::of_window(cx, &parent);
    let names = Names::of_window(&parent);
    let sandboxed = crate::frames::sandboxed(cx, owner);
    let src = src_origin(cx, owner, parent, sandboxed, &parent_policy.origin);
    let container = container_policy(cx, owner, &parent_policy, &src, &names);
    let (main, enabled) = frame_hints(cx, parent, &container);
    hints_policy(&main, &main.origin, enabled)
}

/// Подсказки подресурсов документа окна `w` (Blink `FrameFetchContext::AddClientHintsIfNecessary`):
/// его политика (с заменами `delegate-ch`) и включённые документом.
pub(crate) fn document_hints<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> HintsPolicy {
    let own = Bound::of_window(cx, &w);
    let top = top_window(cx, w);
    let top = PolicyOrigin::of(cx, &top);
    hints_policy(&own, &top, own.policy.hints.borrow().enabled)
}

/// Политика верхнего уровня `w` для изменения подсказок: заводится, если заголовков не было.
fn top_policy<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Gc<'s, crate::window::WindowFrames> {
    let frames = Window::ensure_frames(w, cx);
    frames.policy.get_or_init(Policy::default);
    frames
}

/// Blink `ClientHintsPreferences::UpdateFromMetaCH`: подсказки `hints` (номера [`HINTS`])
/// включены документом верхнего уровня `w`.
pub(crate) fn enable_hints<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, hints: u32) {
    let frames = top_policy(cx, w);
    if let Some(p) = frames.policy.get() {
        p.hints.borrow_mut().enabled |= hints;
    }
}

/// Blink `UpdateWindowPermissionsPolicyWithDelegationSupportForClientHints` после разбора
/// `delegate-ch` (`map` — номер подсказки и делегаты по возрастанию номера, без повторов):
/// список каждой подсказки — нынешний `GetAllowlistForFeature` с делегатами, затем
/// `WithClientHints` (у двух подсказок одной возможности в силе последняя).
pub(crate) fn delegate_hints<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, map: &[(usize, Vec<Url>)]) {
    let current = Bound::of_window(cx, &w);
    let decl = delegation(&current, map);
    let frames = top_policy(cx, w);
    if let Some(p) = frames.policy.get() {
        let mut h = p.hints.borrow_mut();
        let mut merged = Policy { declared: std::mem::take(&mut h.declared), ..Policy::default() };
        merged.with_client_hints(&decl);
        h.declared = merged.declared;
    }
}

/// Объявления `WithClientHints` от `delegate-ch` (`map`) при политике `current`.
fn delegation(current: &Bound, map: &[(usize, Vec<Url>)]) -> Parsed {
    let mut decl = Parsed::new();
    for (hint, delegates) in map {
        let Some(f) = feature_index(HINTS[*hint].1) else { continue };
        let al = current.allowlist_for_feature(f);
        let mut origins = al.origins.clone();
        origins.extend(delegates.iter().filter_map(|u| source_of(&PolicyOrigin::Url(u.clone()))));
        sort_sources(&mut origins);
        let al = Allowlist { origins, ..al };
        match decl.iter_mut().find(|(g, _)| *g == f) {
            Some(e) => e.1 = al,
            None => decl.push((f, al)),
        }
    }
    decl
}

/// Возможность `name` включена в документе окна `w` (Chromium `IsFeatureEnabled`).
pub(crate) fn feature_enabled(cx: &mut Scope<'_, '_>, w: &Window, name: &str) -> bool {
    feature_index(name).is_some_and(|f| Bound::of_window(cx, w).enabled(f))
}

/// Разбор `Accept-CH` (Chromium `ParseClientHintsHeader`): список RFC 8941 из лексем.
pub(crate) fn token_list(s: &str) -> Option<Vec<String>> {
    sf::token_list(s)
}

/// Заголовки политики документа верхнего уровня (Blink `SecurityContextInit::ApplyPermissionsPolicy`
/// → `PermissionsPolicyParser::ParseHeader`): объявления `Permissions-Policy`, затем
/// `Feature-Policy` для возможностей, которых в первом нет. Значения — все поля заголовка
/// через «, ».
pub fn set_permissions_policy<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, permissions: Option<&str>, feature: Option<&str>) {
    let me = PolicyOrigin::of(cx, &w);
    let names = Names::of_window(&w);
    let mut declared = permissions.map(|p| parse_permissions_policy(p, &me, &names)).unwrap_or_default();
    for (f, al) in feature.map(|f| parse_feature_policy(f, &me, None, &names)).unwrap_or_default() {
        if !declared.iter().any(|(g, _)| *g == f) {
            declared.push((f, al));
        }
    }
    if !declared.is_empty() {
        let frames = Window::ensure_frames(w, cx);
        let _ = frames.policy.set(Policy { inherited: None, declared, hints: RefCell::default() });
    }
}

/// Политика документа кадра элемента `owner` при создании окна (контейнерная политика — на
/// этот момент). `origin` — URL происхождения документа кадра (у непрозрачного —
/// предшественник), `opaque` — непрозрачное происхождение.
pub(crate) fn frame_policy<'s>(
    cx: &mut Scope<'s, '_>,
    parent: Gc<'s, Window>,
    owner: Gc<'s, Node>,
    origin: &Url,
    opaque: Option<u64>,
    sandboxed: bool,
) -> Policy {
    let child = match opaque {
        Some(id) => PolicyOrigin::Opaque(id),
        None => PolicyOrigin::Url(origin.clone()),
    };
    let parent_policy = Bound::of_window(cx, &parent);
    let names = Names::of_window(&parent);
    let src = src_origin(cx, owner, parent, sandboxed, &parent_policy.origin);
    let container = container_policy(cx, owner, &parent_policy, &src, &names);
    let policy = create_from_parent(&parent_policy, Parsed::new(), &container, &child);
    // Подсказки, включённые кадру при фиксации навигации (`ApplyClientHintsConfig`).
    policy.hints.borrow_mut().enabled = frame_hints(cx, parent, &container).1;
    policy
}

/// Blink `IFramePolicy`: политика, которую получил бы документ происхождения `src` кадра
/// `owner` сейчас (родитель — документ окна `parent`, заголовков нет).
pub(crate) fn iframe_policy<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Window>, owner: Gc<'s, Node>) -> Bound {
    let parent_policy = Bound::of_window(cx, &parent);
    let names = Names::of_window(&parent);
    let sandboxed = crate::frames::sandboxed(cx, owner);
    let src = src_origin(cx, owner, parent, sandboxed, &parent_policy.origin);
    let container = container_policy(cx, owner, &parent_policy, &src, &names);
    let origin = match &src {
        Src::Origin(o) => o.clone(),
        Src::Opaque => PolicyOrigin::Opaque(crate::window::next_opaque()),
    };
    let policy = create_from_parent(&parent_policy, Parsed::new(), &container, &origin);
    Bound { policy, origin }
}

/// Политика документа окна `w` для `document.featurePolicy`.
pub(crate) fn window_policy(cx: &mut Scope<'_, '_>, w: &Window) -> Bound {
    Bound::of_window(cx, w)
}

/// Карта имён возможностей для окна `w`.
pub(crate) fn names_of(w: &Window) -> Names {
    Names::of_window(w)
}

/// Blink `HTMLFrameElementBase::MakeOriginForPermissionsPolicy`: песочница — непрозрачное;
/// URL кадра (`srcdoc` — `about:srcdoc`, иначе `src` без пробелов, пусто — `about:blank`)
/// `about:blank` или `about:srcdoc` — происхождение владельца; иначе — происхождение URL.
fn src_origin<'s>(
    cx: &mut Scope<'s, '_>,
    owner: Gc<'s, Node>,
    parent: Gc<'s, Window>,
    sandboxed: bool,
    parent_origin: &PolicyOrigin,
) -> Src {
    if sandboxed {
        return Src::Opaque;
    }
    let inherit = || Src::Origin(parent_origin.clone());
    if owner.attribute(cx, "srcdoc").is_some() {
        return inherit();
    }
    let src = owner.attribute(cx, "src").unwrap_or_default();
    let src = src.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\x0C' | '\r'));
    if src.is_empty() {
        return inherit();
    }
    match Window::encoding_parse(parent, cx, src) {
        Ok(u) if u.protocol() == "about" && matches!(u.path(), "blank" | "srcdoc") => inherit(),
        Ok(u) => {
            let o = PolicyOrigin::Url(u);
            if o.opaque() { Src::Opaque } else { Src::Origin(o) }
        }
        Err(_) => Src::Opaque,
    }
}

/// `unload` включён в документе окна `w` (Chromium `IsFeatureEnabled`): без объявления —
/// умолчание.
pub(crate) fn unload_enabled(cx: &mut Scope<'_, '_>, w: &Window) -> bool {
    let p = Bound::of_window(cx, w);
    feature_index("unload").is_none_or(|f| p.enabled(f))
}

/// Разбор словаря структурированного заголовка (RFC 8941 «Parsing a Dictionary»): значения
/// элементов — только нужное политике.
mod sf {
    pub(super) enum Bare {
        Str(String),
        Token(String),
        Other,
    }

    pub(super) enum Member {
        Item(Bare),
        Inner(Vec<Bare>),
    }

    struct P<'a> {
        s: &'a [u8],
        i: usize,
    }

    impl P<'_> {
        fn peek(&self) -> Option<u8> {
            self.s.get(self.i).copied()
        }
        fn eat(&mut self, c: u8) -> bool {
            let ok = self.peek() == Some(c);
            self.i += usize::from(ok);
            ok
        }
        fn sp(&mut self) {
            while self.eat(b' ') {}
        }
        fn ows(&mut self) {
            while matches!(self.peek(), Some(b' ' | b'\t')) {
                self.i += 1;
            }
        }
        fn key(&mut self) -> Option<String> {
            let start = self.i;
            if !matches!(self.peek()?, b'a'..=b'z' | b'*') {
                return None;
            }
            while matches!(self.peek(), Some(b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' | b'.' | b'*')) {
                self.i += 1;
            }
            Some(String::from_utf8_lossy(&self.s[start..self.i]).into_owned())
        }
        fn params(&mut self) -> Option<()> {
            while self.eat(b';') {
                self.sp();
                self.key()?;
                if self.eat(b'=') {
                    self.bare()?;
                }
            }
            Some(())
        }
        fn bare(&mut self) -> Option<Bare> {
            match self.peek()? {
                b'-' | b'0'..=b'9' => self.number().map(|_| Bare::Other),
                b'"' => self.string().map(Bare::Str),
                b'*' | b'A'..=b'Z' | b'a'..=b'z' => Some(Bare::Token(self.token())),
                b':' => self.bytes().map(|_| Bare::Other),
                b'?' => {
                    self.i += 1;
                    matches!(self.peek()?, b'0' | b'1').then(|| self.i += 1).map(|_| Bare::Other)
                }
                _ => None,
            }
        }
        fn number(&mut self) -> Option<()> {
            self.eat(b'-');
            if !self.peek()?.is_ascii_digit() {
                return None;
            }
            let (mut len, mut dot) = (0usize, None);
            while let Some(c) = self.peek() {
                if c.is_ascii_digit() {
                    len += 1;
                } else if c == b'.' && dot.is_none() {
                    if len > 12 {
                        return None;
                    }
                    dot = Some(len);
                    len += 1;
                } else {
                    break;
                }
                self.i += 1;
                if (dot.is_none() && len > 15) || len > 16 {
                    return None;
                }
            }
            match dot {
                Some(d) if d + 1 == len || len - d - 1 > 3 => None,
                _ => Some(()),
            }
        }
        fn string(&mut self) -> Option<String> {
            self.i += 1;
            let mut out = String::new();
            loop {
                let c = self.peek()?;
                self.i += 1;
                match c {
                    b'\\' => {
                        let n = self.peek()?;
                        if n != b'"' && n != b'\\' {
                            return None;
                        }
                        self.i += 1;
                        out.push(n as char);
                    }
                    b'"' => return Some(out),
                    0x20..=0x7E => out.push(c as char),
                    _ => return None,
                }
            }
        }
        fn token(&mut self) -> String {
            let start = self.i;
            self.i += 1;
            while matches!(self.peek(), Some(c) if c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~:/".contains(&c)) {
                self.i += 1;
            }
            String::from_utf8_lossy(&self.s[start..self.i]).into_owned()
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
        fn member(&mut self) -> Option<Member> {
            if !self.eat(b'(') {
                let b = self.bare()?;
                self.params()?;
                return Some(Member::Item(b));
            }
            let mut v = Vec::new();
            loop {
                self.sp();
                if self.eat(b')') {
                    self.params()?;
                    return Some(Member::Inner(v));
                }
                v.push(self.bare()?);
                self.params()?;
                if !matches!(self.peek()?, b' ' | b')') {
                    return None;
                }
            }
        }
    }

    /// Список, все элементы которого — лексемы (с параметрами); иначе — `None`.
    pub(super) fn token_list(s: &str) -> Option<Vec<String>> {
        let mut p = P { s: s.as_bytes(), i: 0 };
        let mut out = Vec::new();
        p.sp();
        while p.peek().is_some() {
            match p.member()? {
                Member::Item(Bare::Token(t)) => out.push(t),
                _ => return None,
            }
            p.ows();
            if p.peek().is_none() {
                break;
            }
            if !p.eat(b',') {
                return None;
            }
            p.ows();
            p.peek()?;
        }
        Some(out)
    }

    /// Словарь в порядке членов; повтор ключа заменяет значение на прежнем месте.
    pub(super) fn dictionary(s: &str) -> Option<Vec<(String, Member)>> {
        let mut p = P { s: s.as_bytes(), i: 0 };
        let mut out: Vec<(String, Member)> = Vec::new();
        p.sp();
        while p.peek().is_some() {
            let key = p.key()?;
            let value = if p.eat(b'=') {
                p.member()?
            } else {
                p.params()?;
                Member::Item(Bare::Other)
            };
            match out.iter_mut().find(|(k, _)| *k == key) {
                Some(e) => e.1 = value,
                None => out.push((key, value)),
            }
            p.ows();
            if p.peek().is_none() {
                break;
            }
            if !p.eat(b',') {
                return None;
            }
            p.ows();
            // Запятая в конце словаря — ошибка разбора (RFC 8941 §4.2.2).
            p.peek()?;
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Сжатый вид таблицы возможностей совпадает с таблицей генератора.
    #[test]
    fn compact_table_matches_source() {
        for (f, src) in SRC.iter().enumerate() {
            assert_eq!(feature_name(f), src.name);
            assert_eq!(FLAGS[f] & ENABLE_FOR_ALL != 0, src.enable_for_all);
            assert_eq!(FLAGS[f] & ISOLATED_ONLY != 0, src.isolated_only);
            assert_eq!(FLAGS[f] & HAS_RUNTIME != 0, !src.runtime.is_empty());
            assert_eq!(FLAGS[f] & HAS_ORIGIN_TRIAL != 0, !src.origin_trial.is_empty());
            let pick = |list: &[(u16, &'static str)]| -> Vec<&'static str> {
                list.iter().filter(|&&(g, _)| usize::from(g) == f).map(|&(_, n)| n).collect()
            };
            assert_eq!(pick(&RUNTIME), src.runtime);
            assert_eq!(pick(&ORIGIN_TRIAL), src.origin_trial);
        }
    }

    fn me() -> PolicyOrigin {
        PolicyOrigin::Url(Url::parse("http://p6.com:8766/w.html"))
    }

    /// Объявление `unload` в заголовках (`Permissions-Policy` важнее `Feature-Policy`) и его
    /// итог для своего происхождения.
    fn header(pp: Option<&str>, fp: Option<&str>) -> Option<bool> {
        let me = me();
        let names = Names::of(Platform::Linux);
        let unload = feature_index("unload").unwrap();
        let find = |p: Parsed| p.into_iter().find(|(f, _)| *f == unload).map(|(_, al)| al);
        pp.and_then(|p| find(parse_permissions_policy(p, &me, &names)))
            .or_else(|| fp.and_then(|f| find(parse_feature_policy(f, &me, None, &names))))
            .map(|al| al.contains(&me))
    }

    /// Заголовки, проверенные на эталоне: объявление и его итог для своего происхождения.
    #[test]
    fn header_declarations() {
        for pp in ["unload=*", "unload=self", "unload=(self)", "unload=(\"http://p6.com:8766\")"] {
            assert_eq!(header(Some(pp), None), Some(true), "{pp}");
        }
        for pp in ["unload=()", "unload=(\"http://other.com\")", "unload", "unload=?1"] {
            assert_eq!(header(Some(pp), None), Some(false), "{pp}");
        }
        assert_eq!(header(Some("geolocation=()"), None), None);
        assert_eq!(header(Some("unload=*,"), None), None);
        assert_eq!(header(None, Some("unload *")), Some(true));
        assert_eq!(header(None, Some("unload 'self'")), Some(true));
        assert_eq!(header(None, Some("unload 'none'")), Some(false));
        assert_eq!(header(Some("unload=*"), Some("unload 'none'")), Some(true));
        assert_eq!(header(Some("unload=(\"http://*.com:*\")"), None), Some(true));
        assert_eq!(header(None, Some("unload http://*.com")), Some(false));
        assert_eq!(header(Some("unload=(\"https://p6.com:8766\")"), None), Some(false));
    }

    /// Blink `SplitOnASCIIWhitespace`: разделитель — и `\v`.
    #[test]
    fn vertical_tab_separates_tokens() {
        assert_eq!(header(None, Some("unload\x0B*")), Some(true));
        assert_eq!(header(None, Some("unload\x0B'none'")), Some(false));
        assert_eq!(header(None, Some("unload\x0C'self'")), Some(true));
    }

    /// `document.featurePolicy.features()` Chrome 157.0.8103.78 (linux, `--headless=new`):
    /// порядок обхода `GetDefaultFeatureNameMap`.
    const CHROME_FEATURES: &str = "geolocation ch-ua-full-version-list cross-origin-isolated screen-wake-lock \
        on-device-speech-recognition translator publickey-credentials-get ch-ua-arch compute-pressure \
        ch-prefers-reduced-transparency deferred-fetch usb ch-save-data publickey-credentials-create \
        deferred-fetch-minimal ch-downlink ch-ua-form-factors otp-credentials payment ch-ua ch-ua-model \
        ch-ect autoplay camera language-detector private-state-token-issuance digital-credentials-get \
        accelerometer ch-ua-platform-version idle-detection language-model speaker-selection \
        ch-viewport-height captured-surface-control local-fonts ch-ua-platform midi ch-ua-full-version \
        xr-spatial-tracking clipboard-read gamepad display-capture keyboard-map aria-notify local-network \
        ch-ua-high-entropy-values ch-width ch-prefers-reduced-motion encrypted-media local-network-access \
        gyroscope serial ch-rtt ch-ua-mobile window-management unload ch-dpr ch-prefers-color-scheme \
        ch-ua-wow64 fullscreen identity-credentials-get private-state-token-redemption hid summarizer \
        ch-ua-bitness digital-credentials-create storage-access sync-xhr ch-device-memory ch-viewport-width \
        picture-in-picture loopback-network magnetometer clipboard-write media-playback-while-not-visible \
        microphone";

    fn chrome_features(without: &[&str]) -> Vec<&'static str> {
        CHROME_FEATURES.split_whitespace().filter(|n| !without.contains(n)).collect()
    }

    fn top(url: &str) -> Bound {
        let u = Url::parse(url);
        Bound { policy: Policy::default(), origin: PolicyOrigin::Url(u) }
    }

    /// Подсказка по имени.
    fn hint(name: &str) -> usize {
        HINTS.iter().position(|(n, _)| *n == name).unwrap()
    }

    fn url(s: &str) -> Url {
        Url::parse(s)
    }

    fn origin(s: &str) -> PolicyOrigin {
        PolicyOrigin::Url(url(s))
    }

    /// `delegate-ch` верхнего уровня (`UpdateWindowPermissionsPolicyWithDelegationSupportForClientHints`):
    /// `EnableForSelf` — своё происхождение и делегаты (порядок `std::set`), `EnableForAll` —
    /// `*` и делегаты; объявленное заголовком `()` — только делегаты.
    #[test]
    fn delegate_ch_extends_allowlists() {
        let mut main = top("https://a.test/");
        let map = vec![
            (hint("sec-ch-ua"), vec![url("https://b.test/")]),
            (hint("sec-ch-ua-arch"), vec![url("https://c.test/x"), url("https://b.test:8443/")]),
        ];
        let decl = delegation(&main, &map);
        main.policy.with_client_hints(&decl);
        let arch = feature_index("ch-ua-arch").unwrap();
        let ua = feature_index("ch-ua").unwrap();
        assert_eq!(main.allowlist(arch), ["https://a.test", "https://b.test:8443", "https://c.test"]);
        // `*` с выражениями: `getAllowlistForFeature` показывает выражения, разрешено всем.
        assert_eq!(main.allowlist(ua), ["https://b.test"]);
        assert!(main.enabled_for(ua, &origin("https://z.test/")));
        assert!(main.enabled_for(arch, &origin("https://c.test/")));
        assert!(!main.enabled_for(arch, &origin("https://d.test/")));
        let h = main.hint_allow("sec-ch-ua-arch", arch);
        assert_eq!((h.all, h.origins.len()), (false, 3));

        let names = Names::of(Platform::Win);
        let mut declared = top("https://a.test/");
        declared.policy.declared = parse_permissions_policy("ch-ua-arch=()", &declared.origin, &names);
        let decl = delegation(&declared, &[(hint("sec-ch-ua-arch"), vec![url("https://b.test/")])]);
        declared.policy.with_client_hints(&decl);
        assert_eq!(declared.allowlist(arch), ["https://b.test"]);
        assert!(!declared.enabled(arch));
    }

    /// `UpdateIFrameContainerPolicyWithDelegationSupportForClientHints` и браузерная
    /// `UpdateIFramePermissionsPolicyWithDelegationSupportForClientHints`: объявленное окном
    /// продвигается в контейнер, подсказка включается, если запись называет верхний уровень.
    #[test]
    fn container_promotes_window_hints() {
        let mut main = top("https://a.test/");
        let decl = delegation(&main, &[(hint("sec-ch-ua-bitness"), vec![url("https://b.test/")])]);
        main.policy.with_client_hints(&decl);
        let bitness = feature_index("ch-ua-bitness").unwrap();
        let model = feature_index("ch-ua-model").unwrap();
        let mut container: Parsed = vec![(model, Allowlist { all: true, opaque_src: true, ..Allowlist::default() })];
        promote_client_hints(&mut container, &main);
        assert_eq!(container.len(), 2);
        let (browser, enabled) = with_container_hints(top("https://a.test/"), &container);
        assert_eq!(enabled, 1 << hint("sec-ch-ua-bitness"));
        assert!(browser.enabled_for(bitness, &origin("https://b.test/")));
        assert!(browser.enabled_for(model, &origin("https://z.test/")));
        assert!(!browser.enabled_for(bitness, &origin("https://z.test/")));
        // Без `delegate-ch` объявлений нет — контейнер не меняется.
        let mut container = Parsed::new();
        promote_client_hints(&mut container, &top("https://a.test/"));
        assert!(container.is_empty());
    }

    fn allowed(p: &Bound, names: &Names) -> Vec<&'static str> {
        names.available().filter(|&f| p.enabled(f)).map(feature_name).collect()
    }

    /// `features()` и `allowedFeatures()` документа верхнего уровня (`unload` по умолчанию
    /// разрешён, как у Chrome stable).
    #[test]
    fn features_match_chrome() {
        let names = Names::of(Platform::Linux);
        assert_eq!(names.available().map(feature_name).collect::<Vec<_>>(), chrome_features(&[]));
        assert_eq!(allowed(&top("http://127.0.0.1:18431/"), &names), chrome_features(&[]));
    }

    /// `iframe` того же происхождения с
    /// `allow="camera; microphone 'none'; geolocation *; attribution-reporting 'none'"`.
    #[test]
    fn iframe_allow_matches_chrome() {
        let names = Names::of(Platform::Linux);
        let parent = top("http://127.0.0.1:18431/");
        let src = Src::Origin(parent.origin.clone());
        let allow = "camera; microphone 'none'; geolocation *; attribution-reporting 'none'";
        let container = parse_feature_policy(allow, &parent.origin, Some(&src), &names);
        let policy = create_from_parent(&parent, Parsed::new(), &container, &parent.origin);
        let child = Bound { policy, origin: parent.origin.clone() };
        assert_eq!(allowed(&child, &names), chrome_features(&["microphone"]));
    }

    /// Карта имён по признакам платформы. Признак `WebBluetooth` в `runtime_enabled_features.json5`
    /// stable на Win (на Linux — experimental, выключен), поэтому `bluetooth` есть у Win,
    /// остальное — как у Linux. Порядок для Windows (позиция 8) выведен переносом алгоритма
    /// (обход WTF::HashMap), с эталоном Chrome Windows не сверен — сверить при появлении записи.
    /// Платформы Mac среди проверяемых нет: профиля и эталона macOS не стало (ADR 148).
    #[test]
    fn features_other_platforms() {
        let linux: Vec<_> = Names::of(Platform::Linux).available().map(feature_name).collect();
        let win: Vec<_> = Names::of(Platform::Win).available().map(feature_name).collect();
        assert_eq!(win.iter().position(|n| *n == "bluetooth"), Some(8));
        let other: Vec<_> = win.iter().copied().filter(|n| *n != "bluetooth").collect();
        assert_eq!(other, linux);
    }

    /// `getAllowlistForFeature` документа верхнего уровня; недоступные имена не найдены.
    #[test]
    fn allowlist_matches_chrome() {
        let names = Names::of(Platform::Linux);
        let p = top("http://127.0.0.1:18431/");
        let list = |n: &str| names.lookup_available(n).map(|f| p.allowlist(f));
        assert_eq!(list("camera"), Some(vec!["http://127.0.0.1:18431".to_string()]));
        assert_eq!(list("sync-xhr"), Some(vec!["*".to_string()]));
        assert_eq!(list("unload"), Some(vec!["*".to_string()]));
        assert_eq!(list("attribution-reporting"), None);
        assert_eq!(list("bogus"), None);
    }
}
