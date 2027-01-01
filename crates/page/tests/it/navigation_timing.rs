//! Navigation Timing (Blink `core/timing/performance_navigation_timing.cc`,
//! `performance_timing.cc`, `performance_navigation.cc`): запись `navigation` в буфере
//! `performance`, отметки документа, `performance.timing`, `performance.navigation`, порядок
//! ключей `toJSON`. Ожидания — WPT `navigation-timing/` (Chrome 157).

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};
use untra_profile::Profile;

fn profile() -> Profile {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    untra_profile::load(text).expect("пример профиля")
}

fn load(html: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        profile: Some(Arc::new(profile())),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn entry_exists_and_type() {
    let mut p = load("<!DOCTYPE html>");
    assert_eq!(
        ev(
            &mut p,
            "const e = performance.getEntriesByType('navigation');
             [e.length, e[0] instanceof PerformanceNavigationTiming, e[0] instanceof PerformanceResourceTiming,
              e[0] instanceof PerformanceEntry, e[0].entryType, e[0].initiatorType, e[0].type, e[0].redirectCount,
              e[0].startTime, e[0].name === location.href, e[0].renderBlockingStatus,
              performance.getEntriesByName(location.href, 'navigation').length,
              performance.getEntries()[0] === e[0]].join()"
        ),
        "1,true,true,true,navigation,navigation,navigate,0,0,true,non-blocking,1,true"
    );
}

#[test]
fn marks_are_monotonic() {
    let mut p = load("<!DOCTYPE html><body>x");
    assert_eq!(
        ev(
            &mut p,
            "const n = performance.getEntriesByType('navigation')[0];
             const m = [n.fetchStart, n.responseEnd, n.domInteractive, n.domContentLoadedEventStart,
                        n.domContentLoadedEventEnd, n.domComplete, n.loadEventStart, n.loadEventEnd];
             [m.every((v, i) => i == 0 || v >= m[i - 1]), n.loadEventEnd >= n.loadEventStart, n.duration === n.loadEventEnd,
              n.unloadEventStart, n.unloadEventEnd, n.activationStart === 0,
              'activationStart' in PerformanceNavigationTiming.prototype, n.toJSON().activationStart === 0].join()"
        ),
        "true,true,true,0,0,true,true,true"
    );
}

#[test]
fn legacy_timing_and_navigation() {
    let mut p = load("<!DOCTYPE html>");
    assert_eq!(
        ev(
            &mut p,
            "const t = performance.timing, n = performance.navigation;
             const k = Object.keys(t.toJSON());
             [t instanceof PerformanceTiming, n instanceof PerformanceNavigation, t === performance.timing,
              t.navigationStart > 1e12, t.loadEventEnd >= t.loadEventStart, t.loadEventStart >= t.domComplete,
              t.domComplete >= t.domInteractive, t.domLoading >= t.navigationStart,
              n.type, n.redirectCount, PerformanceNavigation.TYPE_RELOAD, PerformanceNavigation.TYPE_BACK_FORWARD,
              k[0], k[1], k[k.length - 1], k.length, JSON.stringify(n.toJSON())].join()"
        ),
        "true,true,true,true,true,true,true,true,0,0,1,2,connectStart,secureConnectionStart,domContentLoadedEventStart,21,{\"type\":0,\"redirectCount\":0}"
    );
}

#[test]
// Записанный долг (dom/SPEC.md): ключа `navigationId` в этом списке нет, хотя Chrome 157 его отдаёт.
fn entry_to_json_key_order() {
    let mut p = load("<!DOCTYPE html>");
    assert_eq!(
        ev(&mut p, "Object.keys(performance.getEntriesByType('navigation')[0].toJSON()).join()"),
        "name,entryType,startTime,duration,initiatorType,deliveryType,nextHopProtocol,renderBlockingStatus,contentType,contentEncoding,\
workerStart,workerRouterEvaluationStart,workerCacheLookupStart,workerMatchedSourceType,workerFinalSourceType,redirectStart,redirectEnd,\
fetchStart,domainLookupStart,domainLookupEnd,connectStart,secureConnectionStart,connectEnd,requestStart,responseStart,\
firstInterimResponseStart,finalResponseHeadersStart,responseEnd,transferSize,encodedBodySize,decodedBodySize,responseStatus,serverTiming,\
unloadEventStart,unloadEventEnd,domInteractive,domContentLoadedEventStart,domContentLoadedEventEnd,domComplete,loadEventStart,\
loadEventEnd,type,redirectCount,activationStart,criticalCHRestart,notRestoredReasons,confidence"
    );
}

#[test]
fn performance_to_json_and_mark_from_timing() {
    let mut p = load("<!DOCTYPE html>");
    assert_eq!(
        ev(
            &mut p,
            "const j = performance.toJSON();
             let r = [Object.keys(j).join(), j.timing.navigationStart === performance.timing.navigationStart].join();
             for (const a of ['navigationStart', 'unloadEventStart', 'nope']) {
               try { performance.measure('m', a); r += ',ok'; } catch (e) { r += ',' + e.name; }
             }
             try { performance.mark('navigationStart'); r += ',noerr'; } catch (e) { r += ',' + e.name; }
             r"
        ),
        "timeOrigin,timing,navigation,true,ok,InvalidAccessError,SyntaxError,SyntaxError"
    );
}

/// Тождественность (Blink `WindowPerformance::timing`/`navigation` — один объект на окно,
/// `Performance::navigation_timing_` — одна запись в `getEntries*`).
#[test]
fn objects_are_stable() {
    let mut p = load("<!DOCTYPE html>");
    assert_eq!(
        ev(
            &mut p,
            "const e = performance.getEntriesByType('navigation')[0];
             [performance.timing === performance.timing, performance.navigation === performance.navigation,
              performance.getEntriesByType('navigation')[0] === e, performance.getEntries()[0] === e,
              performance.getEntriesByName(location.href)[0] === e,
              performance.toJSON().timing.navigationStart === performance.timing.navigationStart].join()"
        ),
        "true,true,true,true,true,true"
    );
}

/// Новый документ в переиспользованном окне кадра (`srcdoc`): `performance` и `timing` окна
/// те же (Blink `WindowPerformance::ClearForWindowReuse` их не сбрасывает), запись навигации —
/// новая (`DocumentLoader::CommitNavigation` → `CreateNavigationTimingInstance`), одна.
#[test]
fn new_entry_after_window_reuse() {
    let mut p = load("<!DOCTYPE html><iframe id=f></iframe>");
    ev(
        &mut p,
        "globalThis.w0 = f.contentWindow; globalThis.p0 = w0.performance; globalThis.t0 = p0.timing;
         globalThis.e0 = p0.getEntriesByType('navigation')[0]; f.srcdoc = '<p>2'; 0",
    );
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    assert_eq!(
        ev(
            &mut p,
            "const n = p0.getEntriesByType('navigation');
             [f.contentWindow === w0, w0.performance === p0, p0.timing === t0, n.length, n[0] !== e0,
              n[0] === p0.getEntriesByType('navigation')[0], n[0].name].join()"
        ),
        "true,true,true,1,true,true,about:srcdoc"
    );
}

#[test]
fn gtag_navigation_type_read() {
    let mut p = load("<!DOCTYPE html>");
    assert_eq!(
        ev(&mut p, "(performance.getEntriesByType('navigation')[0] || {type: 'u'}).type.charAt(0)"),
        "n"
    );
}

mod network {
    use super::*;
    use untra_page::{
        Automation, CacheMode, PhaseTimes, RedirectTiming, Reply, Request, ResourceLoader, Response, ResponseTiming, StepTiming,
    };

    /// Загрузчик навигации: ответ на `html` через `delay_ms` в отдельном потоке; редиректы
    /// `redirects` — промежуточные URL цепочки; остальные запросы — 404. Замеры `nav` —
    /// как у сети: `request_time` в своих часах, разности не длиннее `delay_ms`.
    struct Net {
        start: &'static str,
        body: String,
        headers: Vec<(String, String)>,
        delay_ms: u64,
        redirects: Vec<&'static str>,
        final_url: &'static str,
        nav: Option<ResponseTiming>,
    }

    impl ResourceLoader for Net {
        fn start(&self, request: Request, reply: Reply) {
            let top = request.url.as_str() == self.start;
            let main = top || request.url.as_str().ends_with("/frame");
            let (body, mut headers) = if main { (self.body.clone(), self.headers.clone()) } else { (String::new(), vec![]) };
            headers.push(("content-type".into(), "text/html".into()));
            let status = if main { 200 } else { 404 };
            let (delay, redirects, url) = (self.delay_ms, self.redirects.clone(), self.final_url);
            let request_url = request.url.clone();
            // Запрос уходит не сразу после начала навигации.
            std::thread::sleep(Duration::from_millis(2));
            let nav = if main { self.nav.clone().map(Box::new) } else { None };
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(if main { delay } else { 0 }));
                let chain = redirects.iter().map(|u| Url::parse(u).unwrap()).collect();
                reply.send(Ok(Response {
                    status,
                    status_text: String::new(),
                    headers,
                    body: body.into_bytes(),
                    url: if top { Url::parse(url).unwrap() } else { request_url },
                    redirects: if main { chain } else { Vec::new() },
                    tainting: Default::default(),
                    nav,
                }));
            });
        }
    }

    fn net(body: &str, delay_ms: u64) -> Net {
        let start = "http://a.test/start";
        Net { start, body: body.into(), headers: vec![], delay_ms, redirects: vec![], final_url: start, nav: None }
    }

    /// Шаг без этапов: все — «не было» (`-1`).
    fn blank(request_time: f64) -> PhaseTimes {
        PhaseTimes {
            request_time,
            dns_start: -1.0,
            dns_end: -1.0,
            connect_start: -1.0,
            ssl_start: -1.0,
            ssl_end: -1.0,
            connect_end: -1.0,
            send_start: -1.0,
            send_end: -1.0,
            receive_headers_start: -1.0,
            receive_headers_end: -1.0,
            receive_body_end: -1.0,
        }
    }

    /// Свежее соединение: DNS 1–3, соединение 3–9 (TLS с 5), запрос 10, заголовки 20–21 мс.
    fn fresh(request_time: f64, tls: bool) -> PhaseTimes {
        PhaseTimes {
            dns_start: 1.0,
            dns_end: 3.0,
            connect_start: 3.0,
            ssl_start: if tls { 5.0 } else { -1.0 },
            ssl_end: if tls { 9.0 } else { -1.0 },
            connect_end: 9.0,
            send_start: 10.0,
            send_end: 10.5,
            receive_headers_start: 20.0,
            receive_headers_end: 21.0,
            ..blank(request_time)
        }
    }

    fn step(times: PhaseTimes, reused: bool) -> StepTiming {
        StepTiming { connection_reused: reused, times: Some(times), ..StepTiming::default() }
    }

    fn timed(version: &str, response: StepTiming) -> ResponseTiming {
        ResponseTiming { version: version.into(), from_cache: false, decoded: false, response, redirects: vec![] }
    }

    /// Цепочка из двух перенаправлений (0–5 и 6–10 мс), итоговый запрос — с 11 мс.
    fn chain(headers: Vec<(String, String)>) -> ResponseTiming {
        let hop = |request_time: f64, end: f64| RedirectTiming {
            status: 302,
            headers: headers.clone(),
            step: step(PhaseTimes { send_start: 1.0, receive_headers_start: end - 1.0, receive_headers_end: end, ..blank(request_time) }, false),
        };
        ResponseTiming {
            redirects: vec![hop(100.0, 5.0), hop(100.006, 4.0)],
            ..timed("HTTP/1.1", step(fresh(100.011, false), false))
        }
    }

    fn open(net: Net, cache: CacheMode) -> Page {
        open_with(net, cache, None)
    }

    fn open_with(net: Net, cache: CacheMode, referrer: Option<&str>) -> Page {
        let start = net.start;
        let opts = LoadOptions {
            url: None,
            loader: Some(Arc::new(net)),
            profile: Some(Arc::new(profile())),
            ..LoadOptions::DEFAULT
        };
        let request = Request {
            cache,
            referrer: referrer.map(str::to_string),
            ..Request::navigation(Url::parse(start).unwrap())
        };
        let mut p = Page::load_navigation(request, opts, Automation::default()).expect("навигация");
        p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
        p
    }

    const NAV: &str = "const n = performance.getEntriesByType('navigation')[0];";

    #[test]
    fn phases_follow_the_response() {
        let mut p = open(net("<!DOCTYPE html><p>x", 60), CacheMode::Default);
        assert_eq!(
            ev(
                &mut p,
                &format!(
                    "{NAV} const m = [n.fetchStart, n.domainLookupStart, n.connectStart, n.requestStart, n.responseStart, n.responseEnd];
                     [m.every((v, i) => i == 0 || v >= m[i - 1]), n.responseEnd >= 60, n.domInteractive >= n.responseEnd,
                      n.secureConnectionStart, n.responseStatus, n.type, n.redirectCount,
                      performance.now() >= 60, performance.timing.responseEnd - performance.timing.navigationStart >= 60].join()"
                )
            ),
            "true,true,true,0,200,navigate,0,true,true"
        );
    }

    #[test]
    fn reload_has_type_reload() {
        let mut p = open(net("<!DOCTYPE html>", 0), CacheMode::ValidateCache);
        assert_eq!(ev(&mut p, &format!("{NAV} [n.type, performance.navigation.type].join()")), "reload,1");
    }

    #[test]
    fn bypass_cache_reload_has_type_reload() {
        let mut p = open(net("<!DOCTYPE html>", 0), CacheMode::BypassCache);
        assert_eq!(ev(&mut p, &format!("{NAV} [n.type, performance.navigation.type].join()")), "reload,1");
    }

    #[test]
    fn redirect_count_needs_redirect_times() {
        let mut n = net("<!DOCTYPE html>", 0);
        n.redirects = vec!["http://a.test/start", "http://a.test/mid"];
        n.final_url = "http://a.test/end";
        let mut p = open(n, CacheMode::Default);
        // Путь без замеров (`nav: None`): загрузчик не отдал времён перенаправлений — счётчик не
        // показывается без них.
        assert_eq!(
            ev(&mut p, &format!("{NAV} [n.redirectCount, n.redirectStart, n.redirectEnd, performance.navigation.redirectCount].join()")),
            "0,0,0,0"
        );
    }

    #[test]
    fn cross_origin_redirects_are_hidden() {
        let mut n = net("<!DOCTYPE html>", 0);
        n.redirects = vec!["http://a.test/start", "http://other.test/mid"];
        n.final_url = "http://a.test/end";
        let mut p = open(n, CacheMode::Default);
        assert_eq!(ev(&mut p, &format!("{NAV} [n.redirectCount, n.redirectStart, n.redirectEnd].join()")), "0,0,0");
    }

    #[test]
    fn encoded_and_decoded_sizes() {
        let mut n = net("<!DOCTYPE html><p>0123456789", 0);
        n.headers = vec![("content-encoding".into(), "gzip".into()), ("content-length".into(), "17".into())];
        let mut p = open(n, CacheMode::Default);
        assert_eq!(
            ev(&mut p, &format!("{NAV} [n.contentEncoding, n.encodedBodySize, n.decodedBodySize, n.transferSize].join()")),
            "gzip,17,28,317"
        );
    }

    const PHASES: &str = "const m = [n.fetchStart, n.domainLookupStart, n.domainLookupEnd, n.connectStart, n.connectEnd, n.requestStart,
         n.responseStart, n.responseEnd]; const mono = m.every((v, i) => i == 0 || v >= m[i - 1]);
         const near = (a, b) => Math.abs(a - b) < 0.3;";

    #[test]
    fn tls_phases_come_from_the_network() {
        let mut n = net("<!DOCTYPE html>", 60);
        n.final_url = "https://a.test/start";
        n.nav = Some(timed("HTTP/2.0", step(fresh(100.0, true), false)));
        let mut p = open(n, CacheMode::Default);
        assert_eq!(
            ev(
                &mut p,
                &format!(
                    "{NAV} {PHASES}
                     [mono, near(n.domainLookupStart - n.fetchStart, 1), near(n.domainLookupEnd - n.domainLookupStart, 2),
                      n.connectStart == n.domainLookupEnd, near(n.secureConnectionStart - n.connectStart, 2),
                      near(n.connectEnd - n.connectStart, 6), n.connectEnd > n.connectStart, near(n.requestStart - n.connectEnd, 1),
                      near(n.responseStart - n.requestStart, 10), n.responseEnd >= 60, n.nextHopProtocol].join()"
                )
            ),
            "true,true,true,true,true,true,true,true,true,true,h2"
        );
    }

    #[test]
    fn legacy_timing_matches_the_entry_phases() {
        let mut n = net("<!DOCTYPE html>", 30);
        n.final_url = "https://a.test/start";
        n.nav = Some(timed("HTTP/2.0", step(fresh(100.0, true), false)));
        let mut p = open(n, CacheMode::Default);
        // `performance.timing` — целые миллисекунды от эпохи, записи — дробные от начала отсчёта.
        assert_eq!(
            ev(
                &mut p,
                &format!(
                    "{NAV} const t = performance.timing; const s = t.navigationStart;
                     [t.fetchStart >= s, t.domainLookupStart >= t.fetchStart, t.domainLookupEnd > t.domainLookupStart,
                      t.connectStart >= t.domainLookupEnd, t.secureConnectionStart > t.connectStart, t.connectEnd > t.secureConnectionStart,
                      t.requestStart >= t.connectEnd, t.responseStart > t.requestStart, t.responseEnd >= t.responseStart].join()"
                )
            ),
            "true,true,true,true,true,true,true,true,true"
        );
    }

    #[test]
    fn plain_http_has_no_secure_connection() {
        let mut n = net("<!DOCTYPE html>", 40);
        n.nav = Some(timed("HTTP/1.1", step(fresh(100.0, false), false)));
        let mut p = open(n, CacheMode::Default);
        assert_eq!(
            ev(&mut p, &format!("{NAV} {PHASES} [mono, n.secureConnectionStart, n.connectEnd > n.connectStart, n.nextHopProtocol].join()")),
            "true,0,true,http/1.1"
        );
    }

    #[test]
    fn reused_connection_collapses_to_fetch_start() {
        let mut n = net("<!DOCTYPE html>", 40);
        n.final_url = "https://a.test/start";
        let reused = PhaseTimes { send_start: 1.0, receive_headers_start: 9.0, receive_headers_end: 10.0, ..blank(100.0) };
        n.nav = Some(timed("HTTP/2.0", step(reused, true)));
        let mut p = open(n, CacheMode::Default);
        assert_eq!(
            ev(
                &mut p,
                &format!(
                    "{NAV} {PHASES}
                     [mono, n.domainLookupStart == n.fetchStart, n.domainLookupEnd == n.fetchStart, n.connectStart == n.fetchStart,
                      n.connectEnd == n.fetchStart, n.secureConnectionStart == n.fetchStart, near(n.requestStart - n.fetchStart, 1),
                      near(n.responseStart - n.requestStart, 8)].join()"
                )
            ),
            "true,true,true,true,true,true,true,true"
        );
    }

    #[test]
    fn cache_state_sets_transfer_size() {
        let mut n = net("<!DOCTYPE html><p>x", 0);
        n.nav = Some(ResponseTiming { from_cache: true, response: StepTiming::default(), ..ResponseTiming::default() });
        let mut p = open(n, CacheMode::Default);
        assert_eq!(ev(&mut p, &format!("{NAV} [n.transferSize, n.encodedBodySize > 0, n.responseEnd >= n.responseStart].join()")), "0,true,true");
    }

    const REDIRECT_TIMES: &str = "const m = [n.redirectStart, n.redirectEnd, n.fetchStart, n.requestStart, n.responseStart, n.responseEnd];";

    #[test]
    fn same_origin_redirects_have_times() {
        let mut n = net("<!DOCTYPE html>", 40);
        n.redirects = vec!["http://a.test/start", "http://a.test/mid"];
        n.final_url = "http://a.test/end";
        n.nav = Some(chain(vec![]));
        let mut p = open(n, CacheMode::Default);
        assert_eq!(
            ev(
                &mut p,
                &format!(
                    "{NAV} {REDIRECT_TIMES}
                     const t = performance.timing;
                     [n.redirectCount, performance.navigation.redirectCount, n.redirectStart > 0, n.redirectEnd > n.redirectStart,
                      n.redirectEnd - n.redirectStart >= 9.9, n.fetchStart >= n.redirectEnd, m.every((v, i) => i < 2 || v >= m[i - 1]),
                      t.redirectStart > 0, t.redirectEnd >= t.redirectStart, t.fetchStart >= t.redirectEnd].join()"
                )
            ),
            "2,2,true,true,true,true,true,true,true,true"
        );
    }

    /// Счётчик виден только вместе со временами: при видимой цепочке `redirectEnd > 0` и
    /// `fetchStart >= redirectEnd` (Blink `performance_navigation_timing.cc`).
    #[test]
    fn redirect_count_is_consistent_with_times() {
        for (nav, referrer) in [(Some(chain(vec![])), None), (None, None), (Some(chain(vec![])), Some("http://a.test/"))] {
            let mut n = net("<!DOCTYPE html>", 40);
            n.redirects = vec!["http://a.test/start", "http://a.test/mid"];
            n.final_url = "http://a.test/end";
            n.nav = nav;
            let mut p = open_with(n, CacheMode::Default, referrer);
            assert_eq!(
                ev(&mut p, &format!("{NAV} (n.redirectCount == 0 || (n.redirectStart > 0 && n.redirectEnd > 0 && n.fetchStart >= n.redirectEnd)) + ''")),
                "true"
            );
        }
    }

    #[test]
    fn cross_origin_redirects_are_hidden_with_times() {
        let mut n = net("<!DOCTYPE html>", 40);
        n.redirects = vec!["http://a.test/start", "http://other.test/mid"];
        n.final_url = "http://a.test/end";
        n.nav = Some(chain(vec![]));
        let mut p = open_with(n, CacheMode::Default, Some("http://a.test/"));
        // Цепочка скрыта, но `fetchStart` всё равно после неё.
        assert_eq!(
            ev(
                &mut p,
                &format!("{NAV} [n.redirectCount, n.redirectStart, n.redirectEnd, n.fetchStart >= 10.9, performance.timing.redirectEnd].join()")
            ),
            "0,0,0,true,0"
        );
    }

    fn cross_origin_with(tao: Option<&str>, referrer: Option<&str>) -> String {
        let mut n = net("<!DOCTYPE html>", 40);
        n.redirects = vec!["http://a.test/start", "http://other.test/mid"];
        n.final_url = "http://a.test/end";
        n.nav = Some(chain(tao.map(|v| vec![("Timing-Allow-Origin".to_string(), v.to_string())]).unwrap_or_default()));
        let mut p = open_with(n, CacheMode::Default, referrer);
        ev(&mut p, &format!("{NAV} [n.redirectCount, n.redirectStart > 0, n.redirectEnd > 0, n.fetchStart >= n.redirectEnd].join()"))
    }

    #[test]
    fn cross_origin_redirects_visible_via_timing_allow_origin() {
        let r = Some("http://a.test/");
        assert_eq!(cross_origin_with(Some("*"), r), "2,true,true,true");
        assert_eq!(cross_origin_with(Some("http://b.test, http://a.test"), r), "2,true,true,true");
        assert_eq!(cross_origin_with(Some("http://b.test"), r), "0,false,false,true");
        assert_eq!(cross_origin_with(None, r), "0,false,false,true");
        // Навигация без реферера не показывает цепочку даже при разрешении.
        assert_eq!(cross_origin_with(Some("*"), None), "0,false,false,true");
    }

    /// Одно перенаправление своего источника при замерах сети: счётчик 1, цепочка и итоговый
    /// запрос — по разностям замеров; конец заголовков итогового ответа — момент получения
    /// ответа (`responseEnd`).
    #[test]
    fn single_same_origin_redirect_with_network_times() {
        let mut n = net("<!DOCTYPE html>", 40);
        n.redirects = vec!["http://a.test/start"];
        n.final_url = "http://a.test/end";
        let hop = PhaseTimes { send_start: 1.0, receive_headers_start: 4.0, receive_headers_end: 5.0, ..blank(7.0) };
        n.nav = Some(ResponseTiming {
            redirects: vec![RedirectTiming { status: 302, headers: vec![], step: step(hop, false) }],
            ..timed("HTTP/1.1", step(fresh(7.006, false), false))
        });
        let mut p = open(n, CacheMode::Default);
        assert_eq!(
            ev(
                &mut p,
                &format!(
                    "{NAV} {PHASES}
                     [n.redirectCount, performance.navigation.redirectCount, n.redirectStart > 0, near(n.redirectEnd - n.redirectStart, 5),
                      near(n.fetchStart - n.redirectEnd, 1), near(n.requestStart - n.fetchStart, 10), near(n.responseStart - n.fetchStart, 20),
                      near(n.responseEnd - n.responseStart, 1), near(n.responseEnd - n.redirectStart, 27), mono].join()"
                )
            ),
            "1,1,true,true,true,true,true,true,true,true"
        );
    }

    /// Ответ 304: тело из HTTP-кэша после проверки — фазы запроса из сети, `transferSize` —
    /// только заголовки (Blink `CacheState::kValidated`).
    #[test]
    fn not_modified_keeps_network_phases() {
        let mut n = net("<!DOCTYPE html><p>x", 40);
        n.nav = Some(ResponseTiming { from_cache: true, ..timed("HTTP/1.1", step(fresh(3.0, false), false)) });
        let mut p = open(n, CacheMode::ValidateCache);
        assert_eq!(
            ev(
                &mut p,
                &format!(
                    "{NAV} {PHASES}
                     [mono, n.transferSize, n.responseStatus, n.type, near(n.requestStart - n.fetchStart, 10),
                      near(n.responseEnd - n.responseStart, 1), n.encodedBodySize == n.decodedBodySize].join()"
                )
            ),
            "true,300,200,reload,true,true,true"
        );
    }

    /// `data:` — без сети: замеры есть, этапов нет — фазы выборки равны `fetchStart`, протокола
    /// и перенаправлений нет.
    #[test]
    fn data_url_has_no_network_phases() {
        let mut n = net("<!DOCTYPE html><p>x", 0);
        n.start = "data:text/html,x";
        n.final_url = n.start;
        n.nav = Some(ResponseTiming::default());
        let mut p = open(n, CacheMode::Default);
        assert_eq!(
            ev(
                &mut p,
                &format!(
                    "{NAV} [n.redirectCount, n.redirectStart, JSON.stringify(n.nextHopProtocol), n.secureConnectionStart,
                      [n.domainLookupStart, n.domainLookupEnd, n.connectStart, n.connectEnd, n.requestStart].every(v => v == n.fetchStart),
                      n.responseStart == n.responseEnd, n.responseEnd >= n.fetchStart].join()"
                )
            ),
            "0,0,\"\",0,true,true,true"
        );
    }

    /// `about:blank` в кадре документа с замерами сети: у кадра своей сети нет — замеры
    /// документа-родителя к нему не переходят.
    #[test]
    fn about_blank_frame_has_no_network_times() {
        let mut n = net("<!DOCTYPE html><iframe id=f src=about:blank></iframe>", 40);
        n.nav = Some(timed("HTTP/1.1", step(fresh(1.0, false), false)));
        let mut p = open(n, CacheMode::Default);
        assert_eq!(
            ev(
                &mut p,
                "const e = f.contentWindow.performance.getEntriesByType('navigation')[0];
                 const t = f.contentWindow.performance.timing;
                 [e.name, e.requestStart, e.responseEnd, JSON.stringify(e.nextHopProtocol), e.redirectCount,
                  t.requestStart - t.navigationStart, t.connectEnd - t.navigationStart].join()"
            ),
            "about:blank,0,0,\"\",0,0,0"
        );
    }

    /// Виртуальное время: сеть занимает нулевое время часов — реальные длительности замеров в
    /// отметки документа не идут, документ детерминирован.
    #[test]
    fn virtual_time_ignores_network_durations() {
        let mut n = net("<!DOCTYPE html>", 40);
        n.redirects = vec!["http://a.test/start", "http://a.test/mid"];
        n.final_url = "http://a.test/end";
        n.nav = Some(chain(vec![]));
        let opts = LoadOptions { virtual_time: true, loader: Some(Arc::new(n)), profile: Some(Arc::new(profile())), ..LoadOptions::DEFAULT };
        let request = Request::navigation(Url::parse("http://a.test/start").unwrap());
        let mut p = Page::load_navigation(request, opts, Automation::default()).expect("навигация");
        p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
        assert_eq!(
            ev(
                &mut p,
                &format!(
                    "{NAV} [n.redirectCount, n.redirectStart, n.fetchStart, n.domainLookupStart, n.connectEnd, n.requestStart, n.responseStart,
                      n.responseEnd, n.nextHopProtocol].join()"
                )
            ),
            "0,0,0,0,0,0,0,0,http/1.1"
        );
    }

    #[test]
    fn frame_with_network_src_has_response() {
        let mut p = open(net("<!DOCTYPE html><iframe id=f src=frame></iframe>", 0), CacheMode::Default);
        p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
        assert_eq!(
            ev(
                &mut p,
                "const n = f.contentWindow.performance.getEntriesByType('navigation')[0];
                 [n.name, n.responseStatus, n.type, n.responseEnd >= n.responseStart, n.decodedBodySize > 0].join()"
            ),
            "http://a.test/frame,200,navigate,true,true"
        );
    }
}
