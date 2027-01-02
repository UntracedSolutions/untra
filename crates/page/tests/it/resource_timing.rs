//! Resource Timing (Blink `ResourceFetcher::PopulateAndAddResourceTimingInfo`,
//! `core/timing/performance_resource_timing.cc`): записи `resource` загрузок страницы. Ожидания
//! сняты в Chrome for Testing 157 на страницах с теми же ресурсами.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{
    LoadError, LoadOptions, Page, PhaseTimes, Reply, Request, RequestMode, ResourceLoader, Response, ResponseTiming, RunLimits, StepTiming,
    Tainting, Url,
};

const SVG: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'/>";

/// Сервер: вид ответа — по расширению, особые пути — в [`Server::start`]; чужой источник —
/// `https://b.test`.
struct Server;

/// Скрипт ищет свою запись: сразу, в микрозадаче и после двух `await`.
const SELF: &str = "{ const out = [];
    const own = () => {
        const e = performance.getEntriesByType('resource').find(e => e.initiatorType === 'script' && e.name.includes('/self'));
        out.push(e ? typeof e.duration + (e.duration > 0) + (e.responseEnd <= performance.now()) : 'нет');
    };
    (window.seen ??= []).push(out);
    own();
    Promise.resolve().then(own);
    (async () => { await null; await null; own(); })(); }";

/// Документ кадра: грузит со своего хоста и отдаёт свои записи родителю.
const REPORT: &str = "<!DOCTYPE html><link rel=stylesheet href=/plain.css><script src=/plain.js></script>
  <script type=module src=/plain.mjs></script><img src=/plain.svg><img src=/tao.svg><iframe src=/inner.html></iframe><script>
  const loads = [fetch('/plain.txt').then(r => r.text()), fetch('/tao.txt').then(r => r.text())];
  onload = () => Promise.all(loads).then(() => parent.postMessage(performance.getEntriesByType('resource')
    .map(e => [e.name.split('/').pop(), e.responseStatus, e.encodedBodySize, +(e.requestStart > 0)].join(' ')).sort().join('|'), '*'));
  </script>";

fn times() -> PhaseTimes {
    PhaseTimes {
        request_time: 50.0,
        dns_start: -1.0,
        dns_end: -1.0,
        connect_start: -1.0,
        ssl_start: -1.0,
        ssl_end: -1.0,
        connect_end: -1.0,
        send_start: 2.0,
        send_end: 2.5,
        receive_headers_start: 10.0,
        receive_headers_end: 11.0,
        receive_body_end: 12.0,
    }
}

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        let path = request.url.path().to_string();
        let cross = request.initiator != Some(request.url.origin().ascii_serialization());
        if path.starts_with("/hang") {
            std::mem::forget(reply);
            return;
        }
        if path.starts_with("/refuse") {
            return reply.send(Err(LoadError("net::ERR_CONNECTION_REFUSED".into())));
        }
        let (ty, body) = match path.rsplit('.').next().unwrap() {
            "css" if path == "/imports.css" => ("text/css", "@import '/imported.css';"),
            "css" if path.starts_with("/sheet") => (
                "text/css",
                "@import '/child.css'; @font-face{font-family:F;src:url(/f.woff2)} p{font-family:F;background:url(/bg.svg)}",
            ),
            "css" => ("text/css", "p{color:red}"),
            "bin" => ("application/octet-stream", "body"),
            "mjs" if path == "/root.mjs" => ("text/javascript", "import '/dep.mjs'"),
            "js" if path.starts_with("/self") => ("text/javascript", SELF),
            "js" | "mjs" => ("text/javascript", "1"),
            "svg" => ("image/svg+xml", SVG),
            "html" if path == "/report.html" => ("text/html", REPORT),
            "html" => ("text/html", "<!DOCTYPE html>f"),
            "json" => ("application/json", "{}"),
            _ => ("text/plain;charset=utf-8", "body"),
        };
        let mut headers = vec![("content-type".to_string(), ty.to_string())];
        if path.contains("tao") {
            headers.push(("timing-allow-origin".into(), "*".into()));
        }
        // Тело потока: итоги известны только в его конце.
        let streamed = matches!(path.as_str(), "/part.txt" | "/stream.txt");
        let encoded = if path.contains("packed") { 2 } else { body.len() as u64 };
        let timing = ResponseTiming {
            version: "HTTP/1.1".into(),
            from_cache: path.starts_with("/cached"),
            response: StepTiming {
                times: (!path.contains("local")).then(|| PhaseTimes { receive_body_end: if streamed { -1.0 } else { 12.0 }, ..times() }),
                encoded_body_size: (!streamed).then_some(encoded),
                ..StepTiming::default()
            },
            ..ResponseTiming::default()
        };
        headers.extend(request.url.query_pairs().filter(|(k, _)| k == "ce").map(|(_, v)| ("Content-Encoding".to_string(), v.into_owned())));
        if path.starts_with("/attach") {
            headers.push(("content-disposition".into(), "attachment; filename=a".into()));
        }
        let redirects = if path == "/redirect.svg" { vec![request.url.clone()] } else { vec![] };
        let url = if path == "/redirect.svg" { request.url.join("/target.svg").unwrap() } else { request.url };
        let response = Response {
            status: match path.as_str() {
                "/empty.html" => 204,
                p if p.contains("miss") => 404,
                _ => 200,
            },
            status_text: String::new(),
            headers,
            body: body.into(),
            url,
            redirects,
            tainting: match (cross, request.mode) {
                (false, _) => Tainting::Basic,
                (true, RequestMode::Cors) => Tainting::Cors,
                (true, _) => Tainting::Opaque,
            },
            nav: Some(Box::new(timing)),
        };
        // Ответ приходит позже, чем кончается его цепочка замеров.
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            if streamed {
                let whole = path == "/stream.txt";
                let mut sink = reply.stream(response);
                sink.measured(Some(3), if whole { 12.0 } else { -1.0 });
                sink.finish(if whole { Ok(()) } else { Err(LoadError("net::ERR_CONTENT_LENGTH_MISMATCH".into())) });
            } else {
                reply.send(Ok(response));
            }
        });
    }
}

fn load(html: &str) -> Page {
    load_at("https://a.test/", html)
}

fn options() -> LoadOptions {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    LoadOptions {
        loader: Some(Arc::new(Server)),
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    }
}

/// Навигация к документу [`Server`].
fn navigate(url: &str) -> Page {
    Page::load_url(Url::parse(url).unwrap(), options()).expect("навигация")
}

fn load_at(url: &str, html: &str) -> Page {
    let opts = LoadOptions { url: Some(Url::parse(url).unwrap()), ..options() };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    run(&mut p);
    p
}

fn run(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 5_000, max_time: Duration::from_secs(3) });
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Записи страницы, кроме значка вкладки ([`favicon_follows_load`]): имя от корня своего источника,
/// инициатор, статус, тип, размеры.
const DUMP: &str = "performance.getEntriesByType('resource').filter(e => !e.name.endsWith('/favicon.ico')).map(e => [e.name.replace('https://a.test/', ''), e.initiatorType,
     e.responseStatus, e.contentType, e.transferSize, e.encodedBodySize, e.decodedBodySize].join(' ')).sort().join('|')";

/// Выражение `src`, затем записи страницы `html` после него.
fn after(html: &str, src: &str) -> String {
    let mut p = load(html);
    ev(&mut p, &format!("{src}; 0"));
    run(&mut p);
    ev(&mut p, DUMP)
}

#[test]
fn entries_precede_load_events() {
    let mut p = load(
        "<!DOCTYPE html><script>const seen = [];
           const has = n => performance.getEntriesByName('https://a.test/' + n, 'resource').length;
           addEventListener('load', () => seen.push('load ' + ['s.css', 'a.js', 'i.svg', 'f.html'].map(has)));</script>
         <link rel=stylesheet href=/s.css onload=\"seen.push('css ' + has('s.css'))\">
         <script src=/a.js onload=\"seen.push('js ' + has('a.js'))\"></script>
         <img src=/i.svg onload=\"seen.push('img ' + has('i.svg'))\">
         <iframe src=/f.html onload=\"seen.push('frame ' + has('f.html'))\"></iframe>
         <img src=/refuse.svg onerror=\"seen.push('error ' + has('refuse.svg'))\">",
    );
    let seen = ev(&mut p, "seen.sort().join('|')");
    assert_eq!(seen, "css 1|error 1|frame 1|img 1|js 1|load 1,1,1,1");
}

/// Скрипт во время своего выполнения уже видит свою запись (замер Chrome 157).
#[test]
fn running_script_finds_its_own_entry() {
    for attrs in ["async crossorigin", "crossorigin", "defer crossorigin", "type=module crossorigin", "async"] {
        let mut p = load(&format!("<!DOCTYPE html><script {attrs} src=https://b.test/self.js></script>"));
        assert_eq!(ev(&mut p, "window.seen.join('|')"), ["numbertruetrue"; 3].join(","), "{attrs}");
    }
}

#[test]
fn initiators_and_response_details() {
    assert_eq!(
        after(
            "<!DOCTYPE html><link rel=stylesheet href=/imports.css><script type=module src=/root.mjs></script>
             <img src='/i.svg#f'><img src=/miss.svg><iframe src='/f.html#x'></iframe><script src=/miss.js></script>",
            ""
        ),
        "dep.mjs script 200 text/javascript 301 1 1|f.html#x iframe 200 text/html 316 16 16|\
         i.svg#f img 200 image/svg+xml 362 62 62|imported.css css 200 text/css 312 12 12|\
         imports.css link 200 text/css 324 24 24|miss.js script 404 text/javascript 300 0 0|\
         miss.svg img 404 image/svg+xml 362 62 62|root.mjs script 200 text/javascript 317 17 17"
    );
}

#[test]
fn fetch_and_xhr() {
    assert_eq!(
        after(
            "<!DOCTYPE html>",
            "fetch('/a.json#h').then(r => r.text()); fetch('/refuse').catch(() => 0);
             const x = new XMLHttpRequest; x.open('GET', '/x.txt'); x.send();
             const s = new XMLHttpRequest; s.open('GET', '/sync.txt', false); s.send()"
        ),
        "a.json#h fetch 200 application/json 302 2 2|refuse fetch 0  0 0 0|sync.txt xmlhttprequest 200 text/plain 304 4 4|\
         x.txt xmlhttprequest 200 text/plain 304 4 4"
    );
}

#[test]
fn broken_body_keeps_the_response() {
    assert_eq!(after("<!DOCTYPE html>", "fetch('/part.txt').then(r => r.text()).catch(() => 0)"), "part.txt fetch 200 text/plain 303 3 4");
}

/// Итоги тела потока (сырой размер, конец) приходят после заголовков.
#[test]
fn stream_totals_complete_the_response() {
    let mut p = load("<!DOCTYPE html>");
    ev(&mut p, "fetch('/stream.txt').then(r => r.text()); 0");
    run(&mut p);
    assert_eq!(ev(&mut p, DUMP), "stream.txt fetch 200 text/plain 303 3 4");
    let end = "const e = performance.getEntriesByType('resource').find(e => e.name.includes('stream')); Math.abs(e.responseEnd - e.startTime - 12) < 0.3";
    assert_eq!(ev(&mut p, end), "true");
}

/// Сырой размер ответа из кэша — от загрузчика, `transferSize` — по состоянию кэша: 0 без сети, 300 после 304.
#[test]
fn cached_response_sizes() {
    for (name, transfer) in [("cached-local-packed", 0), ("cached-packed", 300)] {
        assert_eq!(
            after("<!DOCTYPE html>", &format!("fetch('/{name}.txt').then(r => r.text())")),
            format!("{name}.txt fetch 200 text/plain {transfer} 2 4")
        );
        let mut p = navigate(&format!("https://a.test/{name}.html"));
        let sizes = "const n = performance.getEntriesByType('navigation')[0]; [n.transferSize, n.encodedBodySize, n.decodedBodySize].join(' ')";
        assert_eq!(ev(&mut p, sizes), format!("{transfer} 2 16"));
    }
}

#[test]
fn aborted_fetch_is_recorded_without_the_response() {
    assert_eq!(
        after("<!DOCTYPE html>", "const c = new AbortController; fetch('/hang', { signal: c.signal }).catch(() => 0); c.abort()"),
        "hang fetch 0  0 0 0"
    );
}

#[test]
fn not_recorded() {
    let html = format!("<!DOCTYPE html><img src=\"data:image/svg+xml,{SVG}\"><iframe srcdoc=x></iframe><iframe src=about:blank></iframe>");
    assert_eq!(after(&html, "fetch('data:,x'); fetch(URL.createObjectURL(new Blob(['x'])))"), "");
}

#[test]
fn repeated_image_is_one_entry() {
    assert_eq!(after("<!DOCTYPE html><img src=/i.svg><img src=/i.svg>", ""), "i.svg img 200 image/svg+xml 362 62 62");
}

#[test]
fn cross_origin_details_need_timing_allow_origin() {
    let mut p = load("<!DOCTYPE html><img src=https://b.test/plain.svg><img src=https://b.test/tao.svg>");
    assert_eq!(
        ev(
            &mut p,
            "['plain', 'tao'].map(n => { const e = performance.getEntriesByName(`https://b.test/${n}.svg`)[0];
               return [e.startTime === e.fetchStart, e.responseEnd > e.startTime, e.requestStart > 0, e.responseStart > 0,
                       e.nextHopProtocol, e.encodedBodySize, e.responseStatus, e.contentType].join(); }).join('|')"
        ),
        "true,true,false,false,,0,0,|true,true,true,true,http/1.1,62,0,"
    );
}

#[test]
fn phases_follow_the_network() {
    let mut p = load("<!DOCTYPE html><img src=/i.svg>");
    assert_eq!(
        ev(
            &mut p,
            "const e = performance.getEntriesByType('resource')[0]; const near = (a, b) => Math.abs(a - b) < 0.3;
             [near(e.requestStart - e.startTime, 2), near(e.responseStart - e.startTime, 10), near(e.responseEnd - e.startTime, 12),
              e.duration === e.responseEnd - e.startTime, e.startTime > 0, e.entryType].join()"
        ),
        "true,true,true,true,true,resource"
    );
}

#[test]
fn cached_response_keeps_only_the_negotiated_protocol() {
    // Кэш HTTP хранит протокол, согласованный ALPN; у `http` его нет.
    for (url, protocol) in [("http://a.test/", ""), ("https://a.test/", "http/1.1")] {
        let mut p = load_at(url, "<!DOCTYPE html>");
        ev(&mut p, "fetch('/cached.txt'); 0");
        run(&mut p);
        assert_eq!(ev(&mut p, "performance.getEntriesByType('resource').find(e => e.name.includes('cached')).nextHopProtocol"), protocol);
    }
}

/// Заголовки `Content-Encoding` (строка запроса `ce`) и `contentEncoding` записи: замер Chrome 157.
#[test]
fn content_encoding_is_filtered() {
    let cases = [
        ("", ""),
        ("ce=", ""),
        ("ce=gzip", "gzip"),
        ("ce=GZIP", "gzip"),
        ("ce=br", "br"),
        ("ce=gzip,%20br", "multiple"),
        ("ce=gzip&ce=br", "multiple"),
        ("ce=foo", "@unknown"),
        ("ce=identity", "@unknown"),
    ];
    for (query, expected) in cases {
        let mut p = load_at(&format!("https://a.test/?{query}"), "<!DOCTYPE html>");
        ev(&mut p, &format!("fetch('/a.txt?{query}'); 0"));
        run(&mut p);
        let resource = ev(&mut p, "performance.getEntriesByType('resource').find(e => e.name.includes('a.txt')).contentEncoding");
        assert_eq!(resource, expected, "resource {query}");
        drop(p);
        let mut p = navigate(&format!("https://a.test/doc.html?{query}"));
        assert_eq!(ev(&mut p, "performance.getEntriesByType('navigation')[0].contentEncoding"), expected, "navigation {query}");
    }
}

#[test]
fn name_is_the_url_before_redirects() {
    assert_eq!(after("<!DOCTYPE html><img src=/redirect.svg>", ""), "redirect.svg img 200 image/svg+xml 362 62 62");
}

#[test]
fn csp_refusals() {
    // Загрузчик ресурсов пишет отказ, `fetch()` и медиа проверяются раньше него.
    assert_eq!(
        after(
            "<!DOCTYPE html><meta http-equiv=Content-Security-Policy content=\"img-src 'none'; connect-src 'none'; frame-src 'none'; media-src 'none'\">
             <video src=/v.mp4></video><img src=/i.svg><iframe src=/f.html></iframe>",
            "fetch('/f.txt').catch(() => 0); const x = new XMLHttpRequest; x.open('GET', '/x.txt'); x.send()"
        ),
        "f.html iframe 0  0 0 0|i.svg img 0  0 0 0|x.txt xmlhttprequest 0  0 0 0"
    );
}

/// Загрузки чужой таблицы (без CORS) записей не дают, сама она — даёт.
#[test]
fn foreign_sheet_hides_its_loads() {
    let names = |link: &str| {
        let mut p = load(&format!("<!DOCTYPE html><head>{link}</head><p>t</p>"));
        ev(&mut p, "performance.getEntriesByType('resource').map(e => e.name.split('/').pop()).filter(n => n != 'favicon.ico').sort().join()")
    };
    assert_eq!(names("<link rel=stylesheet href=/sheet.css>"), "bg.svg,child.css,f.woff2,sheet.css");
    assert_eq!(names("<link rel=stylesheet href=https://b.test/sheet.css>"), "sheet.css");
    assert_eq!(names("<link rel=stylesheet crossorigin href=https://b.test/sheet.css>"), "bg.svg,child.css,f.woff2,sheet.css");
    assert_eq!(names("<style>@import 'https://b.test/sheet.css';</style>"), "sheet.css");
}

/// Импорт блокирует отрисовку вместе с корневой таблицей, в том числе взятой из предзагрузки.
#[test]
fn imports_inherit_render_blocking() {
    let status = |html: &str| {
        let mut p = load(html);
        ev(&mut p, "performance.getEntriesByType('resource').find(e => e.name.includes('imported')).renderBlockingStatus")
    };
    assert_eq!(status("<!DOCTYPE html><head><link rel=stylesheet href=/imports.css></head><p>"), "blocking");
    assert_eq!(status("<!DOCTYPE html><head><link rel=stylesheet media=print href=/imports.css></head><p>"), "non-blocking");
    assert_eq!(status("<!DOCTYPE html><head><style>@import '/imported.css';</style></head><p>"), "blocking");
}

/// Источник документа кадра, а не его URL решает, чей ответ чужой: у `sandbox` без
/// `allow-same-origin` он непрозрачный, и свой хост — чужой (замер Chrome 157).
#[test]
fn sandboxed_frame_needs_timing_allow_origin() {
    let report = |frame: &str| {
        let mut p = load(&format!("<!DOCTYPE html><script>onmessage = e => globalThis.got = e.data</script>{frame}"));
        ev(&mut p, "got")
    };
    assert_eq!(
        report("<iframe sandbox=allow-scripts src=/report.html></iframe>"),
        "inner.html 0 0 0|plain.css 0 0 0|plain.js 0 0 0|plain.mjs 200 0 0|plain.svg 0 0 0|plain.txt 200 0 0|tao.svg 0 62 1|tao.txt 200 4 1"
    );
    assert_eq!(
        report("<iframe src=/report.html></iframe>"),
        "inner.html 200 16 1|plain.css 200 12 1|plain.js 200 1 1|plain.mjs 200 1 1|plain.svg 200 62 1|plain.txt 200 4 1|tao.svg 200 62 1|tao.txt 200 4 1"
    );
}

/// Загрузки изолированного мира страница не видит, кроме модулей (замер Chrome 157; Blink
/// `ResourceFetcher::PopulateAndAddResourceTimingInfo`).
#[test]
fn isolated_world_loads_are_not_recorded() {
    let mut p = load("<!DOCTYPE html><body>");
    let world = p.create_isolated_world(untra_page::FrameId::MAIN, "iso", false).expect("мир");
    let go = |n: &str| {
        format!(
            "new Image().src = '/{n}.svg'; fetch('/{n}.txt').then(r => r.text());
             {{ const x = new XMLHttpRequest; x.open('GET', '/{n}.json'); x.send(); }}
             for (const [tag, key, file] of [['script', 'src', 'js'], ['link', 'href', 'css']])
               document.head.append(Object.assign(document.createElement(tag), {{ rel: 'stylesheet', [key]: '/{n}.' + file }}));
             document.head.append(Object.assign(document.createElement('script'), {{ type: 'module', src: '/{n}.mjs' }})); 0"
        )
    };
    p.evaluate_in_world(world, &go("iso")).expect("изолированный мир");
    run(&mut p);
    ev(&mut p, &go("main"));
    run(&mut p);
    let names = "performance.getEntriesByType('resource').map(e => e.name.split('/').pop()).filter(n => n !== 'favicon.ico').sort().join()";
    assert_eq!(ev(&mut p, names), "iso.mjs,main.css,main.js,main.json,main.mjs,main.svg,main.txt");
}

/// Мир помнит то, что грузится позже: импорты и шрифт таблицы, `import()`. Изображение таблицы, медиа и граф
/// `<script type=module>` запись дают (замер Chrome 157).
#[test]
fn isolated_world_is_kept_by_later_loads() {
    let mut p = load("<!DOCTYPE html><body><p>text</p>");
    let world = p.create_isolated_world(untra_page::FrameId::MAIN, "iso", false).expect("мир");
    let src = "const add = (tag, o) => document.body.append(Object.assign(document.createElement(tag), o));
         add('style', { textContent: `@import '/imports.css'; @font-face{font-family:F;src:url(/f.woff2)} p{font-family:F;background:url(/bg.svg)}` });
         document.body.insertAdjacentHTML('beforeend', '<img src=/html.svg>');
         add('script', { type: 'module', src: '/root.mjs' });
         add('link', { rel: 'modulepreload', href: '/pre.mjs' });
         import('/dyn.mjs'); document.createElement('video').src = '/v.mp4'; 0";
    p.evaluate_in_world(world, src).expect("изолированный мир");
    run(&mut p);
    let names = "performance.getEntriesByType('resource').map(e => e.name.split('/').pop() + ' ' + e.initiatorType)
        .filter(n => n !== 'favicon.ico other').sort().join()";
    assert_eq!(ev(&mut p, names), "bg.svg css,dep.mjs script,pre.mjs script,root.mjs script,v.mp4 video");
}

/// Скачивание — ни записи, ни `load`; неуспешное — страница ошибки и запасная запись; 204 — запись
/// без типа и без `load`.
#[test]
fn frame_without_a_new_document() {
    let mut p = load("<!DOCTYPE html>");
    ev(
        &mut p,
        "globalThis.loads = []; for (const n of ['dl.bin', 'attach.html', 'miss.bin', 'empty.html']) {
           const f = document.createElement('iframe'); f.onload = () => loads.push(n); f.src = '/' + n; document.body.append(f); } 0",
    );
    run(&mut p);
    assert_eq!(ev(&mut p, "loads.join()"), "miss.bin");
    assert_eq!(ev(&mut p, DUMP), "empty.html iframe 204  316 16 16|miss.bin iframe 0  0 0 0");
}

#[test]
fn only_the_owner_navigation_of_a_frame_is_recorded() {
    let mut p = load("<!DOCTYPE html><iframe id=f src=/one.html></iframe>");
    ev(&mut p, "f.contentWindow.location = '/two.html'; 0");
    run(&mut p);
    ev(&mut p, "f.src = '/three.html'; 0");
    run(&mut p);
    assert_eq!(ev(&mut p, DUMP), "one.html iframe 200 text/html 316 16 16|three.html iframe 200 text/html 316 16 16");
}

/// Изображение забирает предзагрузку `link`: вторая запись не появляется.
#[test]
fn preload_is_one_link_entry() {
    assert_eq!(
        after("<!DOCTYPE html><link rel=preload as=image href=/p.svg>", "(new Image).src = '/p.svg'"),
        "p.svg link 200 image/svg+xml 362 62 62"
    );
}

/// Значок вкладки грузится после `load` окна.
#[test]
fn favicon_follows_load() {
    let mut p = load(
        "<!DOCTYPE html><script>const has = () => performance.getEntriesByName('https://a.test/favicon.ico').length;
           let atLoad; addEventListener('load', () => atLoad = has());</script>",
    );
    let src = "[atLoad, performance.getEntriesByName('https://a.test/favicon.ico').map(e => e.initiatorType)].join()";
    assert_eq!(ev(&mut p, src), "0,other");
}

#[test]
fn observer_sees_new_entries() {
    let mut p = load("<!DOCTYPE html>");
    ev(
        &mut p,
        "globalThis.got = []; new PerformanceObserver(l => got.push(...l.getEntries().map(e => e.name.slice(15)))).observe({ type: 'resource' });
         fetch('/late.txt').then(r => r.text()); 0",
    );
    run(&mut p);
    assert_eq!(ev(&mut p, "got.join()"), "late.txt");
}

/// Буфер кадра полон, а его `performance` видел только изолированный мир: событие — обработчику мира.
/// Картинку ставит страница кадра: загрузки мира записей не дают (`isolated_world_loads_are_not_recorded`).
#[test]
fn buffer_full_reaches_a_frame_world() {
    let mut p = load("<!DOCTYPE html><iframe src=/inner.html></iframe>");
    let frame = p.enable_context_events().into_iter().map(|c| c.frame).find(|f| *f != untra_page::FrameId::MAIN).expect("кадр");
    let w = p.create_isolated_world(frame, "util", true).expect("мир кадра");
    let main = p.enable_context_events().into_iter().find(|c| c.frame == frame && c.world.is_none()).expect("главный мир кадра").id;
    let world = |p: &mut Page, src: &str| p.evaluate_in_world(w, src).unwrap_or_else(|e| format!("ошибка: {e}"));
    world(
        &mut p,
        "var got = []; performance.clearResourceTimings(); performance.setResourceTimingBufferSize(0);
         performance.addEventListener('resourcetimingbufferfull', function (e) {
           got.push([this === performance, e.target === performance, e instanceof Event].join());
           performance.setResourceTimingBufferSize(9);
         }); ''",
    );
    let img = "document.body.append(Object.assign(document.createElement('img'), { src: '/late.svg' })); ''";
    p.evaluate_in_world(main, img).expect("главный мир кадра");
    run(&mut p);
    let src = "got.join('|') + ' ' + performance.getEntriesByType('resource').map(e => e.name.slice(15)).join()";
    assert_eq!(world(&mut p, src), "true,true,true late.svg");
}
