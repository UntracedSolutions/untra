//! `navigator.permissions` выделенного воркера: форма, ответы `query`, ошибки, замены прав до и после
//! создания воркера и `change` в его потоке (Blink `modules/permissions`, `PermissionControllerImpl`).
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use untra_page::{LoadOptions, Page, PermissionOverride, PermissionOverrides, Reply, Request, ResourceLoader, Response, RunLimits, Url};
use untra_profile::types::PermissionState::{self, Denied, Granted, Prompt};

pub(super) const A: &str = "https://a.test";
const B: &str = "https://b.test";

struct MemLoader(HashMap<String, (&'static str, String)>);

impl ResourceLoader for MemLoader {
    fn start(&self, request: Request, reply: Reply) {
        let (status, ct, body) = match self.0.get(request.url.as_str()) {
            Some((ct, b)) => (200, *ct, b.clone()),
            None => (404, "text/html", String::new()),
        };
        reply.send(Ok(Response {
            nav: None,
            status,
            status_text: String::new(),
            headers: vec![("content-type".into(), ct.into())],
            body: body.into_bytes(),
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        }));
    }
}

/// `q` — состояние или ошибка (со вторым аргументом — статус в `S` с журналом `change` в `L`).
const LIB: &str = "var L = [], S = {}; \
    var q = async (d, k) => { try { \
        const s = await navigator.permissions.query(typeof d == 'string' ? {name: d} : d); \
        if (k) { S[k] = s; s.onchange = e => { \
            L.push([k, s.state, 'all=' + Object.values(S).map(x => x.state), e.type, e.bubbles, e.cancelable, e.isTrusted, e.target === s].join(' ')) } } \
        return s.state } catch (e) { return e.name + ': ' + e.message } };";
/// Исполняет присланный текст и отвечает итогом.
const SERVE: &str = "onmessage = async e => postMessage({id: e.data.id, v: String(await (0, eval)(e.data.js))});";

/// Страница источника `origin` с заменами `o`; `ask(w, js)` — итог `js` в воркере `w`.
pub(super) fn load(origin: &str, o: &PermissionOverrides) -> Page {
    let profile = untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref-amd-graphite.json")).expect("профиль");
    let routes = HashMap::from([(format!("{origin}/w.js"), ("text/javascript", format!("{LIB}{SERVE}")))]);
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(&format!("{origin}/")).expect("URL")),
        profile: Some(Arc::new(profile)),
        loader: Some(Arc::new(MemLoader(routes))),
        permission_overrides: Some(o.clone()),
        ..LoadOptions::DEFAULT
    };
    let html = format!(
        "<!DOCTYPE html><script>{LIB} var W = {{}}, got = {{}}, n = 0; \
         var mk = k => {{ W[k] = new Worker('/w.js'); W[k].onmessage = e => got[e.data.id] = e.data.v; return k }}; \
         var ask = (k, js) => {{ W[k].postMessage({{id: ++n, js}}); return n }};</script>"
    );
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 5000, max_time: Duration::from_secs(10) });
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| panic!("{src}: {e}"))
}

pub(super) fn worker(p: &mut Page, k: &str) {
    ev(p, &format!("mk('{k}')"));
    idle(p);
}

/// Итог `js` в воркере `k`.
pub(super) fn ask(p: &mut Page, k: &str, js: &str) -> String {
    let id = ev(p, &format!("String(ask('{k}', {}))", quoted(js)));
    idle(p);
    ev(p, &format!("String(got[{id}])"))
}

fn quoted(js: &str) -> String {
    format!("'{}'", js.replace('\\', "\\\\").replace('\'', "\\'").replace('\n', " "))
}

fn set(origin: Option<&str>, kind: &str, state: PermissionState) -> PermissionOverride {
    PermissionOverride { origins: origin.map(|o| (o.into(), o.into())), kind: kind.into(), state }
}

fn change(p: &mut Page, o: &PermissionOverrides, list: Vec<PermissionOverride>) {
    o.replace(list);
    p.permission_overrides_changed();
    idle(p);
}

const LOG: &str = "L.splice(0).join('|')";

#[test]
fn getter_belongs_to_worker_navigator() {
    let mut p = load(A, &PermissionOverrides::default());
    worker(&mut p, "w");
    let shape = "(() => { const d = Object.getOwnPropertyDescriptor(WorkerNavigator.prototype, 'permissions'); \
        const t = f => { try { return String(f()) } catch (e) { return e.name + ': ' + e.message } }; \
        return [typeof d.get, typeof d.set, d.enumerable, d.configurable, d.get.name, navigator.permissions, \
            navigator.permissions === navigator.permissions, navigator.permissions instanceof Permissions, \
            t(() => d.get.call({})), t(() => new Permissions)].join('|') })()";
    assert_eq!(
        ask(&mut p, "w", shape),
        "function|undefined|true|true|get permissions|[object Permissions]|true|true|TypeError: Illegal invocation|TypeError: Failed to construct 'Permissions': Illegal constructor"
    );
}

/// Ответ профиля тот же, что у окна; `background-fetch` и `storage-access` выданы документу вкладки.
#[test]
fn answers_come_from_the_profile() {
    let mut p = load(A, &PermissionOverrides::default());
    worker(&mut p, "w");
    let names = "['geolocation','notifications','midi','camera','microphone','background-sync','persistent-storage',\
        'accelerometer','gyroscope','magnetometer','screen-wake-lock','display-capture','clipboard-read','clipboard-write','payment-handler',\
        'idle-detection','periodic-background-sync','window-management','local-fonts','keyboard-lock','pointer-lock']";
    let src = format!("(async () => {{ const o = []; for (const n of {names}) o.push(n + '=' + await q(n)); return o.join() }})()");
    ev(&mut p, &format!("{src}.then(v => window.r = v); 0"));
    idle(&mut p);
    let of_window = ev(&mut p, "r");
    assert!(of_window.contains("geolocation=prompt") && !of_window.contains("Error"), "{of_window}");
    assert_eq!(ask(&mut p, "w", &src), of_window);
    assert_eq!(ask(&mut p, "w", UNLIKE), "prompt,prompt,prompt,prompt");
}

const UNLIKE: &str = "(async () => [await q('background-fetch'), await q('storage-access'), \
    await q({name: 'top-level-storage-access', requestedOrigin: 'http://b.test'}), await q('geolocation')].join())()";

/// Небезопасному контексту отказано во всём, кроме вида Storage Access.
#[test]
fn insecure_worker_is_denied() {
    let mut p = load("http://a.test", &PermissionOverrides::default());
    worker(&mut p, "w");
    assert_eq!(ask(&mut p, "w", UNLIKE), "denied,prompt,denied,denied");
}

/// Так же — непрозрачному источнику; из замен ему подходит только общая.
#[test]
fn data_worker_is_denied() {
    let o = PermissionOverrides::default();
    let mut p = load(A, &o);
    let data = quoted(&format!("{LIB}{SERVE}"));
    ev(&mut p, &format!("W.d = new Worker('data:text/javascript,' + encodeURIComponent({data})); W.d.onmessage = e => got[e.data.id] = e.data.v; 0"));
    idle(&mut p);
    assert_eq!(ask(&mut p, "d", UNLIKE), "denied,prompt,denied,denied");
    change(&mut p, &o, vec![set(Some(A), "geolocation", Granted)]);
    assert_eq!(ask(&mut p, "d", "q('geolocation')"), "denied", "замена источника создателя");
    change(&mut p, &o, vec![set(None, "geolocation", Granted)]);
    assert_eq!(ask(&mut p, "d", "q('geolocation')"), "granted", "общая замена");
}

/// `close()` в обработчике не отменяет событий остальных статусов вида.
#[test]
fn close_in_handler_keeps_the_other_events() {
    let o = PermissionOverrides::default();
    let mut p = load(A, &o);
    worker(&mut p, "w");
    let js = "(async () => { for (const i of [1, 2]) { const s = await navigator.permissions.query({name: 'geolocation'}); \
        s.onchange = () => { postMessage({id: 'ev', v: i + s.state}); close() } } return 1 })()";
    assert_eq!(ask(&mut p, "w", js), "1");
    ev(&mut p, "W.w.onmessage = e => L.push(e.data.v); 0");
    change(&mut p, &o, vec![set(None, "geolocation", Denied)]);
    assert_eq!(ev(&mut p, LOG), "1denied|2denied");
}

#[test]
fn errors_are_those_of_the_window() {
    let mut p = load(A, &PermissionOverrides::default());
    worker(&mut p, "w");
    for (d, want) in [
        ("{}", "TypeError: Failed to execute 'query' on 'Permissions': Failed to read the 'name' property from 'PermissionDescriptor': Required member is undefined."),
        ("'bogus'", "TypeError: Failed to execute 'query' on 'Permissions': Failed to read the 'name' property from 'PermissionDescriptor': The provided value 'bogus' is not a valid enum value of type PermissionName."),
        ("'nfc'", "TypeError: Failed to execute 'query' on 'Permissions': Web NFC is not enabled."),
        ("'push'", "NotSupportedError: Failed to execute 'query' on 'Permissions': Push Permission without userVisibleOnly:true isn't supported yet."),
    ] {
        assert_eq!(ask(&mut p, "w", &format!("q({d})")), want, "{d}");
    }
}

#[test]
fn override_set_before_the_worker_is_seen_at_once() {
    let o = PermissionOverrides::default();
    let mut p = load(A, &o);
    change(&mut p, &o, vec![set(Some(A), "geolocation", Granted), set(Some(B), "midi", Denied)]);
    worker(&mut p, "w");
    assert_eq!(ask(&mut p, "w", "q('geolocation')"), "granted");
    assert_ne!(ask(&mut p, "w", "q('midi')"), "denied", "замена чужого источника");
}

/// Состояние у статусов одного вида меняется до первого события; повтор и чужой источник молчат.
#[test]
fn change_reaches_every_status_of_the_kind() {
    let o = PermissionOverrides::default();
    let mut p = load(A, &o);
    worker(&mut p, "w");
    assert_eq!(ask(&mut p, "w", "(async () => [await q('geolocation', 'g1'), await q('geolocation', 'g2'), await q('camera', 'c')].join())()"), "prompt,prompt,prompt");
    change(&mut p, &o, vec![set(None, "geolocation", Denied)]);
    assert_eq!(
        ask(&mut p, "w", LOG),
        "g1 denied all=denied,denied,prompt change false false true true|g2 denied all=denied,denied,prompt change false false true true"
    );
    change(&mut p, &o, vec![set(None, "geolocation", Denied)]);
    assert_eq!(ask(&mut p, "w", LOG), "", "значение прежнее");
    change(&mut p, &o, vec![set(None, "geolocation", Denied), set(Some(B), "geolocation", Granted)]);
    assert_eq!(ask(&mut p, "w", LOG), "", "чужой источник");
    change(&mut p, &o, vec![]);
    assert_eq!(ask(&mut p, "w", "S.g1.state + ' ' + L.splice(0).length"), "prompt 2", "сброс возвращает профиль");
}

/// Занятый воркер получает каждую смену, а не только последнюю, и на каждой видит её состояние.
#[test]
fn busy_worker_gets_every_change_in_order() {
    let o = PermissionOverrides::default();
    let mut p = load(A, &o);
    worker(&mut p, "w");
    ask(&mut p, "w", "q('geolocation', 'g')");
    ev(&mut p, "W.w.onmessage = e => { if (e.data === 'busy') window.busy = 1; else got[e.data.id] = e.data.v }; window.busy = 0; \
        ask('w', \"postMessage('busy'); const t = performance.now(); while (performance.now() - t < 700); 1\"); 0");
    let start = Instant::now();
    while ev(&mut p, "String(busy)") != "1" {
        assert!(start.elapsed() < Duration::from_secs(10), "воркер не начал");
        p.run_until_idle(RunLimits { max_tasks: 1, max_time: Duration::from_millis(5) });
    }
    for state in [Granted, Denied, Prompt] {
        o.replace(vec![set(None, "geolocation", state)]);
        p.permission_overrides_changed();
    }
    idle(&mut p);
    let got = ask(&mut p, "w", "L.splice(0).map(x => x.split(' ')[1]).join()");
    assert_eq!(got, "granted,denied,prompt");
}

/// Вложенный воркер извещается сам, без участия занятого родителя.
#[test]
fn nested_worker_is_notified() {
    let o = PermissionOverrides::default();
    let mut p = load(A, &o);
    worker(&mut p, "w");
    let nest = "new Promise(r => { self.nw = new Worker('/w.js'); self.nq = js => new Promise(r => { nw.onmessage = e => r(e.data.v); nw.postMessage({id: 1, js}) }); \
        r(nq(\"q('geolocation', 'n')\")) })";
    assert_eq!(ask(&mut p, "w", nest), "prompt");
    change(&mut p, &o, vec![set(None, "geolocation", Granted)]);
    assert_eq!(ask(&mut p, "w", "nq('L.length + S.n.state')"), "1granted");
}

/// Окно и воркер извещаются оба; закрытый и завершённый воркеры — нет, подписка их снята.
#[test]
fn finished_worker_is_not_subscribed() {
    let o = PermissionOverrides::default();
    let mut p = load(A, &o);
    let subscribed = |o: &PermissionOverrides, n: usize| {
        let start = Instant::now();
        while !format!("{o:?}").ends_with(&format!("workers: {n} }}")) {
            assert!(start.elapsed() < Duration::from_secs(10), "ждали {n}: {o:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    subscribed(&o, 0);
    for k in ["c", "t", "live"] {
        worker(&mut p, k);
        assert_eq!(ask(&mut p, k, "(async () => { const s = await navigator.permissions.query({name: 'geolocation'}); s.onchange = () => postMessage({id: 'ev', v: s.state}); return s.state })()"), "prompt");
        ev(&mut p, &format!("W.{k}.onmessage = e => {{ got[e.data.id] = e.data.v; if (e.data.id === 'ev') L.push('{k} ' + e.data.v) }}; 0"));
    }
    subscribed(&o, 3);
    ask(&mut p, "c", "close()");
    ev(&mut p, "W.t.terminate(); 0");
    subscribed(&o, 1);
    change(&mut p, &o, vec![set(None, "geolocation", Granted)]);
    assert_eq!(ev(&mut p, LOG), "live granted");
    drop(p);
    subscribed(&o, 0);
}
