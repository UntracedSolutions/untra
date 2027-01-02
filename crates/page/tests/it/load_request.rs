#![forbid(unsafe_code)]
//! `Page::load_request`: навигация окна верхнего уровня, начатая страницей, исполняется запросом
//! документа с методом, телом, `Content-Type`, инициатором и реферером отправки формы или
//! перехода по ссылке; новый документ — ответ загрузчика.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_page::{
    Automation, Destination, LoadOptions, Page, ReferrerPolicy, Reply, Request, RequestMode, ResourceLoader, Response,
    RunLimits, RunOutcome, Url,
};

/// Отвечает документом с методом и телом запроса, запоминает запросы документов.
#[derive(Default)]
struct Echo(Mutex<Vec<Request>>);

impl ResourceLoader for Echo {
    fn start(&self, request: Request, reply: Reply) {
        let body = format!(
            "<!DOCTYPE html><title>{} {}</title>",
            request.method,
            String::from_utf8_lossy(request.body.as_deref().unwrap_or_default())
        );
        if request.destination == Destination::Document {
            self.0.lock().unwrap().push(request.clone());
        }
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            status_text: String::new(),
            headers: vec![("content-type".into(), "text/html".into())],
            body: body.into_bytes(),
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        }));
    }
}

fn opts(loader: &Arc<Echo>) -> LoadOptions {
    LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/dir/page").unwrap()),
        loader: Some(loader.clone()),
        ..LoadOptions::DEFAULT
    }
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

/// Отправка формы `POST`: тело и тип тела формы, инициатор — происхождение документа, реферер —
/// по умолчанию (`strict-origin-when-cross-origin`); ответ становится документом.
#[test]
fn form_post_loads_with_body() {
    let loader = Arc::new(Echo::default());
    let html = "<!DOCTYPE html><form id=f method=post action='https://b.test/p?x#h'><input name=q value='a b'></form>";
    let mut p = Page::load_with(html.as_bytes(), opts(&loader)).unwrap();
    idle(&mut p);
    p.evaluate("f.submit(); 0").unwrap();
    idle(&mut p);
    let nav = p.take_requested_navigation().expect("запрос навигации");
    p.dispatch_unload();
    // Один `Runtime` на поток: прежняя страница снимается до новой.
    drop(p);
    let mut next = Page::load_request(&nav, opts(&loader), Automation::default()).unwrap();
    idle(&mut next);
    assert_eq!(next.evaluate("document.title").unwrap(), "POST q=a+b");
    assert_eq!(next.url().as_str(), "https://b.test/p?x#h");
    let reqs = loader.0.lock().unwrap();
    let r = reqs.last().unwrap();
    assert_eq!((r.method.as_str(), r.mode, r.body.as_deref()), ("POST", RequestMode::Navigate, Some(&b"q=a+b"[..])));
    assert_eq!(r.headers, [("Content-Type".to_owned(), "application/x-www-form-urlencoded".to_owned())]);
    assert_eq!(r.initiator.as_deref(), Some("https://a.test"));
    assert_eq!((r.referrer.as_deref(), r.referrer_policy), (Some("https://a.test/"), ReferrerPolicy::default()));
}

/// Инициатор запроса — происхождение документа, а не его URL: форма из `about:blank` идёт от происхождения создателя
/// (реферера у `about:` нет), из песочницы без `allow-same-origin` — от `null`.
#[test]
fn initiator_is_the_document_origin() {
    let form = "<form method=post target=_blank action=https://b.test/p></form>";
    let blank = format!("<iframe id=f></iframe><script>f.contentDocument.body.innerHTML = '{form}'; f.contentDocument.forms[0].submit()</script>");
    let sandbox =
        format!("<iframe sandbox='allow-scripts allow-forms allow-popups' srcdoc='{form}<script>document.forms[0].submit()</script>'></iframe>");
    for (html, want) in [(blank, "https://a.test"), (sandbox, "null")] {
        let loader = Arc::new(Echo::default());
        let mut p = Page::load_with(format!("<!DOCTYPE html><body>{html}").as_bytes(), opts(&loader)).unwrap();
        idle(&mut p);
        let nav = p.take_requested_navigation().expect("запрос навигации");
        drop(p);
        drop(Page::load_request(&nav, opts(&loader), Automation::default()).unwrap());
        let reqs = loader.0.lock().unwrap();
        let r = reqs.last().unwrap();
        assert_eq!((r.method.as_str(), r.initiator.as_deref(), r.referrer.as_deref()), ("POST", Some(want), None), "{html}");
    }
}

/// Отправка `multipart/form-data` (Blink `FormSubmission::Create` → `EncodeMultiPartFormData`):
/// граница `----WebKitFormBoundary` и 16 знаков в теле и `Content-Type`; имена и значения — в
/// кодировке отправки (документа windows-1252 или `accept-charset`), незакодируемое — `&#N;`.
/// `FormData` из скрипта того же документа — в UTF-8.
#[test]
fn form_post_multipart_in_form_charset() {
    /// Страница формы — ответом `text/html` без `charset` на `GET https://a.test/form` (как
    /// у `/scen/form_mp`), остальное — [`Echo`].
    struct Served(String, Echo);
    impl ResourceLoader for Served {
        fn start(&self, request: Request, reply: Reply) {
            if request.method != "GET" || request.url.path() != "/form" {
                return self.1.start(request, reply);
            }
            reply.send(Ok(Response {
                nav: None,
                status: 200,
                status_text: String::new(),
                headers: vec![("content-type".into(), "text/html".into())],
                body: self.0.clone().into_bytes(),
                url: request.url,
                redirects: vec![],
                tainting: Default::default(),
            }));
        }
    }
    fn submit(html: &str) -> (Vec<u8>, String, String) {
        let loader = Arc::new(Served(html.into(), Echo::default()));
        let opts = || LoadOptions { virtual_time: true, loader: Some(loader.clone()), ..LoadOptions::DEFAULT };
        let mut p = Page::load_url(Url::parse("https://a.test/form").unwrap(), opts()).unwrap();
        idle(&mut p);
        p.evaluate(
            "new Response(new FormData(f)).bytes().then(b => globalThis.__r = [...b].map(c => c < 128 ? \
             String.fromCharCode(c) : '%' + c.toString(16)).join('')); f.submit(); 0",
        )
        .unwrap();
        idle(&mut p);
        let script = p.evaluate("document.characterSet + ' ' + __r.replace(/WebKitFormBoundary\\w{16}/g, 'B')").unwrap();
        let nav = p.take_requested_navigation().expect("запрос навигации");
        p.dispatch_unload();
        drop(p);
        let next = Page::load_request(&nav, opts(), Automation::default()).unwrap();
        drop(next);
        let reqs = loader.1.0.lock().unwrap();
        let r = reqs.last().unwrap();
        assert_eq!((r.method.as_str(), r.headers.len()), ("POST", 1));
        let (name, value) = &r.headers[0];
        assert_eq!(name, "Content-Type");
        let boundary = value.strip_prefix("multipart/form-data; boundary=").expect("тип multipart").to_owned();
        let tail = boundary.strip_prefix("----WebKitFormBoundary").expect("граница Blink");
        assert!(tail.len() == 16 && tail.bytes().all(|c| c.is_ascii_alphanumeric()), "{boundary}");
        (r.body.clone().unwrap_or_default(), boundary, script)
    }
    let part = |b: &str, name: &[u8], value: &[u8]| {
        let mut v = format!("--{b}\r\nContent-Disposition: form-data; name=\"").into_bytes();
        v.extend_from_slice(name);
        v.extend_from_slice(b"\"\r\n\r\n");
        v.extend_from_slice(value);
        v.extend_from_slice(b"\r\n");
        v
    };
    let form = |accept: &str| {
        format!(
            "<!DOCTYPE html><meta charset=windows-1252><form id=f method=post enctype=multipart/form-data {accept} \
             action='https://b.test/p'><input name='n&#233;' value='&#252;&#1046;'><input type=hidden name=_charset_></form>"
        )
    };
    let (body, b, script) = submit(&form(""));
    let mut want = part(&b, b"n\xe9", b"\xfc&#1046;");
    want.extend(part(&b, b"_charset_", b"windows-1252"));
    want.extend_from_slice(format!("--{b}--\r\n").as_bytes());
    assert_eq!(body, want);
    // Скрипт: `FormData` без кодировки формы — UTF-8, `_charset_` — `UTF-8`.
    assert_eq!(
        script,
        "windows-1252 ------B\r\nContent-Disposition: form-data; name=\"n%c3%a9\"\r\n\r\n%c3%bc%d0%96\r\n\
         ------B\r\nContent-Disposition: form-data; name=\"_charset_\"\r\n\r\nUTF-8\r\n------B--\r\n"
    );
    let (body, b, _) = submit(&form("accept-charset=utf-8"));
    let mut want = part(&b, "né".as_bytes(), "üЖ".as_bytes());
    want.extend(part(&b, b"_charset_", b"UTF-8"));
    want.extend_from_slice(format!("--{b}--\r\n").as_bytes());
    assert_eq!(body, want);
    // Страница сценария `form_post_multipart` (`harness` `/scen/form_mp`): без `meta charset` и
    // `charset` в ответе — кодировка по умолчанию windows-1252 (`DEFAULT_ENCODING`).
    let (body, b, script) = submit(
        "<!doctype html><title>form_mp</title><form id=f method=post enctype=\"multipart/form-data\" \
         action=\"https://b.test/scen/post_mp\"><input type=hidden name=a value=1><textarea name=t>x</textarea></form>",
    );
    assert!(script.starts_with("windows-1252 "), "{script}");
    let mut want = part(&b, b"a", b"1");
    want.extend(part(&b, b"t", b"x"));
    want.extend_from_slice(format!("--{b}--\r\n").as_bytes());
    assert_eq!(body, want);
}

/// Переход по ссылке — `GET` без тела; `rel=noreferrer` — без реферера; того же происхождения —
/// полный реферер.
#[test]
fn link_get_and_no_referrer() {
    let loader = Arc::new(Echo::default());
    let html = "<!DOCTYPE html><a id=a href='/same'>a</a><a id=b href='/nr' rel=noreferrer>b</a>";
    let mut p = Page::load_with(html.as_bytes(), opts(&loader)).unwrap();
    idle(&mut p);
    p.evaluate("a.click(); 0").unwrap();
    let same = p.take_requested_navigation().unwrap();
    p.evaluate("b.click(); 0").unwrap();
    let nr = p.take_requested_navigation().unwrap();
    // Один `Runtime` на поток: прежняя страница снимается до новой.
    drop(p);
    let mut next = Page::load_request(&same, opts(&loader), Automation::default()).unwrap();
    idle(&mut next);
    assert_eq!(next.evaluate("document.title").unwrap(), "GET");
    drop(next);
    Page::load_request(&nr, opts(&loader), Automation::default()).unwrap();
    let reqs = loader.0.lock().unwrap();
    let (same, nr) = (&reqs[reqs.len() - 2], &reqs[reqs.len() - 1]);
    assert_eq!((same.method.as_str(), same.body.as_ref(), same.headers.len()), ("GET", None, 0));
    assert_eq!(same.referrer.as_deref(), Some("https://a.test/dir/page"));
    assert_eq!((nr.referrer.as_deref(), nr.referrer_policy), (None, ReferrerPolicy::NoReferrer));
    assert_eq!(nr.initiator.as_deref(), Some("https://a.test"));
}
