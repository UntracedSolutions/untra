//! Замены прав автоматизации (CDP `Browser.setPermission`, `Browser.grantPermissions`): что видят
//! `permissions.query`, `PermissionStatus`, `navigator.clipboard` и `navigator.storage`. Ожидания сняты с
//! Chrome for Testing 157 (`--headless=new`, те же команды по CDP).
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, MouseAction, MouseButton, MouseInput, Page, PermissionOverride, PermissionOverrides, Reply, Request, ResourceLoader, Response, RunLimits, Url};
use untra_profile::types::PermissionState::{self, Denied, Granted, Prompt};

const A: &str = "https://a.test";
const B: &str = "https://b.test";
/// Другой источник того же сайта, что `A`: отличается портом.
const SUB: &str = "https://a.test:8443";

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

/// `q` — состояние (со вторым аргументом — статус в `S` с журналом `change`), `log` — журнал.
const LIB: &str = "<script>var log = [], S = {}; \
    var q = async (d, k) => { const s = await navigator.permissions.query(typeof d == 'string' ? {name: d} : d); \
      if (k) { S[k] = s; s.onchange = e => { log.push(k + ' ' + s.state + ' ' + [e.type, e.bubbles, e.cancelable, e.isTrusted, e.constructor.name, e.target === s]); \
        Promise.resolve().then(() => log.push('micro ' + k)) } } return s.state };</script>";
const BTN: &str = "<button style='width:50px;height:50px'>b</button>";

fn set(origin: Option<&str>, kind: &str, state: PermissionState) -> PermissionOverride {
    PermissionOverride { origins: origin.map(|o| (o.into(), o.into())), kind: kind.into(), state }
}

fn load(html: &str, overrides: Option<&PermissionOverrides>) -> Page {
    load_at(&format!("{A}/"), html, overrides)
}

fn load_at(url: &str, html: &str, overrides: Option<&PermissionOverrides>) -> Page {
    let prof = untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref-amd-graphite.json")).expect("профиль");
    let frame = format!("<!DOCTYPE html>{LIB}<script>q('geolocation', 'geo').then(s => parent.postMessage(s, '*'))</script>");
    let access = format!("<!DOCTYPE html>{LIB}<script>q('storage-access').then(s => parent.postMessage(s, '*'))</script>");
    let top_frame = format!("<!DOCTYPE html>{LIB}<script>{}.then(s => parent.postMessage(s, '*'))</script>", top_level(A, ""));
    let worker = "onmessage = async () => postMessage(String(await navigator.storage.persisted()))";
    let routes = HashMap::from([
        (format!("{A}/f"), ("text/html", frame.clone())),
        (format!("{B}/f"), ("text/html", frame)),
        (format!("{A}/w.js"), ("text/javascript", worker.to_string())),
        (format!("{A}/sa"), ("text/html", access.clone())),
        (format!("{SUB}/sa"), ("text/html", access.clone())),
        (format!("{B}/sa"), ("text/html", access)),
        (format!("{A}/tl"), ("text/html", top_frame)),
    ]);
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(url).expect("URL")),
        profile: Some(Arc::new(prof)),
        loader: Some(Arc::new(MemLoader(routes))),
        permission_overrides: overrides.cloned(),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(format!("<!DOCTYPE html>{LIB}{html}").as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 5000, max_time: Duration::from_secs(10) });
}

/// Новый список замен живой страницы и её журнал после задач.
fn change(p: &mut Page, o: &PermissionOverrides, list: Vec<PermissionOverride>) -> String {
    o.replace(list);
    p.permission_overrides_changed();
    assert_eq!(p.evaluate("log.join('|')").expect("журнал"), "", "событие приходит задачей");
    idle(p);
    p.evaluate("log.splice(0).join('|')").expect("журнал")
}

/// Итог промиса `src`.
fn run(p: &mut Page, src: &str) -> String {
    p.evaluate(&format!("window.r = 'нет ответа'; ({src}).then(v => r = 'ok:' + v, e => r = e.name + ': ' + e.message); 0")).unwrap_or_else(|e| panic!("{e}"));
    idle(p);
    p.evaluate("String(window.r)").expect("чтение")
}

fn click(p: &mut Page) {
    for (action, buttons) in [(MouseAction::Down, 1), (MouseAction::Up, 0)] {
        p.dispatch_mouse(&MouseInput { action, x: 10.0, y: 10.0, button: MouseButton::Left, buttons, click_count: 1, modifiers: 0, force: None });
    }
}

const EV: &str = "change,false,false,true,Event,true";

#[test]
fn change_fires_only_when_the_state_changes() {
    let o = PermissionOverrides::default();
    let mut p = load("", Some(&o));
    assert_eq!(run(&mut p, "Promise.all([q('clipboard-read', 'cr'), q('geolocation', 'geo')])"), "ok:prompt,prompt");
    let granted = set(Some(A), "clipboardReadWrite", Granted);
    assert_eq!(change(&mut p, &o, vec![granted.clone()]), format!("cr granted {EV}|micro cr"));
    assert_eq!(p.evaluate("S.cr.state + S.geo.state").expect("state"), "grantedprompt");
    // Те же замены, то же значение, чужой источник — без события.
    assert_eq!(change(&mut p, &o, vec![granted.clone()]), "");
    assert_eq!(change(&mut p, &o, vec![granted.clone(), set(Some(A), "geolocation", Prompt)]), "");
    assert_eq!(change(&mut p, &o, vec![granted, set(Some(B), "geolocation", Granted)]), "");
    // Сброс возвращает состояние профиля, повторный молчит.
    assert_eq!(change(&mut p, &o, vec![]), format!("cr prompt {EV}|micro cr"));
    assert_eq!(change(&mut p, &o, vec![]), "");
}

#[test]
fn statuses_of_one_permission_change_together() {
    let o = PermissionOverrides::default();
    let mut p = load("", Some(&o));
    run(&mut p, "Promise.all([q('geolocation', 'a'), q('microphone', 'b'), q('geolocation', 'c')])");
    p.evaluate("for (const k in S) S[k].onchange = () => log.push(k + ':' + Object.values(S).map(s => s.state)); 0").expect("обработчики");
    let got = change(&mut p, &o, vec![set(None, "geolocation", Granted), set(None, "audioCapture", Granted)]);
    assert_eq!(got, "a:granted,prompt,granted|c:granted,prompt,granted|b:granted,granted,granted");
}

#[test]
fn frames_answer_by_the_top_origin() {
    let o = PermissionOverrides::default();
    let html = format!("<script>onmessage = e => log.push(e.origin + ' ' + e.data)</script><iframe src='{A}/f'></iframe><iframe src='{B}/f'></iframe>");
    let frames = |list: Vec<PermissionOverride>| {
        o.replace(list);
        let mut p = load(&html, Some(&o));
        p.evaluate("log.sort().join('|')").expect("журнал")
    };
    let both = |s: &str| format!("{A} {s}|{B} {s}");
    assert_eq!(frames(vec![set(Some(A), "geolocation", Granted)]), both("granted"));
    // Выдача источнику кадра кадру не достаётся.
    assert_eq!(frames(vec![set(Some(B), "geolocation", Granted)]), both("prompt"));
    assert_eq!(frames(vec![set(None, "geolocation", Denied)]), both("denied"));
}

#[test]
fn removed_frame_gets_no_event() {
    let o = PermissionOverrides::default();
    let mut p = load(&format!("<iframe id=f src='{A}/f'></iframe>"), Some(&o));
    p.evaluate("var s = f.contentWindow.S.geo; s.onchange = () => log.push('кадр ' + s.state); 0").expect("статус кадра");
    assert_eq!(change(&mut p, &o, vec![set(None, "geolocation", Granted)]), "кадр granted");
    p.evaluate("f.remove(); 0").expect("снятие кадра");
    assert_eq!(change(&mut p, &o, vec![set(None, "geolocation", Denied)]), "");
    assert_eq!(p.evaluate("s.state").expect("state"), "granted");
}

#[test]
fn first_script_and_workers_see_overrides() {
    let o = PermissionOverrides::default();
    o.replace(vec![set(Some(A), "geolocation", Granted), set(Some(A), "durableStorage", Granted)]);
    let mut p = load("<script>var first = q('geolocation')</script>", Some(&o));
    assert_eq!(run(&mut p, "first"), "ok:granted");
    p.evaluate("window.r = 'нет ответа'; const w = new Worker('/w.js'); w.onmessage = e => r = e.data; w.postMessage(0); 0").expect("воркер");
    let end = std::time::Instant::now() + Duration::from_secs(20);
    // Воркер — отдельный поток: виртуальное время страницы его не ждёт.
    while p.evaluate("r").expect("ответ воркера") == "нет ответа" && std::time::Instant::now() < end {
        idle(&mut p);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(p.evaluate("r").expect("ответ воркера"), "true");
}

#[test]
fn storage_access_denial_reads_as_prompt() {
    let o = PermissionOverrides::default();
    o.replace(vec![set(Some(A), "storageAccess", Denied)]);
    let mut p = load("", Some(&o));
    assert_eq!(run(&mut p, "q('storage-access')"), "ok:prompt");
}

/// Без выдачи Chrome отвечает `granted` только верхнему документу: кадр — `prompt`, какого бы сайта
/// он ни был.
#[test]
fn storage_access_without_a_grant_is_prompt_in_frames() {
    let html = format!(
        "<script>onmessage = e => log.push(e.origin + ' ' + e.data)</script><iframe src='{A}/sa'></iframe><iframe src='{SUB}/sa'></iframe>\
         <iframe src='{B}/sa'></iframe><iframe sandbox='allow-scripts' src='{A}/sa'></iframe><iframe id=blank></iframe><iframe id=doc srcdoc='x'></iframe>"
    );
    let ask = "Promise.all([window, blank.contentWindow, doc.contentWindow].map(w => w.navigator.permissions.query({name: 'storage-access'}).then(s => s.state)))";
    let mut p = load(&html, None);
    assert_eq!(run(&mut p, ask), "ok:granted,prompt,prompt");
    let frames = |s: [&str; 4]| format!("{A} {}|{SUB} {}|{B} {}|null {}", s[0], s[2], s[1], s[3]);
    assert_eq!(p.evaluate("log.sort().join('|')").expect("журнал"), frames(["prompt"; 4]));
    drop(p);
    // Выдача (A, A) — всему сайту, чужому сайту и непрозрачному источнику не достаётся.
    let o = PermissionOverrides::default();
    o.replace(vec![set(Some(A), "storageAccess", Granted)]);
    let mut p = load(&html, Some(&o));
    assert_eq!(run(&mut p, ask), "ok:granted,granted,granted");
    assert_eq!(p.evaluate("log.sort().join('|')").expect("журнал"), frames(["granted", "prompt", "granted", "prompt"]));
}

const TOP: &str = "topLevelStorageAccess";

/// `q` для `top-level-storage-access` от имени источника `o`.
fn top_level(o: &str, key: &str) -> String {
    format!("q({{name: 'top-level-storage-access', requestedOrigin: '{o}'}}, '{key}')")
}

#[test]
fn top_level_storage_access_answers_for_the_requested_origin() {
    let o = PermissionOverrides::default();
    let mut p = load("", Some(&o));
    let mut ask = |list: Vec<PermissionOverride>| {
        o.replace(list);
        run(&mut p, &format!("Promise.all([{}, {}, {}])", top_level(A, ""), top_level(&format!("{A}/x?y"), ""), top_level(B, "")))
    };
    assert_eq!(ask(vec![]), "ok:prompt,prompt,prompt");
    assert_eq!(ask(vec![set(Some(A), TOP, Granted)]), "ok:granted,granted,prompt");
    assert_eq!(ask(vec![PermissionOverride { origins: Some((B.into(), A.into())), kind: TOP.into(), state: Granted }]), "ok:prompt,prompt,granted");
    assert_eq!(ask(vec![set(Some(B), TOP, Granted)]), "ok:prompt,prompt,prompt");
    assert_eq!(ask(vec![set(None, TOP, Denied)]), "ok:denied,denied,denied");
}

/// Доступ верхнего документа — только у обычного источника в безопасном контексте; непрозрачному
/// запрашивающему источнику и небезопасному контексту `top-level-storage-access` отказано.
#[test]
fn storage_access_needs_a_tuple_origin_and_a_secure_context() {
    let ask = format!("Promise.all([q('storage-access'), {}, {}, {}])", top_level(A, ""), top_level("data:,x", ""), top_level("about:blank", ""));
    let at = |url: &str, o: Option<&PermissionOverrides>| run(&mut load_at(url, "", o), &ask);
    assert_eq!(at(&format!("{A}/"), None), "ok:granted,prompt,denied,denied");
    assert_eq!(at("http://n.test/", None), "ok:prompt,denied,denied,denied");
    assert_eq!(at("data:text/html,x", None), "ok:prompt,denied,denied,denied");
    let o = PermissionOverrides::default();
    o.replace(vec![set(None, "storageAccess", Granted), set(None, TOP, Granted)]);
    assert_eq!(at("http://n.test/", Some(&o)), "ok:granted,granted,granted,granted");
    // Кадр: ответ — для его источника, непрозрачному отказано.
    let html = format!("<script>onmessage = e => log.push(e.origin + ' ' + e.data)</script><iframe src='{A}/tl'></iframe><iframe sandbox='allow-scripts' src='{A}/tl'></iframe>");
    let mut p = load(&html, None);
    assert_eq!(p.evaluate("log.sort().join('|')").expect("журнал"), format!("{A} prompt|null denied"));
}

/// Без замен запрашивающему источнику без доверия (http, ftp) отказано, замена отвечает и ему.
#[test]
fn untrustworthy_requested_origin_is_denied() {
    let of = ["http://n.test", "http://b.test:8080/x", "ftp://b.test", "http://127.0.0.1:81", "https://b.test", "file:///x"];
    let ask = format!("Promise.all([{}])", of.map(|o| top_level(o, "")).join(","));
    assert_eq!(run(&mut load("", None), &ask), "ok:denied,denied,denied,prompt,prompt,prompt");
    let o = PermissionOverrides::default();
    o.replace(vec![set(None, TOP, Granted)]);
    assert_eq!(run(&mut load("", Some(&o)), &ask), "ok:granted,granted,granted,granted,granted,granted");
}

/// В кадре `requestedOrigin` не действует: ответ — для источника самого кадра.
#[test]
fn requested_origin_is_ignored_in_frames() {
    let o = PermissionOverrides::default();
    o.replace(vec![set(Some(A), TOP, Granted)]);
    let mut p = load(&format!("<iframe id=f src='{A}/f'></iframe>"), Some(&o));
    assert_eq!(run(&mut p, &format!("f.contentWindow.{}", top_level(B, ""))), "ok:granted");
}

/// Состояние у статусов одного вида общее (один `PermissionStatusListener`), а подписка следит за
/// источником документа, не за `requestedOrigin`.
#[test]
fn statuses_for_different_requested_origins_share_the_state() {
    let o = PermissionOverrides::default();
    let states = "Object.values(S).map(s => s.state).join()";
    let mut p = load("", Some(&o));
    assert_eq!(run(&mut p, &top_level(B, "b")), "ok:prompt");
    assert_eq!(change(&mut p, &o, vec![set(Some(A), TOP, Granted)]), format!("b granted {EV}|micro b"));
    assert_eq!(run(&mut p, &top_level(A, "a")), "ok:granted");
    assert_eq!(run(&mut p, &top_level(B, "b2")), "ok:prompt");
    assert_eq!(p.evaluate(states).expect("state"), "prompt,prompt,prompt");
    // Чужое право подписку не трогает; сброс возвращает уже показанное состояние — событий нет.
    assert_eq!(change(&mut p, &o, vec![set(Some(A), TOP, Granted), set(Some(A), "geolocation", Granted)]), "");
    assert_eq!(change(&mut p, &o, vec![]), "");
    drop(p);
    // Подписка начата с `prompt` для B: сброс ничего нового ей не сообщает, показанное остаётся.
    o.replace(vec![set(Some(A), TOP, Granted)]);
    let mut p = load("", Some(&o));
    assert_eq!(run(&mut p, &top_level(B, "b")), "ok:prompt");
    assert_eq!(run(&mut p, &top_level(A, "a")), "ok:granted");
    assert_eq!(change(&mut p, &o, vec![]), "");
    assert_eq!(p.evaluate(states).expect("state"), "granted,granted");
}

const WRITE_DENIED: &str = "NotAllowedError: Failed to execute 'writeText' on 'Clipboard': Write permission denied.";
const READ_DENIED: &str = "NotAllowedError: Failed to execute 'readText' on 'Clipboard': Read permission denied.";

/// `writeText` без активации, `readText`, `writeText` с активацией — при этих заменах.
fn clipboard(list: &[(&str, PermissionState)]) -> [String; 3] {
    let o = PermissionOverrides::default();
    o.replace(list.iter().map(|(k, s)| set(Some(A), k, *s)).collect());
    let mut p = load(BTN, Some(&o));
    let plain = run(&mut p, "navigator.clipboard.writeText('n')");
    let read = run(&mut p, "navigator.clipboard.readText()");
    click(&mut p);
    [plain, read, run(&mut p, "navigator.clipboard.writeText('g')")]
}

#[test]
fn clipboard_follows_overrides() {
    let (rw, san) = ("clipboardReadWrite", "clipboardSanitizedWrite");
    let wrote = "ok:undefined";
    // Одна `clipboardReadWrite` у `grantPermissions`: прочие, и `clipboardSanitizedWrite`, — отказ.
    assert_eq!(clipboard(&[(rw, Granted), (san, Denied)]), [wrote, "ok:n", WRITE_DENIED]);
    assert_eq!(clipboard(&[(rw, Denied), (san, Granted)]), [WRITE_DENIED, READ_DENIED, wrote]);
    assert_eq!(clipboard(&[(rw, Granted), (san, Granted)]), [wrote, "ok:n", wrote]);
    assert_eq!(clipboard(&[(rw, Denied), (san, Denied)]), [WRITE_DENIED, READ_DENIED, WRITE_DENIED]);
    assert_eq!(clipboard(&[(rw, Granted)]), [wrote, "ok:n", wrote]);
    assert_eq!(clipboard(&[(rw, Prompt)]), [WRITE_DENIED, READ_DENIED, wrote]);
    assert_eq!(clipboard(&[(san, Prompt)]), [WRITE_DENIED, READ_DENIED, WRITE_DENIED]);
}

#[test]
fn clipboard_write_members_pick_the_permission() {
    let o = PermissionOverrides::default();
    o.replace(vec![set(Some(A), "clipboardReadWrite", Prompt)]);
    let mut p = load("", Some(&o));
    let src = "Promise.all([q('clipboard-write'), q('clipboard-read'), q({name: 'clipboard-write', allowWithoutGesture: true}), q({name: 'clipboard-write', allowWithoutSanitization: true})])";
    assert_eq!(run(&mut p, src), "ok:granted,prompt,prompt,prompt");
    // Замена одной санитарной записи: прочая следует за `clipboard-read`.
    o.replace(vec![set(Some(A), "clipboardSanitizedWrite", Denied)]);
    assert_eq!(run(&mut p, src), "ok:denied,prompt,prompt,prompt");
}

#[test]
fn persistent_storage_follows_overrides() {
    let src = "(async () => [await navigator.storage.persist(), await navigator.storage.persisted(), await q('persistent-storage')])()";
    for (state, want) in [(Granted, "ok:true,true,granted"), (Denied, "ok:false,false,denied"), (Prompt, "ok:false,false,prompt")] {
        let o = PermissionOverrides::default();
        o.replace(vec![set(Some(A), "durableStorage", state)]);
        assert_eq!(run(&mut load("", Some(&o)), src), want);
    }
}

/// Без замен страница видит ровно профиль: пустой набор неотличим от отсутствующего, а члены
/// `clipboard-write`, которых раньше никто не читал, по-прежнему не читаются.
#[test]
fn nothing_changes_without_overrides() {
    let probe = "(async () => { const out = []; \
        for (const n of ['geolocation', 'notifications', 'midi', 'camera', 'microphone', 'background-sync', 'persistent-storage', 'accelerometer', \
          'clipboard-read', 'clipboard-write', 'storage-access', 'window-management', 'local-fonts', 'keyboard-lock']) out.push(n + '=' + await q(n, n)); \
        const read = []; await q({name: 'clipboard-write', get allowWithoutGesture() { read.push('g') }, get allowWithoutSanitization() { read.push('s') }}); \
        out.push('члены:' + read); \
        out.push('без жеста:' + await q({name: 'clipboard-write', allowWithoutGesture: true})); \
        out.push('без обработки:' + await q({name: 'clipboard-write', allowWithoutSanitization: true})); \
        for (const f of [() => navigator.clipboard.writeText('x'), () => navigator.clipboard.readText(), () => navigator.storage.persist(), () => navigator.storage.persisted()]) \
          out.push(await f().then(String, e => e.name + ': ' + e.message)); \
        return out.join('|') })()";
    let o = PermissionOverrides::default();
    // Поток держит одну страницу: первая снята до второй.
    let got = run(&mut load("", None), probe);
    let prof = untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref-amd-graphite.json")).expect("профиль");
    for (name, shown) in got.trim_start_matches("ok:").split('|').filter_map(|s| s.split_once('=')) {
        let state = prof.features.permissions.iter().find(|e| e.name == name).expect("имя профиля").state;
        assert_eq!(shown, format!("{state:?}").to_lowercase(), "{name}");
    }
    // Члены читаются и без замен, запись без жеста или обработки — состояние `clipboard-read`.
    assert!(got.contains("|члены:g,s|без жеста:prompt|без обработки:prompt|"), "{got}");
    let mut empty = load("", Some(&o));
    assert_eq!(run(&mut empty, probe), got);
    assert_eq!(change(&mut empty, &o, vec![]), "");
}
