//! Реестр доменов Chrome 157 (`net/base/registry_controlled_domains/
//! registry_controlled_domain.cc`, `net/base/lookup_string_in_fixed_set.cc`,
//! ADR 065): регистрируемый домен и реестр канонического хоста по таблице из
//! `effective_tld_names.dat` (генерирует `build.rs`).

mod table {
    include!(concat!(env!("OUT_DIR"), "/effective_tld_names.rs"));
}

/// Метки правила (`DomainRuleTag`).
const EXCEPTION: u8 = 1;
const WILDCARD: u8 = 2;
const PRIVATE: u8 = 4;

/// `UnknownRegistryFilter`: считать ли последнюю метку неизвестного
/// суффикса реестром.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unknown {
    Include,
    Exclude,
}

/// `PrivateRegistryFilter`: учитывать ли частный раздел списка.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Private {
    Include,
    Exclude,
}

/// Правила по возрастанию байтов домена: ключи подряд, смещения (на один
/// больше, чем правил) и метки; без указателей на элементы.
#[derive(Clone, Copy)]
struct Rules<'a> {
    keys: &'a [u8],
    offsets: &'a [u32],
    tags: &'a [u8],
}

impl<'a> Rules<'a> {
    const fn new(keys: &'a [u8], offsets: &'a [u32], tags: &'a [u8]) -> Self {
        Rules { keys, offsets, tags }
    }

    fn len(&self) -> usize {
        self.tags.len()
    }

    fn key(&self, i: usize) -> &'a [u8] {
        &self.keys[self.offsets[i] as usize..self.offsets[i + 1] as usize]
    }

    /// Двоичный поиск ключа: метки найденного правила.
    fn find(&self, key: &[u8]) -> Option<u8> {
        let (mut lo, mut hi) = (0, self.len());
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            match self.key(mid).cmp(key) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return Some(self.tags[mid]),
            }
        }
        None
    }
}

/// `RegistryResult`: реестр (подстрока хоста) и признак «хост сам реестр».
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Registry<'h> {
    registry: &'h str,
    is_identifier: bool,
}

/// `LookupSuffixInReversedSet`: самый длинный суффикс хоста по границе метки,
/// найденный в правилах; частное правило без `include_private` обрывает
/// поиск с прежним результатом.
fn lookup_suffix<'h>(rules: Rules<'_>, include_private: bool, host: &'h str) -> Option<(u8, &'h str)> {
    let bytes = host.as_bytes();
    let mut found = None;
    for pos in (0..bytes.len()).rev() {
        if pos != 0 && bytes[pos - 1] != b'.' {
            continue;
        }
        // `pos` — начало хоста или байт после `.`: граница символа.
        let suffix = &host[pos..];
        if let Some(tags) = rules.find(suffix.as_bytes()) {
            if tags & PRIVATE != 0 && !include_private {
                break;
            }
            found = Some((tags, suffix));
        }
    }
    found
}

/// `GetRegistryInTrimmedHost`: хост без ведущих точек и одной конечной.
fn registry_in_trimmed_host<'h>(rules: Rules<'_>, host: &'h str, unknown: Unknown, private: Private) -> Registry<'h> {
    let none = Registry { registry: "", is_identifier: false };
    let identifier = Registry { registry: "", is_identifier: true };
    let Some((tags, suffix)) = lookup_suffix(rules, private == Private::Include, host) else {
        if unknown == Unknown::Include
            && let Some(dot) = host.rfind('.')
        {
            return Registry { registry: &host[dot + 1..], is_identifier: false };
        }
        return none;
    };
    let length = suffix.len();
    if tags & WILDCARD != 0 {
        // Wildcard: реестр — правило с ещё одной меткой слева.
        if length == host.len() {
            return identifier;
        }
        return match host[..host.len() - length - 1].rfind('.') {
            None => identifier,
            Some(dot) => Registry { registry: &host[dot + 1..], is_identifier: false },
        };
    }
    if tags & EXCEPTION != 0 {
        // Исключение: реестр — правило без первой метки.
        return match suffix.find('.') {
            Some(dot) => Registry { registry: &suffix[dot + 1..], is_identifier: false },
            None => none,
        };
    }
    if length == host.len() {
        return identifier;
    }
    Registry { registry: suffix, is_identifier: false }
}

/// `GetRegistryImpl`: пустой хост — `None`; только точки — пустой реестр;
/// реестр возвращается вместе с конечной точкой хоста.
fn registry_impl<'h>(rules: Rules<'_>, host: &'h str, unknown: Unknown, private: Private) -> Option<Registry<'h>> {
    if host.is_empty() {
        return None;
    }
    let Some(begin) = host.find(|c| c != '.') else {
        return Some(Registry { registry: "", is_identifier: false });
    };
    let trimmed = &host[begin..];
    let trimmed = trimmed.strip_suffix('.').unwrap_or(trimmed);
    let out = registry_in_trimmed_host(rules, trimmed, unknown, private);
    if out.registry.is_empty() {
        return Some(out);
    }
    let offset = begin + (trimmed.len() - out.registry.len());
    Some(Registry { registry: &host[offset..], is_identifier: out.is_identifier })
}

/// `GetDomainAndRegistryImpl`: реестр (с неизвестными) и одна метка перед
/// ним; без реестра — пусто.
fn domain_and_registry_impl<'h>(rules: Rules<'_>, host: &'h str, private: Private) -> &'h str {
    let registry_length = registry_impl(rules, host, Unknown::Include, private).map_or(0, |r| r.registry.len());
    if registry_length == 0 {
        return "";
    }
    // Перед реестром всегда есть метка и точка (реестр — не весь хост).
    let Some(end) = host.len().checked_sub(registry_length + 1) else {
        return "";
    };
    match host[..end].rfind('.') {
        None => host,
        Some(dot) => &host[dot + 1..],
    }
}

fn domain_and_registry_in<'h>(rules: Rules<'_>, host: &'h str, private: Private) -> &'h str {
    if host.is_empty() || crate::subresource::host_ip(host).is_some() {
        return "";
    }
    domain_and_registry_impl(rules, host, private)
}

/// `GetDomainAndRegistryAsStringPiece` канонического хоста (`Url::host`):
/// у пустого хоста, IP и хоста без регистрируемого домена — пусто.
pub(crate) fn domain_and_registry(host: &str, private: Private) -> &str {
    domain_and_registry_in(table::rules(), host, private)
}

/// `HostHasRegistryControlledDomain` без неизвестных и частных реестров:
/// у IP, `localhost` и имени из одного реестра — нет.
pub(crate) fn has_known_registry(host: &str) -> bool {
    crate::subresource::host_ip(host).is_none()
        && registry_impl(table::rules(), host, Unknown::Exclude, Private::Exclude).is_some_and(|r| !r.registry.is_empty())
}

#[cfg(test)]
mod tests {
    //! Случаи `registry_controlled_domain_unittest.cc` Chrome 157 на его
    //! тестовых таблицах (`effective_tld_names_unittest{1,2,3,5,6}.gperf`) и
    //! на таблице версии.
    use super::*;
    use Private::{Exclude as ExP, Include as InP};
    use Unknown::{Exclude as ExU, Include as InU};

    /// Тестовые таблицы в той же плоской форме, что и сгенерированная.
    trait TestRules {
        fn with<R>(&self, f: impl FnOnce(Rules<'_>) -> R) -> R;
    }

    impl TestRules for Rules<'_> {
        fn with<R>(&self, f: impl FnOnce(Rules<'_>) -> R) -> R {
            f(*self)
        }
    }

    impl TestRules for Vec<(&str, u8)> {
        fn with<R>(&self, f: impl FnOnce(Rules<'_>) -> R) -> R {
            let (mut keys, mut offsets, mut tags) = (Vec::new(), Vec::new(), Vec::new());
            for (k, t) in self {
                offsets.push(keys.len() as u32);
                keys.extend_from_slice(k.as_bytes());
                tags.push(*t);
            }
            offsets.push(keys.len() as u32);
            f(Rules::new(&keys, &offsets, &tags))
        }
    }

    impl<T: TestRules> TestRules for &T {
        fn with<R>(&self, f: impl FnOnce(Rules<'_>) -> R) -> R {
            (**self).with(f)
        }
    }

    fn domain_and_registry_in(rules: impl TestRules, host: &str, private: Private) -> &str {
        rules.with(|rules| super::domain_and_registry_in(rules, host, private))
    }

    fn sorted(list: &[(&'static str, u8)]) -> Vec<(&'static str, u8)> {
        let mut v = list.to_vec();
        v.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
        v
    }

    fn test1() -> Vec<(&'static str, u8)> {
        sorted(&[
            ("jp", 0),
            ("ac.jp", 0),
            ("bar.jp", 2),
            ("baz.bar.jp", 2),
            ("pref.bar.jp", 1),
            ("bar.baz.com", 0),
            ("c", 2),
            ("b.c", 1),
            ("no", 0),
            ("priv.no", 4),
            ("private", 4),
            ("xn--fiqs8s", 0),
            ("er", 2),
        ])
    }

    fn host_of(url: &str) -> String {
        untra_url::Url::parse(url).host().to_string()
    }

    /// `GetRegistry(GURL)`: `None` — у URL нет хоста.
    fn url_registry(rules: impl TestRules, url: &str, unknown: Unknown, private: Private) -> Option<String> {
        rules.with(|rules| registry_impl(rules, &host_of(url), unknown, private).map(|r| r.registry.to_string()))
    }

    fn canonical_registry(rules: impl TestRules, host: &str, unknown: Unknown, private: Private) -> Option<&str> {
        rules.with(|rules| registry_impl(rules, host, unknown, private).map(|r| r.registry))
    }

    /// `HostIsRegistryIdentifier`.
    fn is_identifier(rules: impl TestRules, host: &str, private: Private) -> bool {
        rules.with(|rules| registry_impl(rules, host, ExU, private).is_some_and(|r| r.is_identifier))
    }

    #[test]
    fn host_is_registry_identifier() {
        let r = &test1();
        assert!(!is_identifier(r, "blah.jp", ExP));
        assert!(!is_identifier(r, ".blah.jp", InP));
        assert!(!is_identifier(r, ".blah.jp.", InP));
        assert!(!is_identifier(r, "priv.no", ExP));
        assert!(is_identifier(r, "priv.no", InP));
        assert!(is_identifier(r, ".priv.no.", InP));
        for p in [ExP, InP] {
            for h in ["jp", ".jp", ".jp."] {
                assert!(is_identifier(r, h, p), "{h}");
            }
        }
        assert!(is_identifier(r, "blah.bar.jp", InP));
        assert!(!is_identifier(r, "blah.blah.bar.jp", ExP));
    }

    #[test]
    fn get_domain_and_registry() {
        let r = &test1();
        let by_url = [
            ("http://a.baz.jp/file.html", "baz.jp"),
            ("http://a.baz.jp./file.html", "baz.jp."),
            ("http://ac.jp", ""),
            ("http://a.bar.jp", ""),
            ("http://bar.jp", ""),
            ("http://baz.bar.jp", ""),
            ("http://a.b.baz.bar.jp", "a.b.baz.bar.jp"),
            ("http://baz.pref.bar.jp", "pref.bar.jp"),
            ("http://a.b.bar.baz.com.", "b.bar.baz.com."),
            ("http://a.d.c", "a.d.c"),
            ("http://.a.d.c", "a.d.c"),
            ("http://..a.d.c", "a.d.c"),
            ("http://a.b.c", "b.c"),
            ("http://baz.com", "baz.com"),
            ("http://baz.com.", "baz.com."),
            ("", ""),
            ("http://", ""),
            ("file:///C:/file.html", ""),
            ("http://foo.com..", ""),
            ("http://...", ""),
            ("http://192.168.0.1", ""),
            ("http://[2001:0db8:85a3:0000:0000:8a2e:0370:7334]/", ""),
            ("http://localhost", ""),
            ("http://localhost.", ""),
            ("http:////Comment", ""),
        ];
        for (url, want) in by_url {
            assert_eq!(domain_and_registry_in(r, &host_of(url), ExP), want, "{url}");
        }
        let by_host = [
            ("a.baz.jp", "baz.jp"),
            ("a.baz.jp.", "baz.jp."),
            ("ac.jp", ""),
            ("a.bar.jp", ""),
            ("bar.jp", ""),
            ("baz.bar.jp", ""),
            ("a.b.baz.bar.jp", "a.b.baz.bar.jp"),
            ("baz.pref.bar.jp", "pref.bar.jp"),
            ("a.b.bar.baz.com.", "b.bar.baz.com."),
            ("a.d.c", "a.d.c"),
            (".a.d.c", "a.d.c"),
            ("..a.d.c", "a.d.c"),
            ("a.b.c", "b.c"),
            ("baz.com", "baz.com"),
            ("baz.com.", "baz.com."),
            ("", ""),
            ("foo.com..", ""),
            ("...", ""),
            ("192.168.0.1", ""),
            ("[2001:db8:85a3::8a2e:370:7334]", ""),
            ("localhost.", ""),
            (".localhost.", ""),
        ];
        for (host, want) in by_host {
            assert_eq!(domain_and_registry_in(r, host, ExP), want, "{host}");
        }
        // TestGetDomainAndRegistryCaching: у Untra кэша нет, ответы те же.
        for i in 0..100 {
            assert_eq!(domain_and_registry_in(r, &format!("{i}.baz.jp"), ExP), "baz.jp");
        }
    }

    #[test]
    fn get_registry() {
        let r = &test1();
        let ex = [
            ("http://a.baz.jp/file.html", "jp"),
            ("http://a.baz.jp./file.html", "jp."),
            ("http://ac.jp", ""),
            ("http://a.bar.jp", ""),
            ("http://bar.jp", ""),
            ("http://xbar.jp", "jp"),
            ("http://baz.bar.jp", ""),
            ("http://.baz.bar.jp", ""),
            ("http://..baz.bar.jp", ""),
            ("http://foo..baz.bar.jp", ".baz.bar.jp"),
            ("http://xbaz.bar.jp", ""),
            ("http://x.xbaz.bar.jp", "xbaz.bar.jp"),
            ("http://a.b.baz.bar.jp", "b.baz.bar.jp"),
            ("http://baz.pref.bar.jp", "bar.jp"),
            ("http://z.baz.pref.bar.jp", "bar.jp"),
            ("http://p.ref.bar.jp", "ref.bar.jp"),
            ("http://xpref.bar.jp", ""),
            ("http://baz.xpref.bar.jp", "xpref.bar.jp"),
            ("http://baz..pref.bar.jp", "bar.jp"),
            ("http://a.b.bar.baz.com", "bar.baz.com"),
            ("http://a.d.c", "d.c"),
            ("http://.a.d.c", "d.c"),
            ("http://..a.d.c", "d.c"),
            ("http://a.b.c", "c"),
            ("http://baz.com", ""),
            ("http://baz.com.", ""),
            ("http://foo.com..", ""),
            ("http://...", ""),
            ("http://192.168.0.1", ""),
            ("http://localhost", ""),
            ("http://localhost.", ""),
            ("http:////Comment", ""),
        ];
        for (url, want) in ex {
            assert_eq!(url_registry(r, url, ExU, ExP).as_deref(), Some(want), "{url}");
        }
        assert_eq!(url_registry(r, "http://baz.com", InU, ExP).as_deref(), Some("com"));
        assert_eq!(url_registry(r, "http://baz.com.", InU, ExP).as_deref(), Some("com."));
        assert_eq!(url_registry(r, "http://localhost", InU, ExP).as_deref(), Some(""));
        assert_eq!(url_registry(r, "http://localhost.", InU, ExP).as_deref(), Some(""));
        for url in ["", "http://", "file:///C:/file.html"] {
            assert_eq!(url_registry(r, url, ExU, ExP), None, "{url}");
        }

        let canonical = [
            ("a.baz.jp", "jp"),
            ("a.baz.jp.", "jp."),
            ("ac.jp", ""),
            ("a.bar.jp", ""),
            ("bar.jp", ""),
            ("baz.bar.jp", ""),
            ("a.b.baz.bar.jp", "b.baz.bar.jp"),
            ("baz.pref.bar.jp", "bar.jp"),
            ("a.b.bar.baz.com", "bar.baz.com"),
            ("a.d.c", "d.c"),
            (".a.d.c", "d.c"),
            ("..a.d.c", "d.c"),
            ("a.b.c", "c"),
            ("baz.com", ""),
            ("baz.com.", ""),
            ("foo.com..", ""),
            ("..", ""),
            ("192.168.0.1", ""),
            ("localhost", ""),
            ("localhost.", ""),
            ("foo.xn--fiqs8s", "xn--fiqs8s"),
        ];
        for (host, want) in canonical {
            assert_eq!(canonical_registry(r, host, ExU, ExP), Some(want), "{host}");
        }
        assert_eq!(canonical_registry(r, "baz.com", InU, ExP), Some("com"));
        assert_eq!(canonical_registry(r, "baz.com.", InU, ExP), Some("com."));
        assert_eq!(canonical_registry(r, "localhost", InU, ExP), Some(""));
        assert_eq!(canonical_registry(r, "localhost.", InU, ExP), Some(""));
        assert_eq!(canonical_registry(r, "", ExU, ExP), None);
    }

    #[test]
    fn same_domain_or_host() {
        let r = &sorted(&[("jp", 0), ("bar.jp", 0)]);
        // `SameDomainOrHost`: тот же хост или тот же непустой домен.
        let same = |a: &str, b: &str| {
            let (a, b) = (host_of(a), host_of(b));
            if a.is_empty() || b.is_empty() {
                return false;
            }
            let d = domain_and_registry_in(r, &a, ExP);
            a == b || (!d.is_empty() && d == domain_and_registry_in(r, &b, ExP))
        };
        assert!(same("http://a.b.bar.jp/file.html", "http://a.b.bar.jp/file.html"));
        assert!(same("http://a.b.bar.jp/file.html", "http://b.b.bar.jp/file.html"));
        assert!(!same("http://a.foo.jp/file.html", "http://a.not.jp/file.html"));
        assert!(!same("http://a.foo.jp/file.html", "http://a.foo.jp./file.html"));
        assert!(!same("http://a.com/file.html", "http://b.com/file.html"));
        assert!(same("http://a.x.com/file.html", "http://b.x.com/file.html"));
        assert!(same("http://a.x.com/file.html", "http://.x.com/file.html"));
        assert!(same("http://a.x.com/file.html", "http://..b.x.com/file.html"));
        assert!(same("http://intranet/file.html", "http://intranet/file.html"));
        assert!(!same("http://intranet1/file.html", "http://intranet2/file.html"));
        assert!(same(
            "http://intranet1.corp.example.com/file.html",
            "http://intranet2.corp.example.com/file.html"
        ));
        assert!(same("http://127.0.0.1/file.html", "http://127.0.0.1/file.html"));
        assert!(!same("http://192.168.0.1/file.html", "http://127.0.0.1/file.html"));
        assert!(!same("file:///C:/file.html", "file:///C:/file.html"));
        assert!(!same("https://foo.example.com", "https://foo.example.com."));
    }

    #[test]
    fn default_data() {
        let r = table::rules();
        for (url, want) in [
            ("http://google.com", "com"),
            ("http://stanford.edu", "edu"),
            ("http://ustreas.gov", "gov"),
            ("http://icann.net", "net"),
            ("http://ferretcentral.org", "org"),
            ("http://nowhere.notavaliddomain", ""),
        ] {
            assert_eq!(url_registry(r, url, ExU, ExP).as_deref(), Some(want), "{url}");
        }
        assert_eq!(
            url_registry(r, "http://nowhere.notavaliddomain", InU, ExP).as_deref(),
            Some("notavaliddomain")
        );
    }

    #[test]
    fn private_registry_handling() {
        let r = &test1();
        let cases = [
            ("http://priv.no", ExU, ExP, "no"),
            ("http://foo.priv.no", ExU, ExP, "no"),
            ("http://foo.jp", ExU, ExP, "jp"),
            ("http://www.foo.jp", ExU, ExP, "jp"),
            ("http://private", ExU, ExP, ""),
            ("http://foo.private", ExU, ExP, ""),
            ("http://private", InU, ExP, ""),
            ("http://foo.private", InU, ExP, "private"),
            ("http://priv.no", ExU, InP, ""),
            ("http://foo.priv.no", ExU, InP, "priv.no"),
            ("http://foo.jp", ExU, InP, "jp"),
            ("http://www.foo.jp", ExU, InP, "jp"),
            ("http://private", ExU, InP, ""),
            ("http://foo.private", ExU, InP, "private"),
            ("http://private", InU, InP, ""),
            ("http://foo.private", InU, InP, "private"),
        ];
        for (url, u, p, want) in cases {
            assert_eq!(url_registry(r, url, u, p).as_deref(), Some(want), "{url} {u:?} {p:?}");
        }
    }

    #[test]
    fn long_keys() {
        // TestDafsaTwoByteOffsets (effective_tld_names_unittest3.gperf).
        let pad = "_".repeat(100);
        let keys: Vec<String> = (0..10).map(|i| format!("{i}{pad}{i}")).collect();
        // Ключи уже по возрастанию байтов; нечётные — частные.
        let r: Vec<(&str, u8)> = keys.iter().enumerate().map(|(i, k)| (k.as_str(), if i % 2 == 1 { 4 } else { 0 })).collect();
        let key0 = format!("a.b.6{pad}6");
        let key1 = format!("a.b.7{pad}7");
        let key2 = format!("a.b.a{pad}8");
        assert_eq!(canonical_registry(&r, &key0, ExU, ExP), Some(&key0[4..]));
        assert_eq!(canonical_registry(&r, &key1, ExU, ExP), Some(""));
        assert_eq!(canonical_registry(&r, &key1, ExU, InP), Some(&key1[4..]));
        assert_eq!(canonical_registry(&r, &key2, ExU, ExP), Some(""));
    }

    #[test]
    fn joined_prefixes_and_suffixes() {
        // TestDafsaJoinedPrefixes / TestDafsaJoinedSuffixes (unittest5/6).
        let prefixes = sorted(&[("ai", 0), ("bj", 4), ("aak", 0), ("bbl", 4), ("aaaam", 0), ("bbbbn", 0)]);
        let suffixes = sorted(&[("ia", 0), ("jb", 4), ("kaa", 0), ("lbb", 4), ("maaaa", 0), ("nbbbb", 0)]);
        for (r, k) in [(&prefixes, ["ai", "bj", "aak", "bbl", "aaaam", "bbbbn"]), (&suffixes, ["ia", "jb", "kaa", "lbb", "maaaa", "nbbbb"])] {
            let key = |s: &str| format!("a.b.{s}");
            assert_eq!(canonical_registry(r, &key(k[0]), ExU, ExP), Some(k[0]));
            assert_eq!(canonical_registry(r, &key(k[1]), ExU, ExP), Some(""));
            assert_eq!(canonical_registry(r, &key(k[1]), ExU, InP), Some(k[1]));
            assert_eq!(canonical_registry(r, &key(k[2]), ExU, ExP), Some(k[2]));
            assert_eq!(canonical_registry(r, &key(k[3]), ExU, ExP), Some(""));
            assert_eq!(canonical_registry(r, &key(k[3]), ExU, InP), Some(k[3]));
            assert_eq!(canonical_registry(r, "a.b.aaa", ExU, InP), Some(""));
            assert_eq!(canonical_registry(r, "a.b.bbb", ExU, InP), Some(""));
            assert_eq!(canonical_registry(r, &key(k[4]), ExU, ExP), Some(k[4]));
            assert_eq!(canonical_registry(r, &key(k[5]), ExU, ExP), Some(k[5]));
        }
    }

    #[test]
    fn version_table() {
        let r = table::rules();
        assert!((1..r.len()).all(|i| r.key(i - 1) < r.key(i)));
        // Расхождения с psl 2.1.254: у Chrome 157 этих правил нет или они другие.
        assert_eq!(domain_and_registry("a.gov.de", InP), "gov.de");
        assert_eq!(domain_and_registry("x.surge.sh", InP), "surge.sh");
        assert_eq!(domain_and_registry("a.b.replit.dev", InP), "b.replit.dev");
        assert_eq!(domain_and_registry("a.b.replit.dev", ExP), "replit.dev");
        assert_eq!(domain_and_registry("x.kirk.replit.dev", InP), "x.kirk.replit.dev");
        // Частные, wildcard, исключение, IDN, неизвестный TLD, IP, точки.
        assert_eq!(domain_and_registry("user.github.io", InP), "user.github.io");
        assert_eq!(domain_and_registry("user.github.io", ExP), "github.io");
        assert_eq!(domain_and_registry("a.b.ck", InP), "a.b.ck");
        assert_eq!(domain_and_registry("b.ck", InP), "");
        assert_eq!(domain_and_registry("a.www.ck", InP), "www.ck");
        assert_eq!(domain_and_registry("a.city.kawasaki.jp", InP), "city.kawasaki.jp");
        assert_eq!(domain_and_registry("a.b.kawasaki.jp", InP), "a.b.kawasaki.jp");
        assert_eq!(domain_and_registry("www.xn--fiqs8s", InP), "www.xn--fiqs8s");
        assert_eq!(domain_and_registry("a.b.localhost", InP), "b.localhost");
        assert_eq!(domain_and_registry("localhost", InP), "");
        assert_eq!(domain_and_registry("www.a.com.", InP), "a.com.");
        assert_eq!(domain_and_registry("com", InP), "");
        assert_eq!(domain_and_registry("10.0.0.1", InP), "");
        assert_eq!(domain_and_registry("[::1]", InP), "");
    }
}
