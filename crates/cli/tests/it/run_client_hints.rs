//! Клиентские подсказки доходят до сети по политике документа (ADR 120): `untra run` на трёх
//! loopback-серверах (A — верхний документ, B и C — другие происхождения). Документ A отвечает
//! `Accept-CH: sec-ch-ua-platform-version` и `Permissions-Policy: ch-ua-platform-version=(self
//! "http://B")`; кадр и скрипт B получают подсказку, C — нет; малоэнтропийные `sec-ch-ua`,
//! `-mobile`, `-platform` уходят всем.
//!
//! Ожидания — по Chromium 157: `third_party/blink/renderer/core/loader/frame_fetch_context.cc`
//! `ShouldSendClientHint` (:225-237: возможность политики для происхождения ресурса, затем
//! «по умолчанию» либо запрошенная `Accept-CH`) и `AddClientHintsIfNecessary` (:629-790; `ua`,
//! `mobile`, `platform` по умолчанию, `platform-version` — только по `Accept-CH`); WPT
//! `client-hints/accept-ch-stickiness/meta-equiv-cross-origin-subresource.https.html`.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::{Arc, Mutex};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

type Seen = Arc<Mutex<Vec<(String, String)>>>;
/// Ответ на путь: тип, строки заголовков (каждая с `\r\n`), тело.
type Answer = (&'static str, String, String);

/// Сервер на заранее занятом слушателе: `page` отдаёт документ с заголовками `extra`, прочее —
/// пустой скрипт или документ. Журнал — (путь, голова запроса в нижнем регистре).
fn serve(l: TcpListener, extra: String, page: String) -> Seen {
    serve_with(l, move |path| match path {
        "/page" => ("text/html", extra.clone(), page.clone()),
        "/s.js" | "/s2.js" | "/s3.js" => ("text/javascript", String::new(), "0".into()),
        "/f" | "/f2" | "/f3" => ("text/html", String::new(), "<!DOCTYPE html><title>f</title>".into()),
        _ => ("text/plain", String::new(), String::new()),
    })
}

/// То же с ответами `answer`; `/r?to=` — редирект.
fn serve_with(l: TcpListener, answer: impl Fn(&str) -> Answer + Send + Sync + 'static) -> Seen {
    let answer = Arc::new(answer);
    let seen: Seen = Arc::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let (log, answer) = (log.clone(), answer.clone());
            std::thread::spawn(move || {
                let mut data = Vec::new();
                let mut b = [0u8; 1024];
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&data).to_ascii_lowercase();
                let path = head.split(' ').nth(1).unwrap_or("").to_string();
                log.lock().unwrap().push((path.clone(), head));
                if let Some(to) = path.strip_prefix("/r?to=") {
                    let r = format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    let _ = s.write_all(r.as_bytes());
                    return;
                }
                let (ctype, extra, body) = answer(&path);
                let r = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(r.as_bytes());
            });
        }
    });
    seen
}

fn untra() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_untra"));
    c.env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" });
    c
}

/// Голова запроса `path` на сервере; ровно один запрос.
fn head(seen: &Seen, path: &str) -> String {
    let seen = seen.lock().unwrap();
    let all: Vec<_> = seen.iter().filter(|(p, _)| p == path).collect();
    assert_eq!(all.len(), 1, "{path}: {seen:?}");
    all[0].1.clone()
}

/// Имена заголовков в порядке прихода.
fn names(head: &str) -> String {
    let names: Vec<_> = head.split("\r\n").skip(1).filter_map(|l| l.split_once(':')).map(|(n, _)| n).collect();
    names.join(" ")
}

fn has(head: &str, name: &str) -> bool {
    head.split("\r\n").any(|l| l.starts_with(&format!("{name}: ")))
}

#[test]
fn permissions_policy_decides_hints_of_frames_and_subresources() {
    let (a, b, c) = (
        TcpListener::bind("127.0.0.1:0").unwrap(),
        TcpListener::bind("127.0.0.1:0").unwrap(),
        TcpListener::bind("127.0.0.1:0").unwrap(),
    );
    let port = |l: &TcpListener| l.local_addr().unwrap().port();
    let (pa, pb, pc) = (port(&a), port(&b), port(&c));
    let page = format!(
        "<!DOCTYPE html><title>ch</title>\
         <iframe src=\"http://127.0.0.1:{pb}/f\"></iframe><iframe src=\"http://127.0.0.1:{pc}/f\"></iframe>\
         <script src=\"http://127.0.0.1:{pb}/s.js\"></script><script src=\"http://127.0.0.1:{pc}/s.js\"></script>\
         <script src=\"/s.js\"></script>"
    );
    let extra = format!(
        "Accept-CH: sec-ch-ua-platform-version\r\n\
         Permissions-Policy: ch-ua-platform-version=(self \"http://127.0.0.1:{pb}\")\r\n"
    );
    let (sa, sb, sc) = (serve(a, extra, page), serve(b, String::new(), String::new()), serve(c, String::new(), String::new()));
    let out = untra()
        .args(["run", &format!("http://127.0.0.1:{pa}/page"), "--profile", PROFILE, "--allow-private", "--eval"])
        .arg("document.readyState")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let pv = "sec-ch-ua-platform-version";
    let low = ["sec-ch-ua", "sec-ch-ua-mobile", "sec-ch-ua-platform"];
    for (who, seen, with_pv) in [("b", &sb, true), ("c", &sc, false)] {
        for path in ["/f", "/s.js"] {
            let h = head(seen, path);
            let label = format!("{who}{path}");
            assert_eq!(has(&h, pv), with_pv, "{label}: {h}");
            for n in low {
                assert!(has(&h, n), "{label} без {n}: {h}");
            }
        }
    }
    // Свой скрипт: `self` разрешён.
    let h = head(&sa, "/s.js");
    assert!(has(&h, pv), "{h}");
}

/// Редирект пересчитывает подсказки по происхождению нового URL: `AddClientHintsIfNecessary`
/// вызывается заново в `ResourceFetcher::PrepareRequest` на каждом переходе (`resource_fetcher.cc`
/// `PrepareRequest` при `redirect_response`; `frame_fetch_context.cc:629`), а `ShouldSendClientHint`
/// (:225-237) смотрит политику документа для происхождения нового URL. Цепочки: A→C→B (подсказка
/// снята на C и возвращена на B), A→B→C (снята на C); то же для кадров.
#[test]
fn redirects_recompute_hints_for_origin_of_new_url() {
    let (a, b, c) = (
        TcpListener::bind("127.0.0.1:0").unwrap(),
        TcpListener::bind("127.0.0.1:0").unwrap(),
        TcpListener::bind("127.0.0.1:0").unwrap(),
    );
    let port = |l: &TcpListener| l.local_addr().unwrap().port();
    let (pa, pb, pc) = (port(&a), port(&b), port(&c));
    let (ob, oc) = (format!("http://127.0.0.1:{pb}"), format!("http://127.0.0.1:{pc}"));
    let page = format!(
        "<!DOCTYPE html><title>ch</title>\
         <script src=\"/r?to={oc}/r?to={ob}/s2.js\"></script>\
         <script src=\"{ob}/r?to={oc}/s3.js\"></script>\
         <iframe src=\"/r?to={oc}/r?to={ob}/f2\"></iframe>\
         <iframe src=\"{ob}/r?to={oc}/f3\"></iframe>"
    );
    let extra = format!(
        "Accept-CH: sec-ch-ua-platform-version\r\nPermissions-Policy: ch-ua-platform-version=(self \"{ob}\")\r\n"
    );
    let (sa, sb, sc) = (serve(a, extra, page), serve(b, String::new(), String::new()), serve(c, String::new(), String::new()));
    let out = untra()
        .args(["run", &format!("http://127.0.0.1:{pa}/page"), "--profile", PROFILE, "--allow-private", "--eval"])
        .arg("document.readyState")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let pv = "sec-ch-ua-platform-version";
    let hop = |seen: &Seen, to: &str| {
        let seen = seen.lock().unwrap();
        let all: Vec<_> = seen.iter().filter(|(p, _)| p.starts_with("/r?to=") && p.ends_with(to)).collect();
        assert_eq!(all.len(), 1, "{to}: {seen:?}");
        all[0].1.clone()
    };
    // Подресурс: A/r (self: есть) → C/r (нет) → B/s2.js (есть снова).
    for (h, want, label) in [
        (hop(&sa, &format!("{ob}/s2.js")), true, "a→c"),
        (hop(&sc, &format!("{ob}/s2.js")), false, "c→b"),
        (head(&sb, "/s2.js"), true, "b/s2.js"),
        (hop(&sb, &format!("{oc}/s3.js")), true, "b→c"),
        (head(&sc, "/s3.js"), false, "c/s3.js"),
    ] {
        assert_eq!(has(&h, pv), want, "{label}: {h}");
    }
    // Кадры: та же схема.
    for (h, want, label) in [
        (hop(&sa, &format!("{ob}/f2")), true, "frame a→c"),
        (hop(&sc, &format!("{ob}/f2")), false, "frame c→b"),
        (head(&sb, "/f2"), true, "frame b/f2"),
        (hop(&sb, &format!("{oc}/f3")), true, "frame b→c"),
        (head(&sc, "/f3"), false, "frame c/f3"),
    ] {
        assert_eq!(has(&h, pv), want, "{label}: {h}");
    }
}

/// Ответы страницы с воркерами (`b` — чужое происхождение). Адреса из съёмки Chrome for Testing 157
/// (`worker-client-hints/{linux,win}-{h1,h2}.json`): `/page`, `/page-fetch`, `/page-es`,
/// `/page-after`, `/page-after-x`, `/frame-after`, `/frame-fetch`, `/dw.js`, `/dw-import.js`, `/dw-import-x.js`, `/dw-fetch`,
/// `/dw-fetch-x`, `/dw-xhr`, `/dw-dyn.js`, `/dw-es`, `/dw-redirected`, `/nested.js`, `/nested-import.js`, `/nested-fetch`, `/mw.js`,
/// `/mw-static.js`, `/mw-static-x.js`, `/mw-fetch`, `/mw-dyn.js`, `/mw-es`, `/blob-fetch`; редирект там — `/redir`, здесь `/r`.
/// В этих наборах нет `/page-sync` и `/dw-sync`: они сняты отдельно, в той же версии. Есть в съёмке, но не здесь: `/dw-post` и общие воркеры (`/sw*`, `/msw*`).
fn worker_site(path: &str, b: &str) -> (&'static str, String) {
    let js = |s: String| ("text/javascript", s);
    let es = |k: &str| format!("new Promise(r => {{ const e = new EventSource('/{k}-es'); e.onmessage = () => {{ e.close(); r(); }}; }})");
    match path {
        "/page" => (
            "text/html",
            format!(
                "<!DOCTYPE html><link rel=\"icon\" href=\"data:,\"><script>\
                 const sync = new XMLHttpRequest(); sync.open('GET', '/page-sync', false); sync.send();\
                 const said = w => new Promise((r, e) => {{ w.onmessage = r; w.onerror = () => e(new Error('worker')); }});\
                 const es = {};\
                 const blob = new Blob([\"fetch('\" + origin + \"/blob-fetch').then(() => postMessage(0))\"]);\
                 window.done = Promise.all([fetch('/page-fetch'), es, said(new Worker('/dw.js')), said(new Worker('/mw.js', {{type: 'module'}})),\
                 said(new Worker(URL.createObjectURL(blob)))]).then(() => {{\
                 const f = document.createElement('iframe'); f.src = '/frame-after';\
                 const loaded = new Promise(r => onmessage = r); document.documentElement.append(f);\
                 return Promise.all([fetch('/page-after'), fetch('{b}/page-after-x'), loaded]); }}).then(() => 'done');</script>",
                es("page")
            ),
        ),
        "/frame-after" => ("text/html", "<!DOCTYPE html><script>fetch('/frame-fetch').then(() => parent.postMessage(0, '*'))</script>".into()),
        "/dw.js" => js(format!(
            "const nested = new Promise(r => new Worker('/nested.js').onmessage = r);\
             importScripts('/dw-import.js', '{b}/dw-import-x.js');\
             const sync = new XMLHttpRequest(); sync.open('GET', '/dw-sync', false); sync.send();\
             const xhr = new Promise(r => {{ const x = new XMLHttpRequest(); x.open('GET', '/dw-xhr'); x.onloadend = r; x.send(); }});\
             Promise.all([nested, xhr, fetch('/dw-fetch'), fetch('{b}/dw-fetch-x'), fetch('/r?to=/dw-redirected'), import('/dw-dyn.js'), {}])\
             .then(() => postMessage(0));",
            es("dw")
        )),
        "/nested.js" => js("importScripts('/nested-import.js'); fetch('/nested-fetch').then(() => postMessage(0));".into()),
        "/mw.js" => js(format!(
            "import '/mw-static.js'; import '{b}/mw-static-x.js';\
             Promise.all([fetch('/mw-fetch'), import('/mw-dyn.js'), {}]).then(() => postMessage(0));",
            es("mw")
        )),
        p if p.ends_with("-es") => ("text/event-stream", "data: x\n\n".into()),
        _ => js(String::new()),
    }
}

/// Запросы воркера подсказок не несут — ни главный скрипт (его запрашивает браузер: `worker_script_fetcher.cc`
/// `AddAdditionalRequestHeaders`), ни подресурсы (`worker_fetch_context.cc` `WorkerFetchContext::AddAdditionalRequestHeaders`:
/// у воркера нет политики разрешений) — и при `Accept-CH` страницы или самих воркеров; кадр и `fetch` страницы после них
/// несут. Имена и порядок заголовков — съёмки Chrome for Testing 157.0.8103.78 (Windows и Linux, HTTP/1.1 и HTTP/2, все три
/// случая `Accept-CH`, синхронный XHR тоже), `/page-after-x` — прежние.
#[test]
fn worker_requests_carry_no_hints() {
    const MAIN: &str = "accept sec-fetch-site sec-fetch-mode sec-fetch-dest referer user-agent";
    const OWN: &str = "user-agent accept sec-fetch-site sec-fetch-mode sec-fetch-dest referer";
    const CROSS: &str = "user-agent accept origin sec-fetch-site sec-fetch-mode sec-fetch-dest referer";
    const MODULE: &str = "user-agent origin accept sec-fetch-site sec-fetch-mode sec-fetch-dest referer";
    const STREAM: &str = "pragma cache-control user-agent accept sec-fetch-site sec-fetch-mode sec-fetch-dest referer";
    const BLOB: &str = "user-agent accept sec-fetch-site sec-fetch-mode sec-fetch-dest";
    const PAGE: &str = "sec-ch-ua-platform user-agent sec-ch-ua sec-ch-ua-mobile accept sec-fetch-site sec-fetch-mode sec-fetch-dest referer";
    const PAGE_CROSS: &str = "sec-ch-ua-platform user-agent sec-ch-ua sec-ch-ua-mobile accept origin sec-fetch-site sec-fetch-mode sec-fetch-dest referer";
    const PAGE_STREAM: &str = "pragma cache-control sec-ch-ua-platform user-agent accept sec-ch-ua sec-ch-ua-mobile sec-fetch-site sec-fetch-mode sec-fetch-dest referer";
    const FRAME: &str = "sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform upgrade-insecure-requests user-agent accept sec-fetch-site sec-fetch-mode sec-fetch-dest referer";
    const PAGE_CH: &str = "sec-ch-ua-full-version-list sec-ch-ua-platform device-memory sec-ch-ua sec-ch-ua-mobile sec-ch-ua-arch dpr user-agent accept sec-fetch-site sec-fetch-mode sec-fetch-dest referer";
    const PAGE_STREAM_CH: &str = "pragma cache-control sec-ch-ua-full-version-list sec-ch-ua-platform device-memory sec-ch-ua sec-ch-ua-mobile sec-ch-ua-arch dpr user-agent accept sec-fetch-site sec-fetch-mode sec-fetch-dest referer";
    const FRAME_CH: &str = "device-memory dpr sec-ch-ua sec-ch-ua-mobile sec-ch-ua-arch sec-ch-ua-platform sec-ch-ua-full-version-list upgrade-insecure-requests user-agent accept sec-fetch-site sec-fetch-mode sec-fetch-dest referer";
    let mut wrong = Vec::new();
    // `Accept-CH`: ни у кого; у всех ответов; только у ответов воркерам.
    for (label, to_page, to_workers) in [("без Accept-CH", false, false), ("Accept-CH у всех", true, true), ("Accept-CH у воркеров", false, true)] {
        let (a, b) = (TcpListener::bind("127.0.0.1:0").unwrap(), TcpListener::bind("127.0.0.1:0").unwrap());
        let (pa, pb) = (a.local_addr().unwrap().port(), b.local_addr().unwrap().port());
        let serve = |l| {
            serve_with(l, move |path| {
                let of_page = path.starts_with("/page") || path.starts_with("/frame");
                let ch = if of_page { to_page } else { to_workers };
                let ch = if ch { "Accept-CH: Sec-CH-UA-Arch, Sec-CH-UA-Full-Version-List, DPR, Device-Memory\r\n" } else { "" };
                let (ctype, body) = worker_site(path, &format!("http://127.0.0.1:{pb}"));
                (ctype, format!("Access-Control-Allow-Origin: *\r\n{ch}"), body)
            })
        };
        let (sa, sb) = (serve(a), serve(b));
        let out = untra()
            .args(["run", &format!("http://127.0.0.1:{pa}/page"), "--profile", PROFILE, "--allow-private", "--eval", "window.done"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{label}: {}", String::from_utf8_lossy(&out.stderr));
        let (page, stream, frame) = if to_page { (PAGE_CH, PAGE_STREAM_CH, FRAME_CH) } else { (PAGE, PAGE_STREAM, FRAME) };
        let own = [
            ("/dw.js", MAIN),
            ("/mw.js", MAIN),
            ("/nested.js", MAIN),
            ("/dw-import.js", OWN),
            ("/nested-import.js", OWN),
            ("/dw-fetch", OWN),
            ("/mw-fetch", OWN),
            ("/nested-fetch", OWN),
            ("/dw-xhr", OWN),
            ("/dw-sync", OWN),
            ("/r?to=/dw-redirected", OWN),
            ("/dw-redirected", OWN),
            ("/dw-dyn.js", MODULE),
            ("/mw-dyn.js", MODULE),
            ("/mw-static.js", MODULE),
            ("/dw-es", STREAM),
            ("/mw-es", STREAM),
            ("/blob-fetch", BLOB),
            ("/page-fetch", page),
            ("/page-sync", page),
            ("/page-es", stream),
            ("/page-after", page),
            ("/frame-after", frame),
            ("/frame-fetch", page),
        ];
        let crossed = [("/dw-import-x.js", OWN), ("/dw-fetch-x", CROSS), ("/mw-static-x.js", MODULE), ("/page-after-x", PAGE_CROSS)];
        for (seen, path, want) in own.map(|(p, w)| (&sa, p, w)).into_iter().chain(crossed.map(|(p, w)| (&sb, p, w))) {
            let h = head(seen, path);
            let (got, want) = (names(&h), format!("host connection {want} accept-encoding accept-language"));
            if got != want {
                wrong.push(format!("{label} {path}\n  Chrome {want}\n  дошло  {got}"));
            }
        }
    }
    assert!(wrong.is_empty(), "расхождений {}:\n{}", wrong.len(), wrong.join("\n"));
}

/// `Save-Data` — единственная подсказка воркера (`WorkerFetchContext::AddAdditionalRequestHeaders`; у главного скрипта —
/// `UpdateAdditionalHeadersForBrowserInitiatedRequest`). Место у подресурсов воркера и страницы — съёмка Chrome 157 (Windows
/// и Linux) с `Emulation.setDataSaverOverride` в обоих сеансах. Главному скрипту эта подмена `Save-Data` не ставит: она
/// действует в Blink (`worker_fetch_context.cc:244-247`, `frame_fetch_context.cc:829-836`), а его запрос строит браузер по
/// `IsDataSaverEnabled` (`browser_initiated_resource_request.cc:55`); у него проверяется только наличие, по исходнику.
#[test]
fn worker_requests_keep_save_data() {
    let text = std::fs::read_to_string(PROFILE).unwrap();
    assert_eq!(text.matches("\"save_data\": false").count(), 1);
    let profile = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("save-data-{}.json", std::process::id()));
    std::fs::write(&profile, text.replace("\"save_data\": false", "\"save_data\": true")).unwrap();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = serve_with(l, |path| match path {
        "/page" => ("text/html", String::new(), "<!DOCTYPE html><link rel=\"icon\" href=\"data:,\"><script>window.done = Promise.all([fetch('/page-fetch'), new Promise(r => new Worker('/w.js').onmessage = r)]).then(() => 'done');</script>".into()),
        "/w.js" => ("text/javascript", String::new(), "importScripts('/imp.js'); fetch('/w-fetch').then(() => postMessage(0));".into()),
        _ => ("text/javascript", String::new(), String::new()),
    });
    let out = untra()
        .args(["run", &format!("http://127.0.0.1:{port}/page"), "--profile", profile.to_str().unwrap(), "--allow-private", "--eval", "window.done"])
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&profile);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let tail = "sec-fetch-site sec-fetch-mode sec-fetch-dest referer accept-encoding accept-language";
    for path in ["/imp.js", "/w-fetch"] {
        assert_eq!(names(&head(&seen, path)), format!("host connection user-agent save-data accept {tail}"), "{path}");
    }
    assert_eq!(names(&head(&seen, "/page-fetch")), format!("host connection sec-ch-ua-platform save-data user-agent sec-ch-ua sec-ch-ua-mobile accept {tail}"));
    let main = head(&seen, "/w.js");
    assert!(has(&main, "save-data") && !main.contains("sec-ch-ua"), "{main}");
}

/// Вкладка, дождавшаяся [`worker_site`]; запросы и адреса двух его серверов.
fn worker_tab(engine: &str) -> (crate::cdp_net_bodies::Tab, [(Seen, String); 2]) {
    let (a, b) = (TcpListener::bind("127.0.0.1:0").unwrap(), TcpListener::bind("127.0.0.1:0").unwrap());
    let [ua, ub] = [&a, &b].map(|l| format!("http://{}", l.local_addr().unwrap()));
    let serve = |l| {
        let ub = ub.clone();
        serve_with(l, move |path| {
            let (ctype, body) = worker_site(path, &ub);
            (ctype, "Access-Control-Allow-Origin: *\r\n".into(), body)
        })
    };
    let (sa, sb) = (serve(a), serve(b));
    let mut t = crate::cdp_net_bodies::Tab::at(engine, &[], &ua);
    t.navigate("/page");
    assert_eq!(t.eval("window.done"), "done");
    (t, [(sa, ua), (sb, ub)])
}

/// Заголовки самого `Network.requestWillBeSent` у запросов воркера: подсказок нет, как и на проводе; у главного скрипта —
/// один `Accept`, зависимости графа модулей — обычные запросы Blink с `Origin`. Имена — съёмка Chrome for Testing
/// 157.0.8103.78 (Windows и Linux, HTTP/1.1 и HTTP/2, без `Accept-CH`), значения — с провода. Chrome шлёт эти события
/// в сессию воркера, у нас целей-воркеров нет, и они идут в сессию страницы (cli/SPEC.md, долг).
fn worker_events(engine: &str) {
    const MAIN: &str = "accept";
    const OWN: &str = "referer user-agent";
    const MODULE: &str = "origin referer user-agent";
    const STREAM: &str = "accept referer user-agent";
    const PAGE: &str = "referer sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform user-agent";
    const PAGE_STREAM: &str = "accept referer sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform user-agent";
    const FRAME: &str = "referer sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform upgrade-insecure-requests user-agent";
    let (t, [(sa, ua), (sb, ub)]) = worker_tab(engine);
    let own = [
        ("/dw.js", MAIN),
        ("/mw.js", MAIN),
        ("/nested.js", MAIN),
        ("/dw-import.js", OWN),
        ("/nested-import.js", OWN),
        ("/dw-fetch", OWN),
        ("/mw-fetch", OWN),
        ("/nested-fetch", OWN),
        ("/dw-xhr", OWN),
        ("/dw-redirected", OWN),
        ("/blob-fetch", OWN),
        ("/dw-dyn.js", MODULE),
        ("/mw-dyn.js", MODULE),
        ("/mw-static.js", MODULE),
        ("/dw-es", STREAM),
        ("/mw-es", STREAM),
        ("/page-fetch", PAGE),
        ("/page-after", PAGE),
        ("/frame-fetch", PAGE),
        ("/page-es", PAGE_STREAM),
        ("/frame-after", FRAME),
    ];
    let crossed = [("/dw-import-x.js", OWN), ("/dw-fetch-x", OWN), ("/mw-static-x.js", MODULE), ("/page-after-x", PAGE)];
    let mut wrong = Vec::new();
    for (seen, base, path, want) in own.map(|(p, w)| (&sa, &ua, p, w)).into_iter().chain(crossed.map(|(p, w)| (&sb, &ub, p, w))) {
        let url = format!("{base}{path}");
        let sent = t.events.iter().find(|e| e["method"] == "Network.requestWillBeSent" && e["params"]["request"]["url"] == url.as_str());
        let Some(headers) = sent.and_then(|e| e["params"]["request"]["headers"].as_object()) else {
            wrong.push(format!("{path}: события нет"));
            continue;
        };
        let mut got: Vec<_> = headers.iter().map(|(n, v)| (n.to_lowercase(), v.as_str().unwrap().to_lowercase())).collect();
        got.sort();
        let h = head(seen, path);
        let wire = |n: &str| h.split("\r\n").find_map(|l| l.strip_prefix(n)?.strip_prefix(": ")).unwrap_or_default().to_string();
        let want: Vec<_> = want.split(' ').map(|n| (n.to_string(), wire(n))).collect();
        if got != want {
            wrong.push(format!("{path}\n  Chrome {want:?}\n  событие {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "расхождений {}:\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn worker_events_carry_no_hints_thread() {
    worker_events("thread");
}

#[test]
fn worker_events_carry_no_hints_process() {
    worker_events("process");
}

/// `type` и `initialPriority` события `Network.requestWillBeSent`: скрипт воркера грузит браузер (`VeryLow`), синхронные загрузки —
/// `VeryHigh`, а `importScripts` к тому же не `Script`. Съёмка Chrome for Testing 157.0.8103.78, Windows и Linux, HTTP/1.1 и HTTP/2.
fn worker_priorities(engine: &str) {
    let (t, [(_, ua), (_, ub)]) = worker_tab(engine);
    let want = [
        (&ua, "/dw.js", "Script", "VeryLow"),
        (&ua, "/mw.js", "Script", "VeryLow"),
        (&ua, "/nested.js", "Script", "VeryLow"),
        (&ua, "/dw-import.js", "Other", "VeryHigh"),
        (&ub, "/dw-import-x.js", "Other", "VeryHigh"),
        (&ua, "/dw-sync", "XHR", "VeryHigh"),
        (&ua, "/page-sync", "XHR", "VeryHigh"),
        (&ua, "/dw-xhr", "XHR", "High"),
        (&ua, "/dw-fetch", "Fetch", "High"),
        (&ua, "/page-fetch", "Fetch", "High"),
        (&ua, "/dw-dyn.js", "Script", "High"),
        (&ua, "/mw-static.js", "Script", "High"),
        (&ub, "/mw-static-x.js", "Script", "High"),
        (&ua, "/frame-after", "Document", "VeryHigh"),
    ];
    let mut wrong = Vec::new();
    for (base, path, ty, priority) in want {
        let url = format!("{base}{path}");
        let sent = t.events.iter().find(|e| e["method"] == "Network.requestWillBeSent" && e["params"]["request"]["url"] == url.as_str());
        let got = sent.map(|e| (&e["params"]["type"], &e["params"]["request"]["initialPriority"]));
        if !got.is_some_and(|(t, p)| t == ty && p == priority) {
            wrong.push(format!("{path}: Chrome {ty} {priority}, событие {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "расхождений {}:\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn worker_events_priority_thread() {
    worker_priorities("thread");
}

#[test]
fn worker_events_priority_process() {
    worker_priorities("process");
}
