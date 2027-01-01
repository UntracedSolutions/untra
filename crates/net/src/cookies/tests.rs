//! Случаи поведения хранилища через открытый интерфейс; времена задаются файлом сессии.

use std::{collections::BTreeMap, path::PathBuf};

use serde_json::{Value, json};
use untra_url::Url;

use super::{
    CookieDetails, CookieInfo, CookieJar, CookiePartitionKey, CookiePriority, CookieSource, CookieSourceScheme,
    DOMAIN_MAX_COOKIES, DOMAIN_PURGE_COOKIES, PartitionNonce, SameSiteContext, default_cookie_path,
    cookie_from_line,
    line::parse_date,
    scope::{is_on_path, is_subdomain},
    store::{Moment, Reader, Store, Writer},
};

fn u(s: &str) -> Url {
    Url::parse(s)
}

/// Хранилище после строк `Set-Cookie`, принятых с одного URL.
fn jar(url: &str, lines: &[&str]) -> CookieJar {
    let jar = CookieJar::new();
    for line in lines {
        jar.set_cookie(line, &u(url));
    }
    jar
}

/// Заголовок запроса своего сайта.
fn sent(jar: &CookieJar, url: &str) -> String {
    jar.get_cookie_header(&u(url))
}

/// Обе дороги записи: ответ сервера и скрипт.
fn write(jar: &CookieJar, script: bool, line: &str, url: &str) {
    if script { jar.set_cookie_from_js(line, &u(url)) } else { jar.set_cookie(line, &u(url)) }
}

fn info(name: &str, value: &str, domain: &str) -> CookieInfo {
    CookieInfo {
        name: name.into(),
        value: value.into(),
        domain: domain.into(),
        path: "/".into(),
        secure: false,
        http_only: false,
        same_site: String::new(),
        expires: None,
    }
}

fn imported(cookies: Vec<CookieInfo>) -> CookieJar {
    let jar = CookieJar::new();
    jar.import_cookies(cookies);
    jar
}

fn now_us() -> u64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
    u64::try_from(now.as_micros()).unwrap()
}

/// Временный каталог с файлом сессии.
struct Session {
    _dir: tempfile::TempDir,
    path: PathBuf,
}

impl Session {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cookies.json");
        Self { _dir: dir, path }
    }

    fn save(&self, jar: &CookieJar) -> Value {
        jar.save_to_file(&self.path).unwrap();
        self.json()
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&std::fs::read(&self.path).unwrap()).unwrap()
    }

    fn write(&self, content: &Value) {
        std::fs::write(&self.path, content.to_string()).unwrap();
    }

    fn load(&self) -> (CookieJar, usize) {
        let jar = CookieJar::new();
        let n = jar.load_from_file(&self.path).unwrap();
        (jar, n)
    }
}

// ---- Пути -------------------------------------------------------------------

#[test]
fn cookie_returns_to_its_site_and_clear_forgets_it() {
    let page = "https://shop.example/catalog/7";
    let j = jar(page, &["basket=b-19; Path=/; Secure; HttpOnly", "theme=dusk; Path=/; SameSite=Strict"]);
    assert_eq!(sent(&j, page), "basket=b-19; theme=dusk");
    j.clear();
    assert_eq!(sent(&j, page), "");
    assert!(j.get_all_cookies().is_empty());
}

#[test]
fn same_name_lives_on_each_path_separately() {
    let root = "https://docs.example/";
    let j = jar(root, &["draft=ru; Path=/ru", "draft=en; Path=/en"]);
    assert_eq!(sent(&j, "https://docs.example/en/intro"), "draft=en");
    assert_eq!(sent(&j, "https://docs.example/ru/intro"), "draft=ru");
    j.set_cookie("draft=; Path=/en; Max-Age=-1", &u(root));
    assert_eq!(sent(&j, "https://docs.example/ru/intro"), "draft=ru");
    assert_eq!(sent(&j, "https://docs.example/en/intro"), "");
    // Одно имя и один путь — одна cookie.
    j.set_cookie("draft=uk; Path=/ru", &u("https://docs.example/ru/toc"));
    assert_eq!(sent(&j, "https://docs.example/ru/toc"), "draft=uk");
}

#[test]
fn path_matches_only_at_a_segment_boundary() {
    let j = jar("https://docs.example/ru", &["seen=y; Path=/ru"]);
    for (path, visible) in [
        ("/rural", false),
        ("/ru", true),
        ("/RU", false),
        ("/ru/toc/2", true),
        ("/ru?from=/x", true),
        ("/", false),
        ("/ru/", true),
    ] {
        assert_eq!(sent(&j, &format!("https://docs.example{path}")) == "seen=y", visible, "{path}");
    }
    assert!(is_on_path("/ru/", "/ru/toc") && !is_on_path("/ru/", "/ru") && is_on_path("/", "/toc"));
}

#[test]
fn default_path_is_the_directory_of_the_request() {
    for (request, path) in [
        ("", "/"),
        ("/", "/"),
        ("/index.html", "/"),
        ("/news/", "/news"),
        ("/news/2041", "/news"),
        ("/news/2041/june", "/news/2041"),
        ("news", "/"),
        ("news/2041", "/"),
    ] {
        assert_eq!(default_cookie_path(request), path, "{request:?}");
    }
    let page = "https://press.example/news/2041";
    for script in [false, true] {
        let j = CookieJar::new();
        write(&j, script, "read=17", page);
        for (path, visible) in [("/about", false), ("/news/2042", true), ("/news/", true), ("/news/2041", true)] {
            let url = u(&format!("https://press.example{path}"));
            assert_eq!(j.get_js_visible_cookies(&url) == "read=17", visible, "{path}");
            assert_eq!(j.get_cookie_header(&url) == "read=17", visible, "{path}");
        }
    }
}

// ---- Срок -------------------------------------------------------------------

#[test]
fn expired_write_deletes() {
    let page = "https://press.example/";
    for script in [false, true] {
        for line in ["promo=k7; Expires=Tue, 05 Nov 2013 10:20:30 GMT", "promo=k7; Max-Age=0", "promo=; Max-Age=-30"] {
            let j = CookieJar::new();
            write(&j, script, "promo=k7; Max-Age=900", page);
            assert_eq!(sent(&j, page), "promo=k7");
            write(&j, script, line, page);
            assert_eq!(sent(&j, page), "", "{line}");
            assert!(j.get_all_cookies().is_empty(), "{line}");
        }
    }
}

#[test]
fn dates_are_parsed_like_chrome() {
    /// 17 июня 2041, 08:09:10.
    const JUNE_2041: i64 = 2_255_069_350;
    const END_OF_9999: i64 = 253_402_300_799;
    let started = std::time::Instant::now();
    for (text, want) in [
        // Записи одной и той же даты.
        ("17 jun 2041 08:09:10", Some(JUNE_2041)),
        ("Mon Jun 17 08:09:10 2041", Some(JUNE_2041)),
        ("Mon, 17 Jun 2041 08:09:10 GMT", Some(JUNE_2041)),
        ("Mon, 17-Jun-2041 08:09:10 GMT", Some(JUNE_2041)),
        ("Monday, 17-Jun-41 08:09:10 GMT", Some(JUNE_2041)),
        ("\"Mon, 17 Jun 2041 08:09:10 GMT\"", Some(JUNE_2041)),
        ("08:09:10 17 JUNE 2041 +0500", Some(JUNE_2041)),
        // Двузначный год, високосные годы, край суток.
        ("4 Mar 69 05:06:07", Some(3_129_599_167)),
        ("2 Jan 70 00:00:00", Some(86_400)),
        ("29 Feb 2000 06:07:08", Some(951_804_428)),
        ("29 Feb 2044 01:02:03", Some(2_340_320_523)),
        ("17 Jun 2041 23:59:59", Some(2_255_126_399)),
        // Раньше эпохи — её начало, позже 9999 года — его конец.
        ("8 Aug 1958 08:08:08", Some(0)),
        ("9 Sep 1311 09:09:09", Some(0)),
        ("30 Dec 9998 24:00:00", None),
        ("31 Dec 9998 00:00:00", Some(253_370_678_400)),
        ("5 May 12345 05:05:05", Some(END_OF_9999)),
        // Вне 1601–30827 достаточно допустимых полей, но не любых.
        ("30 Feb 1599 10:11:60", Some(0)),
        ("30 Feb 31000 10:11:60", Some(END_OF_9999)),
        ("6 Jun 31000 10:11:61", None),
        ("6 Jun 12345678901 10:11:12", None),
        // Внутри — только настоящая дата и время.
        ("0 Jul 2041 08:09:10", None),
        ("33 Jul 2041 08:09:10", None),
        ("31 Jun 2041 08:09:10", None),
        ("31 Sep 2041 08:09:10", None),
        ("30 Feb 2041 08:09:10", None),
        ("29 Feb 2041 08:09:10", None),
        ("17 Jun 2041 25:09:10", None),
        ("17 Jun 2041 08:61:10", None),
        ("17 Jun 2041 08:09:60", None),
        ("17 Jun 2041 08:09:75", None),
        // Недостаёт поля.
        ("17 Jun 2041", None),
        ("17 Jun 2041 08:09", None),
        ("17 Brumaire 2041 08:09:10", None),
        ("Jun 2041 08:09:10", None),
        ("soon", None),
        ("", None),
    ] {
        assert_eq!(parse_date(text), want, "{text}");
    }
    assert!(started.elapsed().as_secs() < 1);
}

#[test]
fn broken_date_makes_a_session_cookie() {
    let page = "http://press.example/";
    for date in ["30 Feb 2003 04:05:06", "6 Jun 12345678901 10:11:12", "31 Nov 2003 04:05:06", "7 Jul 2003 04:05:60"] {
        let j = jar(page, &[&format!("visit=3; Expires={date}")]);
        assert_eq!(sent(&j, page), "visit=3", "{date}");
        assert_eq!(j.get_all_cookies()[0].expires, None, "{date}");
    }
}

#[test]
fn max_age_saturates_before_trailing_garbage() {
    let expires = |age: &str| {
        let j = jar("https://press.example/", &[&format!("visit=3; Max-Age={age}")]);
        j.get_all_cookies().first().map(|c| c.expires)
    };
    let days = |c: Option<Option<i64>>| (c.unwrap().unwrap() - Moment::now().seconds() + 5) / 86_400;
    assert_eq!(days(expires("+172800")), 2);
    assert_eq!(days(expires("77777777777777777777z")), 400);
    assert_eq!(expires("-77777777777777777777z"), None);
    assert_eq!(expires("12z"), Some(None));
    assert_eq!(expires("-"), Some(None));
}

// ---- Домен ------------------------------------------------------------------

#[test]
fn domain_cookie_reaches_subdomains_and_host_cookie_does_not() {
    let j = jar("https://mail.corp.example/", &["team=red; Domain=corp.example"]);
    for (host, visible) in [
        ("othercorp.example", false),
        ("corp.example", true),
        ("a.b.corp.example", true),
        ("mail.corp.example", true),
        ("shop.example", false),
    ] {
        assert_eq!(sent(&j, &format!("https://{host}/")) == "team=red", visible, "{host}");
    }
    let j = jar("http://mail.corp.example/", &["desk=12; Path=/"]);
    assert_eq!(sent(&j, "http://corp.example/"), "");
    assert_eq!(sent(&j, "http://in.mail.corp.example/"), "");
    assert_eq!(sent(&j, "http://mail.corp.example/"), "desk=12");
}

/// `CookieBase::UniqueKey`: «только хост» и доменная — разные cookies.
#[test]
fn host_and_domain_cookies_live_side_by_side() {
    let (page, inner) = ("https://shop.example/", "https://m.shop.example/");
    let j = jar(page, &["cart=host; HttpOnly", "cart=wide; Domain=shop.example"]);
    assert_eq!(sent(&j, page), "cart=host; cart=wide");
    assert_eq!(sent(&j, inner), "cart=wide");
    // `HttpOnly` закрывает от скрипта только свою запись.
    j.set_cookie_from_js("cart=mine", &u(page));
    j.set_cookie_from_js("cart=mine; Domain=shop.example", &u(page));
    assert_eq!(sent(&j, page), "cart=host; cart=mine");
    let session = Session::new();
    session.save(&j);
    assert_eq!(sent(&session.load().0, page), "cart=host; cart=mine");
    j.set_cookie("cart=; Max-Age=0", &u(page));
    assert_eq!(sent(&j, page), "cart=mine");
    j.set_cookie("cart=; Max-Age=0; Domain=shop.example", &u(page));
    assert_eq!(sent(&j, page), "");
}

#[test]
fn foreign_domain_rejects_the_cookie() {
    for script in [false, true] {
        let j = CookieJar::new();
        write(&j, script, "uid=forged; Domain=bank.example; Path=/", "http://ads.test/");
        assert!(j.get_all_cookies().is_empty());
        assert_eq!(sent(&j, "http://ads.test/"), "");
        assert_eq!(sent(&j, "http://bank.example/login"), "");
    }
}

#[test]
fn public_suffix_does_not_share_cookies() {
    // Общий суффикс, многочастный и частный.
    for (setter, suffix, neighbour) in [
        ("https://blue.netlify.app/", "netlify.app", "https://green.netlify.app/"),
        ("https://www.kiwi.co.nz/", "co.nz", "https://www.emu.co.nz/"),
        ("https://news.press.info/", "info", "https://sport.info/"),
    ] {
        let j = jar(setter, &[&format!("uid=u5; Domain={suffix}; Path=/; Secure")]);
        assert_eq!(sent(&j, neighbour), "", "{suffix}");
        assert_eq!(sent(&j, setter), "", "{suffix}");
    }
    let j = jar("https://netlify.app/", &["uid=u5; Domain=netlify.app; Path=/; Secure"]);
    assert_eq!(sent(&j, "https://blue.netlify.app/"), "");
    assert_eq!(sent(&j, "https://netlify.app/"), "uid=u5");
}

#[test]
fn ip_address_has_no_subdomains() {
    let router = "http://172.20.3.4/";
    let j = jar(router, &["lan=x; Domain=20.3.4; Path=/"]);
    assert!(j.get_all_cookies().is_empty());
    j.set_cookie("lan=y; Domain=172.20.3.4; Path=/", &u(router));
    assert_eq!(sent(&j, "http://9.20.3.4/"), "");
    assert_eq!(sent(&j, router), "lan=y");
    // Хвост адреса доменом может назвать только импорт.
    let j = imported(vec![info("tail", "1", ".0.3.4"), info("part", "1", "20.3.4"), info("full", "1", "172.20.3.4")]);
    assert_eq!(sent(&j, "http://9.20.3.4/"), "");
    assert_eq!(sent(&j, "http://[::ffff:172.0.3.4]/"), "");
    assert_eq!(sent(&j, router), "full=1");
    assert!(is_subdomain("a.b.example", "b.example") && !is_subdomain("ab.example", "b.example"));
}

#[test]
fn imported_ip_cookie_is_host_only() {
    for (domain, url) in [("[::1]", "http://[::1]/"), ("172.20.3.4", "http://172.20.3.4/"), (".172.20.3.4", "http://172.20.3.4/")] {
        let j = imported(vec![info("node", "n2", domain)]);
        let d = &j.get_all_cookie_details()[0];
        // Без ведущей точки, как у `CookieBase::Domain`.
        assert_eq!((d.host_only, d.domain().as_str()), (true, domain.trim_start_matches('.')), "{domain}");
        assert_eq!(sent(&j, url), "node=n2", "{domain}");
        // `__Host-` на адресе годится; с точкой — нет, как у публичного суффикса.
        let j = imported(vec![CookieInfo { secure: true, ..info("__Host-node", "n2", domain) }]);
        assert_eq!(j.get_all_cookies().len(), usize::from(!domain.starts_with('.')), "{domain}");
    }
}

#[test]
fn imported_localhost_cookie_covers_its_subdomains() {
    let j = imported(vec![info("dev", "on", ".localhost")]);
    assert!(!j.get_all_cookie_details()[0].host_only);
    assert_eq!(sent(&j, "http://localhost/"), "dev=on");
    assert_eq!(sent(&j, "http://api.localhost:9000/"), "dev=on");
    assert_eq!(sent(&j, "http://mylocalhost/"), "");
}

// ---- Secure, SameSite, префиксы ---------------------------------------------

#[test]
fn secure_cookie_needs_a_trustworthy_url() {
    let j = jar("https://bank.example/", &["pin=77; Secure"]);
    for (scheme, visible) in [("http", false), ("wss", true), ("https", true), ("ws", false)] {
        assert_eq!(sent(&j, &format!("{scheme}://bank.example/")) == "pin=77", visible, "{scheme}");
    }
    assert_eq!(sent(&jar("wss://bank.example/", &["feed=1; Secure"]), "https://bank.example/"), "feed=1");
    // Свой компьютер по `http` — тоже надёжный.
    for host in ["[::1]", "127.0.0.1:8000", "localhost", "127.4.5.6", "localhost.", "shop.LocalHost"] {
        let url = format!("http://{host}/");
        for script in [true, false] {
            let j = CookieJar::new();
            write(&j, script, "debug=on; Path=/; Secure", &url);
            assert_eq!(sent(&j, &url), "debug=on", "{url}");
            assert_eq!(j.get_js_visible_cookies(&u(&url)), "debug=on", "{url}");
        }
    }
}

#[test]
fn insecure_origin_leaves_secure_cookies_alone() {
    let https = "https://bank.example/";
    let http = "http://bank.example/";
    let j = jar(https, &["pin=77; Path=/; Secure"]);
    for script in [true, false] {
        for line in ["extra=1; Path=/; Secure", "pin=; Path=/; Max-Age=0", "pin=00; Path=/"] {
            write(&j, script, line, http);
            assert_eq!(sent(&j, https), "pin=77", "{line}");
        }
    }
    // Домены сопоставимы в обе стороны, соседние — нет.
    let j = jar("https://my.bank.example/", &["pin=77; Path=/; Secure"]);
    for (host, count) in [("bank.example", 1), ("old.my.bank.example", 1), ("help.bank.example", 2)] {
        j.set_cookie("pin=00; Path=/", &u(&format!("http://{host}/")));
        assert_eq!(j.get_all_cookies().len(), count, "{host}");
    }
}

#[test]
fn only_paths_under_a_secure_cookie_are_protected() {
    let j = jar("https://bank.example/", &["pin=77; Path=/pay; Secure"]);
    let http = u("http://bank.example/pay/card/1");
    j.set_cookie("pin=1; Path=/pay/card", &http);
    j.set_cookie("pin=1; Path=/pay", &http);
    assert_eq!(j.get_all_cookies().len(), 1);
    // Выше и рядом — можно.
    j.set_cookie("pin=2; Path=/payments", &http);
    j.set_cookie("pin=3; Path=/", &http);
    assert_eq!(j.get_all_cookies().len(), 3);
    assert_eq!(sent(&j, "https://bank.example/pay"), "pin=77; pin=3");
}

#[test]
fn same_site_limits_cross_site_requests() {
    let url = "https://feed.press.example/items";
    let j = jar(
        url,
        &[
            "wide=w; Domain=press.example; SameSite=None; Secure",
            "own=o; Domain=press.example; SameSite=Strict; Secure",
            "link=l; Domain=press.example; SameSite=Lax; Secure",
        ],
    );
    let get = |context| j.get_cookie_header_in_context(&u(url), context);
    assert_eq!(get(SameSiteContext::CrossSite), "wide=w");
    assert_eq!(get(SameSiteContext::CrossSiteTopLevelSafe), "wide=w; link=l");
    assert_eq!(get(SameSiteContext::SameSite), "wide=w; own=o; link=l");
    // `None` без `Secure` отвергается, в том числе с loopback.
    let j = jar(url, &["good=1; Secure; SameSite=None", "bad=1; SameSite=None"]);
    assert_eq!(j.get_cookie_header_in_context(&u(url), SameSiteContext::CrossSite), "good=1");
    assert!(jar("http://localhost/", &["bad=1; SameSite=None"]).get_all_cookies().is_empty());
}

#[test]
fn host_prefix_needs_an_explicit_root_path() {
    let accepted = ["Path=/; Secure", "Secure; PATH =/ ", "Path=/pay; Secure; Path=/", "Domain=; Path=/; Secure"];
    let refused = ["Secure", "Path=/pay; Secure", "Path=; Secure", "Secure; Path=pay", "Path=/; Secure; Path=/pay", "Path=/"];
    for script in [true, false] {
        for path in ["/pay/card", "/", "/help"] {
            let url = format!("https://bank.example{path}");
            for prefix in ["__HOST-", "__Host-", "__hoST-"] {
                for (attributes, count) in accepted.iter().map(|a| (a, 1)).chain(refused.iter().map(|a| (a, 0))) {
                    let j = CookieJar::new();
                    write(&j, script, &format!("{prefix}pin=77; {attributes}"), &url);
                    assert_eq!(j.get_all_cookies().len(), count, "{url} {prefix} {attributes}");
                }
            }
            // Прочим именам явный путь не нужен.
            for name in ["__Secure-pin", "pin"] {
                let j = CookieJar::new();
                write(&j, script, &format!("{name}=77; Secure"), &url);
                assert_eq!(j.get_all_cookies()[0].path, default_cookie_path(path), "{url} {name}");
            }
        }
    }
}

#[test]
fn rejected_host_prefix_line_changes_nothing() {
    let url = "https://bank.example/help";
    for script in [true, false] {
        let j = jar(url, &["__Host-pin=77; Path=/; Secure"]);
        for line in [
            "__Host-pin=77; Secure; Expires=Tue, 05 Nov 2013 10:20:30 GMT",
            "__Host-pin=00; Secure",
            "__Host-pin=77; Secure; Max-Age=-1",
        ] {
            write(&j, script, line, url);
            assert_eq!(sent(&j, url), "__Host-pin=77", "{line}");
        }
        write(&j, script, "__Host-pin=77; Path=/; Secure; Max-Age=-1", url);
        assert_eq!(sent(&j, url), "");
    }
}

#[test]
fn host_prefix_never_gets_a_wider_scope() {
    let my = "https://my.bank.example/";
    let j = CookieJar::new();
    for (script, line) in [
        (true, "__Host-u=1; Domain=bank.example; Path=/; Secure"),
        (false, "__Host-v=1; Path=/pay; Secure"),
        (false, "__Host-w=1; Domain=bank.example; Path=/; Secure"),
        (false, "__Host-x=1; Path=/"),
    ] {
        write(&j, script, line, my);
    }
    j.import_cookies_with_scope([(CookieInfo { secure: true, ..info("__Host-y", "1", "bank.example") }, false)]);
    assert!(j.get_all_cookies().is_empty());
    write(&j, true, "__Host-js=2; Path=/; Secure", my);
    write(&j, false, "__HOST-srv=3; Path=/; Secure", my);
    assert_eq!(sent(&j, "https://bank.example/"), "");
    assert_eq!(sent(&j, "https://old.my.bank.example/"), "");
    assert_eq!(sent(&j, my), "__Host-js=2; __HOST-srv=3");
}

#[test]
fn secure_prefix_needs_secure() {
    let url = "https://bank.example/";
    let j = CookieJar::new();
    j.import_cookies_with_scope([(info("__Secure-key", "k", "bank.example"), true)]);
    j.set_cookie_from_js("__Secure-key=k", &u(url));
    j.set_cookie("__Secure-key=k", &u(url));
    assert!(j.get_all_cookies().is_empty());
    j.set_cookie("__Secure-key=k2; Secure", &u(url));
    assert_eq!(sent(&j, url), "__Secure-key=k2");
}

// ---- Скрипт и HttpOnly ------------------------------------------------------

#[test]
fn script_cannot_replace_or_see_http_only() {
    let url = "https://shop.example/";
    let j = jar(url, &["lang=fi; Path=/", "auth=t0p; HttpOnly; Path=/"]);
    for line in ["auth=t0p; Path=/; Max-Age=-1", "auth=mine", "auth=; Max-Age=0"] {
        j.set_cookie_from_js(line, &u(url));
        assert_eq!(sent(&j, url), "lang=fi; auth=t0p", "{line}");
    }
    j.set_cookie_from_js("lang=sv", &u(url));
    assert_eq!(j.get_js_visible_cookies(&u(url)), "lang=sv");
    // Сервер свою cookie меняет.
    j.set_cookie("auth=; Path=/; Max-Age=0", &u(url));
    assert_eq!(sent(&j, url), "lang=sv");
}

// ---- Импорт и удаление ------------------------------------------------------

#[test]
fn import_makes_domain_cookies() {
    let j = imported(vec![
        info("cart", "c3", ".shop.example"),
        CookieInfo { http_only: true, ..info("auth", "t0p", "shop.example") },
    ]);
    assert_eq!(sent(&j, "https://press.example/"), "");
    assert_eq!(sent(&j, "https://shop.example/"), "cart=c3; auth=t0p");
    let page = "https://m.shop.example/item/5";
    assert_eq!(sent(&j, page), "cart=c3; auth=t0p");
    assert_eq!(j.get_js_visible_cookies(&u(page)), "cart=c3");
}

#[test]
fn import_keeps_same_site_and_expiry() {
    let import = |same_site: &str, expires| {
        let cookie = CookieInfo { secure: true, http_only: true, same_site: same_site.into(), expires, ..info("cart", "c3", "shop.example") };
        let all = imported(vec![cookie]).get_all_cookies();
        assert_eq!(all.len(), 1);
        (all[0].same_site.clone(), all[0].expires)
    };
    let soon = Moment::now().seconds() + 7200;
    assert_eq!(import("Strict", Some(soon)), ("Strict".into(), Some(soon)));
    assert_eq!(import("", Some(-45)), ("Lax".into(), None));
    assert_eq!(import("", None), ("Lax".into(), None));
    // Предел в 400 дней — только для строк: здесь 100 лет.
    let far = soon + 100 * 365 * 86_400;
    assert_eq!(import("None", Some(far)), ("None".into(), Some(far)));
}

#[test]
fn import_same_site_values() {
    let import = |same_site: &str, secure: bool| {
        let j = imported(vec![CookieInfo { same_site: same_site.into(), secure, ..info("cart", "c3", "shop.example") }]);
        j.get_all_cookie_details().first().map(|d| (d.info.same_site.clone(), d.same_site_unspecified))
    };
    let some = |same_site: &str, unspecified| Some((same_site.to_string(), unspecified));
    assert_eq!(import("", false), some("Lax", true));
    assert_eq!(import("Lax", false), some("Lax", false));
    assert_eq!(import("no_restriction", false), some("Lax", false));
    assert_eq!(import("None", true), some("None", false));
    // Пробелы по краям значения не меняют.
    assert_eq!(import(" Strict ", false), some("Strict", false));
    assert_eq!(import("\tnone\n", true), some("None", false));
    assert_eq!(import("  ", false), some("Lax", true));
    // `None` без `Secure` негодна в любом написании.
    for none in ["None", "nONE", " None "] {
        assert_eq!(import(none, false), None, "{none:?}");
    }
}

#[test]
fn import_empty_path_is_the_root() {
    let j = imported(vec![CookieInfo { path: String::new(), ..info("cart", "c3", "shop.example") }, info("cart", "c4", "shop.example")]);
    let all = j.get_all_cookies();
    assert_eq!((all.len(), all[0].path.as_str(), all[0].value.as_str()), (1, "/", "c4"));
}

#[test]
fn import_and_response_share_one_cookie() {
    let page = "https://m.shop.example/";
    let j = imported(vec![info("cart", "c3", ".shop.example")]);
    j.set_cookie("cart=c4; Path=/; Domain=shop.example", &u(page));
    assert_eq!(j.get_all_cookies().len(), 1);
    assert_eq!(sent(&j, page), "cart=c4");
    // Написание домена не различает записи, в одной пачке или в разных.
    j.import_cookies(vec![info("cart", "c5", ".Shop.Example"), info("cart", "c6", " ..SHOP.example ")]);
    let all = j.get_all_cookies();
    assert_eq!((all.len(), all[0].domain.as_str(), all[0].value.as_str()), (1, "shop.example", "c6"));
    // Без домена записи нет.
    assert!(imported(vec![info("cart", "c3", " . "), info("cart", "c3", "")]).get_all_cookies().is_empty());
}

#[test]
fn expired_import_deletes() {
    let at = |domain: &str, path: &str, expires| CookieInfo { path: path.into(), expires, ..info("cart", "c3", domain) };
    let past = Moment::now().seconds() - 40;
    for (stored, removed, expires) in [
        ("shop.example", "shop.example", past),
        ("shop.example", ".SHOP.example", 0),
        (".shop.example", "shop.example", 0),
        ("SHOP.Example", "Shop.eXample", 0),
    ] {
        let j = imported(vec![at(stored, "/item", None)]);
        // Другой путь — другая cookie.
        j.import_cookies(vec![at(removed, "/", Some(expires))]);
        assert_eq!(j.get_all_cookies().len(), 1, "{stored} {removed}");
        j.import_cookies(vec![at(removed, "/item", Some(expires))]);
        assert!(j.get_all_cookies().is_empty(), "{stored} {removed}");
    }
}

#[test]
fn delete_is_exact_about_domain_and_path() {
    let item = || imported(vec![CookieInfo { path: "/item".into(), ..info("cart", "c3", "Shop.Example") }]);
    for (name, domain, path) in [
        ("cart", "m.shop.example", None),
        ("cart", "example", None),
        ("Cart", "shop.example", None),
        ("cart", "shop.example", Some("/")),
    ] {
        let j = item();
        j.delete_cookies_filtered(name, domain, path);
        assert_eq!(j.get_all_cookies().len(), 1, "{name} {domain} {path:?}");
    }
    for (domain, path) in [("", None), ("shop.example", None), ("SHOP.example", Some("/item")), (".shop.example", Some("/item"))] {
        let j = item();
        j.delete_cookies_filtered("cart", domain, path);
        assert!(j.get_all_cookies().is_empty(), "{domain} {path:?}");
    }
    // Во всех разделах, с `HttpOnly` и `Secure`.
    let url = "https://widget.example/";
    let key = CookiePartitionKey::new("https://press.example", true);
    let j = jar(url, &["w=1; HttpOnly; Secure"]);
    j.set_cookie_partitioned("w=2; Secure; Partitioned", &u(url), Some(&key));
    j.delete_cookies_filtered("w", "widget.example", None);
    assert!(j.get_all_cookies().is_empty());
}

#[test]
fn imported_public_suffix_cookie_stays_on_its_host() {
    let session = Session::new();
    for (written, host) in [(".co.nz", "co.nz"), ("info", "info"), (".netlify.app", "netlify.app"), ("netlify.app", "netlify.app")] {
        let j = imported(vec![CookieInfo { secure: true, ..info("site", "s8", written) }]);
        session.save(&j);
        let (loaded, n) = session.load();
        assert_eq!(n, 1);
        for j in [j, loaded] {
            assert_eq!(j.get_all_cookies()[0].domain, host);
            assert_eq!(sent(&j, &format!("https://blue.{host}/")), "", "{written}");
            assert_eq!(sent(&j, &format!("https://{host}/")), "site=s8", "{written}");
        }
    }
}

#[test]
fn imported_host_prefix_on_a_public_suffix() {
    let session = Session::new();
    for (domain, path, secure, accepted) in [
        ("netlify.app", "/", false, false),
        ("netlify.app", "/deploy", true, false),
        (".netlify.app", "/", true, false),
        ("netlify.app", "/", true, true),
    ] {
        let cookie = CookieInfo { secure, path: path.into(), ..info("__Host-site", "s8", domain) };
        session.save(&imported(vec![cookie]));
        let (loaded, n) = session.load();
        assert_eq!(n, usize::from(accepted), "{domain} {path} {secure}");
        assert_eq!(sent(&loaded, "https://blue.netlify.app/deploy"), "");
        let want = if accepted { "__Host-site=s8" } else { "" };
        assert_eq!(sent(&loaded, "https://netlify.app/deploy"), want, "{domain} {path} {secure}");
    }
}

#[test]
fn imported_partitioned_cookie_needs_secure() {
    let details = |name: &str, secure: bool, key: &CookiePartitionKey| {
        let mut d = CookieDetails::new(CookieInfo { secure, ..info(name, "1", "widget.example") }, true);
        d.partition_key = Some(key.clone());
        d
    };
    let key = CookiePartitionKey::new("https://press.example", false);
    let j = CookieJar::new();
    j.import_cookie_details([details("open", false, &key), details("closed", true, &key)]);
    let all = j.get_all_cookie_details();
    assert_eq!((all.len(), all[0].info.name.as_str(), all[0].partition_key.as_ref()), (1, "closed", Some(&key)));
    // Раздел с nonce берёт и незащищённые.
    let nonced = CookiePartitionKey::with_nonce("https://press.example", PartitionNonce::new());
    j.import_cookie_details([details("open", false, &nonced)]);
    assert_eq!(j.get_all_cookies().len(), 2);
}

// ---- Файл -------------------------------------------------------------------

#[test]
fn saved_cookies_come_back() {
    let url = "https://shop.example/";
    let session = Session::new();
    session.save(&jar(url, &["auth=t0p; HttpOnly; Secure", "cart=c3; Path=/; Domain=shop.example"]));
    let (loaded, n) = session.load();
    assert_eq!(n, 2);
    assert_eq!(sent(&loaded, url), "auth=t0p; cart=c3");
    assert_eq!(sent(&loaded, "https://m.shop.example/"), "cart=c3");
}

#[test]
fn file_format_is_stable() {
    let key = CookiePartitionKey::new("https://press.example", true);
    let j = jar("https://m.shop.example:8443/item/5", &["cart=c3; Secure; HttpOnly; SameSite=Strict; Priority=High"]);
    let line = "ad=7; Domain=shop.example; Path=/; Secure; Partitioned; Max-Age=100";
    j.set_cookie_partitioned(line, &u("https://m.shop.example/"), Some(&key));
    let session = Session::new();
    let mut json = session.save(&j);
    let fields: BTreeMap<String, Value> = serde_json::from_value(json[0].take()).unwrap();
    let (created, accessed) = (fields["creationUs"].as_u64().unwrap(), fields["lastAccessUs"].as_u64().unwrap());
    assert_eq!(created, accessed);
    assert!(now_us() - created < 60_000_000);
    let want = json!({
        "name": "cart", "value": "c3", "domain": "m.shop.example", "path": "/item", "secure": true, "httpOnly": true,
        "sameSite": "Strict", "expires": null, "hostOnly": true, "creationUs": created, "lastAccessUs": accessed,
        "sourceScheme": "Secure", "sourcePort": 8443, "priority": "High",
    });
    assert_eq!(json!(fields), want);
    assert_eq!(json[1]["sameSite"], "Lax");
    assert_eq!(json[1]["sameSiteUnspecified"], true);
    assert_eq!(json[1]["hostOnly"], false);
    assert_eq!(json[1]["partitionKey"], json!({"topLevelSite": "https://press.example", "hasCrossSiteAncestor": true}));
    assert!((json[1]["expires"].as_i64().unwrap() - Moment::now().seconds() - 100).abs() <= 5);
}

#[test]
fn host_only_scope_survives_transfer() {
    let url = "https://my.bank.example/pay";
    let j = jar(url, &["desk=12; Path=/", "__Host-pin=77; Path=/; Secure"]);
    let copied = CookieJar::new();
    copied.import_cookies_with_scope(j.get_all_cookie_details().into_iter().map(|d| (d.info, d.host_only)));
    let session = Session::new();
    session.save(&j);
    let (loaded, n) = session.load();
    assert_eq!(n, 2);
    assert_eq!(sent(&loaded, url), "desk=12; __Host-pin=77");
    assert_eq!(sent(&copied, url).len(), sent(&loaded, url).len());
    for j in [copied, loaded] {
        assert_eq!(sent(&j, "https://old.my.bank.example/pay"), "");
    }
}

#[test]
fn foreign_file_without_optional_fields_is_read() {
    let session = Session::new();
    session.write(&json!([
        {"path": "/", "domain": "shop.example", "name": "zone", "value": "eu-3", "httpOnly": true, "secure": true,
         "hostOnly": null, "partitionKey": null, "sourcePort": 5_000_000_000_i64, "comment": {"by": "export"}},
        {"path": "/", "domain": "shop.example", "name": "unit", "value": "kg", "httpOnly": false, "secure": false},
    ]));
    let (loaded, n) = session.load();
    assert_eq!(n, 2);
    let page = "https://m.shop.example/item/5";
    assert_eq!(sent(&loaded, page), "zone=eu-3; unit=kg");
    assert_eq!(loaded.get_js_visible_cookies(&u(page)), "unit=kg");
    let ports: BTreeMap<_, _> = loaded.get_all_cookie_details().into_iter().map(|d| (d.info.name, d.source.port)).collect();
    assert_eq!(ports, BTreeMap::from([("unit".to_string(), -1), ("zone".to_string(), -2)]));
}

#[test]
fn unreadable_file_changes_nothing() {
    let url = "https://shop.example/";
    let session = Session::new();
    let (jar, n) = session.load();
    assert_eq!(n, 0);
    jar.set_cookie("cart=c3", &u(url));
    for content in [json!({}), json!("[]"), Value::Null] {
        session.write(&content);
        let err = jar.load_from_file(&session.path).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData, "{content}");
        assert_eq!(sent(&jar, url), "cart=c3");
    }
    // Чтение каталога как файла — своя ошибка системы.
    let dir = session.path.parent().unwrap();
    assert_ne!(jar.load_from_file(dir).unwrap_err().kind(), std::io::ErrorKind::InvalidData);
}

#[test]
fn record_without_required_fields_changes_nothing() {
    let url = "https://shop.example/";
    let session = Session::new();
    let jar = jar(url, &["cart=c3"]);
    session.write(&json!([{"name": "unit"}]));
    assert_eq!(jar.load_records(&session.path).unwrap(), (1, 1));
    assert_eq!(sent(&jar, url), "cart=c3");
}

/// Файл до поля `hostOnly`: область достоверна у префикса `__Host-` и домена с точкой; прочие читаются
/// доменными, и `Set-Cookie` без `Domain` встаёт рядом, а не вместо (ADR 154).
#[test]
fn old_file_without_the_scope_field_is_read() {
    let url = "https://shop.example/";
    let session = Session::new();
    let old = |name: &str, domain: &str| {
        json!({"name": name, "value": "old", "domain": domain, "path": "/", "secure": true, "httpOnly": false})
    };
    let pins = [old("__Host-pin", "shop.example"), old("__host-http-pin", "shop.example"), old("__Host-bad", ".shop.example")];
    session.write(&json!([pins[0], pins[1], pins[2], old("dot", ".shop.example"), old("bare", "shop.example")]));
    let jar = CookieJar::new();
    // `__Host-Http-` требует `HttpOnly`, `__Host-` не бывает доменной.
    assert_eq!(jar.load_records(&session.path).unwrap(), (5, 2));
    let scopes: BTreeMap<_, _> = jar.get_all_cookie_details().into_iter().map(|d| (d.info.name.clone(), d.domain())).collect();
    let want = [("__Host-pin", "shop.example"), ("bare", ".shop.example"), ("dot", ".shop.example")];
    assert_eq!(scopes, want.map(|(name, domain)| (name.to_string(), domain.to_string())).into());
    jar.set_cookie("__Host-pin=new; Secure; Path=/", &u(url));
    jar.set_cookie("bare=new; Secure", &u(url));
    assert_eq!(sent(&jar, url), "dot=old; bare=old; __Host-pin=new; bare=new");
}

/// Записи, которых не могло дать само хранилище, пропускаются; остальные читаются.
#[test]
fn unfit_file_records_are_skipped() {
    let url = "https://shop.example/";
    let session = Session::new();
    let good = json!({"name": "unit", "value": "kg", "domain": "shop.example", "path": "/", "secure": false, "httpOnly": false});
    for (field, value) in [
        ("secure", json!("yes")),
        ("priority", json!("Highest")),
        ("creationUs", json!(-1)),
        ("value", json!("x; admin=1")),
        ("value", json!("x\r\nx-evil: 1")),
        ("value", json!(" x")),
        ("value", json!("a\u{7f}")),
        ("name", json!("a=b")),
        ("name", json!("a;b")),
        ("name", json!("a ")),
        ("name", json!("a\u{1}")),
        ("domain", json!("shop.example/x")),
        ("domain", json!("shop.example:80")),
        ("domain", json!("sh op.example")),
        ("path", json!("item")),
        ("path", json!("/\n")),
    ] {
        let mut bad = good.clone();
        bad["name"] = json!("size");
        bad[field] = value;
        session.write(&json!([bad, good, 7]));
        let j = CookieJar::new();
        assert_eq!(j.load_records(&session.path).unwrap(), (3, 2), "{bad}");
        let names: Vec<_> = j.get_all_cookies().into_iter().map(|c| c.name).collect();
        assert_eq!(names, ["unit"], "{bad}");
    }
    // Пустая пара и безымянная с `=` не имеют однозначной записи в заголовке.
    for value in ["", "a=b"] {
        let mut bad = good.clone();
        (bad["name"], bad["value"]) = (json!(""), json!(value));
        session.write(&json!([bad]));
        assert!(session.load().0.get_all_cookies().is_empty(), "{bad}");
    }
    // Предел длины действует при установке, но не при загрузке (`IsCanonicalForFromStorage`).
    let mut long = good.clone();
    long["value"] = json!("v".repeat(4097));
    session.write(&json!([long]));
    assert_eq!(sent(&session.load().0, url).len(), "unit=".len() + 4097);
    // Всё, что хранилище приняло само, возвращается: путь по умолчанию бывает длинным и с `;`.
    let deep = format!("https://shop.example/a;b/{}/x", "p".repeat(1100));
    session.save(&jar(&deep, &["only value", "tail=\"q\"", &format!("n={}", "v".repeat(4095))]));
    assert_eq!(session.load().0.get_all_cookies().len(), 3);
    assert_eq!(sent(&session.load().0, url), "");
}

#[test]
fn failed_save_leaves_no_trace() {
    let dir = tempfile::tempdir().unwrap();
    let occupied = dir.path().join("occupied");
    std::fs::write(&occupied, "x").unwrap();
    let j = jar("https://shop.example/", &["cart=c3"]);
    assert!(j.save_to_file(&occupied.join("deep/jar.json")).is_err());
    assert_eq!(std::fs::read(&occupied).unwrap(), b"x");
    // На месте файла — каталог: переименование не удаётся, временный файл убран.
    let target = dir.path().join("target");
    std::fs::create_dir_all(target.join("inner")).unwrap();
    assert!(j.save_to_file(&target).is_err());
    let mut left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
    left.sort();
    assert_eq!(left, ["occupied", "target"]);
}

#[cfg(unix)]
#[test]
fn session_files_are_private() {
    use std::{fs::Permissions, os::unix::fs::PermissionsExt, path::Path};
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let dir = tempfile::tempdir().unwrap();
    let j = jar("https://shop.example/", &["cart=c3"]);
    // Права существующего каталога не меняются, файла — ужимаются.
    let shared = dir.path().join("shared");
    std::fs::create_dir(&shared).unwrap();
    std::fs::set_permissions(&shared, Permissions::from_mode(0o755)).unwrap();
    let file = shared.join("jar.json");
    std::fs::write(&file, "null").unwrap();
    std::fs::set_permissions(&file, Permissions::from_mode(0o666)).unwrap();
    j.save_to_file(&file).unwrap();
    assert_eq!((mode(&shared), mode(&file)), (0o755, 0o600));
    // Новые каталоги, сколько бы их ни было, — только для владельца.
    let outer = shared.join("one");
    let inner = outer.join("two");
    j.save_to_file(&inner.join("jar.json")).unwrap();
    assert_eq!((mode(&outer), mode(&inner), mode(&inner.join("jar.json"))), (0o700, 0o700, 0o600));
}

// ---- Порядок и устойчивость -------------------------------------------------

#[test]
fn longer_paths_then_older_cookies_come_first() {
    let url = "https://docs.example/ru/api/fs";
    let j = jar(url, &["one=1; Path=/ru", "two=2; Path=/", "three=3; Path=/ru/api", "four=4; Path=/ru", "five=5; Path=/"]);
    let want = "three=3; one=1; four=4; two=2; five=5";
    assert_eq!(j.get_js_visible_cookies(&u(url)), want);
    assert_eq!(sent(&j, url), want);
}

#[test]
fn rewriting_the_same_value_keeps_the_place() {
    let url = "https://docs.example/";
    let j = jar(url, &["font=serif", "size=12", "font=serif; Max-Age=500; Secure"]);
    assert_eq!(sent(&j, url), "font=serif; size=12");
    j.set_cookie("font=mono", &u(url));
    assert_eq!(sent(&j, url), "size=12; font=mono");
    // Импорт — так же.
    j.import_cookies_with_scope([(info("size", "12", "docs.example"), true)]);
    assert_eq!(sent(&j, url), "size=12; font=mono");
}

#[test]
fn order_survives_the_file() {
    let url = "https://docs.example/";
    let session = Session::new();
    session.save(&jar(url, &["size=12; Max-Age=500", "zoom=2; Max-Age=500", "font=mono; Max-Age=500"]));
    let (loaded, n) = session.load();
    assert_eq!(n, 3);
    loaded.set_cookie("align=left", &u(url));
    assert_eq!(sent(&loaded, url), "size=12; zoom=2; font=mono; align=left");
}

/// Запись файла с временем создания.
fn stamped(name: &str, domain: &str, created: u64) -> Value {
    json!({"name": name, "value": "1", "domain": domain, "path": "/", "secure": true, "httpOnly": false,
        "hostOnly": !domain.starts_with('.'), "creationUs": created})
}

/// Равные путь и время: порядок строк базы Chrome (`host_key`, раздел, имя), а не порядок файла
/// (`SQLitePersistentCookieStore`, `cookies_unique_index`); более ранняя — всё равно впереди.
#[test]
fn equal_times_from_the_file_follow_the_order_of_the_chrome_table() {
    let session = Session::new();
    let at = now_us() - 1_000_000;
    let in_partition = |mut record: Value| {
        record["partitionKey"] = json!({"topLevelSite": "https://top.example", "hasCrossSiteAncestor": true});
        record
    };
    session.write(&json!([
        in_partition(stamped("a", "docs.example", at)),
        stamped("m", "docs.example", at),
        stamped("k", "docs.example", at),
        stamped("z", ".docs.example", at),
        stamped("first", "docs.example", at - 1),
    ]));
    let (j, _) = session.load();
    let key = CookiePartitionKey::new("https://top.example", true);
    let header = |j: &CookieJar| j.get_cookie_header_partitioned(&u("https://docs.example/"), SameSiteContext::SameSite, Some(&key));
    assert_eq!(header(&j), "first=1; z=1; k=1; m=1; a=1");
    // Файл порядка не меняет.
    session.save(&j);
    assert_eq!(header(&session.load().0), "first=1; z=1; k=1; m=1; a=1");
}

/// Перезапись с тем же значением сохраняет время создания, но ставит cookie после равных ей
/// (`CookieMonster::InternalInsertCookie` — вставка в конец диапазона `multimap`), а остальные не
/// переставляет.
#[test]
fn rewritten_cookie_goes_after_its_equals() {
    let url = "https://docs.example/";
    let session = Session::new();
    let at = now_us() - 1_000_000;
    session.write(&json!(["a", "b", "c", "d"].map(|name| stamped(name, "docs.example", at))));
    let (j, _) = session.load();
    j.set_cookie("a=1; Secure", &u(url));
    assert_eq!(sent(&j, url), "b=1; c=1; d=1; a=1");
}

/// Чистка группы выбирает жертв по времени доступа, но оставшихся не переставляет.
#[test]
fn purge_keeps_the_order_of_equals() {
    let url = "https://docs.example/";
    let session = Session::new();
    let at = now_us() - 10_000_000;
    // Имена по порядку, доступ — навстречу.
    let records: Vec<Value> = (0..DOMAIN_MAX_COOKIES as u64)
        .map(|i| {
            let mut record = stamped(&format!("n{i:03}"), "docs.example", at);
            record["lastAccessUs"] = json!(at + 1000 - i);
            record
        })
        .collect();
    session.write(&json!(records));
    let (j, _) = session.load();
    j.set_cookie("new=1; Secure", &u(url));
    let names: Vec<String> = j.get_all_cookies().into_iter().map(|c| c.name).collect();
    let kept = DOMAIN_MAX_COOKIES - DOMAIN_PURGE_COOKIES;
    let want: Vec<String> = (0..kept - 1).map(|i| format!("n{i:03}")).chain(["new".to_string()]).collect();
    assert_eq!(names, want);
}

/// Все cookies: сначала неразделённые, группы по имени, разделы — в порядке ключа Chrome (порт схемы
/// раньше имени хоста).
#[test]
fn all_cookies_of_equal_age_are_listed_by_group_and_partition() {
    let session = Session::new();
    let at = now_us() - 1_000_000;
    let within = |name: &str, site: &str, ancestor: bool| {
        let mut record = stamped(name, "docs.example", at);
        record["partitionKey"] = json!({"topLevelSite": site, "hasCrossSiteAncestor": ancestor});
        record
    };
    session.write(&json!([
        within("p4", "https://b.example", false),
        within("p3", "https://a.example", true),
        within("p2", "https://a.example", false),
        within("p1", "http://z.example", true),
        stamped("u2", "b.example", at),
        stamped("u1", "www.a.example", at),
    ]));
    let names: Vec<String> = session.load().0.get_all_cookies().into_iter().map(|c| c.name).collect();
    assert_eq!(names, ["u1", "u2", "p1", "p2", "p3", "p4"]);
}

/// Две записи одной cookie: остаётся созданная позже, где бы в файле она ни стояла; истёкшая не
/// воскрешает более раннюю (`CookieMonster::TrimDuplicateCookiesForKey`).
#[test]
fn latest_of_duplicate_records_wins() {
    let url = "https://docs.example/";
    let session = Session::new();
    let at = now_us() - 1_000_000;
    let mut early = stamped("a", "docs.example", at);
    let mut late = stamped("a", "docs.example", at + 5);
    (early["value"], late["value"]) = (json!("early"), json!("late"));
    let mut expired = late.clone();
    expired["expires"] = json!(1);
    for (records, want) in [
        ([&early, &late], "a=late"),
        ([&late, &early], "a=late"),
        ([&early, &expired], ""),
        ([&expired, &early], ""),
    ] {
        session.write(&json!(records));
        assert_eq!(sent(&session.load().0, url), want, "{records:?}");
    }
}

/// Хранилище Chrome хранит время загруженной cookie как есть, а новой даёт текущее, поэтому cookie из
/// будущего остаётся последней при равной длине пути (`CookieMonster::CookieSorter`).
#[test]
fn new_cookies_precede_loaded_ones_from_the_future() {
    let url = "https://docs.example/";
    let session = Session::new();
    // Предельное время тоже не ломает счёт.
    for created in [now_us() + 3_600_000_000, u64::MAX - 1] {
        session.write(&json!([{"name": "zoom", "value": "2", "domain": "docs.example", "path": "/", "secure": false,
            "httpOnly": false, "hostOnly": true, "creationUs": created}]));
        let (j, _) = session.load();
        j.set_cookie("align=left", &u(url));
        assert_eq!(sent(&j, url), "align=left; zoom=2", "{created}");
        j.set_cookie("font=mono", &u(url));
        assert_eq!(j.get_all_cookies().len(), 3);
    }
}

/// Время создания новой cookie — текущее (`Time::Now()`), каким бы ни было время загруженных.
#[test]
fn loaded_cookie_from_the_future_does_not_move_new_ones() {
    let url = "https://docs.example/";
    let session = Session::new();
    for created in [now_us() + 3_600_000_000, u64::MAX - 1] {
        session.write(&json!([{"name": "zoom", "value": "2", "domain": "docs.example", "path": "/", "secure": false,
            "httpOnly": false, "hostOnly": true, "creationUs": created}]));
        let (j, _) = session.load();
        j.set_cookie("align=left", &u(url));
        let saved = session.save(&j);
        let new = saved.as_array().unwrap().iter().find(|c| c["name"] == "align").unwrap();
        assert!(new["creationUs"].as_u64().unwrap() <= now_us(), "{created}: {new}");
    }
}

#[test]
fn panic_in_another_thread_does_not_break_the_jar() {
    let url = "https://docs.example/";
    let j = jar(url, &["zoom=2"]);
    std::thread::scope(|s| {
        let panicked = s.spawn(|| {
            let _held = j.store();
            panic!("a panic under the lock is expected here");
        });
        assert!(panicked.join().is_err());
    });
    assert!(j.store.is_poisoned());
    j.set_cookie("font=mono", &u(url));
    assert_eq!(sent(&j, url), "zoom=2; font=mono");
}

// ---- Истёкшие ---------------------------------------------------------------

/// Хранилище на часах теста: истечение без ожидания.
struct Timeline {
    store: Store,
    start: u64,
}

impl Timeline {
    const URL: &str = "https://shop.example/";

    fn new() -> Self {
        Self { store: Store::default(), start: now_us() }
    }

    fn at(&self, second: u64) -> Moment {
        Moment(self.start + second * 1_000_000)
    }

    fn set(&mut self, second: u64, line: &str, writer: Writer, partition: Option<&CookiePartitionKey>) {
        let now = self.at(second);
        let cookie = cookie_from_line(line, &u(Self::URL), partition, writer, now, None).unwrap();
        self.store.set(cookie, writer, now);
    }

    fn read(&mut self, second: u64, partition: Option<&CookiePartitionKey>) -> String {
        let now = self.at(second);
        self.store.read(&u(Self::URL), Reader::Request(SameSiteContext::SameSite), partition, now)
    }
}

const SERVER: Writer = Writer { secure_origin: true, script: false };
const SCRIPT: Writer = Writer { secure_origin: true, script: true };
const INSECURE: Writer = Writer { secure_origin: false, script: false };

#[test]
fn expired_cookie_counts_until_it_is_swept() {
    // Чтение между истечением и записью вычищает её: запись застаёт пустое место.
    for swept in [false, true] {
        for (first, writer, second) in [
            ("auth=t0p; HttpOnly; Max-Age=5", SCRIPT, "auth=mine"),
            ("auth=t0p; Secure; Max-Age=5", INSECURE, "auth=mine"),
        ] {
            let mut t = Timeline::new();
            t.set(0, first, SERVER, None);
            assert_eq!(t.read(1, None), "auth=t0p");
            if swept {
                assert_eq!(t.read(10, None), "");
            }
            t.set(11, second, writer, None);
            assert_eq!(t.read(12, None), if swept { "auth=mine" } else { "" }, "{first}");
        }
    }
}

#[test]
fn expired_cookie_passes_its_age_until_it_is_swept() {
    let key = CookiePartitionKey::new("https://press.example", true);
    for (partition, tail) in [(None, ""), (Some(&key), "; Secure; Partitioned")] {
        for (swept, want) in [(false, "zoom=2; size=12"), (true, "size=12; zoom=2")] {
            let mut t = Timeline::new();
            t.set(0, &format!("zoom=2; Max-Age=5{tail}"), SERVER, partition);
            t.set(1, &format!("size=12{tail}"), SERVER, partition);
            if swept {
                assert_eq!(t.read(10, partition), "size=12");
            }
            t.set(11, &format!("zoom=2{tail}"), SERVER, partition);
            assert_eq!(t.read(12, partition), want);
        }
    }
}

/// Срок отсчитывается от мгновения записи, а не от начала её секунды.
#[test]
fn max_age_counts_from_the_moment_of_the_write() {
    for offset in [0, 999_999] {
        let mut t = Timeline::new();
        t.start = t.start / 1_000_000 * 1_000_000 + offset;
        t.set(0, "auth=t0p; Max-Age=1", SERVER, None);
        let read = |t: &mut Timeline, us: u64| {
            t.store.read(&u(Timeline::URL), Reader::Request(SameSiteContext::SameSite), None, Moment(t.start + us))
        };
        assert_eq!(read(&mut t, 999_999), "auth=t0p", "{offset}");
        assert_eq!(read(&mut t, 1_000_000), "", "{offset}");
    }
}

#[test]
fn listing_sweeps_expired_cookies() {
    let mut t = Timeline::new();
    t.set(0, "auth=t0p; HttpOnly; Max-Age=5", SERVER, None);
    let later = t.at(10);
    t.store.drop_expired(later);
    t.set(11, "auth=mine", SCRIPT, None);
    assert_eq!(t.read(12, None), "auth=mine");
}

#[test]
fn over_the_limit_expired_cookies_go_first() {
    let key = CookiePartitionKey::new("https://press.example", true);
    for (partition, tail) in [(None, ""), (Some(&key), "; Secure; Partitioned")] {
        let mut t = Timeline::new();
        for i in 0..100 {
            t.set(0, &format!("live{i}=1{tail}"), SERVER, partition);
        }
        for i in 0..80 {
            t.set(1, &format!("brief{i}=1; Max-Age=5{tail}"), SERVER, partition);
        }
        // 181-я: 80 истёкших уходят, живые — все на месте.
        t.set(10, &format!("last=1{tail}"), SERVER, partition);
        assert_eq!(t.store.live(t.at(10)).count(), 101);
        assert_eq!(t.store.live(t.at(0)).count(), 101);
    }
}

// ---- Времена ----------------------------------------------------------------

const DAY_US: u64 = 24 * 60 * 60 * 1_000_000;

#[test]
fn unspecified_same_site_loses_unsafe_requests_after_two_minutes() {
    let url = "https://feed.press.example/";
    let created = now_us() - 125_000_000;
    let cookie = |i: u64, name: &str, same_site: &str, unspecified: bool| {
        json!({"name": name, "value": "old", "domain": "feed.press.example", "path": "/", "secure": true, "httpOnly": false,
            "sameSite": same_site, "sameSiteUnspecified": unspecified, "hostOnly": true, "creationUs": created + i})
    };
    let session = Session::new();
    session.write(&json!([
        cookie(0, "wide", "None", false),
        cookie(1, "bare", "Lax", true),
        cookie(2, "own", "Strict", false),
        cookie(3, "plain", "Lax", true),
        cookie(4, "link", "Lax", false),
    ]));
    let (j, _) = session.load();
    let get = |context| j.get_cookie_header_in_context(&u(url), context);
    assert_eq!(get(SameSiteContext::CrossSiteTopLevelSafe), "wide=old; bare=old; plain=old; link=old");
    assert_eq!(get(SameSiteContext::CrossSiteTopLevelUnsafe), "wide=old");
    // То же значение окно не открывает, новое — открывает.
    j.set_cookie("plain=old", &u(url));
    assert_eq!(get(SameSiteContext::CrossSiteTopLevelUnsafe), "wide=old");
    j.set_cookie_from_js("plain=new", &u(url));
    assert_eq!(get(SameSiteContext::CrossSiteTopLevelUnsafe), "wide=old; plain=new");
    j.set_cookie("bare=new", &u(url));
    assert_eq!(get(SameSiteContext::CrossSiteTopLevelUnsafe), "wide=old; plain=new; bare=new");
}

/// Файл с одной cookie `cart=c3` на `shop.example/item`, давно не читанной; её времена.
fn long_unused(session: &Session) -> (u64, u64) {
    let (created, accessed) = (now_us() - 50 * DAY_US, now_us() - 20 * DAY_US);
    session.write(&json!([{"name": "cart", "value": "c3", "domain": "shop.example", "path": "/item", "secure": false,
        "httpOnly": false, "sameSite": "Lax", "hostOnly": true, "creationUs": created, "lastAccessUs": accessed}]));
    (created, accessed)
}

#[test]
fn access_time_is_kept_in_the_file() {
    let session = Session::new();
    let (created, accessed) = long_unused(&session);
    let json = session.save(&session.load().0);
    assert_eq!((&json[0]["creationUs"], &json[0]["lastAccessUs"]), (&json!(created), &json!(accessed)));
    for missing in [None, Some(Value::Null), Some(json!(0))] {
        let mut json = json.clone();
        let fields = json[0].as_object_mut().unwrap();
        match missing {
            Some(value) => fields.insert("lastAccessUs".into(), value),
            None => fields.remove("lastAccessUs"),
        };
        session.write(&json);
        assert_eq!(session.save(&session.load().0)[0]["lastAccessUs"], json!(created));
    }
}

#[test]
fn access_time_is_updated_once_a_minute() {
    let session = Session::new();
    let (_, accessed) = long_unused(&session);
    let (j, _) = session.load();
    let url = u("http://shop.example/item");
    // Просмотр и сохранение — не доступ.
    assert_eq!(j.get_all_cookies().len(), 1);
    assert_eq!(j.cookies_for_url(&url, None).len(), 1);
    assert_eq!(session.save(&j)[0]["lastAccessUs"], json!(accessed));
    assert_eq!(j.get_js_visible_cookies(&url), "cart=c3");
    let first = session.save(&j)[0]["lastAccessUs"].as_u64().unwrap();
    assert!(first - accessed >= 19 * DAY_US);
    assert_eq!(j.get_cookie_header(&url), "cart=c3");
    assert_eq!(session.save(&j)[0]["lastAccessUs"], json!(first));
}

#[test]
fn expired_cookies_are_neither_read_nor_saved() {
    let session = Session::new();
    let cookie = |name: &str, expires: i64| {
        json!({"name": name, "value": "1", "domain": "shop.example", "path": "/", "secure": false, "httpOnly": false,
            "expires": expires, "creationUs": 1})
    };
    session.write(&json!([cookie("gone", 1), cookie("fresh", Moment::now().seconds() + 100)]));
    let (j, n) = session.load();
    // Число записей файла, даже если не все пригодились.
    assert_eq!(n, 2);
    assert_eq!(sent(&j, "https://shop.example/"), "fresh=1");
    assert_eq!(session.save(&j).as_array().unwrap().len(), 1);
}

#[test]
fn details_carry_source_and_priority() {
    let j = jar("http://shop.example:8080/", &["cart=c3; Priority=High"]);
    let d = &j.get_all_cookie_details()[0];
    assert_eq!(d.source, CookieSource { scheme: CookieSourceScheme::NonSecure, port: 8080 });
    assert_eq!((d.source.scheme.as_str(), d.priority.as_str()), ("NonSecure", "High"));
    assert_eq!(CookiePriority::default().as_str(), "Medium");
}

#[test]
fn top_level_key_is_the_site_of_the_document() {
    let key = |url: &str| CookiePartitionKey::top_level(&u(url));
    assert_eq!(key("https://www.kiwi.co.nz:8443/fruit"), Some(CookiePartitionKey::new("https://kiwi.co.nz", false)));
    assert_eq!(key("http://localhost:3000/"), Some(CookiePartitionKey::new("http://localhost", false)));
    assert_eq!(key("data:text/html,x"), None);
}

#[test]
fn no_input_panics() {
    let j = CookieJar::new();
    for url in ["https://shop.example/", "http://info/", "foo://WWW.x/", "foo:///x", "data:,x", "", "http://.x.y/", "http://a.b../"] {
        for line in [
            "é=é; Path=é; Domain=é",
            "=",
            ";=;=",
            "a=1; Domain=.",
            "a=1; Domain=..",
            "a=1; Domain=[::1",
            "a; Expires=1:2:3 é 31 Dec 99999",
            "a=1; Max-Age=+",
        ] {
            for script in [false, true] {
                write(&j, script, line, url);
            }
        }
        let _ = (sent(&j, url), j.get_js_visible_cookies(&u(url)));
    }
}
