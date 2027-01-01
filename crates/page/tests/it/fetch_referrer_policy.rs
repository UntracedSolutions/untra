//! `referrerPolicy` запроса `fetch()` (Blink `FetchManager::Loader::PerformHTTPFetch`,
//! `SecurityPolicy::GenerateReferrer`): политика запроса — вместо политики документа или воркера,
//! пустая — политика клиента; заголовок редиректа применяет сеть, ей уходит сама политика.
//!
//! Ожидания сняты в CfT 157 (`fetch-referrer-policy/cft.out`, стенд и
//! сценарии — `probe.mjs` там же; сверка — `expect.py`): 342 значения совпали. Понижение https → http
//! обычный Chrome блокирует как смешанное содержимое (блок — в сети, здесь его нет); `Referer` для
//! него — из прохода с `--allow-running-insecure-content` (`cft-insecure.out`).

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{LoadOptions, Page, ReferrerPolicy, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Tainting, Url};

const DOC: &str = "https://a.test/doc?x=1";
const ORIGIN: &str = "https://a.test/";
/// Политика; `Referer` к своему источнику, к чужому и при понижении https → http; что уходит сети.
const TABLE: [(&str, [Option<&str>; 3], ReferrerPolicy); 9] = [
    ("", [Some(DOC), Some(ORIGIN), None], ReferrerPolicy::StrictOriginWhenCrossOrigin),
    ("no-referrer", [None, None, None], ReferrerPolicy::NoReferrer),
    ("no-referrer-when-downgrade", [Some(DOC), Some(DOC), None], ReferrerPolicy::NoReferrerWhenDowngrade),
    ("same-origin", [Some(DOC), None, None], ReferrerPolicy::SameOrigin),
    ("origin", [Some(ORIGIN), Some(ORIGIN), Some(ORIGIN)], ReferrerPolicy::Origin),
    ("strict-origin", [Some(ORIGIN), Some(ORIGIN), None], ReferrerPolicy::StrictOrigin),
    ("origin-when-cross-origin", [Some(DOC), Some(ORIGIN), Some(ORIGIN)], ReferrerPolicy::OriginWhenCrossOrigin),
    ("strict-origin-when-cross-origin", [Some(DOC), Some(ORIGIN), None], ReferrerPolicy::StrictOriginWhenCrossOrigin),
    ("unsafe-url", [Some(DOC), Some(DOC), Some(DOC)], ReferrerPolicy::UnsafeUrl),
];
const TARGETS: [&str; 3] = ["https://a.test", "https://b.test", "http://b.test"];

#[derive(Default)]
struct Server {
    doc: String,
    seen: Mutex<Vec<Request>>,
}

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        let path = request.url.path();
        let (ty, body) = match path {
            "/doc" => ("text/html", self.doc.as_str()),
            "/w.js" => ("text/javascript", "onmessage = e => eval(e.data)"),
            _ => ("text/plain", ""),
        };
        if path.starts_with("/q/") {
            self.seen.lock().unwrap().push(request.clone());
        }
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            headers: vec![("content-type".into(), ty.into()), ("access-control-allow-origin".into(), "*".into())],
            body: body.as_bytes().to_vec(),
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
        }));
    }
}

/// Документ `head` исполняет `script`; запросы `/q/`: путь → `Referer` и политика.
fn run(head: &str, script: &str) -> Vec<(String, Option<String>, ReferrerPolicy)> {
    let server = Arc::new(Server { doc: format!("<!DOCTYPE html>{head}<body>"), ..Default::default() });
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let opts = LoadOptions {
        virtual_time: true,
        loader: Some(server.clone()),
        profile: Some(Arc::new(untra_profile::load(text).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_url(Url::parse(DOC).unwrap(), opts).expect("загрузка");
    p.evaluate(&format!("{script}; 0")).expect("скрипт");
    let outcome = p.run_until_idle(RunLimits { max_tasks: 20_000, max_time: Duration::from_secs(20) });
    assert_eq!(outcome, RunOutcome::Idle);
    let mut seen: Vec<_> =
        server.seen.lock().unwrap().iter().map(|r| (r.url.as_str().to_string(), r.referrer.clone(), r.referrer_policy)).collect();
    seen.sort_by(|a, b| a.0.cmp(&b.0));
    seen
}

/// `call` — вызов с `u` (адрес) и `p` (политика) на все политики и цели; `want(строка, цель)` — ожидание.
fn every(head: &str, wrap: impl Fn(&str) -> String, call: &str, want: impl Fn(usize, usize) -> (Option<String>, ReferrerPolicy)) {
    let policies: Vec<_> = TABLE.iter().map(|r| r.0).collect();
    let code = format!("{policies:?}.forEach((p, i) => {TARGETS:?}.forEach((t, j) => {{ const u = `${{t}}/q/${{i}}-${{j}}`; {call} }}))");
    let mut seen = run(head, &wrap(&code));
    for (i, row) in TABLE.iter().enumerate() {
        for (j, target) in TARGETS.iter().enumerate() {
            let url = format!("{target}/q/{i}-{j}");
            let at = seen.iter().position(|r| r.0 == url).unwrap_or_else(|| panic!("нет запроса {url}"));
            let (_, referrer, policy) = seen.remove(at);
            assert_eq!((referrer, policy), want(i, j), "{call}: {:?} → {target}", row.0);
        }
    }
    assert!(seen.is_empty(), "лишние запросы: {seen:?}");
}

fn table(i: usize, j: usize) -> (Option<String>, ReferrerPolicy) {
    (TABLE[i].1[j].map(String::from), TABLE[i].2)
}

const PLAIN: fn(&str) -> String = |c| c.into();

#[test]
fn init_and_request() {
    every("", PLAIN, "fetch(u, { referrerPolicy: p })", table);
    every("", PLAIN, "fetch(new Request(u, { referrerPolicy: p }))", table);
    every("", PLAIN, "fetch(u, { referrer: 'about:client', referrerPolicy: p })", table);
    every("", PLAIN, "fetch(u, { keepalive: true, referrerPolicy: p })", table);
}

/// Копия без `init` и `clone()` держат политику, `init.referrerPolicy` её заменяет.
#[test]
fn copies() {
    every("", PLAIN, "fetch(new Request(new Request(u, { referrerPolicy: p })))", table);
    every("", PLAIN, "fetch(new Request(u, { referrerPolicy: p }).clone())", table);
    every("", PLAIN, "fetch(new Request(new Request(u, { referrerPolicy: 'origin' }), { referrerPolicy: p }))", table);
    every("", PLAIN, "fetch(new Request(u, { referrerPolicy: 'origin' }), { referrerPolicy: p })", table);
}

/// Непустой `init` сбрасывает реферер и политику (Blink `Request::CreateRequestWithRequestOrString`).
#[test]
fn other_init_resets() {
    let call = "fetch(new Request(new Request(u, { referrer: '/custom', referrerPolicy: p }), { cache: 'no-store' }))";
    every("", PLAIN, call, |_, j| table(0, j));
}

#[test]
fn own_referrer() {
    let own = |(r, p): (Option<String>, _)| (r.map(|r| r.replace("/doc?x=1", "/custom?1")), p);
    every("", PLAIN, "fetch(u, { referrer: '/custom?1#f', referrerPolicy: p })", |i, j| own(table(i, j)));
}

/// Политика запроса сильнее политики документа; пустая — политика документа.
#[test]
fn over_document_policy() {
    for (name, client) in [("no-referrer", 1), ("unsafe-url", 8), ("origin", 4)] {
        let head = format!("<meta name=referrer content={name}>");
        every(&head, PLAIN, "fetch(u, { referrerPolicy: p })", |i, j| table(if i == 0 { client } else { i }, j));
    }
}

#[test]
fn srcdoc_and_worker() {
    let srcdoc = |c: &str| format!("const f = document.createElement('iframe'); f.srcdoc = '<body>'; f.onload = () => f.contentWindow.eval({c:?}); document.body.append(f)");
    every("", srcdoc, "fetch(u, { referrerPolicy: p })", table);
    let worker = |c: &str| format!("const w = new Worker('/w.js'); w.postMessage({c:?})");
    every("", worker, "fetch(u, { referrerPolicy: p })", |i, j| {
        let (r, p) = table(i, j);
        (r.map(|r| r.replace("/doc?x=1", "/w.js")), p)
    });
}
