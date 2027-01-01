//! `cookieStore` на хранилище: чтение, запись и подписка скрипта.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use untra_url::Url;

use super::{
    CookieChange, CookieDetails, CookieInfo, CookieJar, CookiePartitionKey, CookiePriority, CookieSourceScheme,
    CookieSubscription, Moment, PartitionNonce, SameSiteContext, ScriptCookieWrite,
    store::{DOMAIN_MAX_COOKIES, DOMAIN_PURGE_COOKIES},
};

const PAGE: &str = "https://shop.example/cart/view";
const SAME: SameSiteContext = SameSiteContext::SameSite;

fn u(s: &str) -> Url {
    Url::parse(s)
}

fn write(name: &str, value: &str) -> ScriptCookieWrite {
    ScriptCookieWrite {
        name: name.into(),
        value: value.into(),
        domain: String::new(),
        path: "/".into(),
        expires: None,
        same_site: "Strict".into(),
        partitioned: false,
    }
}

/// События подписки строками «причина имя=значение» и ответы операций, в порядке прихода.
#[derive(Clone, Default)]
struct Seen(Arc<Mutex<Vec<String>>>);

impl Seen {
    fn push(&self, line: String) {
        self.0.lock().unwrap().push(line);
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }

    fn watch_in(
        &self,
        jar: &CookieJar,
        url: &str,
        context: SameSiteContext,
        key: Option<&CookiePartitionKey>,
    ) -> CookieSubscription {
        let seen = self.clone();
        let on_change = move |c: CookieChange| {
            seen.push(format!("{:?} {}={}", c.cause, c.cookie.info.name, c.cookie.info.value));
        };
        jar.subscribe(&u(url), context, key, Box::new(on_change))
    }

    fn watch(&self, jar: &CookieJar) -> CookieSubscription {
        self.watch_in(jar, PAGE, SAME, None)
    }
}

fn set_in(
    jar: &CookieJar,
    url: &str,
    context: SameSiteContext,
    key: Option<&CookiePartitionKey>,
    w: ScriptCookieWrite,
) -> bool {
    let (tx, rx) = std::sync::mpsc::channel();
    jar.write_from_script(&u(url), context, key, w, move |ok| tx.send(ok).unwrap());
    rx.recv().unwrap()
}

fn set(jar: &CookieJar, w: ScriptCookieWrite) -> bool {
    set_in(jar, PAGE, SAME, None, w)
}

fn list(jar: &CookieJar, url: &str, name: Option<&str>) -> Vec<CookieDetails> {
    let (tx, rx) = std::sync::mpsc::channel();
    jar.list_for_script(&u(url), SAME, None, name, move |cookies| tx.send(cookies).unwrap());
    rx.recv().unwrap()
}

fn names(cookies: &[CookieDetails]) -> Vec<&str> {
    cookies.iter().map(|c| c.info.name.as_str()).collect()
}

fn info(name: &str, value: &str) -> CookieInfo {
    CookieInfo {
        name: name.into(),
        value: value.into(),
        domain: "shop.example".into(),
        path: "/".into(),
        secure: true,
        http_only: false,
        same_site: "Lax".into(),
        expires: None,
    }
}

// ---- Чтение -------------------------------------------------------------------

#[test]
fn list_follows_document_cookie_without_http_only() {
    let jar = CookieJar::new();
    let page = u(PAGE);
    for line in ["root=1", "deep=2; Path=/cart", "hidden=3; HttpOnly", "other=4; Path=/pay", "root2=5"] {
        jar.set_cookie(line, &page);
    }
    // `root` и `root2` без `Path` — на каталоге запроса `/cart`.
    let cookies = list(&jar, PAGE, None);
    assert_eq!(names(&cookies), ["root", "deep", "root2"]);
    assert_eq!(jar.get_js_visible_cookies(&page), "root=1; deep=2; root2=5");
    assert_eq!(names(&list(&jar, PAGE, Some("root"))), ["root"], "имя сравнивается целиком");
    assert!(list(&jar, PAGE, Some("hidden")).is_empty());
    assert!(list(&jar, "https://other.example/", None).is_empty());
}

#[test]
fn nameless_cookie_is_found_by_the_empty_name() {
    let jar = CookieJar::new();
    assert!(set(&jar, write("", "alone")) && set(&jar, write("a", "1")));
    assert_eq!(names(&list(&jar, PAGE, Some(""))), [""]);
}

// ---- Запись -------------------------------------------------------------------

#[test]
fn written_cookie_has_the_fields_of_the_restricted_manager() {
    let jar = CookieJar::new();
    let expires = Moment::now().micros() + 90_000_123;
    let w = ScriptCookieWrite {
        domain: ".shop.example".into(),
        path: "/cart/".into(),
        expires: Some(expires),
        ..write("a", "1")
    };
    assert!(set(&jar, w));
    let cookies = list(&jar, PAGE, None);
    let c = &cookies[0];
    assert_eq!((c.domain().as_str(), c.info.path.as_str()), (".shop.example", "/cart/"));
    assert_eq!(c.info.expires.unwrap() * 1_000_000 + i64::from(c.expires_fraction_us), expires, "срок до микросекунды");
    assert!(c.info.secure && !c.info.http_only && !c.same_site_unspecified);
    assert_eq!((c.info.same_site.as_str(), c.priority), ("Strict", CookiePriority::Medium));
    assert_eq!((c.source.scheme, c.source.port), (CookieSourceScheme::Secure, 443));
}

/// Источник — происхождение документа: `Secure` его не приукрашивает, как у `Set-Cookie`.
#[test]
fn source_is_the_origin_of_the_document() {
    let jar = CookieJar::new();
    let url = "http://localhost/";
    assert!(set_in(&jar, url, SAME, None, write("a", "1")));
    let source = list(&jar, url, None)[0].source;
    assert_eq!((source.scheme, source.port), (CookieSourceScheme::NonSecure, 80));
}

#[test]
fn writes_unfit_for_a_sanitized_cookie_are_refused() {
    let long = "x".repeat(4097);
    let deep = format!("/{}/", "x".repeat(1024));
    let with = |edit: &dyn Fn(&mut ScriptCookieWrite)| {
        let mut w = write("a", "1");
        edit(&mut w);
        w
    };
    let refused = [
        write("a;", "1"),
        write("a=b", "1"),
        write(" a", "1"),
        write("a", "1 "),
        write("a", "1\u{1}"),
        write("", ""),
        write("", "a=b"),
        write("a", &long),
        write("__Http-a", "1"),
        write("__Host-Http-a", "1"),
        with(&|w| (w.name, w.domain) = ("__Host-a".into(), ".shop.example".into())),
        with(&|w| (w.name, w.path) = ("__Host-a".into(), "/cart/".into())),
        with(&|w| w.domain = ".example".into()),
        with(&|w| w.domain = ".other.example".into()),
        with(&|w| w.path = "cart/".into()),
        with(&|w| w.path = "/a;b/".into()),
        with(&|w| w.path.clone_from(&deep)),
    ];
    for w in refused {
        let jar = CookieJar::new();
        assert!(!set(&jar, w.clone()), "{w:?}");
        assert!(jar.get_all_cookies().is_empty(), "{w:?}");
    }
    for name in ["__Host-a", "__Secure-a", "a"] {
        assert!(set(&CookieJar::new(), write(name, "1")), "{name}");
    }
    // Непроверенному источнику `Secure` не поставить.
    assert!(!set_in(&CookieJar::new(), "http://shop.example/", SAME, None, write("a", "1")));
}

#[test]
fn path_is_encoded_and_defaults_to_the_directory_of_the_document() {
    let jar = CookieJar::new();
    assert!(set(&jar, ScriptCookieWrite { path: "/a b\tc/".into(), ..write("a", "1") }));
    assert!(set(&jar, ScriptCookieWrite { path: String::new(), ..write("b", "1") }));
    let all = jar.get_all_cookies();
    let path = |name: &str| all.iter().find(|c| c.name == name).unwrap().path.as_str();
    assert_eq!((path("a"), path("b")), ("/a%20b%09c/", "/cart"));
}

#[test]
fn expiry_is_capped_and_a_past_one_deletes() {
    let jar = CookieJar::new();
    let now = Moment::now().micros();
    assert!(set(&jar, ScriptCookieWrite { expires: Some(i64::MAX), ..write("a", "1") }));
    let left = list(&jar, PAGE, None)[0].info.expires.unwrap() - now / 1_000_000;
    assert!((400 * 86_400 - 1..=400 * 86_400 + 5).contains(&left), "{left}");
    for past in [i64::MIN, 0, now - 1] {
        assert!(set(&jar, write("a", "1")));
        assert!(set(&jar, ScriptCookieWrite { expires: Some(past), ..write("a", "") }), "удаление — успех");
        assert!(set(&jar, ScriptCookieWrite { expires: Some(past), ..write("a", "") }), "и когда удалять нечего");
        assert!(list(&jar, PAGE, None).is_empty());
    }
}

#[test]
fn script_write_does_not_touch_http_only() {
    let jar = CookieJar::new();
    jar.set_cookie("a=server; Path=/; HttpOnly", &u(PAGE));
    let seen = Seen::default();
    let _watch = seen.watch(&jar);
    assert!(!set(&jar, write("a", "script")));
    assert!(!set(&jar, ScriptCookieWrite { expires: Some(0), ..write("a", "") }));
    assert_eq!(jar.get_all_cookies()[0].value, "server");
    assert!(seen.take().is_empty());
}

#[test]
fn cross_site_document_writes_and_reads_only_same_site_none() {
    let jar = CookieJar::new();
    let key = CookiePartitionKey::new("https://top.example", true);
    let cross = |w| set_in(&jar, PAGE, SameSiteContext::CrossSite, Some(&key), w);
    assert!(!cross(write("strict", "1")));
    assert!(cross(ScriptCookieWrite { same_site: "None".into(), ..write("none", "1") }));
    assert!(cross(ScriptCookieWrite { same_site: "None".into(), partitioned: true, ..write("own", "1") }));
    let all = jar.get_all_cookie_details();
    let partition = |name: &str| all.iter().find(|c| c.info.name == name).unwrap().partition_key.clone();
    assert_eq!((partition("none"), partition("own")), (None, Some(key.clone())));
    // Анонимному кадру раздел назначается и без просьбы.
    let nonced = CookiePartitionKey::with_nonce("https://shop.example", PartitionNonce::new());
    let anonymous = ScriptCookieWrite { same_site: "None".into(), ..write("anonymous", "1") };
    assert!(set_in(&jar, PAGE, SameSiteContext::CrossSite, Some(&nonced), anonymous));
    let all = jar.get_all_cookie_details();
    assert_eq!(all.iter().find(|c| c.info.name == "anonymous").unwrap().partition_key, Some(nonced));
}

// ---- Изменения: источники и причины ---------------------------------------------

#[test]
fn every_writer_notifies() {
    let jar = CookieJar::new();
    let page = u(PAGE);
    let seen = Seen::default();
    let _watch = seen.watch(&jar);
    jar.set_cookie("server=1; Path=/", &page);
    jar.set_cookie_from_js("script=1; Path=/", &page);
    assert!(set(&jar, write("store", "1")));
    jar.import_cookie_details([CookieDetails::new(info("debugger", "1"), true)]);
    assert_eq!(seen.take(), ["Inserted server=1", "Inserted script=1", "Inserted store=1", "Inserted debugger=1"]);
    jar.set_cookie("server=; Path=/; Max-Age=0", &page);
    jar.set_cookie_from_js("script=; Path=/; Max-Age=0", &page);
    assert!(set(&jar, ScriptCookieWrite { expires: Some(i64::MIN), ..write("store", "") }));
    assert_eq!(seen.take(), ["ExpiredOverwrite server=1", "ExpiredOverwrite script=1", "ExpiredOverwrite store=1"]);
}

#[test]
fn explicit_deletions_notify() {
    let jar = CookieJar::new();
    let seen = Seen::default();
    let _watch = seen.watch(&jar);
    let fill = || {
        jar.set_cookie("a=1; Path=/", &u(PAGE));
        seen.take();
    };
    fill();
    let cookie = jar.get_all_cookie_details().remove(0);
    jar.delete_cookie(&cookie);
    assert_eq!(seen.take(), ["Explicit a=1"]);
    fill();
    jar.delete_cookies_filtered("a", "", None);
    assert_eq!(seen.take(), ["Explicit a=1"]);
    fill();
    jar.remove_site(&u(PAGE), None);
    assert_eq!(seen.take(), ["Explicit a=1"]);
    fill();
    jar.clear();
    assert_eq!(seen.take(), ["Explicit a=1"]);
    jar.clear();
    assert!(seen.take().is_empty());
}

#[test]
fn overwrite_reports_the_old_cookie_and_what_changed() {
    let jar = CookieJar::new();
    assert!(set(&jar, write("a", "1")));
    let seen = Seen::default();
    let _watch = seen.watch(&jar);
    assert!(set(&jar, write("a", "2")));
    assert_eq!(seen.take(), ["Overwrite a=1", "Inserted a=2"]);
    assert!(set(&jar, write("a", "2")));
    assert_eq!(seen.take(), ["Overwrite a=2", "InsertedNoChangeOverwrite a=2"]);
    assert!(set(&jar, ScriptCookieWrite { same_site: "Lax".into(), ..write("a", "2") }));
    assert_eq!(seen.take(), ["Overwrite a=2", "InsertedNoValueChangeOverwrite a=2"]);
}

#[test]
fn expired_cookie_is_reported_by_the_read_that_sweeps_it() {
    let jar = CookieJar::new();
    assert!(set(&jar, ScriptCookieWrite { expires: Some(Moment::now().micros() + 500_000), ..write("a", "1") }));
    let seen = Seen::default();
    let _watch = seen.watch(&jar);
    std::thread::sleep(Duration::from_millis(550));
    assert!(seen.take().is_empty(), "таймера истечения нет");
    assert!(list(&jar, PAGE, None).is_empty());
    assert_eq!(seen.take(), ["Expired a=1"]);
}

#[test]
fn evicted_cookies_are_reported_from_the_least_recent() {
    let jar = CookieJar::new();
    let seen = Seen::default();
    let _watch = seen.watch(&jar);
    for i in 0..=DOMAIN_MAX_COOKIES {
        jar.set_cookie(&format!("c{i}=v; Path=/"), &u(PAGE));
    }
    let seen = seen.take();
    let evicted: Vec<_> = seen.iter().filter(|e| e.starts_with("Evicted")).cloned().collect();
    let oldest: Vec<_> = (0..=DOMAIN_PURGE_COOKIES).map(|i| format!("Evicted c{i}=v")).collect();
    assert_eq!(evicted, oldest);
    assert_eq!(seen[DOMAIN_MAX_COOKIES], format!("Inserted c{DOMAIN_MAX_COOKIES}=v"), "вставка раньше чистки");
}

#[test]
fn eviction_inside_a_partition_is_reported() {
    let jar = CookieJar::new();
    let key = CookiePartitionKey::new("https://top.example", true);
    let seen = Seen::default();
    let _watch = seen.watch_in(&jar, PAGE, SameSiteContext::CrossSite, Some(&key));
    let value = "x".repeat(4000);
    for name in ["a", "b", "c"] {
        let line = format!("{name}={value}; Path=/; Secure; SameSite=None; Partitioned");
        jar.set_cookie_partitioned(&line, &u(PAGE), Some(&key));
    }
    let causes: Vec<_> = seen.take().iter().map(|e| e.split('=').next().unwrap().to_string()).collect();
    assert_eq!(causes, ["Inserted a", "Inserted b", "Inserted c", "Evicted a"]);
}

// ---- Кому видно изменение ---------------------------------------------------------

#[test]
fn subscriber_sees_only_what_it_may_read() {
    let jar = CookieJar::new();
    let (page, other, insecure, cross) = (Seen::default(), Seen::default(), Seen::default(), Seen::default());
    let key = CookiePartitionKey::new("https://top.example", true);
    let _watches = [
        page.watch(&jar),
        other.watch_in(&jar, "https://other.example/", SAME, None),
        insecure.watch_in(&jar, "http://shop.example/", SAME, None),
        cross.watch_in(&jar, PAGE, SameSiteContext::CrossSite, Some(&key)),
    ];
    let url = u(PAGE);
    jar.set_cookie("hidden=1; Path=/; HttpOnly", &url);
    jar.set_cookie("hidden=2; Path=/; HttpOnly", &url);
    jar.set_cookie("far=1; Path=/pay", &url);
    jar.set_cookie("plain=1; Path=/", &url);
    jar.set_cookie("safe=1; Path=/; Secure; SameSite=None", &url);
    let own = "own=1; Path=/; Secure; SameSite=None; Partitioned";
    jar.set_cookie_partitioned(own, &url, Some(&key));
    jar.clear();
    assert_eq!(page.take(), ["Inserted plain=1", "Inserted safe=1", "Explicit plain=1", "Explicit safe=1"]);
    assert_eq!(insecure.take(), ["Inserted plain=1", "Explicit plain=1"]);
    assert_eq!(cross.take(), ["Inserted safe=1", "Inserted own=1", "Explicit safe=1", "Explicit own=1"]);
    assert!(other.take().is_empty());
}

#[test]
fn anonymous_frame_sees_only_its_partition() {
    let jar = CookieJar::new();
    let key = CookiePartitionKey::with_nonce("https://shop.example", PartitionNonce::new());
    let seen = Seen::default();
    let _watch = seen.watch_in(&jar, PAGE, SAME, Some(&key));
    jar.set_cookie("a=1; Path=/; Secure", &u(PAGE));
    jar.set_cookie_partitioned("b=1; Path=/; Secure", &u(PAGE), Some(&key));
    assert_eq!(seen.take(), ["Inserted b=1"]);
}

// ---- Порядок и снятие -------------------------------------------------------------

#[test]
fn answer_comes_before_the_notification() {
    let jar = CookieJar::new();
    let seen = Seen::default();
    let _watch = seen.watch(&jar);
    for value in ["1", "2"] {
        let answered = seen.clone();
        jar.write_from_script(&u(PAGE), SAME, None, write("a", value), move |ok| answered.push(format!("done {ok}")));
    }
    let answered = seen.clone();
    jar.list_for_script(&u(PAGE), SAME, None, None, move |list| answered.push(format!("listed {}", list.len())));
    assert_eq!(seen.take(), ["done true", "Inserted a=1", "done true", "Overwrite a=1", "Inserted a=2", "listed 1"]);
}

/// Обработчик вправе сам звать хранилище: его изменения встают в ту же очередь.
#[test]
fn handler_may_use_the_jar() {
    let jar = Arc::new(CookieJar::new());
    let seen = Seen::default();
    let (inner, log) = (Arc::downgrade(&jar), seen.clone());
    let on_change = move |c: CookieChange| {
        log.push(c.cookie.info.name.clone());
        if c.cookie.info.name == "a" {
            inner.upgrade().unwrap().set_cookie("b=1; Path=/", &u(PAGE));
            log.push("after b".into());
        }
    };
    let _watch = jar.subscribe(&u(PAGE), SAME, None, Box::new(on_change));
    jar.set_cookie("a=1; Path=/", &u(PAGE));
    assert_eq!(seen.take(), ["a", "after b", "b"]);
}

#[test]
fn dropped_subscription_is_silent_and_others_go_on() {
    let jar = CookieJar::new();
    let (first, second) = (Seen::default(), Seen::default());
    let watch = first.watch(&jar);
    let kept = second.watch(&jar);
    jar.set_cookie("a=1; Path=/", &u(PAGE));
    drop(watch);
    jar.set_cookie("b=1; Path=/", &u(PAGE));
    assert_eq!(first.take(), ["Inserted a=1"]);
    assert_eq!(second.take(), ["Inserted a=1", "Inserted b=1"]);
    drop(kept);
    jar.set_cookie("c=1; Path=/", &u(PAGE));
    // Новой подписке прежние изменения не достаются.
    let _again = second.watch(&jar);
    jar.set_cookie("d=1; Path=/", &u(PAGE));
    assert_eq!(second.take(), ["Inserted d=1"]);
}

/// Порядок уведомлений — порядок изменений, из скольких бы потоков они ни шли.
#[test]
fn notifications_keep_the_order_of_changes_across_threads() {
    let jar = CookieJar::new();
    let seen = Seen::default();
    let watch = seen.watch(&jar);
    std::thread::scope(|s| {
        for t in 0..4 {
            let jar = &jar;
            s.spawn(move || (0..200).for_each(|i| jar.set_cookie(&format!("a={t}.{i}; Path=/"), &u(PAGE))));
        }
    });
    drop(watch);
    let mut last = None;
    for event in seen.take() {
        let (cause, cookie) = event.split_once(' ').unwrap();
        match cause {
            "Overwrite" => assert_eq!(last.as_deref(), Some(cookie)),
            _ => last = Some(cookie.to_string()),
        }
    }
    assert_eq!(last, Some(format!("a={}", jar.get_all_cookies()[0].value)));
}
