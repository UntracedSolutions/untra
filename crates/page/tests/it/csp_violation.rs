#![forbid(unsafe_code)]
//! Событие `securitypolicyviolation` (CSP3 §5.3, Blink `ContentSecurityPolicy::ReportViolation` →
//! `ExecutionContextCSPDelegate::DispatchViolationEvent`): нарушение по URL — доверенное событие
//! на документе задачей `Networking` раньше исхода запроса, поля — `GatherSecurityPolicyViolationEventData`
//! Blink 157; конструктор `SecurityPolicyViolationEvent`. Загрузчик в памяти.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Url};

const DOC: &str = "http://example.test/content-security-policy/securitypolicyviolation/t.html";
const OTHER: &str = "http://www1.example.test/content-security-policy/support/fail.png";
const GIF: &str = "data:image/gif;base64,R0lGODlhAQABAAAAACH5BAEKAAEALAAAAAABAAEAAAICTAEAOw==";

/// Загрузчик в памяти: документ `DOC` — с заголовками `doc`, `*.js` — `script`, прочее —
/// `text/plain`.
struct MemLoader {
    doc: Vec<(&'static str, &'static str)>,
    body: String,
    script: &'static str,
}

impl ResourceLoader for MemLoader {
    fn start(&self, request: Request, reply: Reply) {
        let (headers, body) = if request.url.as_str() == DOC {
            (self.doc.clone(), self.body.clone())
        } else if request.url.path().ends_with(".js") {
            (vec![("Content-Type", "text/javascript")], self.script.to_string())
        } else {
            (vec![("Content-Type", "text/plain")], "ok".to_string())
        };
        reply.send(Ok(Response {
            status: 200,
            headers: headers.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect(),
            body: body.into_bytes(),
            url: request.url.clone(),
            redirects: vec![],
            status_text: "OK".into(),
            tainting: Default::default(),
            nav: None,
        }));
    }
}

fn opts(doc: Vec<(&'static str, &'static str)>, body: String, script: &'static str) -> LoadOptions {
    LoadOptions {
        url: Some(Url::parse(DOC).unwrap()),
        loader: Some(Arc::new(MemLoader { doc, body, script })),
        profile: Some(Arc::new(
            untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref.json")).expect("пример профиля"),
        )),
        ..LoadOptions::DEFAULT
    }
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
}

/// Слушатель документа: `log('violation')` и поля события в `__v`.
const LISTEN: &str = "<script>function log(m){(globalThis.__log=globalThis.__log||[]).push(m)}\
    document.addEventListener('securitypolicyviolation', function(e) { log('violation');\
    (globalThis.__v=globalThis.__v||[]).push([e.type, e.isTrusted, e.bubbles, e.cancelable, e.composed,\
    e.target === document, e.constructor.name, e.documentURI, e.referrer, e.blockedURI, e.violatedDirective,\
    e.effectiveDirective, e.originalPolicy, e.disposition, e.sourceFile, e.statusCode, e.lineNumber,\
    e.columnNumber, e.sample].join('|')) });</script>";

/// Документ с политикой в `meta` и скриптом `body`.
fn meta(policy: &str, body: &str) -> Page {
    markup(policy, &format!("<script>{body}</script>"), "")
}

/// Документ с политикой в `meta` и телом `body`; внешние скрипты — `script`.
fn markup(policy: &str, body: &str, script: &'static str) -> Page {
    let html = format!(
        "<!DOCTYPE html><html><head><meta http-equiv=\"Content-Security-Policy\" content=\"{policy}\">{LISTEN}</head>\
         <body>{body}</body></html>"
    );
    let mut page = Page::load_with(html.as_bytes(), opts(vec![], String::new(), script)).expect("загрузка");
    idle(&mut page);
    page
}

/// Документ по сети с заголовками `headers` и телом `body`.
fn network(headers: Vec<(&'static str, &'static str)>, body: &str) -> Page {
    let html = format!("<!DOCTYPE html><html><head>{LISTEN}</head><body>{body}</body></html>");
    let mut page = Page::load_url(Url::parse(DOC).unwrap(), opts(headers, html, "")).expect("загрузка");
    idle(&mut page);
    page
}

fn logs(p: &mut Page) -> String {
    idle(p);
    p.evaluate("String(globalThis.__log || [])").unwrap()
}

fn events(p: &mut Page) -> Vec<String> {
    idle(p);
    let s = p.evaluate("(globalThis.__v || []).join('\\n')").unwrap();
    s.lines().map(str::to_owned).collect()
}

/// Поля события нарушения по URL без места исполнения (и образца).
fn fields(blocked: &str, directive: &str, policy: &str, disposition: &str, status: u16) -> String {
    fields_at(blocked, directive, policy, disposition, status, ("", 0, 0))
}

/// Поля события с местом `at`: `sourceFile`, строка, столбец.
fn fields_at(
    blocked: &str,
    directive: &str,
    policy: &str,
    disposition: &str,
    status: u16,
    (file, line, column): (&str, u32, u32),
) -> String {
    format!(
        "securitypolicyviolation|true|true|false|true|true|SecurityPolicyViolationEvent|{DOC}||{blocked}|{directive}|\
         {directive}|{policy}|{disposition}|{file}|{status}|{line}|{column}|"
    )
}

const IMG_SELF: &str = "img-src 'self'; script-src 'unsafe-inline'";

/// Запрещённое изображение (проверка `untra-page`): событие на документе раньше `error`;
/// `violatedDirective` — имя директивы, не её текст (`GatherSecurityPolicyViolationEventData`).
#[test]
fn image_blocked_fires_on_document_before_error() {
    let mut p = meta(
        IMG_SELF,
        &format!("var i = new Image(); i.onerror = function() {{ log('error') }}; i.src = '{OTHER}';"),
    );
    assert_eq!(logs(&mut p), "violation,error");
    let v = events(&mut p);
    assert_eq!(v.len(), 1, "{v:?}");
    // Документ из байтов — без ответа: статуса нет.
    assert_eq!(v[0], fields(OTHER, "img-src", IMG_SELF, "enforce", 0));
}

/// Запрещённый `data:` (проверка `dom`): `blockedURI` — только схема (`StripURLForUseInReport`),
/// событие раньше `error`.
#[test]
fn data_image_blocked_reports_scheme() {
    let mut p = meta(IMG_SELF, &format!("var i = new Image(); i.onerror = function() {{ log('error') }}; i.src = '{GIF}';"));
    assert_eq!(logs(&mut p), "violation,error");
    assert_eq!(events(&mut p), [fields("data", "img-src", IMG_SELF, "enforce", 0)]);
}

/// Политики из заголовков: `originalPolicy` — текст заголовка, `statusCode` — статус ответа
/// документа; report-only — `disposition` `report`, загрузка не запрещена.
#[test]
fn header_report_only_and_status() {
    let mut p = network(
        vec![
            ("Content-Type", "text/html"),
            ("Content-Security-Policy", "connect-src 'none'"),
            ("Content-Security-Policy-Report-Only", "img-src 'none'"),
        ],
        "<script>var i = new Image(); i.onload = i.onerror = function() { log('done') }; i.src = '/i.png#frag';</script>",
    );
    let log = logs(&mut p);
    assert!(log.starts_with("violation,done"), "{log}");
    let v = events(&mut p);
    // Второе — значок вкладки после `load` (`img-src`, контекст FAVICON).
    assert_eq!(
        v,
        [
            fields("http://example.test/i.png", "img-src", "img-src 'none'", "report", 200),
            fields("http://example.test/favicon.ico", "img-src", "img-src 'none'", "report", 200),
        ]
    );
}

/// `frame-src` чужого происхождения — `blockedURI` до происхождения (crbug.com/633306), своего —
/// URL без фрагмента. Место — вызов вставки: оно снято при создании `FrameLoadRequest`
/// (`frame_load_request.cc`), нарушение сообщает процесс браузера.
#[test]
fn frame_src_strips_cross_origin() {
    let policy = "frame-src 'none'; script-src 'unsafe-inline'";
    let mut p = meta(
        policy,
        &format!(
            "var f = document.createElement('iframe'); f.src = '{OTHER}';\ndocument.body.appendChild(f);\n\
             var g = document.createElement('iframe'); g.src = '/f.html#x';\ndocument.body.appendChild(g);"
        ),
    );
    let mut v = events(&mut p);
    v.sort();
    assert_eq!(
        v,
        [
            fields_at("http://example.test/f.html", "frame-src", policy, "enforce", 0, (DOC, 4, 15)),
            fields_at("http://www1.example.test", "frame-src", policy, "enforce", 0, (DOC, 2, 15)),
        ]
    );
}

const CONNECT: &str = "connect-src 'self'";

/// Место вызова (Blink `CaptureSourceLocation`): верхний кадр, строка и столбец с 1, адрес
/// скрипта без запроса, чужой скрипт — с полным адресом; код `eval` адреса не имеет, строка есть.
#[test]
fn location_of_the_calling_script() {
    let fetch = "\n  fetch('http://www1.example.test/content-security-policy/support/fail.png').catch(() => {});";
    let want = |at| [fields_at(OTHER, "connect-src", CONNECT, "enforce", 0, at)];
    let mut p = meta(CONNECT, fetch);
    assert_eq!(events(&mut p), want((DOC, 2, 3)));
    drop(p);
    let mut p = markup(CONNECT, "<script src='/s.js?q=1#f'></script>", fetch);
    assert_eq!(events(&mut p), want(("http://example.test/s.js", 2, 3)));
    drop(p);
    let mut p = markup(CONNECT, "<script src='http://www1.example.test/s.js?q'></script>", fetch);
    assert_eq!(events(&mut p), want(("http://www1.example.test/s.js", 2, 3)));
    drop(p);
    let mut p = meta(CONNECT, &format!("eval(\"fetch('{OTHER}').catch(() => {{}})\");"));
    assert_eq!(events(&mut p), want(("", 1, 1)));
}

/// `frame-src` из скрипта чужого происхождения: процесс браузера места не раскрывает
/// (`RenderFrameHostCSPContext::SanitizeDataForUseInCspViolation`).
#[test]
fn frame_src_hides_foreign_script() {
    let policy = "frame-src 'none'";
    let script = "var f = document.createElement('iframe'); f.src = '/f.html';\ndocument.body.appendChild(f);";
    let blocked = "http://example.test/f.html";
    let mut p = markup(policy, "<script src='http://www1.example.test/s.js'></script>", script);
    assert_eq!(events(&mut p), [fields(blocked, "frame-src", policy, "enforce", 0)]);
    drop(p);
    let mut p = markup(policy, "<script src='/s.js'></script>", script);
    assert_eq!(events(&mut p), [fields_at(blocked, "frame-src", policy, "enforce", 0, ("http://example.test/s.js", 2, 15))]);
}

const PARSED: &str = "\n<p>\n<link rel=stylesheet href='http://www1.example.test/a.css'>\n<p>\n\
    <script src='http://www1.example.test/b.js'></script>\n<p>";
const PARSED_POLICY: &str = "style-src 'self'; script-src 'unsafe-inline'";

/// Без скрипта — документ и строка разборщика на теге (столбец — долг SPEC dom); запрос
/// `<script src>` идёт внутри «script nesting level» (`html_parser_script_runner.cc`): места нет.
/// Сканер предзагрузки (политика из заголовка) о нарушении не сообщает: событие одно, с местом
/// элемента (`resource_request_utils.cc`, `CalculateReportingDisposition`).
#[test]
fn location_of_the_parser() {
    let want = |status| {
        [
            fields_at("http://www1.example.test/a.css", "style-src-elem", PARSED_POLICY, "enforce", status, (DOC, 3, 1)),
            fields("http://www1.example.test/b.js", "script-src-elem", PARSED_POLICY, "enforce", status),
        ]
    };
    let mut p = markup(PARSED_POLICY, PARSED, "");
    assert_eq!(events(&mut p), want(0));
    drop(p);
    let mut p = network(vec![("Content-Type", "text/html"), ("Content-Security-Policy", PARSED_POLICY)], PARSED);
    assert_eq!(events(&mut p), want(200));
}

/// Событие всплывает к окну; `fetch` (`connect-src`) — тоже нарушение по URL на документе.
#[test]
fn bubbles_to_window() {
    let mut p = meta(
        "connect-src 'self'; script-src 'unsafe-inline'",
        &format!(
            "window.addEventListener('securitypolicyviolation', function(e) {{\
             log('window ' + (e.target === document) + ' ' + e.eventPhase) }});\
             fetch('{OTHER}').catch(function() {{ log('rejected') }});"
        ),
    );
    let mut log: Vec<String> = logs(&mut p).split(',').map(str::to_owned).collect();
    log.sort();
    assert_eq!(log, ["rejected", "violation", "window true 3"]);
}

/// Конструктор (Blink `SecurityPolicyViolationEvent`): флаги всегда `bubbles`, `composed`, не
/// `cancelable` (словарь `EventInit` не читается); поля словаря по умолчанию — `""`, 0, `enforce`.
#[test]
fn constructor() {
    let mut p = meta("img-src 'self'", "");
    let r = p
        .evaluate(
            "var out = [];\
             try { new SecurityPolicyViolationEvent(); out.push('no throw') } catch (e) { out.push(e.name) }\
             var e = new SecurityPolicyViolationEvent('x');\
             out.push([e.isTrusted, e.bubbles, e.cancelable, e.composed, e.documentURI === '', e.sample === '',\
               e.disposition, e.statusCode, e.lineNumber, e.columnNumber].join());\
             var f = new SecurityPolicyViolationEvent('y', {bubbles: false, cancelable: true, composed: false,\
               documentURI: 'http://a/', referrer: 'r', blockedURI: 'b', violatedDirective: 'v',\
               effectiveDirective: 'img-src', originalPolicy: 'p', disposition: 'report', sourceFile: 's',\
               statusCode: 404, lineNumber: 3, columnNumber: 4, sample: 'smp'});\
             out.push([f.bubbles, f.cancelable, f.composed, f.documentURI, f.referrer, f.blockedURI,\
               f.violatedDirective, f.effectiveDirective, f.originalPolicy, f.disposition, f.sourceFile,\
               f.statusCode, f.lineNumber, f.columnNumber, f.sample].join());\
             try { new SecurityPolicyViolationEvent('z', {disposition: 'bogus'}); out.push('no throw') }\
             catch (e) { out.push(e.name) }\
             out.push(f instanceof Event, Object.prototype.toString.call(f));\
             out.join('\\n')",
        )
        .unwrap();
    assert_eq!(
        r.lines().collect::<Vec<_>>(),
        [
            "TypeError",
            "false,true,false,true,true,true,enforce,0,0,0",
            "true,false,true,http://a/,r,b,v,img-src,p,report,s,404,3,4,smp",
            "TypeError",
            "true",
            "[object SecurityPolicyViolationEvent]",
        ]
    );
}
