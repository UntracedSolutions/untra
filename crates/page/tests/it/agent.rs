#![forbid(unsafe_code)]
//! Интерфейсы для агентов (SPEC mcp «Нужно от page»): ссылки на узлы снимка и журнал
//! сетевых запросов страницы.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{
    Destination, LoadError, LoadOptions, Page, RefNode, Remote, Reply, Request, ResourceLoader, Response, RunLimits,
    RunOutcome, Url,
};

/// Загрузчик в памяти: `/missing` — ошибка сети, `/hold` — без ответа (отброшен), прочее —
/// 200 с телом из трёх байт.
struct Mem;

const DOC: &[u8] = b"<!DOCTYPE html><img src=/i.png>";

impl ResourceLoader for Mem {
    fn start(&self, request: Request, reply: Reply) {
        match request.url.path() {
            "/missing" => reply.send(Err(LoadError("net::ERR_NAME_NOT_RESOLVED".into()))),
            "/hold" => drop(reply),
            _ => {
                let html = request.destination == Destination::Document;
                let ty = if html { "text/html" } else { "text/plain" };
                let body = if html { DOC.to_vec() } else { b"abc".to_vec() };
                reply.send(Ok(Response {
                    nav: None,
                    status: 200,
                    headers: vec![("content-type".into(), ty.into())],
                    body,
                    url: request.url,
                    redirects: vec![],
                    status_text: String::new(),
                    tainting: Default::default(),
                }))
            }
        }
    }
}

fn opts() -> LoadOptions {
    LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").unwrap()),
        loader: Some(Arc::new(Mem)),
        ..LoadOptions::DEFAULT
    }
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

/// Ссылки элементов по `id` (у элементов без `id` — по тегу).
fn refs(nodes: &[RefNode], out: &mut Vec<(String, u32)>) {
    for n in nodes {
        if let RefNode::Element { ref_id, tag, attrs, children } = n {
            let id = attrs.iter().find(|(k, _)| k == "id").map_or(tag.clone(), |(_, v)| v.clone());
            out.push((id, *ref_id));
            refs(children, out);
        }
    }
}

fn ref_of(p: &mut Page, id: &str) -> Option<u32> {
    let mut v = Vec::new();
    refs(&p.snapshot_refs().nodes, &mut v);
    v.into_iter().find(|(k, _)| k == id).map(|(_, r)| r)
}

/// Ссылка не меняется при правках других узлов; новый узел — новый номер; удалённый узел
/// перестаёт существовать, и его номер не достаётся другому.
#[test]
fn refs_stable() {
    let mut p = Page::load_with(b"<!DOCTYPE html><div id=a><p id=b>x</p></div><span id=c></span>", opts()).unwrap();
    let (a, b, c) = (ref_of(&mut p, "a").unwrap(), ref_of(&mut p, "b").unwrap(), ref_of(&mut p, "c").unwrap());
    assert!(a != b && b != c && a != c && a > 0);
    p.evaluate("document.body.insertBefore(document.createElement('hr'), document.body.firstChild); \
                let n = document.createElement('i'); n.id = 'n'; document.getElementById('a').appendChild(n)")
        .unwrap();
    assert_eq!((ref_of(&mut p, "a"), ref_of(&mut p, "b"), ref_of(&mut p, "c")), (Some(a), Some(b), Some(c)));
    let n = ref_of(&mut p, "n").unwrap();
    assert!(![a, b, c].contains(&n));
    assert!(p.node_exists(b));
    p.evaluate("document.getElementById('b').remove()").unwrap();
    assert!(!p.node_exists(b));
    assert_eq!(ref_of(&mut p, "b"), None);
    p.evaluate("let q = document.createElement('q'); q.id = 'q'; document.body.appendChild(q)").unwrap();
    let q = ref_of(&mut p, "q").unwrap();
    assert!(![a, b, c, n].contains(&q));
    assert!(!p.node_exists(0) && !p.node_exists(u32::MAX));
    // Обычный снимок ссылок не выдаёт и их не трогает.
    let _ = p.snapshot();
    assert_eq!(ref_of(&mut p, "a"), Some(a));
}

/// Отсоединённый узел таблица ссылок не удерживает: после `node_exists` он собирается
/// (у обёртки — своё свойство, иначе V8 мог бы её отбросить и без узла).
#[test]
fn refs_release_detached() {
    let mut p = Page::load_with(b"<!DOCTYPE html><p id=b>x</p>", opts()).unwrap();
    let b = ref_of(&mut p, "b").unwrap();
    p.evaluate("(() => { const b = document.getElementById('b'); b.own = 1; globalThis.w = new WeakRef(b); b.remove() })()")
        .unwrap();
    assert!(!p.node_exists(b));
    p.collect_garbage_precise();
    assert_eq!(p.evaluate("String(w.deref())").unwrap(), "undefined");
}

/// Журнал: навигация, изображение, `fetch` и `XMLHttpRequest` с типами, статусами, ошибкой
/// сети и отброшенным запросом; идущих запросов после простоя нет.
#[test]
fn network_log() {
    let mut p = Page::load_url(Url::parse("https://a.test/").unwrap(), LoadOptions { keep_response_bodies: true, ..opts() }).unwrap();
    // `load` окна ждёт изображение (Blink `ImageLoader`: `IncrementLoadEventDelayCount`) — дождаться.
    idle(&mut p);
    p.evaluate("fetch('/f').catch(() => {}); fetch('/missing').catch(() => {}); fetch('/hold').catch(() => {}); \
                let x = new XMLHttpRequest(); x.open('POST', 'https://u:pw@a.test/x'); x.send('1')")
        .unwrap();
    idle(&mut p);
    assert_eq!(p.pending_requests(), 0);
    let log = p.network_log();
    let got: Vec<_> = log
        .iter()
        .map(|e| (e.method.as_str(), e.url.as_str(), e.resource_type, e.status, e.failed.is_some(), e.bytes))
        .collect();
    // Значок вкладки — сразу на `load` главного кадра (ADR 102), до `fetch()` и XHR, начатых
    // после него; тип ресурса — `Other` (`kRaw`, как у Chrome).
    assert_eq!(
        got,
        [
            ("GET", "https://a.test/", "document", Some(200), false, DOC.len() as u64),
            ("GET", "https://a.test/i.png", "image", Some(200), false, 3),
            ("GET", "https://a.test/favicon.ico", "other", Some(200), false, 3),
            ("GET", "https://a.test/f", "fetch", Some(200), false, 3),
            ("GET", "https://a.test/missing", "fetch", None, true, 0),
            ("GET", "https://a.test/hold", "fetch", None, true, 0),
            ("POST", "https://a.test/x", "xhr", Some(200), false, 3),
        ]
    );
    assert_eq!(log[4].failed.as_deref(), Some("net::ERR_NAME_NOT_RESOLVED"));
    assert!(log.iter().all(|e| e.duration_ms.is_some()));
    assert!(log.windows(2).all(|w| w[0].start_ms <= w[1].start_ms));
    // Для CDP: номера по порядку, ответ с заголовками и телом, время, заголовки и реферер запроса.
    assert!(log.iter().enumerate().all(|(i, e)| e.seq == i as u64));
    let doc = log[0].response.as_ref().unwrap();
    assert_eq!((doc.url.as_str(), doc.status), ("https://a.test/", 200));
    assert_eq!(doc.headers, [("content-type".to_string(), "text/html".to_string())]);
    assert_eq!(doc.body.as_deref().map(Vec::as_slice), Some(DOC));
    assert!(log[4].response.is_none() && log[5].response.is_none());
    assert!(log.iter().all(|e| e.wall_time_us > 1_000_000_000_000_000));
    // Время заголовков: есть у запросов с ответом, не раньше начала и не позже конца.
    assert!(log.iter().all(|e| e.responded.is_some() == e.response.is_some()));
    assert!(log.iter().filter_map(|e| e.responded.map(|r| r >= e.started)).all(|ok| ok));
    assert!(log.windows(2).all(|w| w[0].started <= w[1].started));
    // Адрес документа: меняется `history.pushState`, URL загрузки — нет.
    assert_eq!(p.document_url().as_str(), "https://a.test/");
    p.evaluate("history.pushState(null, '', '/pushed#h')").unwrap();
    assert_eq!(p.document_url().as_str(), "https://a.test/pushed#h");
    assert_eq!(p.url().as_str(), "https://a.test/");
}

/// Тела ответов в журнале — только по флагу: по умолчанию не копируются; живая страница включает и
/// выключает флаг.
#[test]
fn network_log_bodies_only_on_demand() {
    let mut p = Page::load_url(Url::parse("https://a.test/").unwrap(), opts()).unwrap();
    p.evaluate("fetch('/f')").unwrap();
    idle(&mut p);
    let log = p.network_log();
    assert!(log.len() >= 2 && log.iter().all(|e| e.response.as_ref().is_none_or(|r| r.body.is_none())));
    p.set_keep_response_bodies(true);
    p.evaluate("fetch('/f')").unwrap();
    idle(&mut p);
    let log = p.network_log();
    assert!(log.last().unwrap().response.as_ref().unwrap().body.is_some());
    p.set_keep_response_bodies(false);
    assert!(p.network_log().iter().all(|e| e.response.as_ref().is_none_or(|r| r.body.is_none())));
}

/// Снимок истории нативный: `pushState` добавляет, `replaceState` заменяет текущую, `back` меняет номер;
/// переопределённые `History.prototype.length` и обращение страницы к нему снимку не мешают и не вызываются.
#[test]
fn history_entries_native_snapshot() {
    let mut p = Page::load_url(Url::parse("https://a.test/").unwrap(), opts()).unwrap();
    p.evaluate("globalThis.hits = 0; Object.defineProperty(History.prototype, 'length', {get() { hits++; return 99; }})").unwrap();
    assert_eq!(p.history_entries(), (vec!["https://a.test/".to_string()], 0));
    p.evaluate("history.pushState(null, '', '/b'); history.pushState(null, '', '/c')").unwrap();
    assert_eq!(p.history_entries().1, 2);
    p.evaluate("history.replaceState(null, '', '/c2')").unwrap();
    let (urls, i) = p.history_entries();
    assert_eq!((urls.len(), i, urls[2].as_str()), (3, 2, "https://a.test/c2"));
    p.evaluate("history.back()").unwrap();
    p.run_until_idle(Default::default());
    assert_eq!(p.history_entries().1, 1);
    p.evaluate("history.pushState(null, '', '/d')").unwrap();
    let (urls, i) = p.history_entries();
    assert_eq!((urls.iter().map(|u| u.rsplit('/').next().unwrap()).collect::<Vec<_>>(), i), (vec!["", "b", "d"], 2));
    assert_eq!(p.evaluate("String(hits)").unwrap(), "0");
}

/// Клик по ссылке снимка без профиля (окно просмотра неизвестно): честная ошибка, ни одного
/// события странице (`onclick` не вызван); узла вне документа — своя ошибка.
#[test]
fn click_without_profile() {
    use untra_input::{Actor, Button, ClickKind, Device, Environment, Point};
    let mut p = Page::load_with(
        b"<!DOCTYPE html><a id=l href=#x onclick=\"window.got = event.isTrusted\">x</a>",
        opts(),
    )
    .unwrap();
    let l = ref_of(&mut p, "l").unwrap();
    let env = Environment { device: Device::Mouse, poll_hz: 125.0, wheel_step_px: 100.0, double_click_interval_ms: 500.0 };
    let mut actor = Actor::new(1, env, Point { x: 0.0, y: 0.0 });
    let e = p.click(&mut actor, l, Button::Left, ClickKind::Single).unwrap_err();
    assert!(e.contains("no profile"), "{e}");
    idle(&mut p);
    assert_eq!(p.evaluate("String(window.got)").unwrap(), "undefined");
    assert!(p.click(&mut actor, u32::MAX, Button::Left, ClickKind::Single).unwrap_err().contains("is not in the document"));
}

/// `console.*` страницы — в журнал (метод, текст), без JS в мире страницы.
#[test]
fn console_log() {
    let mut p = Page::load_with(b"<!DOCTYPE html><script>console.log('a', 1)</script>", opts()).unwrap();
    p.evaluate("console.warn('w'); console.error('x'.repeat(3000)); 0").unwrap();
    let log = p.console_log();
    let got: Vec<_> = log.iter().map(|e| (e.level, e.text.chars().count())).collect();
    assert_eq!(got, [("log", 3), ("warn", 1), ("error", untra_page::CONSOLE_TEXT_MAX)]);
    assert_eq!(log[0].text, "a 1");
}

/// Полная сборка мусора при стоящем приёмнике консоли (20 повторов): объекты-аргументы
/// `console.*` держит журнал (как V8 inspector), записи живут, снятие приёмника и корней
/// журнала со страницей — без падения.
#[test]
fn console_log_full_gc() {
    for i in 0..20 {
        let mut p = Page::load_with(b"<!DOCTYPE html><script>console.log('load')</script>", opts()).unwrap();
        p.evaluate(
            "for (let k = 0; k < 50; k++) console.info({k}, [k, 'x'], new Map, function f() {}); \
             void 0",
        )
        .unwrap();
        p.collect_garbage();
        p.evaluate(&format!("console.debug('i', {i}); 0")).unwrap();
        p.collect_garbage();
        let log = p.console_log();
        assert_eq!(log.len(), 52);
        assert_eq!((log[0].level, log[0].text.as_str()), ("log", "load"));
        assert_eq!(log[1].text, "[object Object] 0,x [object Map] function f() {}");
        assert_eq!((log[51].level, log[51].text.clone()), ("debug", format!("i {i}")));
    }
}

/// Журнал не меняет видимое странице поведение `console.*`: у обычных объектов и `Proxy` ни
/// `toString`, ни геттеры, ни ловушки не вызываются (как в Chrome), возврат — `undefined`, порядок записей и
/// аргументов — как у вызовов; `console.error()` без аргументов записи не даёт (V8).
#[test]
fn console_log_invisible_to_page() {
    let mut p = Page::load_with(b"<!DOCTYPE html>", opts()).unwrap();
    let seen = p
        .evaluate(
            "let n = 0; const o = {toString() { n++; return 'o'; }, get a() { n++; return 1; }}; \
             const px = new Proxy({}, {get() { n++; }, getPrototypeOf() { n++; return null; }, \
             ownKeys() { n++; return []; }}); \
             const r = [console.log(o, px), console.warn('a', 'b', 3), console.error()]; \
             String([n, r.every(v => v === undefined)])",
        )
        .unwrap();
    assert_eq!(seen, "0,true");
    let got: Vec<_> = p.console_log().into_iter().map(|e| (e.level, e.text)).collect();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0], ("log", "[object Object] [object Proxy]".to_string()));
    assert_eq!(got[1], ("warn", "a b 3".to_string()));
}

fn string(text: &str) -> Remote {
    Remote::Value { kind: "string", json: format!("\"{text}\"") }
}

/// Номер записи монотонный (вытеснение и `console.clear()` его не сбрасывают), у записи —
/// тип CDP, контекст вызова и верхний кадр стека; аргументы — как `Runtime.consoleAPICalled.args`
/// (объект — дескриптором группы `console`).
#[test]
fn console_seq_context_args() {
    let mut p = Page::load_with(b"<!DOCTYPE html><script>console.log({a: 1}, 'x', 2)</script>", opts()).unwrap();
    let main = p.main_context();
    let log = p.console_log();
    assert_eq!(log.len(), 1);
    assert_eq!((log[0].seq, log[0].kind, log[0].context), (1, Some("log"), Some(main)));
    assert_eq!(log[0].stack.len(), 1);
    assert_eq!(log[0].stack[0].function_name, "");
    let args = p.console_args(1).unwrap();
    assert_eq!(args.len(), 3);
    let Remote::Object(o) = &args[0] else { panic!("{args:?}") };
    assert_eq!(o.kind, "object");
    assert_eq!(args[1..], [string("x"), Remote::Value { kind: "number", json: "2".into() }]);
    assert_eq!(p.remote_context(o.handle), Some(main));
    p.release_group("console");
    assert_eq!(p.remote_context(o.handle), None);

    p.evaluate("console.warn(); console.warn('w'); 0").unwrap();
    let log = p.console_log();
    assert_eq!((log[1].seq, log[1].level, log[1].kind), (2, "warn", Some("warning")));
    p.evaluate("for (let i = 0; i < 1003; i++) console.log(i); 0").unwrap();
    let log = p.console_log();
    assert_eq!(log.len(), untra_page::CONSOLE_LOG_ENTRIES);
    assert_eq!((log[0].seq, log[0].text.as_str()), (6, "3"));
    assert_eq!(log[999].seq, 1005);
    assert!(p.console_args(1).is_none());
    let tail: Vec<u64> = p.console_log_after(1003).iter().map(|m| m.seq).collect();
    assert_eq!(tail, [1004, 1005]);

    p.evaluate("console.clear(); console.log(); console.count(); 0").unwrap();
    let got: Vec<_> = p.console_log().into_iter().map(|m| (m.seq, m.kind, m.text)).collect();
    assert_eq!(got, [(1006, Some("clear"), "console.clear".into()), (1007, Some("count"), "default: 1".into())]);
    assert!(p.console_log_after(1007).is_empty());
}

/// Снятие контекста (удалён `iframe`): у его записей нет контекста и аргументов, пустой текст —
/// `<message collected>`, аргументы — строка текста (V8 `contextDestroyed`).
#[test]
fn console_context_destroyed() {
    let mut p = Page::load_with(b"<!DOCTYPE html><body>", opts()).unwrap();
    // `console` окна кадра: контекст вызова — контекст кадра (встроенная функция его мира).
    p.evaluate(
        "const f = document.createElement('iframe'); document.body.appendChild(f); \
         f.contentWindow.console.log({}, 'f'); f.contentWindow.console.log(''); 0",
    )
    .unwrap();
    let log = p.console_log();
    assert_eq!(log.len(), 2, "{log:?}");
    let frame = log[0].context.unwrap();
    assert_ne!(frame, p.main_context());
    assert_eq!(log[1].context, Some(frame));
    assert!(matches!(p.console_args(1).unwrap()[0], Remote::Object(_)));
    p.evaluate("f.remove(); 0").unwrap();
    let log = p.console_log();
    assert_eq!((log[0].context, log[0].text.as_str()), (None, "[object Object] f"));
    assert_eq!((log[1].context, log[1].text.as_str()), (None, "<message collected>"));
    assert_eq!(p.console_args(1).unwrap(), [string("[object Object] f")]);
    assert_eq!(p.console_args(2).unwrap(), [string("<message collected>")]);
}

/// `console` окна снятого кадра: контекста в таблице нет — запись без контекста, аргументы не
/// удерживаются (снять их было бы некому), аргументы CDP — строка текста.
#[test]
fn console_detached_frame_keeps_no_args() {
    let mut p = Page::load_with(b"<!DOCTYPE html><body>", opts()).unwrap();
    p.evaluate(
        "const f = document.createElement('iframe'); document.body.appendChild(f); \
         const c = f.contentWindow.console; f.remove(); c.log({}, 'd'); c.log(''); 0",
    )
    .unwrap();
    let log = p.console_log();
    assert_eq!(log.len(), 2, "{log:?}");
    assert_eq!((log[0].context, log[0].text.as_str(), log[0].worker), (None, "[object Object] d", None));
    assert_eq!(p.console_args(log[0].seq).unwrap(), [string("[object Object] d")]);
    // Пустой текст без контекста — как у V8 `contextDestroyed`.
    assert_eq!((log[1].context, log[1].text.as_str()), (None, "<message collected>"));
}

/// Предел размера хранилища — по V8 `estimatedSize`: оценка аргументов и текст в UTF-16.
/// Строка `repeat` — `ConsString` (оценка — заголовок), её текст в 1,5 млн символов — 3 МБ: в
/// 10 МиБ помещаются три записи (без учёта текста — все четыре).
#[test]
fn console_size_limit_counts_text() {
    let mut p = Page::load_with(b"<!DOCTYPE html>", opts()).unwrap();
    p.evaluate("for (const c of 'abcd') console.log(c.repeat(1500000)); 0").unwrap();
    let firsts: Vec<char> = p.console_log().iter().map(|m| m.text.chars().next().unwrap()).collect();
    assert_eq!(firsts, ['b', 'c', 'd']);
}
