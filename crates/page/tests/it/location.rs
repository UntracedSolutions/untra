//! Адрес документа (`LoadOptions::url`): `location`, `document.URL`, происхождение,
//! безопасный контекст и выставленность `[SecureContext]`, навигация к фрагменту,
//! имя ресурса скриптов; профиль — платформа привязок.
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load(html: &str, url: Option<&str>) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: url.map(|u| Url::parse(u).expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(html.as_bytes(), opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits {
        max_tasks: 1000,
        max_time: Duration::from_secs(5),
    });
}

const PARTS: &str = "['href', 'protocol', 'host', 'hostname', 'port', 'pathname', 'search', 'hash', 'origin']
    .map(k => location[k]).join('|')";

#[test]
fn location_of_https_url() {
    let mut p = load("<!DOCTYPE html>", Some("https://example.test:8443/a/b?x=1#h"));
    assert_eq!(
        ev(&mut p, PARTS),
        "https://example.test:8443/a/b?x=1#h|https:|example.test:8443|example.test|8443|/a/b|?x=1|#h|https://example.test:8443"
    );
    assert_eq!(
        ev(
            &mut p,
            "[String(location), location.toString(), `${location}`, document.URL, document.documentURI,
              document.baseURI, origin, isSecureContext, crossOriginIsolated,
              JSON.stringify(document.referrer)].join('|')"
        ),
        "https://example.test:8443/a/b?x=1#h|https://example.test:8443/a/b?x=1#h|https://example.test:8443/a/b?x=1#h|\
https://example.test:8443/a/b?x=1#h|https://example.test:8443/a/b?x=1#h|https://example.test:8443/a/b?x=1#h|\
https://example.test:8443|true|false|\"\""
    );
    // Один объект на окно; члены — на экземпляре; `valueOf` — из `Object.prototype`.
    assert_eq!(
        ev(
            &mut p,
            "[location === window.location, document.location === location,
              location instanceof Location, Object.hasOwn(location, 'href'),
              location.valueOf === Object.prototype.valueOf, location[Symbol.toPrimitive],
              Reflect.ownKeys(location)[0]].join()"
        ),
        "true,true,true,true,true,,valueOf"
    );
}

/// Без URL — `about:blank` (документ без навигации): непрозрачное происхождение,
/// безопасный контекст (Secure Contexts: `about:blank` потенциально надёжен).
#[test]
fn location_of_about_blank() {
    let mut p = load("<!DOCTYPE html>", None);
    assert_eq!(ev(&mut p, PARTS), "about:blank|about:||||blank|||null");
    assert_eq!(
        ev(&mut p, "[document.URL, document.baseURI, origin, isSecureContext].join()"),
        "about:blank,about:blank,null,true"
    );
}

/// `file:`: `location.origin` — `file://` (Blink), происхождение документа — `null`.
#[test]
fn location_of_file_url() {
    let mut p = load("<!DOCTYPE html>", Some("file:///tmp/a%20b.html?q#f"));
    assert_eq!(
        ev(&mut p, PARTS),
        "file:///tmp/a%20b.html?q#f|file:||||/tmp/a%20b.html|?q|#f|file://"
    );
    assert_eq!(ev(&mut p, "[origin, isSecureContext].join()"), "null,true");
}

#[test]
fn secure_context_by_url() {
    let cases = [
        ("https://example.test/", true),
        ("http://example.test/", false),
        ("http://127.0.0.1/", true),
        ("http://127.200.0.9:81/", true),
        ("http://[::1]/", true),
        ("http://localhost:8080/", true),
        ("http://a.b.LOCALHOST./", true),
        ("http://localhost.example/", false),
        ("http://128.0.0.1/", false),
        ("wss://example.test/", true),
        ("ws://example.test/", false),
        ("file:///x.html", true),
        ("data:text/html,x", false),
        ("about:blank", true),
        ("about:other", false),
        // По происхождению URL (§3.2 → §3.1): у `blob:` — происхождение URL в пути.
        ("blob:https://a.test/x", true),
        ("blob:http://a.test/x", false),
        ("blob:http://localhost/x", true),
    ];
    for (url, secure) in cases {
        let mut p = load("<!DOCTYPE html>", Some(url));
        assert_eq!(ev(&mut p, "String(isSecureContext)"), secure.to_string(), "{url}");
    }
}

/// Небезопасный контекст — без членов `[SecureContext]`: экземпляра глобального,
/// прототипа (группа контекста) и объектов интерфейсов; безопасный — с ними.
#[test]
fn insecure_context_shape() {
    let probe = "[Object.hasOwn(globalThis, 'caches'), 'serviceWorker' in Navigator.prototype,
                  typeof ServiceWorkerContainer, typeof Location].join()";
    let mut p = load("<!DOCTYPE html>", Some("http://example.test/"));
    assert_eq!(ev(&mut p, probe), "false,false,undefined,function");
    drop(p);
    let mut p = load("<!DOCTYPE html>", Some("http://127.0.0.1/"));
    assert_eq!(ev(&mut p, probe), "true,true,function,function");
}

/// Навигация к фрагменту: URL документа меняется, `hashchange` — задачей, с
/// прежним и новым URL; тот же фрагмент — без события; навигация к другому
/// документу (нет загрузки) URL не меняет.
#[test]
fn fragment_navigation() {
    let mut p = load(
        "<!DOCTYPE html><script>globalThis.log = [];
         addEventListener('hashchange', e => log.push([e.constructor.name, e.oldURL, e.newURL,
           e.isTrusted, e.bubbles, e.cancelable, location.hash].join(' ')));</script>",
        Some("https://example.test/p?q=1#a"),
    );
    ev(&mut p, "location.hash = 'b'; 0");
    assert_eq!(ev(&mut p, "location.href + ' ' + log.length"), "https://example.test/p?q=1#b 0");
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "log.join('\\n')"),
        "HashChangeEvent https://example.test/p?q=1#a https://example.test/p?q=1#b true false false #b"
    );
    // Тот же фрагмент — ничего; `href` с тем же фрагментом — навигация к нему без события.
    ev(&mut p, "log.length = 0; location.hash = '#b'; location.href = '#b'; 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.length"), "0");
    // Относительный `href`, `assign`, `replace`, `window.location =` и
    // `document.location =` ([PutForwards=href]) — к фрагменту.
    for (src, want) in [
        ("location.href = '#c'", "#c"),
        ("location.assign('?q=1#d')", "#d"),
        ("location.replace('https://example.test/p?q=1#e')", "#e"),
        ("window.location = '#f'", "#f"),
        ("document.location = '#g'", "#g"),
        ("location.hash = ''", ""),
    ] {
        ev(&mut p, &format!("{src}; 0"));
        assert_eq!(ev(&mut p, "location.hash"), want, "{src}");
    }
    assert_eq!(ev(&mut p, "location.href"), "https://example.test/p?q=1#");
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.length"), "6");
    // Другой документ — навигации нет: URL прежний, событий нет.
    for src in [
        "location.href = '/other'",
        "location.search = '?q=2'",
        "location.pathname = '/x'",
        "location.host = 'other.test'",
        "location.protocol = 'http'",
        "location.port = '81'",
        "location.assign('https://other.test/#g')",
        "location.reload()",
    ] {
        ev(&mut p, &format!("{src}; 0"));
        assert_eq!(ev(&mut p, "location.href"), "https://example.test/p?q=1#", "{src}");
    }
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.length + document.URL"), "6https://example.test/p?q=1#");
    assert_eq!(
        ev(&mut p, "new HashChangeEvent('x', { oldURL: 'o' }).oldURL + '|' + new HashChangeEvent('x').newURL"),
        "o|"
    );
}

/// Ошибки сеттеров — тексты Blink (`SyntaxError`).
#[test]
fn setter_errors() {
    let mut p = load("<!DOCTYPE html>", Some("https://example.test/"));
    let err = |p: &mut Page, src: &str| {
        ev(p, &format!("try {{ {src}; 'нет ошибки' }} catch (e) {{ e.name + ': ' + e.message }}"))
    };
    assert_eq!(
        err(&mut p, "location.href = 'http://['"),
        "SyntaxError: Failed to set the 'href' property on 'Location': 'http://[' is not a valid URL."
    );
    assert_eq!(
        err(&mut p, "location.assign('http://[')"),
        "SyntaxError: Failed to execute 'assign' on 'Location': 'http://[' is not a valid URL."
    );
    assert_eq!(
        err(&mut p, "location.protocol = '1x'"),
        "SyntaxError: Failed to set the 'protocol' property on 'Location': '1x' is an invalid protocol."
    );
    assert_eq!(ev(&mut p, "location.href"), "https://example.test/");
}

/// `<base href>` — базовый URL документа (`baseURI`); без него — URL документа.
#[test]
fn base_url() {
    let mut p = load(
        "<!DOCTYPE html><head><base href='/dir/'><base href='https://other.test/'></head><p>t</p>",
        Some("https://example.test/a/b"),
    );
    assert_eq!(
        ev(&mut p, "[document.baseURI, document.body.firstChild.baseURI, document.URL].join()"),
        "https://example.test/dir/,https://example.test/dir/,https://example.test/a/b"
    );
    drop(p);
    let mut p = load("<!DOCTYPE html><base href='data:text/html,x'>", Some("https://example.test/a"));
    assert_eq!(ev(&mut p, "document.baseURI"), "https://example.test/a");
}

/// Имя ресурса inline-скриптов — URL документа: `ErrorEvent.filename`, `error.stack`.
#[test]
fn script_resource_name_is_document_url() {
    let mut p = load(
        "<!DOCTYPE html><script>globalThis.log = [];
addEventListener('error', e => log.push(e.filename + ' ' + e.error.stack.split('\\n')[1].trim()));
</script><script>
  throw new Error('x')</script>",
        Some("https://example.test/p.html?q"),
    );
    assert_eq!(
        ev(&mut p, "log.join()"),
        "https://example.test/p.html?q at https://example.test/p.html?q:4:9"
    );
}

/// Профиль задаёт платформу привязок (`meta.os`); страница загружается и с ним.
#[test]
fn profile_sets_platform() {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions {
        url: Some(Url::parse("https://example.test/").expect("URL")),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка");
    assert_eq!(ev(&mut p, "typeof Window + location.host"), "functionexample.test");
}

/// Профили всех ОС с полевым слоем признаков (ADR 023) загружаются; отказ ОС без
/// слоя — юнит-тест `os_without_field_layer_is_refused` в `src/lib.rs`.
#[test]
fn profiles_with_field_layer_load() {
    for text in [
        include_str!("../../../profile/examples/linux-x64-cft157-ref.json"),
        include_str!("../../../profile/examples/windows-x64-cft157-ref.json"),
    ] {
        let profile = untra_profile::load(text).expect("пример профиля");
        let opts = LoadOptions {
            profile: Some(Arc::new(profile)),
            ..LoadOptions::DEFAULT
        };
        assert_eq!(Page::load_with(b"<!DOCTYPE html>", opts).map(|_| ()), Ok(()));
    }
}

/// `hash = ""` у URL без фрагмента: «нет фрагмента» и пустой равны (HTML, Blink
/// `EqualIgnoringNullity`) — URL не меняется, `hashchange` нет.
#[test]
fn empty_hash_without_fragment_is_noop() {
    let mut p = load(
        "<!DOCTYPE html><script>globalThis.n = 0; addEventListener('hashchange', () => n++);</script>",
        Some("https://e.test/p"),
    );
    ev(&mut p, "location.hash = ''; location.hash = '#'; 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "location.href + ' ' + n"), "https://e.test/p 0");
}
