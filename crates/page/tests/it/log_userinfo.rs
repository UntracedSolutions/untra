//! Логин и пароль адреса не попадают в stderr и журнал ошибок ([`untra_page::Page::errors`]); то,
//! что видят сайт и клиент CDP (`location.href`, `Error.stack`, `ErrorEvent.filename`, консоль), —
//! с адресом целиком. Сценарии идут в дочернем процессе, чтобы получить его stderr.
#![forbid(unsafe_code)]

use crate::file_input;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;
use untra_page::{
    LoadError, LoadOptions, Page, Remote, RemoteOptions, Reply, Request, ResourceLoader, Response,
    RunLimits, Url,
};

const CASE_VAR: &str = "UNTRA_TEST_LOG_USERINFO";
const TEST: &str = "log_userinfo::messages_have_no_userinfo";

/// Ответы по последнему сегменту пути: `down*` — ошибка сети, `moved*` — после перенаправления на
/// адрес с другим логином (у запроса без логина — без него), неизвестное — 404.
struct Loader;

impl ResourceLoader for Loader {
    fn start(&self, request: Request, reply: Reply) {
        let name = request
            .url
            .path()
            .rsplit('/')
            .next()
            .unwrap_or("")
            .to_string();
        if name.starts_with("down") {
            return reply.send(Err(LoadError("net::ERR_FAILED".into())));
        }
        let (status, headers, body): (u16, &[(&str, &str)], &str) = match name.as_str() {
            "deny.html" => (
                200,
                &[("content-type", "text/html"), ("x-frame-options", "DENY")],
                "",
            ),
            "csp.html" => (
                200,
                &[
                    ("content-type", "text/html"),
                    ("content-security-policy", "frame-ancestors 'none'"),
                ],
                "",
            ),
            "a.zip" => (500, &[("content-type", "application/zip")], ""),
            "plain.html" => (200, &[("content-type", "text/html")], "<p>frame"),
            "top.html" => (
                200,
                &[("content-type", "text/html")],
                "<script>top.location = '/else'</script>",
            ),
            "popup.html" => (
                200,
                &[("content-type", "text/html")],
                "<a id=a target=_blank href=/popup>x</a><script>document.getElementById('a').click()</script>",
            ),
            "throw.js" => (
                200,
                &[("content-type", "text/javascript")],
                "throw new Error('from a script')",
            ),
            "import.js" => (
                200,
                &[("content-type", "text/javascript")],
                "importScripts('gone.js')",
            ),
            // Другие логины вытесняют логин документа из списка, затем исключение с его адресом.
            "flood.html" => (
                200,
                &[("content-type", "text/html")],
                "<script>for (let i = 0; i < 200; i++) import(`http://n${i}@c.test/x.js`).catch(() => {});\
                 setTimeout(() => history.pushState(null, '', 'http://b.test/'), 1000)</script>",
            ),
            "moved-worker.js" => (
                200,
                &[("content-type", "text/javascript")],
                "throw new Error('at ' + location.href)",
            ),
            "moved-module.js" => (
                200,
                &[("content-type", "text/javascript")],
                "throw new Error('at ' + import.meta.url)",
            ),
            "moved-script.js" => (
                200,
                &[("content-type", "text/javascript")],
                "throw new Error(new Error().stack.split('\\n')[1].trim())",
            ),
            "import-moved.js" => (
                200,
                &[("content-type", "text/javascript")],
                "importScripts('moved-script.js')",
            ),
            _ => (404, &[], ""),
        };
        let mut url = request.url.clone();
        let mut redirects = vec![];
        if name.starts_with("moved") {
            redirects.push(request.url);
            if !url.username().is_empty() {
                url.set_username("Zq7moved").expect("логин");
                url.set_password(None).expect("пароль");
            }
        }
        reply.send(Ok(Response {
            nav: None,
            status,
            status_text: String::new(),
            headers: headers
                .iter()
                .map(|(n, v)| (n.to_string(), v.to_string()))
                .collect(),
            body: body.as_bytes().to_vec(),
            url,
            redirects,
            tainting: Default::default(),
        }));
    }
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits {
        max_tasks: 10_000,
        max_time: Duration::from_secs(10),
    });
}

fn page(userinfo: &str, body: &str) -> Page {
    let profile = untra_profile::load(include_str!(
        "../../../profile/examples/windows-x64-cft157-ref.json"
    ));
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(profile.expect("пример профиля"))),
        url: Some(
            Url::parse(&format!("http://{userinfo}a.test/dir/page.html")).expect("URL теста"),
        ),
        loader: Some(Arc::new(Loader)),
        ..LoadOptions::DEFAULT
    };
    let mut p =
        Page::load_with(format!("<!DOCTYPE html><body>{body}").as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    let r = p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"));
    idle(p);
    r
}

/// Сценарии страницы: название, разметка, выражение после загрузки (`{u}` — userinfo с `@`,
/// `{v}` — другой, документу неизвестный).
const PAGES: &[(&str, &str, &str)] = &[
    ("script", "<script src=missing.js></script>", ""),
    (
        "module",
        "<script type=module src=missing.mjs></script>",
        "",
    ),
    ("worker", "<script>new Worker('down.js')</script>", ""),
    (
        "module worker",
        "<script>new Worker('w.js', {type: 'module'})</script>",
        "",
    ),
    (
        "worker exception",
        "<script>new Worker('import.js')</script>",
        "",
    ),
    (
        "frame refused by X-Frame-Options",
        "<iframe src=deny.html></iframe>",
        "",
    ),
    ("frame refused by CSP", "<iframe src=csp.html></iframe>", ""),
    (
        "frame blob",
        "<iframe src='blob:http://{u}a.test:81/x'></iframe>",
        "",
    ),
    (
        "frame blob of the same origin",
        "<iframe src='blob:http://{u}a.test/x'></iframe>",
        "",
    ),
    ("frame file", "<iframe src=file:///x></iframe>", ""),
    (
        "frame mailto",
        "<iframe src=mailto:down@a.test></iframe>",
        "",
    ),
    ("frame download", "<iframe src=a.zip></iframe>", ""),
    (
        "frame reload",
        "<iframe src=plain.html></iframe>",
        "frames[0].location.reload()",
    ),
    (
        "download",
        "<a id=a href=file.bin download>x</a>",
        "document.getElementById('a').click()",
    ),
    (
        "exception with the document URL",
        "<script>history.pushState(null, '', 'http://b.test/')</script>",
        "",
    ),
    (
        "exception with a module URL",
        "<script>import('./gone.mjs')</script>",
        "",
    ),
    (
        "exception with a script URL of another host",
        "<script src='http://{u}c.test/throw.js' crossorigin></script><script>import('http://{u}c.test/gone.mjs')</script>",
        "",
    ),
    (
        "exception text of the page",
        "<script>throw new Error('see http://own:text@z.test/ and own:text')</script>",
        "",
    ),
    (
        "import map",
        "<script type=importmap>{\"integrity\": {\"./m.js\": \"sha384-a\"}}</script>\
         <script type=importmap>{\"integrity\": {\"./m.js\": \"sha384-b\"}}</script>",
        "",
    ),
    (
        "import map with a base",
        "<base href='http://{v}c.test/'>\
         <script type=importmap>{\"integrity\": {\"./m.js\": \"sha384-a\"}}</script>\
         <script type=importmap>{\"integrity\": {\"./m.js\": \"sha384-b\"}}</script>",
        "",
    ),
    (
        "import map with its own URLs",
        "<script type=importmap>{\"integrity\": {\"http://{v}d.test/m.js\": \"sha384-a\"}}</script>\
         <script type=importmap>{\"integrity\": {\"http://{v}d.test/m.js\": \"sha384-b\"}}</script>",
        "",
    ),
    (
        "import map with a malformed URL",
        "<script type=importmap>{\"imports\": {\"m\": \"http://{v}d.test:bad/\"}}</script>",
        "",
    ),
    (
        "import map error",
        "<script type=importmap>{\"scopes\": {\"http://{v}d.test/\": 1}}</script>",
        "",
    ),
    (
        "worker after a redirect",
        "<script>new Worker('moved-worker.js')</script>",
        "",
    ),
    (
        "worker import after a redirect",
        "<script>new Worker('import-moved.js')</script>",
        "",
    ),
    (
        "script after a redirect",
        "<script src=moved-script.js></script>",
        "",
    ),
    (
        "module after a redirect",
        "<script type=module src=moved-module.js></script>",
        "",
    ),
    (
        "exceptions after many other names",
        "<iframe src='http://{v}a.test/dir/flood.html'></iframe>",
        "setTimeout(() => history.pushState(null, '', 'http://main.test/'))",
    ),
];

/// Сценарии, чьё сообщение обязано быть и в журнале ошибок; у прочих — только stderr (`dom` без
/// хозяина, предупреждения карты импорта, поток воркера).
const JOURNAL: &[&str] = &[
    "script",
    "module",
    "frame refused by X-Frame-Options",
    "frame refused by CSP",
    "frame blob",
    "frame blob of the same origin",
    "frame file",
    "frame mailto",
    "frame download",
    "exception with the document URL",
    "exception with a module URL",
    "exception with a script URL of another host",
    "exception text of the page",
    "import map error",
    "script after a redirect",
    "module after a redirect",
    "exceptions after many other names",
];

/// Без хозяина навигаций и без соединителя сообщения консоли `dom` идут в stderr.
const HOSTLESS: &[(&str, &str, &str)] = &[
    ("navigation", "", "location.href = '/next'"),
    (
        "navigation to filesystem",
        "",
        "location.href = 'filesystem:http://{u}a.test/temporary/x'",
    ),
    ("WebSocket", "", "new WebSocket('ws://{u}a.test/socket')"),
    (
        "top navigation from a sandboxed frame",
        "",
        "document.body.innerHTML = '<iframe sandbox=allow-scripts src=top.html></iframe>'",
    ),
    (
        "popup from a sandboxed frame",
        "",
        "document.body.innerHTML = '<iframe sandbox=allow-scripts src=popup.html></iframe>'",
    ),
    (
        "refresh to javascript",
        "",
        "document.head.innerHTML = \"<meta http-equiv=refresh content='0;url=javascript:1'>\"",
    ),
    (
        "text track of another origin",
        "<video><track id=t src='http://{u}c.test/t.vtt'></video>",
        "document.getElementById('t').track.mode = 'showing'",
    ),
    (
        "text track from a foreign blob",
        "<video crossorigin><track id=t src='blob:http://{u}c.test/x'></video>",
        "document.getElementById('t').track.mode = 'showing'",
    ),
];

fn child(userinfo: &str) {
    let other = if userinfo.is_empty() {
        ""
    } else {
        "Zq7other:Zq7Word@"
    };
    let fill = |s: &str| s.replace("{u}", userinfo).replace("{v}", other);
    for (name, body, after) in PAGES {
        eprintln!("== {name}");
        let mut p = page(userinfo, &fill(body));
        if !after.is_empty() {
            ev(&mut p, &fill(after));
        }
        for m in p.errors().messages {
            eprintln!("journal: {m}");
        }
    }
    for (name, body, after) in HOSTLESS {
        eprintln!("== {name}");
        let mut p = page(userinfo, &fill(body));
        untra_dom::set_top_navigation_host(None);
        untra_dom::set_websocket_connector(None);
        ev(&mut p, &fill(after));
    }
    eprintln!("== form");
    unreadable_file(userinfo);
    visible(userinfo);
    visible_messages(userinfo);
}

/// Форма с файлом, которого уже нет.
fn unreadable_file(userinfo: &str) {
    let dir = file_input::Dir::new("log-userinfo");
    let file = dir.file("a.txt", b"text");
    let mut p = page(
        userinfo,
        "<form action=/send method=post enctype=multipart/form-data><input type=file name=f></form>",
    );
    let ctx = p.main_context();
    let field = p.evaluate_remote(
        ctx,
        "document.querySelector('input')",
        &RemoteOptions::default(),
    );
    let Remote::Object(o) = field.expect("поле") else {
        panic!("поле — не объект")
    };
    let node = p.remote_backend_node_id(o.handle).expect("узел");
    p.set_file_input_files(node, std::slice::from_ref(&file))
        .expect("выбор файла");
    idle(&mut p);
    std::fs::remove_file(&file).expect("файл теста");
    ev(&mut p, "document.forms[0].submit()");
}

/// Видимое сайту и клиенту CDP — с адресом целиком.
fn visible(userinfo: &str) {
    let mut p = page(
        userinfo,
        "<script>addEventListener('error', e => { globalThis.seen = [e.filename, e.error && e.error.stack.split('\\n')[1].trim()] })\
         </script><script src=throw.js></script>",
    );
    let doc = format!("http://{userinfo}a.test/dir/page.html");
    let script = format!("http://{userinfo}a.test/dir/throw.js");
    assert_eq!(
        ev(&mut p, "location.href + ' ' + document.URL"),
        format!("{doc} {doc}")
    );
    assert_eq!(
        ev(&mut p, "seen.join(' ')"),
        format!("{script} at {script}:1:7")
    );
    let pushed = "try { history.pushState(null, '', 'http://b.test/') } catch (e) { e.message.includes(`URL '${location.href}'`) }";
    assert_eq!(ev(&mut p, pushed), "true");
    ev(&mut p, "new WebSocket('ws://' + location.href.slice(7))");
    let console: Vec<String> = p.console_log().iter().map(|m| m.text.clone()).collect();
    let socket = format!("WebSocket connection to 'ws://{userinfo}a.test/dir/page.html' failed: ");
    assert!(
        console.iter().any(|t| t.starts_with(&socket)),
        "{console:?}"
    );
}

/// События об исключении и об отклонении несут исходный текст.
fn visible_messages(userinfo: &str) {
    let doc = format!("http://{userinfo}a.test/dir/page.html");
    let mut q = page(
        userinfo,
        "<script>globalThis.seen = [];\
         addEventListener('error', e => seen.push(e.message, e.error.message));\
         addEventListener('unhandledrejection', e => seen.push(e.reason.message));\
         import('./gone.mjs')</script><script>history.pushState(null, '', 'http://b.test/')</script>",
    );
    let push = format!(
        "Failed to execute 'pushState' on 'History': A history state object with URL 'http://b.test/' cannot be \
         created in a document with origin 'http://a.test' and URL '{doc}'."
    );
    assert_eq!(
        ev(&mut q, "seen.join('|')"),
        format!(
            "Uncaught SecurityError: {push}|{push}|Failed to fetch dynamically imported module: \
             http://{userinfo}a.test/dir/gone.mjs"
        )
    );
}

#[test]
fn messages_have_no_userinfo() {
    if let Ok(userinfo) = std::env::var(CASE_VAR) {
        return child(&userinfo);
    }
    let run = |userinfo: &str| {
        let out = Command::new(std::env::current_exe().expect("путь теста"))
            .args(["--exact", TEST, "--nocapture", "--test-threads=1"])
            .env(CASE_VAR, userinfo)
            .output()
            .expect("дочерний процесс");
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(
            out.status.success(),
            "{userinfo}: {}\n{err}",
            String::from_utf8_lossy(&out.stdout)
        );
        err
    };
    // Без userinfo: адреса печатаются как есть.
    let plain = run("");
    let section = |name: &str| {
        let from = plain
            .split(&format!("== {name}\n"))
            .nth(1)
            .unwrap_or_else(|| panic!("нет {name}: {plain}"));
        from.split("== ").next().unwrap_or("").to_string()
    };
    let dir = "http://a.test/dir";
    for (name, want) in [
        ("script", format!("untra: script {dir}/missing.js: ")),
        ("module", format!("untra: module {dir}/missing.mjs: ")),
        (
            "worker",
            format!("untra: worker script {dir}/down.js: net::ERR_FAILED"),
        ),
        (
            "module worker",
            format!("untra: worker script {dir}/w.js: status 404"),
        ),
        (
            "worker exception",
            format!("The script at '{dir}/gone.js' failed to load."),
        ),
        (
            "frame refused by X-Frame-Options",
            format!("Refused to display '{dir}/deny.html' in a frame"),
        ),
        (
            "frame refused by CSP",
            format!("Refused to frame '{dir}/csp.html' because"),
        ),
        (
            "frame blob",
            "Not allowed to load local resource: blob:http://a.test:81/x".into(),
        ),
        (
            "frame blob of the same origin",
            "frame: blob:http://a.test/x: net::ERR_FILE_NOT_FOUND".into(),
        ),
        (
            "frame file",
            "Not allowed to load local resource: file:///x".into(),
        ),
        ("frame mailto", "frame: net::ERR_FAILED".into()),
        (
            "frame download",
            format!("{dir}/a.zip: download failed with status 500"),
        ),
        (
            "frame reload",
            format!("untra: frame reload is not supported: {dir}/plain.html"),
        ),
        (
            "download",
            format!("untra: downloads are not supported: {dir}/file.bin"),
        ),
        (
            "exception with the document URL",
            format!("and URL '{dir}/page.html'."),
        ),
        (
            "exception with a module URL",
            format!("dynamically imported module: {dir}/gone.mjs"),
        ),
        (
            "exception with a script URL of another host",
            "imported module: http://c.test/gone.mjs".into(),
        ),
        (
            "exception text of the page",
            "Uncaught Error: see http://own:text@z.test/ and own:text".into(),
        ),
        (
            "import map",
            format!("integrity rule for url '{dir}/m.js' was removed"),
        ),
        (
            "import map with a base",
            "integrity rule for url 'http://c.test/m.js' was removed".into(),
        ),
        (
            "import map with its own URLs",
            "integrity rule for url 'http://d.test/m.js' was removed".into(),
        ),
        (
            "import map with a malformed URL",
            "Bare specifier: http://d.test:bad/".into(),
        ),
        (
            "import map error",
            "the value of the scope with prefix \"http://d.test/\" must be".into(),
        ),
        (
            "worker after a redirect",
            format!("Uncaught Error: at {dir}/moved-worker.js"),
        ),
        (
            "worker import after a redirect",
            format!("Uncaught Error: at {dir}/moved-script.js:1:"),
        ),
        (
            "script after a redirect",
            format!("Uncaught Error: at {dir}/moved-script.js:1:"),
        ),
        (
            "module after a redirect",
            format!("Uncaught Error: at {dir}/moved-module.js"),
        ),
        (
            "exceptions after many other names",
            format!(
                "URL 'http://main.test/' cannot be created in a document with origin 'http://a.test' and URL '{dir}/page.html'."
            ),
        ),
        (
            "exceptions after many other names",
            format!("and URL '{dir}/flood.html'."),
        ),
        (
            "navigation",
            "untra: navigation is not supported: http://a.test/next".into(),
        ),
        (
            "navigation to filesystem",
            "filesystem URL: filesystem:http://a.test/temporary/x".into(),
        ),
        (
            "WebSocket",
            "untra: WebSocket connection to 'ws://a.test/socket' failed: ".into(),
        ),
        (
            "top navigation from a sandboxed frame",
            format!("from frame with URL '{dir}/top.html'"),
        ),
        (
            "popup from a sandboxed frame",
            "Blocked opening 'http://a.test/popup' in a new window".into(),
        ),
        (
            "refresh to javascript",
            format!("Refused to refresh {dir}/page.html to a javascript: URL"),
        ),
        (
            "text track of another origin",
            format!("Unsafe attempt to load URL http://c.test/t.vtt from frame with URL {dir}/page.html."),
        ),
        (
            "text track from a foreign blob",
            "Not allowed to load local resource: blob:http://c.test/x".into(),
        ),
        (
            "form",
            "untra: form submission failed: http://a.test/send: file cannot be read".into(),
        ),
    ] {
        assert!(
            section(name).contains(&want),
            "{name}: нет {want:?} в {:?}",
            section(name)
        );
        if JOURNAL.contains(&name) {
            assert!(
                section(name)
                    .lines()
                    .any(|l| l.starts_with("journal: ") && l.contains(&want)),
                "{name}: нет в журнале {want:?}: {:?}",
                section(name)
            );
        }
    }
    // С логином и паролем и с токеном вместо логина — тот же вывод до байта.
    for userinfo in ["Zq7name:Zq7Secret@", "Zq7token@"] {
        let got = run(userinfo);
        let leaks: Vec<&str> = got
            .lines()
            .filter(|l| l.to_lowercase().contains("zq7"))
            .collect();
        assert!(leaks.is_empty(), "{userinfo}: {}", leaks.join("\n"));
        assert_eq!(got, plain, "{userinfo}");
    }
}
