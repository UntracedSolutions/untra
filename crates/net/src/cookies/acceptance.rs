// Приёмочные тесты хранилища cookies, написанные в этом проекте после коммита импорта
// (проверено построчно `git blame`; перенесены без изменений). Вставляются в модуль тестов новой
// реализации `untra_net::cookies`. Нужная видимость и описание вспомогательного — TESTCASES.md, раздел 1.

use super::*;
use untra_url::Url;

/// Stored (domain, host-only) of `line` set from `url`; `None` — rejected.
fn scope(url: &str, line: &str) -> Option<(String, bool)> {
    let jar = CookieJar::new();
    jar.set_cookie(line, &Url::parse(url));
    let all = jar.get_all_cookie_details();
    assert!(all.len() <= 1);
    all.first().map(|c| (c.info.domain.clone(), c.host_only))
}

/// Chrome `cookie_util_unittest` `GetCookieDomainWithString_*`.
#[test]
fn get_cookie_domain_with_string() {
    let host = |d: &str| Some((d.to_string(), true));
    let dom = |d: &str| Some((d.to_string(), false));
    // An empty Domain is a host cookie.
    assert_eq!(scope("http://example.com/", "A=1; Domain="), host("example.com"));
    assert_eq!(scope("http://example.com/", "A=1; Domain=example.com"), dom("example.com"));
    assert_eq!(scope("http://www.example.com/", "A=1; Domain=.EXAMPLE.com"), dom("example.com"));
    // A host ending in `..`, `%` and a broken host reject.
    assert_eq!(scope("http://example.com../", "A=1"), None);
    assert_eq!(scope("http://www.example.com/", "A=1; Domain=ex%61mple.com"), None);
    for bad in ["exa/mple.com", "example.com:80", "a@example.com", "exa mple.com"] {
        assert_eq!(scope("http://www.example.com/", &format!("A=1; Domain={bad}")), None, "{bad}");
    }
    // A sibling or longer Domain rejects.
    assert_eq!(scope("http://www.example.com/", "A=1; Domain=a.www.example.com"), None);
    assert_eq!(scope("http://www.example.com/", "A=1; Domain=other.example.com"), None);
}

/// Chrome `canonical_cookie_unittest` `CreateWithInvalidDomain`.
#[test]
fn public_suffix_domain_is_host_cookie_only_on_that_host() {
    assert_eq!(scope("http://www.example.com/test/foo.html", "A=2; Domain=wrongdomain.com"), None);
    for line in ["A=2", "A=2; domain=com", "A=2; domain=.com", "A=2; domain=CoM"] {
        assert_eq!(scope("http://com/path", line), Some(("com".into(), true)), "{line}");
    }
    for line in ["A=2", "A=2; domain=co.uk", "A=2; domain=.co.uk"] {
        assert_eq!(scope("http://co.uk/path", line), Some(("co.uk".into(), true)), "{line}");
    }
    for line in ["A=2; domain=uk", "A=2; domain=.uk", "A=2; domain=foo.com", "A=2; domain=com"] {
        assert_eq!(scope("http://co.uk/path", line), None, "{line}");
    }
    // A private registry is a public suffix too.
    assert_eq!(scope("https://alice.github.io/", "A=2; Domain=github.io; Secure"), None);
    assert_eq!(scope("https://www.example.co.uk/", "A=2; Domain=co.uk; Secure"), None);
    assert_eq!(
        scope("https://www.example.co.uk/", "A=2; Domain=example.co.uk; Secure"),
        Some(("example.co.uk".into(), false))
    );
}

/// Chrome `canonical_cookie_unittest` `CreateWithNonASCIIDomain`: with
/// `kCookieDomainRejectNonASCII` off, the Domain is canonicalized.
#[test]
fn non_ascii_domain_is_canonicalized() {
    let url = "http://www.xn--xample-9ua.com/test/foo.html";
    let want = Some(("xn--xample-9ua.com".into(), false));
    assert_eq!(scope(url, "A=2; Domain=\u{e9}xample.com"), want);
    assert_eq!(scope(url, "A=3; Domain=xn--xample-9ua.com"), want);
}

/// Chrome `canonical_cookie_unittest` `CreateWithDomainAsIP`.
#[test]
fn ip_domain_only_matches_itself() {
    let v4 = "http://1.1.1.1/";
    let v6 = "http://[2606:2800:220:1:248:1893:25c8:1946]/";
    let v6_host = "[2606:2800:220:1:248:1893:25c8:1946]";
    for (url, line, ok) in [
        (v4, "d=1;Domain=1.1.1.1;", true),
        (v4, "dd=1;Domain=.1.1.1.1;", true),
        (v4, "ds=1;Domain=1.1.1;", false),
        (v4, "dsd=1;Domain=.1.1.1;", false),
        (v4, "dx=1;Domain=0x01.0x1.0x1.0x1;", false),
        (v4, "dxd=1;Domain=.0x01.0x1.0x1.0x1;", false),
        (v4, "do=1;Domain=0001.0001.0001.0001;", false),
        (v4, "d10=1;Domain=16843009;", false),
        (v4, "d16=value;Domain=0x1010101;", false),
        (v4, "d8=1;Domain=0100200401;", false),
        (v4, "dm=1;Domain=00001.0x01.1.001;", false),
        (v6, "d1ipv6=1;Domain=[2606:2800:220:1:248:1893:25c8:1946];", true),
        (v6, "dd1ipv6=1;Domain=.[2606:2800:220:1:248:1893:25c8:1946];", true),
        (v6, "dc1ipv6=1;Domain=[2606:2800:220:1:248:1893:25C8:1946];", true),
        (v6, "d2ipv6=1;Domain=2606:2800:220:1:248:1893:25c8:1946;", false),
        (v6, "dd2ipv6=1;Domain=.2606:2800:220:1:248:1893:25c8:1946;", false),
        (v6, "dc2ipv6=1;Domain=2606:2800:220:1:248:1893:25C8:1946;", false),
    ] {
        let want = ok.then(|| ((if url == v6 { v6_host } else { "1.1.1.1" }).to_string(), true));
        assert_eq!(scope(url, line), want, "{line}");
    }
}

fn key(site: &str, cross: bool) -> CookiePartitionKey {
    CookiePartitionKey::new(site, cross)
}

/// Chrome `canonical_cookie_unittest` `CreateWithPartitioned`: with a key,
/// `Partitioned` + `Secure` is partitioned, `Partitioned` without `Secure`
/// is rejected; without `Partitioned` or a key the cookie is unpartitioned.
#[test]
fn partitioned_attribute() {
    let url = Url::parse("https://www.example.com/test/foo.html");
    let top = key("https://toplevelsite.com", false);
    let set = |line: &str, k: Option<&CookiePartitionKey>| {
        let jar = CookieJar::new();
        jar.set_cookie_partitioned(line, &url, k);
        jar.get_all_cookie_details().first().map(|c| c.partition_key.clone())
    };
    assert_eq!(set("A=2; Partitioned; Secure", Some(&top)), Some(Some(top.clone())));
    assert_eq!(set("A=2; Partitioned=x; Secure; Path=/", Some(&top)), Some(Some(top.clone())));
    assert_eq!(set("A=2; Partitioned", Some(&top)), None);
    assert_eq!(set("A=2; Secure", Some(&top)), Some(None));
    assert_eq!(set("A=2; Partitioned; Secure", None), Some(None));
    assert_eq!(set("A=2; Partitioned", None), Some(None));
    // Opaque top-level site: a partition of its own, Secure required.
    let opaque = CookiePartitionKey::opaque(PartitionNonce::new(), false);
    assert_eq!(set("A=2; Partitioned; Secure", Some(&opaque)), Some(Some(opaque.clone())));
    assert_eq!(set("A=2; Partitioned", Some(&opaque)), None);
    // A nonce partitions every cookie, Secure or not (`CreateWithPartitioned`
    // with a nonced key).
    let nonced = CookiePartitionKey::with_nonce("https://toplevelsite.com", PartitionNonce::new());
    assert_eq!(set("A=2", Some(&nonced)), Some(Some(nonced.clone())));
    assert_eq!(set("A=2; Partitioned", Some(&nonced)), Some(Some(nonced.clone())));
    // Insecure http (not loopback) cannot set Secure, so neither Partitioned.
    let http = CookieJar::new();
    http.set_cookie_partitioned("A=2; Partitioned; Secure", &Url::parse("http://www.example.com/"), Some(&top));
    assert!(http.get_all_cookie_details().is_empty());
}

/// Chrome `CookieMonster` with a `CookiePartitionKeyCollection` of one
/// key: unpartitioned cookies and those of that key — site and ancestor
/// bit — only; the same name and path in two partitions are two cookies.
#[test]
fn partitioned_cookies_are_read_in_their_partition() {
    let url = Url::parse("https://www.foo.com/");
    let a = key("https://a.com", false);
    let a_cross = key("https://a.com", true);
    let b = key("https://b.com", false);
    let jar = CookieJar::new();
    jar.set_cookie("u=1; Secure", &url);
    jar.set_cookie_partitioned("p=a; Partitioned; Secure", &url, Some(&a));
    jar.set_cookie_partitioned("p=x; Partitioned; Secure", &url, Some(&a_cross));
    jar.set_cookie_partitioned("p=b; Partitioned; Secure", &url, Some(&b));
    let get = |k: Option<&CookiePartitionKey>| jar.get_cookie_header_partitioned(&url, SameSiteContext::SameSite, k);
    assert_eq!(get(Some(&a)), "u=1; p=a");
    assert_eq!(get(Some(&a_cross)), "u=1; p=x");
    assert_eq!(get(Some(&b)), "u=1; p=b");
    assert_eq!(get(None), "u=1");
    assert_eq!(jar.get_cookie_header(&url), "u=1");
    assert_eq!(jar.get_js_visible_cookies_partitioned(&url, Some(&b)), "u=1; p=b");
    assert_eq!(jar.get_all_cookie_details().len(), 4);
    // Max-Age=0 deletes only in its own partition.
    jar.set_cookie_partitioned("p=; Max-Age=0; Partitioned; Secure", &url, Some(&a));
    assert_eq!(get(Some(&a)), "u=1");
    assert_eq!(get(Some(&b)), "u=1; p=b");
    // An insecure origin's shadowing check stays within the partition
    // (`IsEquivalentForSecureCookieMatching`).
    let insecure = Url::parse("http://www.foo.com/");
    let jar = CookieJar::new();
    jar.set_cookie_partitioned("s=1; Partitioned; Secure", &url, Some(&a));
    jar.set_cookie("s=2", &insecure);
    assert_eq!(jar.get_cookie_header(&insecure), "s=2");
    let jar = CookieJar::new();
    jar.set_cookie("s=1; Secure", &url);
    jar.set_cookie("s=2", &insecure);
    assert_eq!(jar.get_cookie_header(&insecure), "");
}

/// The partition key survives the session file.
#[test]
fn partition_key_is_persisted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cookies.json");
    let url = Url::parse("https://www.foo.com/");
    let a = key("https://a.com", true);
    let jar = CookieJar::new();
    jar.set_cookie_partitioned("p=a; Partitioned; Secure; Max-Age=100", &url, Some(&a));
    jar.set_cookie("u=1; Max-Age=100", &url);
    jar.save_to_file(&path).unwrap();
    let loaded = CookieJar::new();
    assert_eq!(loaded.load_from_file(&path).unwrap(), 2);
    assert_eq!(loaded.get_cookie_header_partitioned(&url, SameSiteContext::SameSite, Some(&a)), "p=a; u=1");
    assert_eq!(loaded.get_cookie_header(&url), "u=1");
}

fn same_site_jar() -> (CookieJar, Url) {
    let jar = CookieJar::new();
    let url = Url::parse("https://example.com/");
    jar.set_cookie("strict=1; SameSite=Strict", &url);
    jar.set_cookie("lax=1; SameSite=Lax", &url);
    jar.set_cookie("unspecified=1", &url);
    jar.set_cookie("unknown=1; SameSite=Extended", &url);
    jar.set_cookie("none=1; SameSite=None; Secure", &url);
    (jar, url)
}

#[test]
fn same_site_contexts() {
    let (jar, url) = same_site_jar();
    let get = |c| jar.get_cookie_header_in_context(&url, c);
    assert_eq!(get(SameSiteContext::SameSite), "strict=1; lax=1; unspecified=1; unknown=1; none=1");
    assert_eq!(get(SameSiteContext::CrossSiteTopLevelSafe), "lax=1; unspecified=1; unknown=1; none=1");
    assert_eq!(get(SameSiteContext::CrossSiteTopLevelUnsafe), "unspecified=1; unknown=1; none=1");
    assert_eq!(get(SameSiteContext::CrossSite), "none=1");
    // document.cookie without SameSite is unspecified too.
    jar.set_cookie_from_js("js=1", &url);
    assert!(get(SameSiteContext::CrossSiteTopLevelUnsafe).ends_with("; js=1"));
}

#[test]
fn unspecified_same_site_survives_save_and_load() {
    let (jar, url) = same_site_jar();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cookies.json");
    jar.save_to_file(&path).unwrap();
    let loaded = CookieJar::new();
    loaded.load_from_file(&path).unwrap();
    assert_eq!(
        loaded.get_cookie_header_in_context(&url, SameSiteContext::CrossSiteTopLevelUnsafe),
        "unspecified=1; unknown=1; none=1"
    );
    // CDP import without sameSite is unspecified; with it — specified.
    let info = |name: &str, same_site: &str| CookieInfo {
        name: name.into(),
        value: "1".into(),
        domain: "example.com".into(),
        path: "/".into(),
        secure: true,
        http_only: false,
        same_site: same_site.into(),
        expires: None,
    };
    let imported = CookieJar::new();
    imported.import_cookies(vec![info("a", ""), info("b", "Lax")]);
    assert_eq!(imported.get_cookie_header_in_context(&url, SameSiteContext::CrossSiteTopLevelUnsafe), "a=1");
}

fn details_of(jar: &CookieJar, name: &str) -> CookieDetails {
    jar.get_all_cookie_details().into_iter().find(|c| c.info.name == name).unwrap()
}

#[test]
fn details_keep_scope_source_and_priority_of_the_setter() {
    let jar = CookieJar::new();
    let https = Url::parse("https://www.example.com:8443/a/page");
    jar.set_cookie("host=1", &https);
    jar.set_cookie("dom=1; Domain=example.com; Priority=hIGH", &https);
    let host = details_of(&jar, "host");
    assert!(host.host_only);
    assert_eq!(host.domain(), "www.example.com");
    assert_eq!(host.source, CookieSource { scheme: CookieSourceScheme::Secure, port: 8443 });
    assert_eq!(host.priority, CookiePriority::Medium);
    let dom = details_of(&jar, "dom");
    assert!(!dom.host_only);
    assert_eq!(dom.domain(), ".example.com");
    assert_eq!(dom.info.domain, "example.com");
    assert_eq!(dom.priority, CookiePriority::High);

    let http = Url::parse("http://example.com/");
    jar.set_cookie("plain=1; Priority=low", &http);
    jar.set_cookie_from_js("js=1; priority=bogus", &http);
    let plain = details_of(&jar, "plain");
    assert_eq!(plain.source, CookieSource { scheme: CookieSourceScheme::NonSecure, port: 80 });
    assert_eq!(plain.priority, CookiePriority::Low);
    let js = details_of(&jar, "js");
    assert_eq!(js.source.scheme, CookieSourceScheme::NonSecure);
    assert_eq!(js.priority, CookiePriority::Medium);
    // The last Priority attribute wins, as in ParsedCookie.
    jar.set_cookie("twice=1; Priority=High; Priority=Low", &http);
    assert_eq!(details_of(&jar, "twice").priority, CookiePriority::Low);
}

#[test]
fn secure_cookie_from_trustworthy_http_looks_set_by_a_secure_url() {
    // GetAndAdjustPortForTrustworthyUrls: http on 80 becomes 443, other
    // ports stay.
    let jar = CookieJar::new();
    jar.set_cookie("s=1; Secure", &Url::parse("http://localhost/"));
    assert_eq!(details_of(&jar, "s").source, CookieSource { scheme: CookieSourceScheme::Secure, port: 443 });
    jar.set_cookie("p=1; Secure", &Url::parse("http://localhost:8080/"));
    assert_eq!(details_of(&jar, "p").source, CookieSource { scheme: CookieSourceScheme::Secure, port: 8080 });
    jar.set_cookie("n=1", &Url::parse("http://localhost:8080/"));
    assert_eq!(details_of(&jar, "n").source, CookieSource { scheme: CookieSourceScheme::NonSecure, port: 8080 });
    assert_eq!(
        CookieSource::from_url(&Url::parse("wss://example.com/"), false),
        CookieSource { scheme: CookieSourceScheme::Secure, port: 443 }
    );
    assert_eq!(
        CookieSource::from_url(&Url::parse("ws://example.com/"), true),
        CookieSource { scheme: CookieSourceScheme::Secure, port: 443 }
    );
}

#[test]
fn source_port_is_validated_like_chrome() {
    assert_eq!(CookieSource::new(CookieSourceScheme::Secure, 0).port, 0);
    assert_eq!(CookieSource::new(CookieSourceScheme::Secure, 65535).port, 65535);
    assert_eq!(CookieSource::new(CookieSourceScheme::Secure, -1).port, PORT_UNSPECIFIED);
    assert_eq!(CookieSource::new(CookieSourceScheme::Secure, 65536).port, PORT_INVALID);
    assert_eq!(CookieSource::new(CookieSourceScheme::Secure, -7).port, PORT_INVALID);
}

#[test]
fn details_report_unspecified_same_site() {
    let jar = CookieJar::new();
    let url = Url::parse("https://example.com/");
    jar.set_cookie("u=1", &url);
    jar.set_cookie("l=1; SameSite=Lax", &url);
    let u = details_of(&jar, "u");
    assert!(u.same_site_unspecified);
    assert_eq!(u.info.same_site, "Lax");
    assert!(!details_of(&jar, "l").same_site_unspecified);
}

#[test]
fn imported_details_and_plain_imports() {
    let jar = CookieJar::new();
    let info = |name: &str, domain: &str| CookieInfo {
        name: name.into(),
        value: "1".into(),
        domain: domain.into(),
        path: "/".into(),
        secure: true,
        http_only: false,
        same_site: String::new(),
        expires: None,
    };
    let mut d = CookieDetails::new(info("d", "example.com"), false);
    d.source = CookieSource::new(CookieSourceScheme::Secure, 444);
    d.priority = CookiePriority::High;
    let mut bad = CookieDetails::new(info("bad", "example.com"), true);
    bad.source.port = 70000;
    jar.import_cookie_details([d, bad]);
    jar.import_cookies(vec![info("plain", "example.com")]);
    let d = details_of(&jar, "d");
    assert_eq!((d.domain().as_str(), d.priority), (".example.com", CookiePriority::High));
    assert_eq!(d.source, CookieSource { scheme: CookieSourceScheme::Secure, port: 444 });
    assert!(d.same_site_unspecified);
    assert_eq!(details_of(&jar, "bad").source.port, PORT_INVALID);
    let plain = details_of(&jar, "plain");
    assert_eq!(plain.source, CookieSource::UNSET);
    assert_eq!(plain.priority, CookiePriority::Medium);
}

#[test]
fn source_and_priority_survive_save_and_load() {
    let jar = CookieJar::new();
    jar.set_cookie("a=1; Priority=High", &Url::parse("https://example.com:9443/"));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cookies.json");
    jar.save_to_file(&path).unwrap();
    let loaded = CookieJar::new();
    loaded.load_from_file(&path).unwrap();
    let a = details_of(&loaded, "a");
    assert_eq!(a.source, CookieSource { scheme: CookieSourceScheme::Secure, port: 9443 });
    assert_eq!(a.priority, CookiePriority::High);
    // A file from before the fields: unset source, default priority.
    let old = dir.path().join("old.json");
    std::fs::write(&old, r#"[{"name":"o","value":"1","domain":"example.com","path":"/","secure":true,"httpOnly":false,"sameSite":"Lax","hostOnly":true}]"#).unwrap();
    let loaded = CookieJar::new();
    loaded.load_from_file(&old).unwrap();
    let o = details_of(&loaded, "o");
    assert_eq!((o.source, o.priority), (CookieSource::UNSET, CookiePriority::Medium));
}

fn foo_urls() -> (Url, Url) {
    (Url::parse("http://www.foo.com/"), Url::parse("https://www.foo.com/"))
}

fn count_cookies(header: &str) -> usize {
    header.matches('=').count()
}

/// `TestHostGarbageCollectHelper`.
#[test]
fn host_garbage_collect() {
    let (http, _) = foo_urls();
    let jar = CookieJar::new();
    for i in 0..DOMAIN_MAX_COOKIES + 10 {
        let cookie = format!("a{i:03}=b");
        jar.set_cookie(&cookie, &http);
        let cookies = jar.get_cookie_header_same_site(&http);
        assert!(cookies.contains(&cookie));
        assert!(count_cookies(&cookies) <= DOMAIN_MAX_COOKIES);
    }

    // Hosts within one registrable domain share the limit.
    let specific = Url::parse("http://www.gmail.foo.com/");
    let jar = CookieJar::new();
    for i in 0..DOMAIN_MAX_COOKIES + 10 {
        let general = format!("a{i:03}=b");
        jar.set_cookie(&general, &http);
        let spec = format!("c{i:03}=b");
        jar.set_cookie(&spec, &specific);
        let cookies_general = jar.get_cookie_header_same_site(&http);
        assert!(cookies_general.contains(&general));
        let cookies_specific = jar.get_cookie_header_same_site(&specific);
        assert!(cookies_specific.contains(&spec));
        let total = count_cookies(&cookies_general) + count_cookies(&cookies_specific);
        assert!(total <= DOMAIN_MAX_COOKIES);
    }
    let total = count_cookies(&jar.get_cookie_header_same_site(&http))
        + count_cookies(&jar.get_cookie_header_same_site(&specific));
    assert!(total >= DOMAIN_MAX_COOKIES - DOMAIN_PURGE_COOKIES);
    assert!(total <= DOMAIN_MAX_COOKIES);

    // Separate registrable domains have separate limits.
    let jar = CookieJar::new();
    for d in 0..3 {
        let url = Url::parse(&format!("http://domain{d}.test/"));
        for i in 0..DOMAIN_MAX_COOKIES + 10 {
            let cookie = format!("a{i:03}=b");
            jar.set_cookie(&cookie, &url);
            let cookies = jar.get_cookie_header_same_site(&url);
            assert!(cookies.contains(&cookie));
            assert!(count_cookies(&cookies) <= DOMAIN_MAX_COOKIES);
        }
    }
}

/// `TestPriorityCookieCase`: cookies coded as in Chrome ("2MN 3LS" — two
/// Medium non-secure, then three Low Secure) are set on www.foo.com; the
/// survivors per priority and security, and that they are the newest.
fn priority_case(coded: &str, low: usize, medium: usize, high: usize, non_secure: usize, secure: usize) {
    let (http, https) = foo_urls();
    let jar = CookieJar::new();
    let mut data = Vec::new();
    for token in coded.split(' ') {
        let is_secure = token.ends_with('S');
        let priority = match &token[token.len() - 2..token.len() - 1] {
            "L" => CookiePriority::Low,
            "M" => CookiePriority::Medium,
            _ => CookiePriority::High,
        };
        let rep: usize = token[..token.len() - 2].parse().unwrap_or(1);
        for _ in 0..rep {
            let id = data.len();
            let cookie = format!(
                "a{id}=b;priority={};{}",
                priority_name(priority),
                if is_secure { "secure" } else { "" }
            );
            jar.set_cookie(&cookie, if is_secure { &https } else { &http });
            data.push((is_secure, priority));
        }
    }
    let header = jar.get_cookie_header_same_site(&https);
    let mut surviving: Vec<usize> = header
        .split("; ")
        .filter(|t| !t.is_empty())
        .map(|t| t.trim_start_matches('a').trim_end_matches("=b").parse().unwrap())
        .collect();
    surviving.sort_unstable();
    let count = |f: &dyn Fn(&(bool, CookiePriority)) -> bool| surviving.iter().filter(|&&id| f(&data[id])).count();
    assert_eq!(count(&|d| !d.0), non_secure, "{coded}: non-secure");
    assert_eq!(count(&|d| d.0), secure, "{coded}: secure");
    for (priority, expected) in [(CookiePriority::Low, low), (CookiePriority::Medium, medium), (CookiePriority::High, high)] {
        assert_eq!(count(&|d| d.1 == priority), expected, "{coded}: {priority:?}");
        for is_secure in [false, true] {
            let all: Vec<usize> = (0..data.len()).filter(|&id| data[id] == (is_secure, priority)).collect();
            let kept: Vec<usize> = surviving.iter().copied().filter(|&id| data[id] == (is_secure, priority)).collect();
            assert_eq!(kept, all[all.len() - kept.len()..], "{coded}: the newest {priority:?} survive");
        }
    }
}

fn priority_name(priority: CookiePriority) -> &'static str {
    match priority {
        CookiePriority::Low => "low",
        CookiePriority::Medium => "medium",
        CookiePriority::High => "high",
    }
}

/// `TestPriorityAwareGarbageCollectHelperNonSecure`.
#[test]
fn priority_aware_garbage_collect_non_secure() {
    assert_eq!((DOMAIN_MAX_COOKIES, DOMAIN_MAX_COOKIES - DOMAIN_PURGE_COOKIES), (180, 150));
    // Each priority alone.
    priority_case("181LN", 150, 0, 0, 150, 0);
    priority_case("181MN", 0, 150, 0, 150, 0);
    priority_case("181HN", 0, 0, 150, 150, 0);
    // Pairs of priorities.
    priority_case("10HN 171MN", 0, 140, 10, 150, 0);
    priority_case("141MN 40LN", 30, 120, 0, 150, 0);
    priority_case("101HN 80MN", 0, 50, 100, 150, 0);
    // All three, one of them over its quota.
    priority_case("31LN 50MN 100HN", 30, 50, 70, 150, 0);
    priority_case("51MN 100HN 30LN", 30, 50, 70, 150, 0);
    priority_case("101HN 50MN 30LN", 30, 50, 70, 150, 0);
    // All three, all over their quota.
    priority_case("81HN 60MN 40LN", 30, 50, 70, 150, 0);
    // Interleaved.
    priority_case("21HN 60MN 40LN 60HN", 30, 50, 70, 150, 0);
    priority_case("11HN 10MN 20LN 110MN 20LN 10HN", 30, 99, 21, 150, 0);
    priority_case("11LN 10MN 140HN 10MN 10LN", 21, 20, 109, 150, 0);
    priority_case("11MN 10HN 10LN 60MN 90HN", 10, 50, 90, 150, 0);
    priority_case("11MN 10HN 10LN 90MN 60HN", 10, 70, 70, 150, 0);
    // Low and High only.
    priority_case("50LN 131HN", 30, 0, 120, 150, 0);
    priority_case("131HN 50LN", 30, 0, 120, 150, 0);
    priority_case("50HN 50LN 81HN", 30, 0, 120, 150, 0);
    priority_case("81HN 50LN 50HN", 30, 0, 120, 150, 0);
}

/// `TestPriorityAwareGarbageCollectHelperSecure`.
#[test]
fn priority_aware_garbage_collect_secure() {
    priority_case("181LS", 150, 0, 0, 0, 150);
    priority_case("181MS", 0, 150, 0, 0, 150);
    priority_case("181HS", 0, 0, 150, 0, 150);
    priority_case("10HS 171MS", 0, 140, 10, 0, 150);
    priority_case("141MS 40LS", 30, 120, 0, 0, 150);
    priority_case("101HS 80MS", 0, 50, 100, 0, 150);
    priority_case("31LS 50MS 100HS", 30, 50, 70, 0, 150);
    priority_case("51MS 100HS 30LS", 30, 50, 70, 0, 150);
    priority_case("101HS 50MS 30LS", 30, 50, 70, 0, 150);
    priority_case("81HS 60MS 40LS", 30, 50, 70, 0, 150);
    priority_case("21HS 60MS 40LS 60HS", 30, 50, 70, 0, 150);
    priority_case("11HS 10MS 20LS 110MS 20LS 10HS", 30, 99, 21, 0, 150);
    priority_case("11LS 10MS 140HS 10MS 10LS", 21, 20, 109, 0, 150);
    priority_case("11MS 10HS 10LS 60MS 90HS", 10, 50, 90, 0, 150);
    priority_case("11MS 10HS 10LS 90MS 60HS", 10, 70, 70, 0, 150);
}

/// `TestPriorityAwareGarbageCollectHelperMixed`.
#[test]
fn priority_aware_garbage_collect_mixed() {
    // A non-secure cookie goes before Secure ones of its priority.
    priority_case("1LN 180LS", 150, 0, 0, 0, 150);
    priority_case("1MN 180MS", 0, 150, 0, 0, 150);
    priority_case("1HN 180HS", 0, 0, 150, 0, 150);
    priority_case("180LS 1LN", 150, 0, 0, 0, 150);
    priority_case("180MS 1MN", 0, 150, 0, 0, 150);
    priority_case("180HS 1HN", 0, 0, 150, 0, 150);
    // Quotas are kept.
    priority_case("39LN 1LS 141HN", 30, 0, 120, 149, 1);
    priority_case("29LN 1LS 59MN 1MS 91HS", 30, 50, 70, 78, 72);
    // Low Secure cookies go before non-secure ones of a higher priority.
    priority_case("180LS 1MN", 149, 1, 0, 1, 149);
    priority_case("180LS 1HN", 149, 0, 1, 1, 149);
    priority_case("1MN 180LS", 149, 1, 0, 1, 149);
    priority_case("1HN 180LS", 149, 0, 1, 1, 149);
    // Medium Secure cookies outlive non-secure High ones.
    priority_case("180MS 1HN", 0, 149, 1, 1, 149);
    priority_case("1HN 180MS", 0, 149, 1, 1, 149);
    // Low Secure cookies under the Low quota.
    priority_case("1LS 180LN", 150, 0, 0, 149, 1);
    priority_case("100LS 81LN", 150, 0, 0, 50, 100);
    priority_case("150LS 31LN", 150, 0, 0, 0, 150);
    priority_case("1LS 180HN", 1, 0, 149, 149, 1);
    priority_case("100LS 81HN", 69, 0, 81, 81, 69);
    priority_case("150LS 31HN", 119, 0, 31, 31, 119);
    // Secure cookies of a higher priority outlive non-secure ones.
    priority_case("50HN 50LS 81HS", 30, 0, 120, 39, 111);
    priority_case("11MS 10HN 10LS 90MN 60HN", 10, 70, 70, 129, 21);
    priority_case("40LS 40LN 101HS", 49, 0, 101, 9, 141);
    // Several GC rounds: each sees 181 cookies and keeps the quotas.
    priority_case("100HS 100LN 100MN", 30, 76, 70, 106, 70);
}

const DAY_US: u64 = 24 * 60 * 60 * 1_000_000;

/// `CreateMonsterFromStoreForGC`: a jar loaded from disk with one cookie
/// per host h00000.izzle…, Secure ones first; of each kind the first
/// `old_*` were last accessed `days_old` days ago, the rest now.
fn jar_from_store_for_gc(
    num_secure: usize,
    old_secure: usize,
    num_non_secure: usize,
    old_non_secure: usize,
    days_old: u64,
) -> CookieJar {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
    let now_us = now.as_micros() as u64;
    let expires = now.as_secs() + 30 * 24 * 60 * 60;
    let past_creation = now_us - 100 * DAY_US;
    let cookies: Vec<String> = (0..num_secure + num_non_secure)
        .map(|i| {
            let secure = i < num_secure;
            let (base, old) = if secure { (0, old_secure) } else { (num_secure, old_non_secure) };
            let last_access = if i - base < old { now_us - days_old * DAY_US } else { now_us };
            // A non-secure cookie cannot be SameSite=None.
            let same_site = if secure { "None" } else { "Lax" };
            format!(
                r#"{{"name":"a","value":"1","domain":"h{i:05}.izzle","path":"/path","secure":{secure},"httpOnly":false,"sameSite":"{same_site}","expires":{expires},"hostOnly":true,"creationUs":{},"lastAccessUs":{last_access}}}"#,
                past_creation + i as u64
            )
        })
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cookies.json");
    std::fs::write(&path, format!("[{}]", cookies.join(","))).unwrap();
    let jar = CookieJar::new();
    assert_eq!(jar.load_from_file(&path).unwrap(), num_secure + num_non_secure);
    jar
}

/// `TestSecureCookieEviction`: `entries` — (count, Secure) set in order
/// on https://www.foo.com; `alt_hosts` — (Secure, non-secure) cookies
/// loaded 60 days old.
fn secure_cookie_eviction(entries: &[(usize, bool)], secure: usize, non_secure: usize, alt_hosts: Option<(usize, usize)>) {
    let jar = match alt_hosts {
        Some((s, n)) => jar_from_store_for_gc(s, s, n, n, 60),
        None => CookieJar::new(),
    };
    let (_, https) = foo_urls();
    let mut id = 0;
    for &(count, is_secure) in entries {
        for _ in 0..count {
            let cookie = if is_secure { format!("a{id}=b; Secure") } else { format!("a{id}=b") };
            jar.set_cookie(&cookie, &https);
            id += 1;
        }
    }
    let cookies = jar.get_all_cookies();
    let total_secure = cookies.iter().filter(|c| c.secure).count();
    assert_eq!((total_secure, cookies.len() - total_secure), (secure, non_secure), "{entries:?} {alt_hosts:?}");
}

/// `EvictSecureCookies`.
#[test]
fn evict_secure_cookies() {
    assert_eq!((MAX_COOKIES, SAFE_FROM_GLOBAL_PURGE_US), (3300, 30 * DAY_US));
    // Non-secure cookies go first.
    secure_cookie_eviction(&[(180, true), (1, false)], 150, 0, None);
    secure_cookie_eviction(&[(180, false), (20, true)], 20, 149, None);
    // Secure cookies go when there are no non-secure ones.
    secure_cookie_eviction(&[(200, true)], 169, 0, None);
    secure_cookie_eviction(&[(1, false), (199, true)], 169, 0, None);
    // Under the limit nothing goes.
    secure_cookie_eviction(&[(75, false), (75, true)], 75, 75, None);
    // The least recently accessed go.
    secure_cookie_eviction(&[(50, true), (50, false), (81, true)], 131, 19, None);
    secure_cookie_eviction(&[(50, false), (50, true), (81, false)], 50, 100, None);
    secure_cookie_eviction(&[(50, false), (50, true), (90, false)], 50, 109, None);
    // The domain limit does not count other domains.
    secure_cookie_eviction(&[(180, false), (20, true)], 20, 169, Some((0, 20)));
    // The global purge: non-secure cookies go first, then Secure ones,
    // only those not accessed for 30 days.
    secure_cookie_eviction(&[(1, false)], 2999, 1, Some((3300, 0)));
    secure_cookie_eviction(&[(1, false)], 0, 3000, Some((0, 3300)));
    secure_cookie_eviction(&[(1, true)], 1, 2999, Some((0, 3300)));
    secure_cookie_eviction(&[(1, false)], 1500, 1500, Some((1500, 1800)));
    secure_cookie_eviction(&[(1, true)], 1501, 1499, Some((1500, 1800)));
}

fn triggers_gc(jar: &CookieJar) {
    jar.set_cookie("b=2", &Url::parse("http://newdomain.com/"));
}

/// `GarbageCollectionKeepsRecentCookies`.
#[test]
fn global_purge_keeps_recent_cookies() {
    let jar = jar_from_store_for_gc(MAX_COOKIES * 2, 0, 0, 0, 60);
    assert_eq!(jar.get_all_cookies().len(), MAX_COOKIES * 2);
    triggers_gc(&jar);
    assert_eq!(jar.get_all_cookies().len(), MAX_COOKIES * 2 + 1);
}

/// `GarbageCollectionKeepsOnlyRecentCookies`.
#[test]
fn global_purge_keeps_only_recent_cookies() {
    let jar = jar_from_store_for_gc(MAX_COOKIES * 2, MAX_COOKIES / 2, 0, 0, 60);
    triggers_gc(&jar);
    assert_eq!(jar.get_all_cookies().len(), MAX_COOKIES * 2 - MAX_COOKIES / 2 + 1);
}

/// `GarbageCollectionExactlyAllOldCookiesDeleted`.
#[test]
fn global_purge_deletes_exactly_all_old_cookies() {
    let jar = jar_from_store_for_gc(MAX_COOKIES * 2, MAX_COOKIES + PURGE_COOKIES + 1, 0, 0, 60);
    triggers_gc(&jar);
    assert_eq!(jar.get_all_cookies().len(), MAX_COOKIES - PURGE_COOKIES);
}

/// `GarbageCollectionTriggers5`.
#[test]
fn global_purge_keeps_some_old_cookies() {
    let jar = jar_from_store_for_gc(MAX_COOKIES * 2, MAX_COOKIES * 3 / 2, 0, 0, 60);
    triggers_gc(&jar);
    assert_eq!(jar.get_all_cookies().len(), MAX_COOKIES - PURGE_COOKIES);
}

/// `GarbageCollectWithSecureCookiesOnly`.
#[test]
fn global_purge_with_secure_cookies_only() {
    let jar = jar_from_store_for_gc(MAX_COOKIES, MAX_COOKIES, 0, 0, 60);
    assert_eq!(jar.get_all_cookies().len(), MAX_COOKIES);
    jar.set_cookie("b=2; Secure", &Url::parse("https://newdomain.com/"));
    assert_eq!(jar.get_all_cookies().len(), MAX_COOKIES - PURGE_COOKIES);
}

/// `TestPartitionedCookiesGarbageCollection_Memory`.
#[test]
fn partitioned_cookies_limit_bytes() {
    assert_eq!(PER_PARTITION_DOMAIN_MAX_COOKIE_BYTES, 10240);
    let (_, https) = foo_urls();
    let key = CookiePartitionKey::new("https://toplevelsite1.com", false);
    let jar = CookieJar::new();
    for i in 0..41 {
        let value = "0".repeat(10240 / 40 - if i < 10 { 1 } else { 2 });
        jar.set_cookie_partitioned(&format!("{i}={value}; secure; path=/; partitioned"), &https, Some(&key));
    }
    let cookies = jar.get_cookie_header_partitioned(&https, SameSiteContext::SameSite, Some(&key));
    let names: Vec<&str> = cookies.split("; ").map(|c| c.split('=').next().unwrap()).collect();
    assert!(!names.contains(&"0"));
    for i in 1..41 {
        assert!(names.contains(&i.to_string().as_str()), "{i}");
    }
    // Unpartitioned cookies and other partitions are not counted.
    jar.set_cookie(&format!("u={}; secure", "0".repeat(300)), &https);
    let other = CookiePartitionKey::new("https://toplevelsite2.com", false);
    jar.set_cookie_partitioned("o=1; secure; path=/; partitioned", &https, Some(&other));
    assert_eq!(jar.get_all_cookies().len(), 42);
}

/// `TestPartitionedCookiesGarbageCollection_MaxCookies`.
#[test]
fn partitioned_cookies_limit_count() {
    assert_eq!(PER_PARTITION_DOMAIN_MAX_COOKIES, 180);
    let (_, https) = foo_urls();
    let key = CookiePartitionKey::new("https://toplevelsite.com", false);
    let jar = CookieJar::new();
    for i in 0..181 {
        jar.set_cookie_partitioned(&format!("{i}=0; secure; path=/; partitioned"), &https, Some(&key));
    }
    let cookies = jar.get_cookie_header_partitioned(&https, SameSiteContext::SameSite, Some(&key));
    let names: Vec<&str> = cookies.split("; ").map(|c| c.split('=').next().unwrap()).collect();
    assert!(!names.contains(&"0"));
    assert_eq!(names.len(), 180);
}

/// An opaque top-level site (Chrome: `SchemefulSite` of an opaque origin)
/// partitions like a site: only the same identity reads it, unpartitioned
/// cookies are still read, and it is kept in memory only.
#[test]
fn opaque_top_level_partition_is_kept_in_memory() {
    let url = Url::parse("https://www.foo.com/");
    let site = PartitionNonce::new();
    let opaque = CookiePartitionKey::opaque(site, false);
    assert!(opaque.is_opaque() && !opaque.is_serializable());
    assert_eq!(opaque, CookiePartitionKey::opaque(site, false));
    assert_ne!(opaque, CookiePartitionKey::opaque(site, true));
    let other = CookiePartitionKey::opaque(PartitionNonce::new(), false);
    assert_ne!(opaque, other);
    assert_ne!(opaque, CookiePartitionKey::new("null", false));
    let jar = CookieJar::new();
    jar.set_cookie("u=1; Secure", &url);
    jar.set_cookie_partitioned("p=1; Secure; Partitioned", &url, Some(&opaque));
    let read = |k: &CookiePartitionKey| jar.get_cookie_header_partitioned(&url, SameSiteContext::SameSite, Some(k));
    assert_eq!(read(&opaque), "u=1; p=1");
    assert_eq!(read(&other), "u=1");
    assert_eq!(read(&CookiePartitionKey::new("null", false)), "u=1");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cookies.json");
    jar.save_to_file(&path).unwrap();
    let loaded = CookieJar::new();
    assert_eq!(loaded.load_from_file(&path).unwrap(), 1);
    assert_eq!(loaded.get_all_cookies()[0].name, "u");
}

/// Chrome anonymous and fenced frames (`CookiePartitionKey` with a nonce,
/// `IncludeUnpartitionedCookies`): no unpartitioned cookies are read,
/// every cookie set is in the nonced partition, which another nonce or
/// the same site without one does not share; not written to disk.
#[test]
fn nonced_partition_excludes_unpartitioned_cookies() {
    let url = Url::parse("https://www.foo.com/");
    let nonce = PartitionNonce::new();
    let nonced = CookiePartitionKey::with_nonce("https://foo.com", nonce);
    assert_eq!(nonced.nonce(), Some(nonce));
    assert!(nonced.has_cross_site_ancestor && !nonced.is_serializable() && !nonced.is_opaque());
    let plain = CookiePartitionKey::new("https://foo.com", true);
    assert_ne!(nonced, plain);
    let other = CookiePartitionKey::with_nonce("https://foo.com", PartitionNonce::new());
    assert_ne!(nonced, other);
    let jar = CookieJar::new();
    jar.set_cookie("u=1", &url);
    jar.set_cookie_partitioned("n=1", &url, Some(&nonced));
    jar.set_cookie_from_js_partitioned("j=1", &url, Some(&nonced));
    let read = |k: &CookiePartitionKey| jar.get_cookie_header_partitioned(&url, SameSiteContext::SameSite, Some(k));
    assert_eq!(read(&nonced), "n=1; j=1");
    assert_eq!(jar.get_js_visible_cookies_partitioned(&url, Some(&nonced)), "n=1; j=1");
    assert_eq!(read(&other), "");
    assert_eq!(read(&plain), "u=1");
    assert_eq!(jar.get_cookie_header(&url), "u=1");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cookies.json");
    jar.save_to_file(&path).unwrap();
    let loaded = CookieJar::new();
    assert_eq!(loaded.load_from_file(&path).unwrap(), 1);
}

/// Chrome `CookieUtilTest.TestGetEffectiveDomain`.
#[test]
fn effective_domain_by_scheme() {
    for scheme in ["http", "https", "ws", "wss"] {
        assert_eq!(effective_domain(scheme, "www.example.com").as_deref(), Some("example.com"));
    }
    assert_eq!(effective_domain("ftp", "www.example.com").as_deref(), Some("www.example.com"));
    assert_eq!(effective_domain("ftp", ".www.example.com").as_deref(), Some("www.example.com"));
}

/// `GetCookieDomainWithString` for a scheme other than http(s)/ws(s): the
/// Domain must name the host itself, and then the cookie is a domain
/// cookie; a parent domain is rejected.
#[test]
fn domain_attribute_for_other_schemes_is_the_host_only() {
    let details = |url: &str, line: &str| {
        let jar = CookieJar::new();
        jar.set_cookie(line, &Url::parse(url));
        jar.get_all_cookie_details().first().map(|d| (d.domain(), d.host_only))
    };
    for url in ["ftp://www.example.com/", "foo://www.example.com/"] {
        assert_eq!(details(url, "a=1; Domain=example.com"), None, "{url}");
        assert_eq!(details(url, "a=1; Domain=www.example.com"), Some((".www.example.com".to_string(), false)), "{url}");
        assert_eq!(details(url, "a=1; Domain=.www.example.com"), Some((".www.example.com".to_string(), false)), "{url}");
        assert_eq!(details(url, "a=1"), Some(("www.example.com".to_string(), true)), "{url}");
    }
    assert_eq!(details("http://www.example.com/", "a=1; Domain=example.com"), Some((".example.com".to_string(), false)));
}

// net/cookies/parsed_cookie_unittest.cc, canonical_cookie_unittest.cc,
// cookie_util_unittest.cc: the single Set-Cookie parse.
fn chrome_jar(line: &str, url: &str, js: bool) -> String {
    let jar = CookieJar::new();
    let url = Url::parse(url);
    if js { jar.set_cookie_from_js(line, &url) } else { jar.set_cookie(line, &url) }
    jar.get_cookie_header_same_site(&url)
}

#[test]
fn parsed_cookie_control_characters_reject_the_cookie() {
    for js in [false, true] {
        for bad in ["a=1\nb=2", "a=1\rb", "a=1\0b", "a=\u{1}", "a=1; path=/\u{1}", "a=1\tb", "a\u{7f}=1"] {
            assert_eq!(chrome_jar(bad, "https://example.test/", js), "", "{bad:?} js={js}");
        }
        assert_eq!(chrome_jar(" a = 1 ; Secure ", "https://example.test/", js), "a=1");
    }
}

#[test]
fn parsed_cookie_size_limits() {
    let url = "https://example.test/";
    for js in [false, true] {
        let big = "v".repeat(4096);
        assert_eq!(chrome_jar(&format!("a={big}"), url, js), "");
        assert_eq!(chrome_jar(&format!("{big}=1"), url, js), "");
        assert_eq!(chrome_jar(&format!("a={}", &big[1..]), url, js).len(), 4096 + 1);
        // Name + value is exactly the limit.
        let both = format!("{}={}", "n".repeat(2048), "v".repeat(2048));
        assert_eq!(chrome_jar(&both, url, js), both);
        // An attribute value over 1024 is ignored, not fatal.
        let long = format!("/{}", "p".repeat(1024));
        assert_eq!(chrome_jar(&format!("a=1; Path={long}"), "https://example.test/x/y", js), "a=1");
        assert_eq!(chrome_jar(&format!("a=1; Path={long}"), "https://example.test/", js), "a=1");
        let ok = format!("/{}", "p".repeat(1023));
        assert_eq!(chrome_jar(&format!("a=1; Path={ok}"), &format!("https://example.test{ok}"), js), "a=1");
    }
}

#[test]
fn parsed_cookie_nameless_cookies_are_stored_and_sent_as_the_value() {
    let url = "https://example.test/";
    for js in [false, true] {
        assert_eq!(chrome_jar("abc", url, js), "abc");
        assert_eq!(chrome_jar("=abc", url, js), "abc");
        assert_eq!(chrome_jar("abc;secure", url, js), "abc");
        // canonical_cookie.cc:356-365: a nameless cookie with `=` in the value is rejected.
        assert_eq!(chrome_jar("=a=b", url, js), "");
        assert_eq!(chrome_jar("a=b=c", url, js), "a=b=c");
        assert_eq!(chrome_jar("", url, js), "");
        assert_eq!(chrome_jar("=", url, js), "");
        assert_eq!(chrome_jar("  ;  ", url, js), "");
        // HasHiddenPrefixName: a nameless value that looks like a prefix.
        for v in ["__Secure-x", "  __host-x", "__Http-x", "__Host-Http-x"] {
            assert_eq!(chrome_jar(v, url, js), "", "{v}");
            assert_eq!(chrome_jar(&format!("={v}"), url, js), "", "{v}");
        }
    }
    // `abc` replaces the nameless `abc`, `=abc` is the same cookie.
    let jar = CookieJar::new();
    let u = Url::parse(url);
    jar.set_cookie("abc", &u);
    jar.set_cookie("=def", &u);
    assert_eq!(jar.get_cookie_header_same_site(&u), "def");
}

#[test]
fn canonical_cookie_max_age_beats_expires_in_both_orders() {
    let url = "https://example.test/";
    let past = "Expires=Thu, 01 Jan 1970 00:00:00 GMT";
    let future = "Expires=Fri, 01 Jan 2100 00:00:00 GMT";
    for js in [false, true] {
        assert_eq!(chrome_jar(&format!("a=1; {past}; Max-Age=100"), url, js), "a=1");
        assert_eq!(chrome_jar(&format!("a=1; Max-Age=100; {past}"), url, js), "a=1");
        assert_eq!(chrome_jar(&format!("a=1; {future}; Max-Age=0"), url, js), "");
        assert_eq!(chrome_jar(&format!("a=1; Max-Age=-5; {future}"), url, js), "");
        // Not a number: Expires decides.
        assert_eq!(chrome_jar(&format!("a=1; Max-Age=abc; {future}"), url, js), "a=1");
        assert_eq!(chrome_jar(&format!("a=1; Max-Age=abc; {past}"), url, js), "");
        assert_eq!(chrome_jar(&format!("a=1; Max-Age=1.5; {past}"), url, js), "");
        assert_eq!(chrome_jar(&format!("a=1; Max-Age= 5; {past}"), url, js), "a=1");
    }
}

#[test]
fn canonical_cookie_expiry_is_capped_at_400_days() {
    let jar = CookieJar::new();
    let url = Url::parse("https://example.test/");
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    for line in ["a=1; Expires=Fri, 01 Jan 2099 00:00:00 GMT", "a=1; Max-Age=999999999999", "a=1; Max-Age=99999999999999999999999"] {
        jar.set_cookie(line, &url);
        let exp = jar.get_all_cookies()[0].expires.unwrap();
        let max = 400 * 86400;
        assert!((now + max - 5..=now + max + 5).contains(&exp), "{line}: {}", exp - now);
    }
    jar.set_cookie("a=1; Max-Age=100", &url);
    assert!((jar.get_all_cookies()[0].expires.unwrap() - now - 100).abs() <= 5);
}

#[test]
fn empty_domain_attribute_is_a_host_only_cookie() {
    // cookie_util.cc GetCookieDomainWithString: an empty Domain is as if
    // absent — the cookie is for this host only, not its subdomains.
    for js in [false, true] {
        let jar = CookieJar::new();
        let host = Url::parse("https://a.example.test/");
        let sub = Url::parse("https://b.a.example.test/");
        let line = "a=1; path=rel; domain=; foo=bar";
        if js { jar.set_cookie_from_js(line, &host) } else { jar.set_cookie(line, &host) }
        assert_eq!(jar.get_cookie_header_same_site(&host), "a=1");
        assert_eq!(jar.get_cookie_header_same_site(&sub), "");
    }
}

#[test]
fn cookie_util_http_prefixes() {
    let url = "https://example.test/";
    // __Http-: Secure and HttpOnly (so never from a script).
    assert_eq!(chrome_jar("__Http-a=1; Secure; HttpOnly", url, false), "__Http-a=1");
    assert_eq!(chrome_jar("__Http-a=1; Secure; HttpOnly", url, true), "");
    let jar = CookieJar::new();
    let u = Url::parse(url);
    jar.set_cookie("__Http-a=1; Secure; HttpOnly", &u);
    assert_eq!(jar.get_cookie_header_same_site(&u), "__Http-a=1");
    for bad in ["__Http-b=1; Secure", "__Http-b=1; HttpOnly", "__Http-b=1"] {
        jar.set_cookie(bad, &u);
    }
    jar.set_cookie_from_js("__Http-c=1; Secure", &u);
    assert_eq!(jar.get_cookie_header_same_site(&u), "__Http-a=1");
    // __Host-Http-: both sets of rules.
    let jar = CookieJar::new();
    jar.set_cookie("__Host-Http-a=1; Secure; HttpOnly; Path=/", &u);
    for bad in [
        "__Host-Http-b=1; Secure; HttpOnly",
        "__Host-Http-b=1; Secure; Path=/",
        "__Host-Http-b=1; HttpOnly; Path=/",
        "__Host-Http-b=1; Secure; HttpOnly; Path=/; Domain=example.test",
    ] {
        jar.set_cookie(bad, &u);
    }
    assert_eq!(jar.get_cookie_header_same_site(&u), "__Host-Http-a=1");
    // Case-insensitive.
    jar.set_cookie("__hTTp-z=1; Secure; HttpOnly", &u);
    assert!(jar.get_cookie_header_same_site(&u).contains("__hTTp-z=1"));
}

#[test]
fn cookie_util_host_prefix_with_ip_domain() {
    let ip = "https://127.0.0.1/";
    let jar = CookieJar::new();
    let u = Url::parse(ip);
    jar.set_cookie("__Host-a=1; Secure; Path=/; Domain=127.0.0.1", &u);
    jar.set_cookie("__Host-b=1; Secure; Path=/; Domain=127.0.0.2", &u);
    assert_eq!(jar.get_cookie_header_same_site(&u), "__Host-a=1");
    let named = Url::parse("https://www.example.test/");
    jar.set_cookie("__Host-c=1; Secure; Path=/; Domain=www.example.test", &named);
    assert_eq!(jar.get_cookie_header_same_site(&named), "");
}

#[test]
fn script_cannot_set_http_only_nor_touch_http_only_cookies() {
    let jar = CookieJar::new();
    let u = Url::parse("https://example.test/");
    jar.set_cookie_from_js("a=1; HttpOnly", &u);
    jar.set_cookie_from_js("b=1; httponly=x", &u);
    assert_eq!(jar.get_cookie_header_same_site(&u), "");
    jar.set_cookie("h=1; HttpOnly", &u);
    jar.set_cookie_from_js("h=2", &u);
    jar.set_cookie_from_js("h=; Max-Age=0", &u);
    assert_eq!(jar.get_cookie_header_same_site(&u), "h=1");
}

#[test]
fn parsed_cookie_attribute_quirks() {
    let url = "https://example.test/a/b";
    for js in [false, true] {
        // Last attribute wins; an invalid path falls back to the default.
        assert_eq!(chrome_jar("a=1; Path=/x; Path=/a", url, js), "a=1");
        assert_eq!(chrome_jar("a=1; Path=rel", url, js), "a=1");
        assert_eq!(chrome_jar("a=1; secure=false", url, js), "a=1");
        assert_eq!(chrome_jar("a=1; Secure", "http://example.test/", js), "");
        assert_eq!(chrome_jar("a=1; SameSite=None", url, js), "");
        assert_eq!(chrome_jar("a=b=c; Max-Age=60;", url, js), "a=b=c");
    }
}
