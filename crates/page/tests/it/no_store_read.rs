#![forbid(unsafe_code)]
//! Непрочитанный `fetch()` с `Cache-Control: no-store`: исход записи журнала и запись `resource` ждут, пока
//! страница прочтёт тело до конца (Chrome 157: ни `loadingFinished`, ни тела до чтения), а счёт запросов,
//! тишина сети и `load` — по концу сети, как у ответа без `no-store`.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use untra_page::{BODY_BUFFER, BodySink, LoadOptions, NET_LOG_ENTRIES, NetEntry, NetWatch, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Tainting, Url};

const DOC: &str = "https://a.test/";
const NO_STORE: &str = "/s?ns";
const PLAIN: &str = "/s";
/// Имя, статус, размер тела и конец записей `resource` потока.
const TIMING: &str = "performance.getEntriesByType('resource').filter(e => new URL(e.name).pathname === '/s')
    .map(e => [e.initiatorType, e.responseStatus, e.decodedBodySize, e.responseEnd > 0]).join('|')";

/// Документ — сразу, `/s` — заголовки с телом `kept`, конец — из теста; `/hang` держится, прочее — отказ сети.
struct Streams {
    html: String,
    sinks: Mutex<Vec<BodySink>>,
    hung: Mutex<Vec<Reply>>,
}

impl ResourceLoader for Streams {
    fn start(&self, request: Request, reply: Reply) {
        let response = |kind: &str, body: &[u8]| Response {
            nav: None,
            status: 200,
            status_text: String::new(),
            headers: vec![("content-type".into(), kind.into())],
            body: body.to_vec(),
            url: request.url.clone(),
            redirects: vec![],
            tainting: Default::default(),
        };
        match request.url.path() {
            "/" => reply.send(Ok(response("text/html", self.html.as_bytes()))),
            "/s" => {
                let query = request.url.query().unwrap_or_default();
                let body: &[u8] = if query.contains("empty") {
                    b""
                } else if query.contains("json") {
                    b"{\"a\": 1}"
                } else {
                    b"kept"
                };
                let mut r = response("text/plain", body);
                if query.starts_with("ns") {
                    r.headers.push(("cache-control".into(), "private, No-Store".into()));
                }
                for (name, value) in request.url.query_pairs() {
                    match &*name {
                        "cc" => r.headers.push(("cache-control".into(), value.into_owned())),
                        "code" => {
                            r.status = value.parse().unwrap();
                            r.body.clear();
                        }
                        "type" => r.headers[0].1 = value.into_owned(),
                        _ => {}
                    }
                }
                if request.url.host_str() == Some("b.test") {
                    r.tainting = Tainting::Opaque;
                }
                if query.contains("nosniff") {
                    r.headers.push(("x-content-type-options".into(), "nosniff".into()));
                }
                let sink = reply.stream(r);
                if query.contains("whole") {
                    return sink.finish(Ok(()));
                }
                self.sinks.lock().unwrap().push(sink);
            }
            "/hang" => self.hung.lock().unwrap().push(reply),
            _ => {}
        }
    }
}

struct Tab {
    page: Page,
    net: Arc<Streams>,
    watch: NetWatch,
}

impl Tab {
    fn open(script: &str) -> Tab {
        let html = format!("<!DOCTYPE html><script>globalThis.loads = 0; addEventListener('load', () => loads++); {script}</script>");
        let net = Arc::new(Streams { html, sinks: Mutex::default(), hung: Mutex::default() });
        let opts = LoadOptions { loader: Some(net.clone()), ..LoadOptions::DEFAULT };
        let page = Page::load_url(Url::parse(DOC).unwrap(), opts).expect("загрузка");
        let watch = page.network_watch();
        let mut tab = Tab { page, net, watch };
        tab.run();
        tab
    }

    /// Страница, получившая заголовки `url`; ответ — в `kept`.
    fn fetched(url: &str, init: &str) -> Tab {
        let tab = Tab::open(&format!("globalThis.c = new AbortController; fetch('{url}', {init}).then(r => {{ globalThis.kept = r }})"));
        assert_eq!(tab.net.sinks.lock().unwrap().len(), 1);
        tab
    }

    fn run(&mut self) -> RunOutcome {
        self.page.run_until_idle(RunLimits { max_tasks: 5_000, max_time: Duration::from_millis(100) })
    }

    /// Сеть отдала тело целиком; страница этого ещё не знает.
    fn network_end(&self) {
        let sink = self.net.sinks.lock().unwrap().pop().unwrap();
        sink.finish(Ok(()));
    }

    /// Сеть шлёт куски, пока загрузчику есть место, но не больше `limit` байт; сколько ушло.
    fn pump(&mut self, limit: usize) -> usize {
        const PIECE: usize = 64 * 1024;
        let mut sent = 0;
        while sent < limit && self.net.sinks.lock().unwrap()[0].has_room() {
            self.net.sinks.lock().unwrap()[0].push(vec![b'x'; PIECE]);
            sent += PIECE;
            self.run();
        }
        sent
    }

    fn collect(&mut self) {
        for _ in 0..3 {
            self.page.collect_garbage_precise();
            self.run();
        }
    }

    fn ev(&mut self, src: &str) -> String {
        self.page.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
    }

    fn entry(&self) -> NetEntry {
        let mut all: Vec<_> = self.watch.entries_since(0).into_iter().filter(|e| Url::parse(&e.url).unwrap().path() == "/s").collect();
        assert_eq!(all.len(), 1);
        all.remove(0)
    }
}

#[test]
fn outcome_waits_for_the_read() {
    let begun = Instant::now();
    let mut t = Tab::fetched(NO_STORE, "{signal: c.signal}");
    assert_eq!(t.page.pending_requests(), 1);
    t.network_end();
    let ended = begun.elapsed().as_millis() as u64;
    t.run();
    let e = t.entry();
    assert_eq!((e.status, e.bytes, e.failed, e.duration_ms), (Some(200), 4, None, None));
    assert_eq!(t.page.pending_requests(), 0);
    std::thread::sleep(Duration::from_millis(300));
    let before = t.watch.revision();
    assert_eq!(t.ev("kept.text()"), "kept");
    let e = t.entry();
    assert_eq!((e.status, e.bytes, &e.failed), (Some(200), 4, &None));
    assert!(e.duration_ms.unwrap() <= ended, "время исхода — конец сети: {e:?}, {ended}");
    // Закрыта один раз: ни поздняя отмена, ни закрытие страницы записи не меняют.
    assert_eq!(t.watch.revision(), before + 1);
    t.ev("c.abort(); globalThis.kept = null; 0");
    let Tab { page, watch, .. } = t;
    drop(page);
    assert_eq!(watch.entries_since(before), [e]);
}

/// Прочитана часть тела — исхода нет; взят и последний кусок — поток ещё открыт и исхода нет: конец Blink узнаёт
/// следующим чтением.
#[test]
fn partial_read_keeps_the_outcome_waiting() {
    let mut t = Tab::fetched(NO_STORE, "{}");
    t.net.sinks.lock().unwrap()[0].push(b"more".to_vec());
    t.network_end();
    t.run();
    assert_eq!(t.ev("globalThis.d = kept.body.getReader(); d.read().then(r => r.value.length)"), "4");
    assert_eq!(t.entry().duration_ms, None);
    assert_eq!(t.ev("d.closed.then(() => { globalThis.over = true }); d.read().then(r => r.value.length)"), "4");
    t.run();
    assert_eq!((t.entry().duration_ms, t.ev(&format!("[globalThis.over, {TIMING}].join()"))), (None, ",".to_string()));
    assert_eq!(t.ev("d.read().then(r => r.done)"), "true");
    t.run();
    assert_eq!((t.entry().bytes, t.entry().duration_ms.is_some()), (8, true));
    assert_eq!(t.ev(&format!("[over, {TIMING}].join()")), "true,fetch,200,8,true");
}

/// Всё взято до конца сети: поток закрывается, исход и запись `resource` — сразу по концу.
#[test]
fn body_taken_before_the_network_end_waits_for_nothing() {
    let mut t = Tab::fetched(NO_STORE, "{}");
    assert_eq!(t.ev("globalThis.d = kept.body.getReader(); d.closed.then(() => { globalThis.over = true }); d.read().then(r => r.value.length)"), "4");
    t.network_end();
    t.run();
    assert_eq!((t.entry().bytes, t.entry().duration_ms.is_some()), (4, true));
    assert_eq!(t.ev(&format!("[globalThis.over, {TIMING}].join()")), "true,fetch,200,4,true");
}

#[test]
fn ordinary_outcome_needs_no_read() {
    let mut t = Tab::fetched(PLAIN, "{}");
    t.network_end();
    t.run();
    assert_eq!((t.entry().status, t.entry().duration_ms.is_some()), (Some(200), true));
}

/// Обычный ответ: страница забрала последний кусок и больше не читает. Место загрузчику — сразу по чтению,
/// исход — по концу сети, цикл простаивает; чтение после конца сети записи не меняет.
#[test]
fn ordinary_last_chunk_holds_nothing() {
    const READ: &str = "(async () => {
        globalThis.d ??= kept.body.getReader();
        for (var n = 0; n < want;) n += (await d.read()).value.length;
        return n;
    })()";
    for read_first in [true, false] {
        let mut t = Tab::fetched(PLAIN, "{}");
        t.net.sinks.lock().unwrap()[0].push(vec![b'x'; BODY_BUFFER]);
        assert!(!t.net.sinks.lock().unwrap()[0].has_room());
        t.run();
        let total = 4 + BODY_BUFFER;
        t.ev(&format!("globalThis.want = {total}; 0"));
        if read_first {
            assert_eq!(t.ev(READ), total.to_string());
            assert!(t.net.sinks.lock().unwrap()[0].has_room(), "загрузчик держится за прочитанное");
            assert_eq!((t.entry().duration_ms, t.page.pending_requests()), (None, 1));
        }
        t.network_end();
        let ended = t.entry();
        assert_eq!((ended.status, ended.bytes, ended.duration_ms.is_some()), (Some(200), total as u64, true));
        assert_eq!(t.run(), RunOutcome::Idle);
        if !read_first {
            assert_eq!(t.ev(READ), total.to_string());
            assert_eq!(t.run(), RunOutcome::Idle);
        }
        assert_eq!((t.entry(), t.page.pending_requests()), (ended, 0));
        assert!(t.page.network_quiet_times().1.is_some());
        assert_eq!(t.ev("d.closed.then(() => 'closed')"), "closed");
    }
}

/// `load`, `readyState`, счёт запросов и тишина сети от непрочитанного тела не зависят, запись `resource` приходит
/// с исходом и держит время конца сети; keepalive — так же.
#[test]
fn resource_entry_comes_with_the_outcome() {
    for (url, init) in [(PLAIN, "{}"), (NO_STORE, "{}"), (PLAIN, "{keepalive: true}"), (NO_STORE, "{keepalive: true}")] {
        let mut t = Tab::fetched(url, init);
        t.ev("globalThis.seen = 0; new PerformanceObserver(l => { seen += l.getEntries().length }).observe({entryTypes: ['resource']}); 0");
        t.network_end();
        t.run();
        let ended: f64 = t.ev("performance.now()").parse().unwrap();
        let entry = "fetch,200,4,true";
        assert_eq!(t.ev("[document.readyState, loads].join()"), "complete,1", "{url} {init}");
        assert_eq!(t.ev(&format!("[{TIMING}, seen].join(' ')")), if url == PLAIN { format!("{entry} 1") } else { " 0".into() }, "{url} {init}");
        assert_eq!((t.page.pending_requests(), t.page.network_quiet_times().1.is_some()), (0, true), "{url} {init}");
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(t.ev("kept.text()"), "kept");
        t.run();
        assert_eq!(t.ev(&format!("[{TIMING}, seen].join(' ')")), format!("{entry} 1"), "{url} {init}");
        let end: f64 = t.ev("performance.getEntriesByType('resource').at(-1).responseEnd").parse().unwrap();
        assert!(end <= ended, "{url} {init}: {end} > {ended}");
    }
}

/// Чтение после конца сети не уменьшает счёт идущих второй раз.
#[test]
fn read_does_not_count_the_request_twice() {
    let mut t = Tab::fetched(NO_STORE, "{}");
    t.network_end();
    t.run();
    t.ev("fetch('/hang').catch(() => 0); 0");
    assert_eq!(t.page.pending_requests(), 1);
    assert_eq!(t.ev("kept.text()"), "kept");
    assert_eq!(t.page.pending_requests(), 1);
}

/// `cancel()` из обработчика чтения, забравшего всё тело, после конца сети (съёмка Chrome 157, 25.12, «готовое
/// тело: один кусок и отмена»): у `no-store` — `loadingFailed`, `net::ERR_ABORTED`, `canceled`, у прочих ответ
/// уже кончился. Странице и консоли разница не видна.
#[test]
fn cancel_after_the_network_end_fails_the_waiting_outcome() {
    for (url, failed) in [(NO_STORE, Some("loader dropped the request")), (PLAIN, None)] {
        let mut t = Tab::fetched(url, "{}");
        t.network_end();
        t.run();
        let before = t.watch.revision();
        let seen = t.ev(
            "(async () => {
                const d = kept.body.getReader(), {value} = await d.read(), cancelled = d.cancel('why');
                return [value.length, await cancelled, await d.closed].join('|');
            })()",
        );
        assert_eq!(seen, "4||", "{url}");
        t.run();
        assert_eq!(t.ev(TIMING), "fetch,200,4,true", "{url}");
        let e = t.entry();
        assert_eq!((e.failed.as_deref(), e.duration_ms.is_some()), (failed, true), "{url}");
        assert_eq!((t.watch.revision() - before, t.page.pending_requests()), (u64::from(failed.is_some()), 0), "{url}");
        let console = t.page.console_log();
        assert!(console.is_empty(), "{url}: {console:?}");
    }
}

/// Съёмка Chrome 157, 31.12 (`no-store`, сеть кончилась, тело не прочитано): отмена сигналом и самим телом,
/// удаление кадра — `loadingFailed`, `net::ERR_ABORTED`, `canceled`; в записи `resource` размеры те же, а статус
/// после сигнала — 0.
#[test]
fn unread_body_is_ended_by_the_page() {
    for (script, failed, timing) in
        [("c.abort(); 0", true, "fetch,0,4,true"), ("kept.body.cancel().then(() => 0)", true, "fetch,200,4,true"), ("0", false, "")]
    {
        let mut t = Tab::fetched(NO_STORE, "{signal: c.signal}");
        t.network_end();
        t.run();
        assert_eq!(t.ev(script), "0");
        t.run();
        let e = t.entry();
        assert_eq!((e.failed.as_deref(), e.duration_ms.is_some()), (failed.then_some("loader dropped the request"), failed), "{script}");
        assert_eq!((t.page.pending_requests(), t.ev(TIMING)), (0, timing.to_string()), "{script}");
        assert!(t.page.console_log().is_empty(), "{script}");
    }
    let mut t = Tab::open("");
    t.ev("globalThis.f = document.body.appendChild(document.createElement('iframe')); f.contentWindow.fetch('/s?ns').then(r => { globalThis.kept = r }); 0");
    t.run();
    t.network_end();
    t.run();
    assert_eq!(t.entry().duration_ms, None);
    t.ev("f.remove(); 0");
    t.run();
    assert_eq!((t.entry().failed.as_deref(), t.page.pending_requests()), (Some("loader dropped the request"), 0));
}

#[test]
fn empty_body_needs_no_read() {
    let mut t = Tab::fetched("/s?ns&empty", "{}");
    t.network_end();
    t.run();
    assert_eq!((t.entry().status, t.entry().bytes, t.entry().duration_ms.is_some()), (Some(200), 0, true));
}

/// Там же: ни сборка мусора, ни уход со страницы (и у keepalive) исхода не дают — запись остаётся, но
/// незаконченной.
#[test]
fn collected_body_and_closed_page_leave_the_outcome_open() {
    for init in ["{}", "{keepalive: true}"] {
        let mut t = Tab::fetched(NO_STORE, init);
        t.network_end();
        t.run();
        t.ev("globalThis.kept = null; 0");
        t.collect();
        assert_eq!(t.ev(TIMING), "", "{init}");
        let e = t.entry();
        assert_eq!((e.status, e.bytes, &e.failed, e.duration_ms), (Some(200), 4, &None, None), "{init}");
        let Tab { page, watch, .. } = t;
        drop(page);
        let after = watch.entries_since(0).into_iter().find(|x| x.url == e.url);
        assert_eq!(after, Some(e), "{init}");
    }
}

/// Сеть кончилась, но тело собрано раньше, чем страница об этом узнала: исход открыт, записи `resource` нет.
#[test]
fn body_collected_before_the_page_sees_the_end_leaves_the_outcome_open() {
    let mut t = Tab::fetched(NO_STORE, "{}");
    t.ev("globalThis.kept = null; 0");
    t.network_end();
    t.collect();
    let e = t.entry();
    assert_eq!((e.status, e.bytes, e.failed, e.duration_ms), (Some(200), 4, None, None));
    assert_eq!((t.ev(TIMING), t.page.pending_requests()), (String::new(), 0));
}

/// Тело собрано, и до задачи отмены загрузки сеть успела кончиться: отмена открытый исход отказом не делает.
#[test]
fn network_end_right_after_the_collection_leaves_the_outcome_open() {
    let mut t = Tab::fetched(NO_STORE, "{}");
    t.ev("globalThis.kept = null; 0");
    for _ in 0..3 {
        t.page.collect_garbage_precise();
    }
    t.network_end();
    t.run();
    let e = t.entry();
    assert_eq!((e.status, e.bytes, e.failed, e.duration_ms), (Some(200), 4, None, None));
    assert_eq!(t.page.pending_requests(), 0);
}

/// Вытесненная запись с ждущим исходом в журнал не возвращается, счёт не портит.
#[test]
fn evicted_entry_does_not_come_back() {
    let mut t = Tab::fetched(NO_STORE, "{}");
    t.network_end();
    t.run();
    t.ev(&format!("Promise.allSettled(Array.from({{length: {NET_LOG_ENTRIES}}}, (_, i) => fetch('/x' + i))).then(() => 0)"));
    let present = |t: &Tab| t.page.network_log().iter().any(|e| e.url.ends_with(NO_STORE));
    assert_eq!((t.page.network_log().len(), present(&t)), (NET_LOG_ENTRIES, false));
    assert_eq!(t.ev("kept.text()"), "kept");
    assert_eq!((t.page.network_log().len(), present(&t), t.page.pending_requests()), (NET_LOG_ENTRIES, false, 0));
}

/// `clone()` вычитывает тело целиком: исход, закрытие и запись — без чтения веток.
#[test]
fn clone_reads_the_body_to_the_end() {
    for clone_first in [true, false] {
        let mut t = Tab::fetched(NO_STORE, "{}");
        if !clone_first {
            t.network_end();
            t.run();
            assert_eq!(t.entry().duration_ms, None);
        }
        t.ev("globalThis.copy = kept.clone(); 0");
        if clone_first {
            t.network_end();
        }
        t.run();
        assert_eq!((t.entry().bytes, t.entry().duration_ms.is_some(), &t.entry().failed), (4, true, &None), "{clone_first}");
        assert_eq!(t.ev(TIMING), "fetch,200,4,true", "{clone_first}");
        assert_eq!(t.ev("Promise.all([kept.text(), copy.text()]).then(a => a.join())"), "kept,kept");
    }
}

/// 5 МБ: с `clone()` сеть не ждёт страницу, без него — прежний предел.
#[test]
fn only_a_cloned_body_is_read_ahead() {
    const SIZE: usize = 5 << 20;
    for (url, clone, whole) in [(NO_STORE, true, true), (NO_STORE, false, false), (PLAIN, false, false)] {
        let mut t = Tab::fetched(url, "{}");
        t.ev(&format!("globalThis.copy = {clone} && kept.clone(); 0"));
        let sent = t.pump(SIZE);
        if !whole {
            assert!((BODY_BUFFER - 4..=BODY_BUFFER + 64 * 1024).contains(&sent), "{url}: {sent}");
            continue;
        }
        assert_eq!(sent, SIZE);
        t.network_end();
        t.run();
        assert_eq!((t.entry().bytes, t.entry().duration_ms.is_some()), (SIZE as u64 + 4, true));
        assert_eq!(t.ev("Promise.all([kept, copy].map(r => r.arrayBuffer().then(b => b.byteLength))).then(a => a.join())"), format!("{0},{0}", SIZE + 4));
    }
}

/// Бесконечный раздвоенный ответ останавливают отмена обеих веток, сигнал и уход со страницы.
#[test]
fn endless_cloned_body_is_stopped() {
    for stop in ["Promise.all([kept.body.cancel(), copy.body.cancel()]).then(() => 0)", "c.abort(); 0", ""] {
        let mut t = Tab::fetched(NO_STORE, "{signal: c.signal}");
        t.ev("globalThis.copy = kept.clone(); 0");
        assert_eq!(t.pump(BODY_BUFFER * 2), BODY_BUFFER * 2);
        let sink = t.net.sinks.lock().unwrap().pop().unwrap();
        assert!(!sink.is_cancelled());
        if stop.is_empty() {
            drop(t);
        } else {
            assert_eq!(t.ev(stop), "0");
            t.run();
            assert_eq!(t.page.pending_requests(), 1, "{stop}");
        }
        assert!(sink.is_cancelled(), "{stop}");
    }
}

/// Непрозрачный ответ ждёт чтения так же, а прочесть его странице нечем.
#[test]
fn opaque_outcome_waits() {
    for (url, waits) in [("https://b.test/s?ns", true), ("https://b.test/s", false)] {
        let mut t = Tab::open(&format!("fetch('{url}', {{mode: 'no-cors'}}).then(r => {{ globalThis.kept = r }})"));
        t.network_end();
        t.run();
        assert_eq!(t.ev("kept.type"), "opaque");
        assert_eq!((t.entry().status, t.entry().duration_ms.is_none()), (Some(200), waits), "{url}");
    }
}

/// Тело, заблокированное ORB, страница не получит: пришедший целиком ответ чтения не ждёт.
#[test]
fn blocked_body_is_not_awaited() {
    // По заголовкам и по началу тела.
    for query in ["type=text/html&nosniff", "type=application/json"] {
        let mut t = Tab::open(&format!("fetch('https://b.test/s?ns&{query}&whole', {{mode: 'no-cors'}}).then(r => {{ globalThis.kept = r }})"));
        assert_eq!(t.ev("kept.type"), "opaque");
        let e = t.entry();
        assert_eq!((e.status, &e.failed, e.duration_ms.is_some(), t.page.pending_requests()), (Some(200), &None, true, 0), "{query}");
        assert_eq!(t.ev(TIMING).split('|').count(), 1, "{query}");
        assert_ne!(t.ev(TIMING), "", "{query}");
    }
}

/// Признак — из заголовков ответа по разбору Blink (`ParseCacheControlDirectives`), режим кэша запроса его не даёт.
#[test]
fn directive_is_parsed_like_blink() {
    for (query, waits) in [
        ("cc=max-age%3D0&cc=No-Store", true),
        ("cc=no-store%3Dx", true),
        ("cc=no-store%3Bx", true),
        ("cc=x%3D%22a%2Cb%22%2C%20no-store", true),
        ("cc=x%3D%22a%2C%20no-store%22", false),
        ("cc=x%3D%22a%2C%20no-store", false),
        ("cc=%22no-store%22", false),
        ("cc=no-storex", false),
        ("cc=private%20no-store", false),
        ("cc=no-cache", false),
    ] {
        let mut t = Tab::fetched(&format!("/s?{query}"), "{cache: 'no-store'}");
        t.network_end();
        t.run();
        assert_eq!(t.entry().duration_ms.is_none(), waits, "{query}");
    }
}

/// Тело не из сети закрывает поток вслед за последним куском.
#[test]
fn local_bodies_close_by_themselves() {
    for url in ["'data:,kept'", "URL.createObjectURL(new Blob(['kept']))"] {
        let mut t = Tab::open("");
        let seen = t.ev(&format!(
            "fetch({url}, {{cache: 'no-store'}}).then(async r => {{ const d = r.body.getReader(), {{value}} = await d.read(); await d.closed; return value.length }})"
        ));
        assert_eq!(seen, "4", "{url}");
    }
}

/// `EventSource` читает поток сам: предел и исход от `no-store` не зависят.
#[test]
fn event_source_does_not_wait() {
    let mut t = Tab::open("globalThis.es = new EventSource('/s?ns&type=text/event-stream')");
    assert_eq!(t.pump(BODY_BUFFER * 2), BODY_BUFFER * 2);
    t.network_end();
    t.run();
    assert_eq!((t.entry().bytes, t.entry().duration_ms.is_some()), (BODY_BUFFER as u64 * 2 + 4, true));
}

/// Ответ без тела по статусу загрузку не рвёт (Blink `FetchManager::Loader::DidFinishLoading`): заголовки страница
/// получила раньше, чем загрузчик дошёл до конца, — исход обычный, и сборка мусора его не меняет.
#[test]
fn bodiless_answer_is_not_cancelled() {
    for round in 0..50 {
        for (url, init) in [
            ("/s?code=204", "{method: 'POST', body: 'x', keepalive: true}"),
            ("/s?code=204", "{method: 'POST', body: 'x'}"),
            ("/s?code=204", "{}"),
            ("/s?ns&code=205", "{}"),
        ] {
            let mut t = Tab::open(&format!("fetch('{url}', {init}).then(r => r.status).then(s => {{ globalThis.got = s }})"));
            t.collect();
            let code: u16 = url[url.len() - 3..].parse().unwrap();
            assert_eq!(t.ev("got"), code.to_string(), "{round} {url} {init}");
            assert!(!t.net.sinks.lock().unwrap()[0].is_cancelled(), "{round} {url} {init}: загрузка сорвана");
            t.network_end();
            t.run();
            let e = t.entry();
            assert_eq!((e.status, &e.failed, e.duration_ms.is_some()), (Some(code), &None, true), "{round} {url} {init}");
            assert_eq!((t.page.pending_requests(), t.ev(TIMING)), (0, format!("fetch,{code},0,true")), "{round} {url} {init}");
        }
    }
}
