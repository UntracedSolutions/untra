#![forbid(unsafe_code)]
//! `Window.fetch` и `XMLHttpRequest` поверх ядра untra-web (ADR 033) с загрузчиком в памяти:
//! порядок событий и `readyState`, `upload`, `abort()`, ошибки сети и срока, `responseType`,
//! заголовки ответа, тексты исключений, `AbortSignal` у `fetch`. Ожидания — значения Chrome 157,
//! снятые `./x chrome` тем же выражением на странице того же происхождения (ответ `/x` — 404 без
//! тела, `data:` — заменён маршрутом с тем же ответом); ошибка сети и срок — по XHR §3.6.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadError, LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Url};

#[derive(Clone)]
struct Route {
    status: u16,
    status_text: &'static str,
    headers: Vec<(&'static str, &'static str)>,
    body: &'static str,
    /// Задержка ответа (поток загрузчика), мс.
    delay_ms: u64,
    /// Текст ошибки сети вместо ответа.
    fail: Option<&'static str>,
}

fn ok(content_type: &'static str, body: &'static str) -> Route {
    let len: &'static str = Box::leak(body.len().to_string().into_boxed_str());
    Route {
        status: 200,
        status_text: "OK",
        headers: vec![("Content-Type", content_type), ("Content-Length", len)],
        body,
        delay_ms: 0,
        fail: None,
    }
}

struct MemLoader {
    routes: HashMap<String, Route>,
}

impl ResourceLoader for MemLoader {
    fn start(&self, request: Request, reply: Reply) {
        let route = self.routes.get(request.url.as_str()).cloned().unwrap_or(Route {
            status: 404,
            status_text: "Not Found",
            headers: vec![("Content-Type", "text/html"), ("Content-Length", "0")],
            body: "",
            delay_ms: 0,
            fail: None,
        });
        let send = move || {
            if let Some(error) = route.fail {
                reply.send(Err(LoadError(error.into())));
                return;
            }
            reply.send(Ok(Response {
                nav: None,
                status: route.status,
                headers: route.headers.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect(),
                body: route.body.as_bytes().to_vec(),
                url: request.url,
                redirects: vec![],
                status_text: route.status_text.into(),
                tainting: Default::default(),
            }));
        };
        if route.delay_ms == 0 {
            send();
        } else {
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(route.delay_ms));
                send();
            });
        }
    }
}

const DOC: &str = "https://a.test/dir/page.html";

fn page() -> Page {
    page_with(true)
}

/// `virtual_time: false` — срок XHR против реальной задержки загрузчика.
fn page_with(virtual_time: bool) -> Page {
    let routes: Vec<(&str, Route)> = vec![
        ("/hello", ok("text/plain", "hello")),
        ("/json", ok("application/json", r#"{"a":1}"#)),
        ("/nope", ok("text/plain", "nope")),
        ("/blob", ok("text/x-a;charset=utf-8", "hi")),
        (
            "/headers",
            Route {
                headers: vec![("Content-Type", "text/plain"), ("X-B", "1"), ("x-a", "2"), ("X-B", "3"), ("Set-Cookie", "a=b")],
                ..ok("text/plain", "")
            },
        ),
        ("/fail", Route { fail: Some("net::ERR_CONNECTION_REFUSED"), ..ok("text/plain", "") }),
        ("/aborted", Route { fail: Some("net::ERR_ABORTED"), ..ok("text/plain", "") }),
        ("/slow", Route { delay_ms: 300, ..ok("text/plain", "late") }),
    ];
    let loader = Arc::new(MemLoader {
        routes: routes.into_iter().map(|(u, r)| (Url::parse(DOC).unwrap().join(u).unwrap().to_string(), r)).collect(),
    });
    let opts = LoadOptions {
        virtual_time,
        url: Some(Url::parse(DOC).unwrap()),
        loader: Some(loader),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
}

/// Значение выражения строкой (промис — после ожидания) или `Имя: сообщение`.
fn outcome(p: &mut Page, expr: &str) -> String {
    let src = format!(
        "globalThis.__r = undefined; (async () => {{ try {{ let v = (0, eval)({expr:?}); if (v && typeof v.then === 'function') v = await v; globalThis.__r = String(v); }} catch (e) {{ globalThis.__r = e.name + ': ' + e.message; }} }})(); 0"
    );
    p.evaluate(&src).unwrap_or_else(|e| format!("ошибка: {e}"));
    idle(p);
    p.evaluate("globalThis.__r").unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Журнал событий XHR и его `upload` (`U…`) в `l`.
const LOG: &str = r#"const l=[];x.onreadystatechange=()=>l.push("rs"+x.readyState);["loadstart","progress","load","loadend","error","abort","timeout"].forEach(t=>{x.addEventListener(t,e=>l.push(t+":"+e.loaded+"/"+e.total+"/"+e.lengthComputable));x.upload.addEventListener(t,e=>l.push("U"+t+":"+e.loaded+"/"+e.total))});"#;

fn xhr(body: &str) -> String {
    format!("new Promise(r=>{{const x=new XMLHttpRequest();{LOG}{body}}})")
}

#[test]
fn get_events_and_response() {
    let mut p = page();
    let e = xhr(
        r#"x.open("GET","/hello");x.send();l.push("sent");x.onloadend=()=>r(l.join(" ")+" | "+x.status+" "+JSON.stringify(x.statusText)+" "+JSON.stringify(x.getAllResponseHeaders())+" "+x.responseURL+" "+x.responseText)"#,
    );
    assert_eq!(
        outcome(&mut p, &e),
        "rs1 loadstart:0/0/false sent rs2 rs3 progress:5/5/true rs4 load:5/5/true loadend:5/5/true | 200 \"OK\" \
         \"content-length: 5\\r\\ncontent-type: text/plain\\r\\n\" https://a.test/hello hello"
    );
}

#[test]
fn post_upload_events_empty_body() {
    let mut p = page();
    let e = xhr(r#"x.open("POST","/x");x.send("abcd");l.push("sent");x.onloadend=()=>r(l.join(" ")+" | "+x.status)"#);
    assert_eq!(
        outcome(&mut p, &e),
        "rs1 loadstart:0/0/false Uloadstart:0/4 sent Uprogress:4/4 Uload:4/4 Uloadend:4/4 rs2 rs4 \
         load:0/0/false loadend:0/0/false | 404"
    );
}

#[test]
fn abort_in_flight() {
    let mut p = page();
    let e = xhr(
        r#"x.open("POST","/x");x.send("abcd");x.abort();l.push("after:"+x.readyState+":"+x.status);setTimeout(()=>r(l.join(" ")),300)"#,
    );
    assert_eq!(
        outcome(&mut p, &e),
        "rs1 loadstart:0/0/false Uloadstart:0/4 rs4 Uabort:0/0 Uloadend:0/0 abort:0/0/false loadend:0/0/false after:0:0"
    );
}

/// XHR §3.6 «request error steps»: `error` и `timeout` — как `abort`, без возврата к `UNSENT`.
#[test]
fn network_error_and_timeout() {
    let mut p = page();
    let e = xhr(r#"x.open("GET","/fail");x.send();x.onloadend=()=>r(l.join(" ")+" | "+x.readyState+" "+x.status)"#);
    assert_eq!(outcome(&mut p, &e), "rs1 loadstart:0/0/false rs4 Uerror:0/0 Uloadend:0/0 error:0/0/false loadend:0/0/false | 4 0");
    drop(p);
    let mut p = page_with(false);
    let e = xhr(r#"x.open("GET","/slow");x.timeout=50;x.send();x.onloadend=()=>r(l.join(" ")+" | "+x.readyState+" "+x.status)"#);
    assert_eq!(outcome(&mut p, &e), "rs1 loadstart:0/0/false rs4 Utimeout:0/0 Uloadend:0/0 timeout:0/0/false loadend:0/0/false | 4 0");
}

/// Отмена сетью (`net::ERR_ABORTED`: `Fetch.failRequest` с `Aborted`) — `abort`, а синхронный `send` бросает
/// `NetworkError` (съёмка Chrome 157).
#[test]
fn network_abort() {
    let mut p = page();
    let e = xhr(r#"x.open("GET","/aborted");x.send();x.onloadend=()=>r(l.join(" ")+" | "+x.readyState+" "+x.status)"#);
    assert_eq!(outcome(&mut p, &e), "rs1 loadstart:0/0/false rs4 Uabort:0/0 Uloadend:0/0 abort:0/0/false loadend:0/0/false | 4 0");
    let e = xhr(r#"x.open("POST","/aborted");x.send("abc");x.onloadend=()=>r(l.join(" "))"#);
    assert_eq!(
        outcome(&mut p, &e),
        "rs1 loadstart:0/0/false Uloadstart:0/3 rs4 Uabort:0/0 Uloadend:0/0 abort:0/0/false loadend:0/0/false"
    );
    let e = r#"(() => { const x = new XMLHttpRequest(); x.open("GET", "/aborted", false); try { x.send(); return "sent" } catch (e) { return e.name + " " + x.readyState + " " + x.status } })()"#;
    assert_eq!(outcome(&mut p, e), "NetworkError 4 0");
}

#[test]
fn exceptions() {
    let mut p = page();
    let e = r#"(()=>{const x=new XMLHttpRequest();const o=[];const t=f=>{try{f();o.push("ok")}catch(e){o.push(e.name+": "+e.message)}};t(()=>x.setRequestHeader("a","b"));t(()=>x.open("CONNECT","/"));t(()=>x.open("G T","/"));t(()=>x.open("GET","http://[x"));x.open("get","/");t(()=>x.setRequestHeader("a b","c"));t(()=>x.setRequestHeader("Cookie","c"));x.responseType="json";t(()=>x.responseText);t(()=>x.send());t(()=>x.send());t(()=>{x.withCredentials=true});return o.join(" || ")+" | rs="+x.readyState})()"#;
    assert_eq!(
        outcome(&mut p, e),
        "InvalidStateError: Failed to execute 'setRequestHeader' on 'XMLHttpRequest': The object's state must be OPENED. || \
         SecurityError: Failed to execute 'open' on 'XMLHttpRequest': 'CONNECT' HTTP method is unsupported. || \
         SyntaxError: Failed to execute 'open' on 'XMLHttpRequest': 'G T' is not a valid HTTP method. || \
         SyntaxError: Failed to execute 'open' on 'XMLHttpRequest': Invalid URL || \
         SyntaxError: Failed to execute 'setRequestHeader' on 'XMLHttpRequest': 'a b' is not a valid HTTP header field name. || ok || \
         InvalidStateError: Failed to read the 'responseText' property from 'XMLHttpRequest': The value is only accessible if the object's 'responseType' is '' or 'text' (was 'json'). || \
         ok || InvalidStateError: Failed to execute 'send' on 'XMLHttpRequest': The object's state must be OPENED. || \
         InvalidStateError: Failed to set the 'withCredentials' property on 'XMLHttpRequest': The value may only be set if the object's state is UNSENT or OPENED. | rs=1"
    );
}

#[test]
fn sync_exceptions() {
    let mut p = page();
    let e = r#"(()=>{const o=[];const t=f=>{try{f();o.push("ok")}catch(e){o.push(e.name+": "+e.message)}};const x=new XMLHttpRequest();x.open("GET","/x",false);t(()=>{x.timeout=5});t(()=>{x.responseType="json"});const y=new XMLHttpRequest();y.timeout=5;t(()=>y.open("GET","/x",false));const z=new XMLHttpRequest();z.responseType="json";t(()=>z.open("GET","/x",false));return o.join(" || ")})()"#;
    assert_eq!(
        outcome(&mut p, e),
        "InvalidAccessError: Failed to set the 'timeout' property on 'XMLHttpRequest': Timeouts cannot be set for synchronous requests made from a document. || \
         InvalidAccessError: Failed to set the 'responseType' property on 'XMLHttpRequest': The response type cannot be changed for synchronous requests made from a document. || \
         InvalidAccessError: Failed to execute 'open' on 'XMLHttpRequest': Synchronous requests must not set a timeout. || \
         InvalidAccessError: Failed to execute 'open' on 'XMLHttpRequest': Synchronous requests from a document must not set a response type."
    );
}

#[test]
fn response_types() {
    let mut p = page();
    let e = r#"new Promise(r=>{const x=new XMLHttpRequest();const l=[];x.responseType="arraybuffer";x.onreadystatechange=()=>l.push("rs"+x.readyState+":"+String(x.response));x.open("GET","/json");x.send();x.onloadend=()=>{const y=new XMLHttpRequest();y.responseType="json";y.open("GET","/json");y.send();y.onload=()=>{const z=new XMLHttpRequest();z.responseType="json";z.open("GET","/nope");z.send();z.onload=()=>r(l.join(" ")+" | "+x.response.byteLength+" "+(x.response===x.response)+" "+JSON.stringify(y.response)+" "+(y.response===y.response)+" "+z.response+" "+typeof z.response)}}})"#;
    assert_eq!(outcome(&mut p, e), r#"rs1:null rs2:null rs3:null rs4:[object ArrayBuffer] | 7 true {"a":1} false null object"#);
    let e = r#"new Promise(r=>{const y=new XMLHttpRequest();y.responseType="json";y.open("GET","/json");y.send();y.onload=()=>{const a=y.response;a.b=2;const z=new XMLHttpRequest();z.responseType="blob";z.open("GET","/blob");z.send();z.onload=()=>r(JSON.stringify(y.response)+" "+(z.response===z.response)+" "+z.response.type+" "+z.response.size)}})"#;
    assert_eq!(outcome(&mut p, e), r#"{"a":1} true text/x-a 2"#);
}

/// Fetch «sort and combine»: имена строчными по порядку, повторы — через `, `; `Set-Cookie` не виден.
#[test]
fn response_headers() {
    let mut p = page();
    let e = xhr(
        r#"x.open("GET","/headers");x.send();x.onload=()=>r(JSON.stringify(x.getAllResponseHeaders())+" "+x.getResponseHeader("x-b")+" "+x.getResponseHeader("set-cookie")+" "+x.getResponseHeader("X-A"))"#,
    );
    assert_eq!(outcome(&mut p, &e), r#""content-type: text/plain\r\nx-a: 2\r\nx-b: 1, 3\r\n" 1, 3 null 2"#);
}

#[test]
fn fetch_with_signal() {
    let mut p = page();
    let e = r#"(async()=>{const o=[];const c=new AbortController();const p=fetch("/x",{signal:c.signal});c.abort();o.push(await p.then(()=>"ok",e=>e.name+": "+e.message));o.push(await fetch("/x",{signal:AbortSignal.abort("r")}).then(()=>"ok",e=>String(e)));o.push(await fetch("/x",{method:"G T",signal:AbortSignal.abort("r")}).then(()=>"ok",e=>String(e)));const c2=new AbortController();const r=await fetch("/x",{signal:c2.signal});await new Promise(f=>setTimeout(f));c2.abort("late");o.push(r.status);return o.join(" || ")})()"#;
    assert_eq!(
        outcome(&mut p, e),
        "AbortError: signal is aborted without reason || r || TypeError: Failed to execute 'fetch' on 'Window': 'G T' is not a valid HTTP method. || 404"
    );
    assert_eq!(outcome(&mut p, r#"fetch("/hello").then(r=>r.text())"#), "hello");
}

/// `abort()` сигнала в той же контрольной точке микрозадач, что и исполнение промиса `fetch`
/// (после `await`, в `then` и в соседнем `then` того же промиса): промис уже исполнен, ответ остаётся.
#[test]
fn fetch_abort_in_same_microtask() {
    let mut p = page();
    let e = r#"(async()=>{const o=[];const c=new AbortController();const r=await fetch("/x",{signal:c.signal});c.abort("late");o.push(r.status,c.signal.aborted,String(c.signal.reason));const c2=new AbortController();o.push(await fetch("/x",{signal:c2.signal}).then(r=>{c2.abort();return r.status},e=>"err:"+e));const c3=new AbortController();const p3=fetch("/x",{signal:c3.signal});p3.then(()=>c3.abort("x"));o.push(await p3.then(r=>r.status,e=>"err:"+e));return o.join(" ")})()"#;
    assert_eq!(outcome(&mut p, e), "404 true late 404 404");
    assert_eq!(outcome(&mut p, r#"fetch("/hello").then(r=>r.text())"#), "hello");
}

/// `open()` или `abort()` в обработчике `readystatechange` при `DONE`: `load`/`loadend` прежнего
/// запроса не приходят (Chrome 157 `DispatchReadyStateChangeEvent`).
#[test]
fn reopen_or_abort_in_done_handler() {
    let mut p = page();
    let e = r#"new Promise(r=>{const x=new XMLHttpRequest();const l=[];let n=0;x.onreadystatechange=()=>{l.push("rs"+x.readyState);if(x.readyState==4&&!n++){x.open("GET","/y");l.push("re:"+x.readyState+":"+x.status)}};["load","loadend","abort","error"].forEach(t=>x.addEventListener(t,e=>l.push(t+":"+x.readyState+":"+x.status)));x.open("GET","/x");x.send();setTimeout(()=>r(l.join(" ")),500)})"#;
    assert_eq!(outcome(&mut p, e), "rs1 rs2 rs4 rs1 re:1:0");
    let e = r#"new Promise(r=>{const x=new XMLHttpRequest();const l=[];x.onreadystatechange=()=>{l.push("rs"+x.readyState);if(x.readyState==4){x.abort();l.push("ab:"+x.readyState+":"+x.status)}};["load","loadend","abort","error"].forEach(t=>x.addEventListener(t,e=>l.push(t+":"+x.readyState+":"+x.status)));x.open("GET","/x");x.send();setTimeout(()=>r(l.join(" ")),500)})"#;
    assert_eq!(outcome(&mut p, e), "rs1 rs2 rs4 ab:0:0");
}
