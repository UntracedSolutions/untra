//! `Emulation.setUserAgentOverride` и `Network.setUserAgentOverride` поверх профиля (ADR 161): что ушло на сервер, что
//! прочитали страница, фрейм и воркер, что показали события. Ожидания сняты с Chrome 157 (Windows, headless) 31.12, кроме
//! фрейма другого сайта: у Chrome внутри него значения браузера, у нас — команды (`SPEC.md`).

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::cdp::{Cdp, call, connect, open_page, recv, start_args};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
const UA: &str = "Mozilla/5.0 (Linux; Android 14; Pixel 7) Test/1.0";
const ACCEPT_CH: &str = "sec-ch-ua, sec-ch-ua-mobile, sec-ch-ua-platform, sec-ch-ua-platform-version, sec-ch-ua-arch, sec-ch-ua-bitness, \
     sec-ch-ua-model, sec-ch-ua-wow64, sec-ch-ua-full-version, sec-ch-ua-full-version-list, sec-ch-ua-form-factors, dpr";

/// Прочитанное в окне, фрейме и воркере.
const READ: &str = "(async () => ({
    ua: navigator.userAgent, app: navigator.appVersion, platform: navigator.platform,
    language: navigator.language, languages: navigator.languages,
    low: navigator.userAgentData.toJSON(),
    high: await navigator.userAgentData.getHighEntropyValues(
        ['architecture', 'bitness', 'formFactors', 'fullVersionList', 'model', 'platformVersion', 'uaFullVersion', 'wow64']),
}))()";

type Headers = Vec<(String, String)>;
type Log = Arc<Mutex<Vec<(String, Headers)>>>;

/// Сервер: журнал запросов — `МЕТОД путь` и заголовки в порядке прихода.
fn serve() -> (u16, Log) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let log = Log::default();
    let seen = log.clone();
    std::thread::spawn(move || {
        for mut s in l.incoming().flatten() {
            let seen = seen.clone();
            std::thread::spawn(move || {
                let (mut data, mut b) = (Vec::new(), [0u8; 4096]);
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let head: String = data.iter().map(|b| char::from(*b)).collect();
                let mut first = head.split(' ');
                let what = format!("{} {}", first.next().unwrap(), first.next().unwrap());
                let headers = head.split("\r\n").skip(1).filter_map(|l| l.split_once(": ")).map(|(n, v)| (n.to_ascii_lowercase(), v.to_string())).collect();
                seen.lock().unwrap().push((what.clone(), headers));
                let path = what.split(' ').nth(1).unwrap().split('?').next().unwrap();
                let (status, kind, extra, body) = match path {
                    "/page" => ("200 OK", "text/html", format!("Accept-CH: {ACCEPT_CH}\r\n"), "<!DOCTYPE html><body>".to_string()),
                    "/frame" => {
                        let body = format!("<!DOCTYPE html><script>onmessage = async e => e.source.postMessage(await {READ}, '*')</script>");
                        ("200 OK", "text/html", String::new(), body)
                    }
                    "/w.js" => {
                        let body = format!(
                            "onmessage = async e => {{
                                await fetch('/wf?' + e.data);
                                await new Promise(done => {{ new WebSocket('ws://127.0.0.1:{port}/wws?' + e.data).onclose = done; }});
                                postMessage(await {READ});
                            }}"
                        );
                        ("200 OK", "text/javascript", String::new(), body)
                    }
                    "/away" => ("302 Found", "text/plain", "Location: /landed\r\n".into(), String::new()),
                    "/ws" | "/wws" => ("403 Forbidden", "text/plain", String::new(), String::new()),
                    _ => ("200 OK", "text/plain", String::new(), "ok".into()),
                };
                let _ = write!(
                    s,
                    "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\n{extra}Access-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: x-own, user-agent, accept-language\r\n\
                     Access-Control-Max-Age: 0\r\nCache-Control: no-store\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    (port, log)
}

struct Page {
    _cdp: Cdp,
    s: TcpStream,
    target: String,
    sid: String,
    id: i64,
    port: u16,
    log: Log,
    events: Vec<Value>,
}

impl Page {
    fn open(engine: &str) -> Page {
        Page::with_flags(engine, &[])
    }

    /// Сервер CDP с ключами запуска `flags`.
    fn with_flags(engine: &str, flags: &[&str]) -> Page {
        let (port, log) = serve();
        let cdp = start_args(PROFILE, engine, flags, &[]);
        let mut s = connect(&cdp);
        let (target, sid) = open_page(&mut s, 1);
        Page { _cdp: cdp, s, target, sid, id: 10, port, log, events: Vec::new() }
    }

    fn call(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let (events, r) = call(&mut self.s, self.id, Some(&self.sid), method, params);
        self.events.extend(events);
        r
    }

    fn ok(&mut self, method: &str, params: Value) -> Value {
        let r = self.call(method, params);
        assert!(r["error"].is_null(), "{method}: {r}");
        r["result"].clone()
    }

    /// Команда вне сессий.
    fn root(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let (events, r) = call(&mut self.s, self.id, None, method, params);
        self.events.extend(events);
        assert!(r["error"].is_null(), "{method}: {r}");
        r["result"].clone()
    }

    /// Ещё одна сессия той же страницы.
    fn attach(&mut self) -> String {
        let target = self.target.clone();
        self.root("Target.attachToTarget", json!({"targetId": target, "flatten": true}))["sessionId"].as_str().unwrap().to_string()
    }

    fn agent(&mut self, params: Value) {
        self.ok("Emulation.setUserAgentOverride", params);
    }

    /// Навигация до `load`; журнал сервера начинается заново.
    fn go(&mut self, path: &str) {
        self.log.lock().unwrap().clear();
        let from = self.events.len();
        let r = self.ok("Page.navigate", json!({"url": format!("http://127.0.0.1:{}{path}", self.port)}));
        assert!(r["errorText"].is_null(), "{r}");
        while !self.events[from..].iter().any(|e| e["method"] == "Page.frameStoppedLoading") {
            let e = recv(&mut self.s);
            self.events.push(e);
        }
    }

    fn js(&mut self, code: &str) -> Value {
        let r = self.ok("Runtime.evaluate", json!({"expression": code, "awaitPromise": true, "returnByValue": true}));
        assert!(r["exceptionDetails"].is_null(), "{r}");
        r["result"]["value"].clone()
    }

    fn read(&mut self) -> Value {
        self.js(READ)
    }

    /// Запросы всех видов со страницы: подресурс, с предварительным запросом на другой источник и рукопожатие.
    fn traffic(&mut self) {
        let port = self.port;
        self.js(&format!(
            "(async () => {{
                await fetch('/sub');
                await fetch('http://localhost:{port}/cross', {{ headers: {{ 'x-own': '1' }} }});
                await new Promise(done => {{ new WebSocket('ws://127.0.0.1:{port}/ws').onclose = done; }});
            }})()"
        ));
    }

    /// Заголовки последнего запроса `what`.
    fn sent(&self, what: &str) -> Headers {
        let log = self.log.lock().unwrap();
        log.iter().rev().find(|(w, _)| w == what).unwrap_or_else(|| panic!("нет {what}: {log:?}")).1.clone()
    }

    fn header(&self, what: &str, name: &str) -> Option<String> {
        self.sent(what).into_iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }

    /// Имена и значения подсказок UA запроса `what`.
    fn hints(&self, what: &str) -> Headers {
        self.sent(what).into_iter().filter(|(n, _)| n.starts_with("sec-ch-ua")).collect()
    }

    /// Заголовки `requestWillBeSent` последнего запроса пути `path`.
    fn event(&mut self, path: &str) -> Value {
        let url = format!("http://127.0.0.1:{}{path}", self.port);
        loop {
            let found = self.events.iter().rev().find(|e| e["method"] == "Network.requestWillBeSent" && e["params"]["request"]["url"] == url.as_str());
            if let Some(e) = found {
                return e["params"]["request"]["headers"].clone();
            }
            let e = recv(&mut self.s);
            self.events.push(e);
        }
    }

    /// Воркер `name`: `/w.js?name`, ответ — его чтение после `fetch('/wf?name')` и сокета `/wws?name`.
    fn worker(&mut self, name: &str) -> Value {
        self.js(&format!(
            "new Promise((done, failed) => {{
                globalThis.workers ??= {{}};
                const w = workers['{name}'] ??= new Worker('/w.js?{name}');
                w.onmessage = e => done(e.data);
                w.onerror = e => failed(new Error('worker: ' + e.message));
                w.postMessage('{name}');
            }})"
        ))
    }
}

fn some(s: &str) -> Option<String> {
    Some(s.to_string())
}

/// UA без метаданных: одно значение у всех запросов и `navigator`, подсказок UA нет и там, где их просили; пустой UA
/// возвращает профиль целиком — имена, порядок и значения заголовков.
fn agent_without_metadata_reaches_page_and_wire_and_resets(engine: &str) {
    let mut p = Page::open(engine);
    p.go("/page");
    p.go("/page");
    p.traffic();
    const ALL: [&str; 5] = ["GET /page", "GET /sub", "OPTIONS /cross", "GET /cross", "GET /ws"];
    // Ключ рукопожатия случаен.
    let wire = |p: &Page| ALL.map(|w| p.sent(w).into_iter().filter(|(n, _)| n != "sec-websocket-key").collect::<Vec<_>>());
    let (own, own_wire) = (p.read(), wire(&p));
    assert_eq!(p.hints("GET /page").len(), 11, "{own_wire:?}");
    assert!(p.header("GET /sub", "dpr").is_some());

    for method in ["Emulation.setUserAgentOverride", "Network.setUserAgentOverride"] {
        p.ok(method, json!({"userAgent": UA}));
        let v = p.read();
        assert_eq!((&v["ua"], &v["app"]), (&json!(UA), &json!(UA.strip_prefix("Mozilla/").unwrap())));
        for same in ["platform", "language", "languages"] {
            assert_eq!(v[same], own[same], "{same}");
        }
        assert_eq!(v["low"], json!({"brands": [], "mobile": false, "platform": ""}));
        assert_eq!(
            v["high"],
            json!({
                "architecture": "", "bitness": "", "brands": [], "formFactors": [], "fullVersionList": [], "mobile": false,
                "model": "", "platform": "", "platformVersion": "", "uaFullVersion": "", "wow64": false
            })
        );
        p.go("/page");
        p.traffic();
        assert_eq!(p.read(), v, "после навигации");
        for what in ALL {
            assert_eq!(p.header(what, "user-agent"), some(UA), "{what}");
            assert!(p.hints(what).is_empty(), "{what}");
        }
        assert_eq!(p.header("GET /sub", "dpr"), own_wire[1].iter().find(|(n, _)| n == "dpr").map(|(_, v)| v.clone()));
        assert_eq!(p.header("GET /sub", "accept-language"), own_wire[1].iter().find(|(n, _)| n == "accept-language").map(|(_, v)| v.clone()));

        p.ok(method, json!({"userAgent": ""}));
        assert_eq!(p.read(), own);
        p.go("/page");
        p.traffic();
        assert_eq!(p.read(), own);
        assert_eq!(wire(&p), own_wire);
    }
}

/// Метаданные команды одни и те же в заголовках и `userAgentData`; незаданное — из профиля, пустой список — пустой.
fn agent_metadata_is_filled_from_the_profile(engine: &str) {
    let mut p = Page::open(engine);
    p.go("/page");
    p.traffic();
    let (own, own_brands) = (p.read(), p.header("GET /sub", "sec-ch-ua"));
    let given = json!({"platform": "Android", "platformVersion": "14.0.0", "architecture": "", "model": "Pixel 7", "mobile": true});
    p.agent(json!({"userAgent": UA, "userAgentMetadata": given}));
    p.traffic();
    let v = p.read();
    assert_eq!(v["low"], json!({"brands": own["low"]["brands"], "mobile": true, "platform": "Android"}));
    let mut high = own["high"].clone();
    for (k, val) in given.as_object().unwrap() {
        high[k] = val.clone();
    }
    assert_eq!(v["high"], high);
    assert!(own_brands.is_some());
    assert_eq!(p.header("GET /sub", "sec-ch-ua"), own_brands);
    for (n, val) in [("mobile", "?1"), ("platform", "\"Android\""), ("platform-version", "\"14.0.0\""), ("model", "\"Pixel 7\""), ("arch", "\"\"")] {
        assert_eq!(p.header("GET /sub", &format!("sec-ch-ua-{n}")), some(val), "{n}");
    }
    assert_eq!(p.header("GET /sub", "user-agent"), some(UA));

    let mut full = given.clone();
    full["brands"] = json!([{"brand": "Q\"u", "version": "7"}]);
    full["fullVersionList"] = json!([{"brand": "Own", "version": "7.1.2.3"}]);
    full["fullVersion"] = json!("7.1.2.3");
    full["bitness"] = json!("32");
    full["wow64"] = json!(true);
    full["formFactors"] = json!(["Mobile", "XR"]);
    p.agent(json!({"userAgent": UA, "userAgentMetadata": full}));
    p.traffic();
    let v = p.read();
    assert_eq!(v["low"]["brands"], full["brands"]);
    for (k, from) in [("fullVersionList", "fullVersionList"), ("uaFullVersion", "fullVersion"), ("bitness", "bitness"), ("wow64", "wow64"), ("formFactors", "formFactors")] {
        assert_eq!(v["high"][k], full[from], "{k}");
    }
    for (n, val) in [
        ("sec-ch-ua", r#""Q\"u";v="7""#),
        ("sec-ch-ua-full-version-list", r#""Own";v="7.1.2.3""#),
        ("sec-ch-ua-full-version", r#""7.1.2.3""#),
        ("sec-ch-ua-bitness", r#""32""#),
        ("sec-ch-ua-wow64", "?1"),
        ("sec-ch-ua-form-factors", r#""Mobile", "XR""#),
    ] {
        assert_eq!(p.header("GET /sub", n), some(val), "{n}");
    }

    full["brands"] = json!([]);
    full["formFactors"] = json!([]);
    p.agent(json!({"userAgent": UA, "userAgentMetadata": full}));
    let v = p.read();
    assert_eq!((&v["low"]["brands"], &v["high"]["formFactors"]), (&json!([]), &json!([])));
}

/// Язык и `platform` действуют и при пустом UA; каждая команда заменяет все четыре значения; `Network.disable` не
/// сбрасывает, `Browser.getVersion` не меняется.
fn language_and_platform_apply_alone_and_each_command_replaces_all(engine: &str) {
    let mut p = Page::open(engine);
    p.go("/page");
    p.traffic();
    let own = p.read();
    let own_lang = p.header("OPTIONS /cross", "accept-language");
    let version = p.ok("Browser.getVersion", json!({}));
    assert_eq!(version, p.root("Browser.getVersion", json!({})));
    p.ok("Network.enable", json!({}));
    p.agent(json!({"userAgent": "", "acceptLanguage": "fr-CH,de_DE,,en", "platform": "Own"}));
    p.ok("Network.disable", json!({}));
    let v = p.read();
    assert_eq!(v["language"], "fr-CH");
    assert_eq!(v["languages"], json!(["fr-CH", "de-DE", "en"]));
    assert_eq!(v["platform"], "Own");
    for same in ["ua", "app", "low", "high"] {
        assert_eq!(v[same], own[same], "{same}");
    }
    assert_eq!(p.js("Object.isFrozen(navigator.languages)"), true);
    p.agent(json!({"userAgent": "", "acceptLanguage": "it,es", "platform": "Own"}));
    p.traffic();
    for what in ["GET /sub", "GET /cross", "GET /ws"] {
        assert_eq!(p.header(what, "accept-language"), some("it,es;q=0.9"), "{what}");
        assert_eq!(p.header(what, "user-agent").as_deref(), own["ua"].as_str(), "{what}");
    }
    assert_eq!(p.header("OPTIONS /cross", "accept-language"), own_lang);
    // Одни запятые: языков в команде нет, но она есть — заголовок пуст, список — локаль браузера.
    p.agent(json!({"userAgent": "", "acceptLanguage": ","}));
    p.traffic();
    let (v, profile) = (p.read(), serde_json::from_str::<Value>(&std::fs::read_to_string(PROFILE).unwrap()).unwrap());
    assert_eq!((&v["language"], &v["languages"]), (&profile["locale"]["ui"], &json!([profile["locale"]["ui"]])));
    assert_eq!(p.header("GET /sub", "accept-language"), some(""));
    p.agent(json!({"userAgent": "", "acceptLanguage": "it,es", "platform": "Own"}));
    p.go("/page");
    assert_eq!(p.header("GET /page", "accept-language"), some("it,es;q=0.9"));
    assert_eq!(p.hints("GET /page").len(), 11);
    assert_eq!(p.read()["languages"], json!(["it", "es"]));

    p.agent(json!({"userAgent": UA}));
    let v = p.read();
    assert_eq!((&v["ua"], &v["platform"]), (&json!(UA), &own["platform"]));
    p.go("/page");
    let v = p.read();
    assert_eq!((&v["language"], &v["languages"]), (&own["language"], &own["languages"]));
    p.agent(json!({"userAgent": "", "platform": "Own"}));
    let v = p.read();
    assert_eq!((&v["ua"], &v["low"], &v["platform"]), (&own["ua"], &own["low"], &json!("Own")));
    assert_eq!(p.ok("Browser.getVersion", json!({})), version);
}

/// Воркер живёт с тем UA, с которым создан; платформа и язык — профиля. Главный скрипт грузится с командой, рукопожатие
/// сокета — с командой на момент открытия.
fn dedicated_worker_keeps_the_agent_it_was_created_with(engine: &str) {
    let mut p = Page::open(engine);
    p.go("/page");
    let own = p.worker("old");
    let own_ua = own["ua"].as_str().map(str::to_string);
    let own_lang = p.header("GET /wf?old", "accept-language");
    p.agent(json!({"userAgent": UA, "acceptLanguage": "it,es", "platform": "Own"}));

    assert_eq!(p.worker("old"), own);
    assert_eq!(p.header("GET /wf?old", "user-agent"), own_ua);
    assert_eq!(p.header("GET /wf?old", "accept-language"), own_lang);
    assert_eq!(p.header("GET /wws?old", "user-agent"), some(UA));
    assert_eq!(p.header("GET /wws?old", "accept-language"), some("it,es;q=0.9"));

    let new = p.worker("new");
    assert_eq!(new["ua"], UA);
    assert_eq!(new["low"], json!({"brands": [], "mobile": false, "platform": ""}));
    for same in ["platform", "language", "languages"] {
        assert_eq!(new[same], own[same], "{same}");
    }
    assert_eq!(p.header("GET /w.js?new", "user-agent"), some(UA));
    assert_eq!(p.header("GET /w.js?new", "accept-language"), some("it,es;q=0.9"));
    assert_eq!(p.header("GET /wf?new", "user-agent"), some(UA));
    assert_eq!(p.header("GET /wf?new", "accept-language"), own_lang);

    p.agent(json!({"userAgent": ""}));
    assert_eq!(p.worker("new"), new);
    assert_eq!(p.header("GET /wf?new", "user-agent"), some(UA));
    assert_eq!(p.header("GET /wws?new", "user-agent"), own_ua);
    assert_eq!(p.worker("last"), own);
    assert_eq!(p.header("GET /w.js?last", "user-agent"), own_ua);
}

/// Фреймы своего и другого сайта, вставленные скриптом: документ загружен с командой, внутри те же значения, что у окна;
/// сброс снимает и с них.
fn frames_see_the_agent_and_its_reset(engine: &str) {
    for host in ["127.0.0.1", "localhost"] {
        let mut p = Page::open(engine);
        p.go("/page");
        let port = p.port;
        let ask = "new Promise(done => { onmessage = e => done(e.data); frames[0].postMessage('read', '*'); })";
        p.js(&format!(
            "new Promise(done => {{
                const f = document.createElement('iframe');
                f.onload = () => done(true);
                f.src = 'http://{host}:{port}/frame';
                document.body.append(f);
            }})"
        ));
        let own = p.js(ask);
        assert_eq!(own["ua"], p.read()["ua"]);
        p.agent(json!({"userAgent": UA, "acceptLanguage": "it,es", "platform": "Own"}));
        let window = p.read();
        for again in [false, true] {
            if again {
                p.js("new Promise(done => { const f = document.querySelector('iframe'); f.onload = () => done(true); f.src += '?2'; })");
                assert_eq!(p.header("GET /frame?2", "user-agent"), some(UA), "{host}");
                assert_eq!(p.header("GET /frame?2", "accept-language"), some("it,es;q=0.9"), "{host}");
                assert!(p.hints("GET /frame?2").is_empty(), "{host}");
            }
            let v = p.js(ask);
            for k in ["ua", "app", "platform", "language", "languages", "low"] {
                assert_eq!(v[k], window[k], "{host} {k}");
            }
        }
        p.agent(json!({"userAgent": ""}));
        assert_eq!(p.js(ask), own, "{host}");
    }
}

/// Отказы: коды и тексты Chrome; прежняя команда остаётся.
fn refused_agent_keeps_the_previous_one(engine: &str) {
    let mut p = Page::open(engine);
    p.go("/page");
    p.agent(json!({"userAgent": UA, "acceptLanguage": "it"}));
    let before = p.read();
    let meta = |k: &str, v: Value| {
        let mut m = json!({"platform": "A", "platformVersion": "1", "architecture": "", "model": "", "mobile": true});
        m[k] = v;
        json!({"userAgent": "New", "userAgentMetadata": m})
    };
    let cases = [
        (json!({"userAgent": "a\nb", "acceptLanguage": "a\nb"}), "Invalid characters found in userAgent"),
        (json!({"userAgent": "New", "acceptLanguage": "a\rb"}), "Invalid characters found in acceptLanguage"),
        (json!({"userAgent": "", "userAgentMetadata": meta("model", json!("é"))["userAgentMetadata"]}), "Empty userAgent invalid with userAgentMetadata provided"),
        (meta("brands", json!([{"brand": "é", "version": "é"}])), "Invalid brand string"),
        (meta("brands", json!([{"brand": "a", "version": "é"}])), "Invalid brand version string"),
        (meta("fullVersionList", json!([{"brand": "é", "version": "1"}])), "Invalid brand string"),
        (meta("fullVersion", json!("é")), "Invalid full version string"),
        (meta("platform", json!("é")), "Invalid platform string"),
        (meta("platformVersion", json!("é")), "Invalid platform version string"),
        (meta("architecture", json!("é")), "Invalid architecture string"),
        (meta("model", json!("é")), "Invalid model string"),
        (meta("bitness", json!("é")), "Invalid bitness string"),
        (meta("formFactors", json!(["é"])), "Invalid form factor string"),
        (meta("formFactors", json!(["Phone"])), "Can't specify UserAgentMetadata with invalid form factors."),
    ];
    for (params, text) in cases {
        for method in ["Emulation.setUserAgentOverride", "Network.setUserAgentOverride"] {
            let r = p.call(method, params.clone());
            assert_eq!((&r["error"]["code"], &r["error"]["message"]), (&json!(-32602), &json!(text)), "{params}");
        }
    }
    for params in [json!({}), json!({"userAgent": 1}), meta("model", Value::Null), meta("mobile", json!("yes")), meta("brands", json!([{"brand": "a"}]))] {
        let r = p.call("Emulation.setUserAgentOverride", params.clone());
        assert_eq!((&r["error"]["code"], &r["error"]["message"]), (&json!(-32602), &json!("Invalid parameters")), "{params}: {r}");
    }
    assert_eq!(p.read(), before);
    p.traffic();
    assert_eq!(p.header("GET /sub", "user-agent"), some(UA));
    assert_eq!(p.header("GET /sub", "accept-language"), some("it"));
}

/// `requestWillBeSent` показывает то, что ушло; `Network.setExtraHTTPHeaders` слабее команды у документа и сокета, сильнее —
/// у подресурсов страницы.
fn events_and_extra_headers_follow_the_wire(engine: &str) {
    let mut p = Page::open(engine);
    p.ok("Network.enable", json!({}));
    p.go("/page");
    assert!(p.event("/page")["Accept-Language"].is_null());
    p.events.clear();
    p.agent(json!({"userAgent": UA, "acceptLanguage": "it,es"}));
    p.go("/page");
    p.js("fetch('/sub').then(() => fetch('/away')).then(() => 0)");
    p.worker("w");
    for path in ["/page", "/sub", "/landed", "/w.js?w"] {
        let h = p.event(path);
        assert_eq!((&h["User-Agent"], &h["Accept-Language"]), (&json!(UA), &json!("it,es;q=0.9")), "{path}: {h}");
        assert!(!h.as_object().unwrap().keys().any(|k| k.starts_with("sec-ch-ua")), "{path}: {h}");
        assert_eq!(p.header(&format!("GET {path}"), "user-agent"), some(UA), "{path}");
        assert_eq!(p.header(&format!("GET {path}"), "accept-language"), some("it,es;q=0.9"), "{path}");
    }

    p.ok("Network.setExtraHTTPHeaders", json!({"headers": {"User-Agent": "Extra", "Accept-Language": "xx"}}));
    p.events.clear();
    p.go("/page");
    p.traffic();
    p.worker("w");
    for (path, ua, language) in [("/page", UA, "it,es;q=0.9"), ("/w.js?w", UA, "it,es;q=0.9"), ("/sub", "Extra", "xx")] {
        let what = format!("GET {path}");
        assert_eq!((p.header(&what, "user-agent"), p.header(&what, "accept-language")), (some(ua), some(language)), "{path}");
        assert!(p.hints(&what).is_empty(), "{path}");
        let h = p.event(path);
        assert_eq!((&h["User-Agent"], &h["Accept-Language"]), (&json!(ua), &json!(language)), "{path}: {h}");
    }
    assert_eq!(p.header("GET /ws", "user-agent"), some(UA));
    assert_eq!(p.header("OPTIONS /cross", "user-agent"), some("Extra"));
}

/// `--dnt` и `--gpc` вместе с командой: команда меняет только свои заголовки, `DNT` и `Sec-GPC` остаются на проводе и в
/// событиях — у документа, подресурса, воркера и после перенаправления; сброс команды их тоже не снимает.
fn privacy_headers_stay_under_the_agent(engine: &str) {
    let mut p = Page::with_flags(engine, &["--dnt", "--gpc"]);
    p.ok("Network.enable", json!({}));
    p.go("/page");
    let own = p.header("GET /page", "user-agent");
    assert!(own.is_some() && own != some(UA), "{own:?}");
    for (command, ua) in [(UA, some(UA)), ("", own)] {
        p.agent(json!({"userAgent": command}));
        p.events.clear();
        p.go("/page");
        p.traffic();
        p.js("fetch('/away').then(() => 0)");
        let w = format!("w{}", command.len());
        p.worker(&w);
        let script = format!("/w.js?{w}");
        let check = |p: &mut Page, path: &str| {
            let what = format!("GET {path}");
            let sent = ["user-agent", "dnt", "sec-gpc"].map(|n| p.header(&what, n));
            assert_eq!(sent, [ua.clone(), some("1"), some("1")], "{what}");
            let h = p.event(path);
            assert_eq!((&h["DNT"], &h["Sec-GPC"]), (&json!("1"), &json!("1")), "{path}: {h}");
        };
        for path in ["/page", "/sub", "/away", "/landed", script.as_str()] {
            check(&mut p, path);
        }
        assert_eq!(p.header(&format!("GET /wf?{w}"), "dnt"), some("1"));
        assert_eq!(p.header(&format!("GET /wf?{w}"), "user-agent"), ua);
        assert_eq!((p.header("GET /cross", "sec-gpc"), p.header("OPTIONS /cross", "sec-gpc")), (some("1"), None));
        p.events.clear();
        p.go("/away");
        check(&mut p, "/landed");
    }
}

/// UA вне ASCII: запросы браузера — UTF-8, подресурсы — Latin-1, `navigator` — строка целиком.
fn agent_outside_ascii_reaches_the_wire(engine: &str) {
    let mut p = Page::open(engine);
    p.go("/page");
    p.agent(json!({"userAgent": "T\u{e9}st"}));
    assert_eq!(p.read()["ua"], "T\u{e9}st");
    p.go("/page");
    p.traffic();
    // Журнал сервера — байты знаками Latin-1.
    for (what, ua) in [("GET /page", "T\u{c3}\u{a9}st"), ("GET /ws", "T\u{c3}\u{a9}st"), ("GET /sub", "T\u{e9}st"), ("OPTIONS /cross", "T\u{e9}st")] {
        assert_eq!(p.header(what, "user-agent"), some(ua), "{what}");
    }
}

/// Каждое значение — от последней присоединённой сессии, где оно задано, `platform` — от последней команды; отсоединение
/// снимает команду сессии и `platform` (последнее — по исходнику Chrome, остальное снято).
fn sessions_overlay_by_attach_order_and_detach_restores(engine: &str) {
    let mut p = Page::open(engine);
    p.go("/page");
    let own = p.read();
    let (first, second, third) = (p.sid.clone(), p.attach(), p.attach());
    p.agent(json!({"userAgent": UA, "acceptLanguage": "fr-CH,en", "platform": "Own"}));
    p.sid.clone_from(&second);
    p.agent(json!({"userAgent": "Second/2"}));
    p.sid.clone_from(&first);
    let v = p.read();
    assert_eq!((&v["ua"], &v["languages"], &v["platform"]), (&json!("Second/2"), &json!(["fr-CH", "en"]), &own["platform"]));
    p.go("/page");
    assert_eq!(p.header("GET /page", "user-agent"), some("Second/2"));
    assert_eq!(p.header("GET /page", "accept-language"), some("fr-CH,en;q=0.9"));

    p.agent(json!({"userAgent": "First/again", "platform": "Own"}));
    let v = p.read();
    assert_eq!((&v["ua"], &v["languages"], &v["platform"]), (&json!("Second/2"), &own["languages"], &json!("Own")));

    p.root("Target.detachFromTarget", json!({"sessionId": second}));
    let v = p.read();
    assert_eq!((&v["ua"], &v["platform"]), (&json!("First/again"), &own["platform"]));
    p.go("/page");
    assert_eq!(p.header("GET /page", "user-agent"), some("First/again"));
    assert!(p.hints("GET /page").is_empty());

    p.sid = third;
    p.ok("Page.enable", json!({}));
    p.root("Target.detachFromTarget", json!({"sessionId": first}));
    assert_eq!(p.read(), own);
    p.go("/page");
    assert_eq!(p.header("GET /page", "user-agent").as_deref(), own["ua"].as_str());
    assert_eq!(p.hints("GET /page").len(), 11);
}

macro_rules! both_engines {
    ($($name:ident),* $(,)?) => {
        mod thread {
            $(#[test] fn $name() { super::$name("thread") })*
        }
        mod process {
            $(#[test] fn $name() { super::$name("process") })*
        }
    };
}

both_engines!(
    privacy_headers_stay_under_the_agent,
    agent_without_metadata_reaches_page_and_wire_and_resets,
    agent_metadata_is_filled_from_the_profile,
    language_and_platform_apply_alone_and_each_command_replaces_all,
    dedicated_worker_keeps_the_agent_it_was_created_with,
    frames_see_the_agent_and_its_reset,
    refused_agent_keeps_the_previous_one,
    events_and_extra_headers_follow_the_wire,
    agent_outside_ascii_reaches_the_wire,
    sessions_overlay_by_attach_order_and_detach_restores,
);
