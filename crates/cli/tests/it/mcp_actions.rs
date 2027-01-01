//! Действия `untra mcp` над страницей: что сделано — видно по странице, что ответил инструмент — правда.

use std::io::{Read, Write};
use std::net::TcpListener;

use serde_json::{Value, json};

use super::mcp_tabs::Mcp;

/// HTTP/1.1 на 127.0.0.1: тело по пути — из `pages`, прочие пути — страница с путём и `Referer` запроса.
pub(super) fn server(pages: &'static [(&'static str, &'static str)]) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            std::thread::spawn(move || {
                let mut data = Vec::new();
                let mut b = [0u8; 1024];
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&data).to_string();
                let path = head.split(' ').nth(1).unwrap_or("").to_string();
                let referer = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("referer: ").map(str::to_string));
                let body = pages.iter().find(|p| p.0 == path).map_or_else(
                    || format!("<title>{path}</title><p>page {path} from {}", referer.unwrap_or("nowhere".into())),
                    |p| p.1.to_string(),
                );
                let _ = s.write_all(
                    format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n<!DOCTYPE html>{body}", body.len() + 15)
                        .as_bytes(),
                );
            });
        }
    });
    base
}

/// Страница `path` сервера `base` открыта в новой сессии.
fn open(engine: &str, base: &str, path: &str) -> Mcp {
    let mut m = Mcp::start(engine);
    m.ok("navigate", json!({"url": format!("{base}{path}")}));
    m
}

/// Ссылка элемента с подписью `label`: у кнопки и поля она в скобках перед подписью, у ссылки — после.
fn ref_of(m: &mut Mcp, label: &str) -> u64 {
    let (snap, _) = m.ok("snapshot", json!({}));
    let at = snap.find(label).unwrap_or_else(|| panic!("нет «{label}»: {snap}"));
    let before = snap[..at].strip_suffix("] ").and_then(|s| s.rsplit('[').next()).filter(|s| s.contains("ref="));
    let line = before.unwrap_or_else(|| snap[at..].lines().next().unwrap());
    let digits = line.split("ref=").nth(1).unwrap_or_else(|| panic!("нет ссылки «{label}»: {snap}"));
    digits.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap()
}

/// Ошибка инструмента (`isError`) — её текст.
fn err(m: &mut Mcp, name: &str, args: Value) -> String {
    let r = m.request("tools/call", json!({"name": name, "arguments": args}));
    assert_eq!(r["result"]["isError"], true, "{name}: {r}");
    r["result"]["content"][0]["text"].as_str().unwrap().to_string()
}

const POPUPS: &[(&str, &str)] = &[
    ("/blank", "<title>opener</title><a href='/next' target='_blank'>open next</a>"),
    (
        "/many",
        "<title>many</title><a id=a href='/ad' target='_blank'>ad</a>\
         <button>plain</button><script>for (let i = 0; i < 20; i++) a.click()</script>",
    ),
    ("/auto", "<title>auto</title><a id=a href='/ad' target='_blank'>ad</a><button>plain</button><script>a.click()</script>"),
];

fn a_link_to_a_new_tab_opens_it(engine: &str) {
    let base = server(POPUPS);
    let mut m = open(engine, &base, "/blank");
    let r = ref_of(&mut m, "open next");
    let (text, v) = m.ok("click", json!({"ref": r}));
    assert!(text.contains("no navigation") && text.contains("opened tab 1, now current"), "{text}");
    assert_eq!((&v["navigated"], &v["tabs"]), (&json!(false), &json!([{"id": 1, "url": format!("{base}/next"), "active": true}])));
    assert_eq!(m.tabs(), [(0, false), (1, true)]);
    // Запрос — от открывшей страницы, следующие действия — в новой вкладке, прежняя цела.
    let (snap, _) = m.ok("snapshot", json!({}));
    assert!(snap.contains(&format!("page /next from {base}/blank")), "{snap}");
    m.ok("tabs", json!({"action": "select", "id": 0}));
    assert_eq!(m.eval("document.title"), "\"opener\"");
}

#[test]
fn thread_a_link_to_a_new_tab_opens_it() {
    a_link_to_a_new_tab_opens_it("thread");
}

#[test]
fn process_a_link_to_a_new_tab_opens_it() {
    a_link_to_a_new_tab_opens_it("process");
}

/// Щелчок скрипта без жеста пользователя — всплывающее окно: как в Chrome, не открывается.
#[test]
fn a_new_tab_without_a_user_gesture_is_blocked_and_named() {
    let base = server(POPUPS);
    let mut m = open("thread", &base, "/auto");
    let r = ref_of(&mut m, "plain");
    let (text, v) = m.ok("click", json!({"ref": r}));
    assert!(text.contains("without a user gesture"), "{text}");
    assert_eq!(v["tabs"], json!([{"url": format!("{base}/ad"), "blocked": true}]));
    assert_eq!(m.tabs(), [(0, true)]);
}

/// Много всплывающих окон сразу: названы восемь, об остальных — число.
fn pop_ups_beyond_the_limit_are_counted(engine: &str) {
    let base = server(POPUPS);
    let mut m = open(engine, &base, "/many");
    let r = ref_of(&mut m, "plain");
    let (text, v) = m.ok("click", json!({"ref": r}));
    assert!(text.contains("12 more pop-ups without a user gesture were blocked"), "{text}");
    let tabs = v["tabs"].as_array().unwrap();
    assert_eq!((tabs.len(), &tabs[8]), (9, &json!({"skipped": 12, "blocked": true})));
    assert_eq!(m.tabs(), [(0, true)]);
}

#[test]
fn thread_pop_ups_beyond_the_limit_are_counted() {
    pop_ups_beyond_the_limit_are_counted("thread");
}

#[test]
fn process_pop_ups_beyond_the_limit_are_counted() {
    pop_ups_beyond_the_limit_are_counted("process");
}

/// Навигация без ответа: страница та же и живая, история не сдвинута — `back` возвращает её, затем шаг назад.
fn a_failed_navigation_keeps_page_and_history(engine: &str) {
    let base = server(&[("/one", "<title>one</title>"), ("/two", "<title>two</title><script>var live = 7</script>")]);
    let mut m = open(engine, &base, "/one");
    m.ok("navigate", json!({"url": format!("{base}/two")}));
    let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let e = err(&mut m, "navigate", json!({"url": format!("http://127.0.0.1:{closed}/")}));
    assert!(e.contains("the page did not change"), "{e}");
    assert_eq!(m.eval("document.title + live"), "\"two7\"");
    let (text, v) = m.ok("history", json!({"action": "back"}));
    assert_eq!((&v["title"], &v["navigated"]), (&json!("two"), &json!(false)), "{text}");
    m.ok("history", json!({"action": "back"}));
    assert_eq!(m.eval("document.title"), "\"one\"");
}

#[test]
fn thread_a_failed_navigation_keeps_page_and_history() {
    a_failed_navigation_keeps_page_and_history("thread");
}

#[test]
fn process_a_failed_navigation_keeps_page_and_history() {
    a_failed_navigation_keeps_page_and_history("process");
}

/// `wait_for` по селектору и по изменению DOM: ждёт события страницы, срок без него — `found: false`.
fn wait_for_selector_and_dom_change(engine: &str) {
    let base = server(&[("/w", "<p id=old>old</p><p id=off style='display:none'>off</p><button onclick=\"setTimeout(() => { old.remove(); off.style.display = 'block' }, 400)\">go</button>")]);
    let mut m = open(engine, &base, "/w");
    let wait = |m: &mut Mcp, args: Value| m.ok("wait_for", args).1["found"] == true;
    assert!(wait(&mut m, json!({"selector": "#old"})) && wait(&mut m, json!({"selector": "#off", "state": "attached"})));
    assert!(!wait(&mut m, json!({"selector": "#off", "timeout_ms": 100})));
    assert!(!wait(&mut m, json!({"dom_change": true, "timeout_ms": 200})));
    m.eval("document.querySelector('button').click()");
    assert!(wait(&mut m, json!({"dom_change": true})));
    assert!(wait(&mut m, json!({"selector": "#off"})) && wait(&mut m, json!({"selector": "#old", "state": "detached"})));
    // Состояние элемента без мутации дерева: всплывающий элемент открылся.
    m.eval("document.body.insertAdjacentHTML('beforeend', '<p popover id=pop>pop</p>'); void setTimeout(() => pop.showPopover(), 400)");
    assert!(wait(&mut m, json!({"selector": "#pop:popover-open", "state": "attached"})));
    let e = err(&mut m, "wait_for", json!({"selector": "p["}));
    assert!(e.contains("is not a valid selector"), "{e}");
}

#[test]
fn thread_wait_for_selector_and_dom_change() {
    wait_for_selector_and_dom_change("thread");
}

#[test]
fn process_wait_for_selector_and_dom_change() {
    wait_for_selector_and_dom_change("process");
}

/// Сочетание клавиш доходит до поля; неизвестная клавиша — ошибка с перечнем имён, без совета про ссылки.
#[test]
fn press_key_chord_and_unknown_key() {
    let base = server(&[("/k", "<input id=i value='old text' autofocus>")]);
    let mut m = open("thread", &base, "/k");
    let r = ref_of(&mut m, "old text");
    m.ok("click", json!({"ref": r}));
    m.ok("press_key", json!({"key": "Control+a", "mode": "fast"}));
    m.ok("type", json!({"text": "new", "mode": "fast"}));
    assert_eq!(m.eval("i.value"), "\"new\"");
    let e = err(&mut m, "press_key", json!({"key": "Ctrl+a"}));
    assert!(e.starts_with("unknown key \"Ctrl+a\"") && e.contains("Control") && !e.contains("ref"), "{e}");
}

const LOGS: &[(&str, &str)] = &[(
    "/c",
    "<script>console.log('one', 1); console.warn('two'); console.info('three'); console.debug('four'); console.error('five'); console.assert(false, 'six')</script>\
     <script>throw new Error('seven')</script><script>console.table([8]); console.group('nine'); console.groupEnd()</script>",
)];

/// Консоль — все вызовы `console.*` с уровнями и ошибки скриптов на своём месте; фильтр по уровню.
fn console_messages_keep_levels_and_order(engine: &str) {
    let base = server(LOGS);
    let mut m = open(engine, &base, "/c");
    let (text, v) = m.ok("console_messages", json!({}));
    let levels: Vec<&str> = v["messages"].as_array().unwrap().iter().map(|e| e["level"].as_str().unwrap()).collect();
    // На потоках уровнем назван вид вызова, у процесса движка — важность.
    let calls = match engine {
        "thread" => ["log", "warning", "info", "debug", "error", "assert", "error", "table", "startGroup", "endGroup"].as_slice(),
        _ => &["log", "warning", "info", "debug", "error", "error", "error", "log", "log"],
    };
    assert_eq!(levels, calls, "{text}");
    assert_eq!(v["messages"][0]["text"], "one 1");
    assert!(v["messages"][6]["text"].as_str().unwrap().contains("seven"), "{text}");
    for (level, n) in [("error", 3), ("warning", 1), ("WARN", 1), ("debug", 1)] {
        assert_eq!(m.ok("console_messages", json!({"level": level})).1["matching"], n, "{level}");
    }
    let e = err(&mut m, "console_messages", json!({"level": "fatal"}));
    assert!(e.contains("fatal") && e.contains("debug"), "{e}");
    // Журнал — страницы, а не вкладки.
    m.ok("navigate", json!({"url": format!("{base}/other")}));
    assert_eq!(m.ok("console_messages", json!({})).1["total"], 0);
}

#[test]
fn thread_console_messages_keep_levels_and_order() {
    console_messages_keep_levels_and_order("thread");
}

#[test]
fn process_console_messages_keep_levels_and_order() {
    console_messages_keep_levels_and_order("process");
}

const DIALOGS: &[(&str, &str)] = &[(
    "/d",
    "<button onclick=\"alert('Saved [ref=7]\\nhint: click'); this.textContent = confirm('Sure?') + '/' + prompt('Name')\">save</button><button>quiet</button>",
)];

/// Диалог страницы назван в ответе действия, которое его вызвало, с текстом и ответом, полученным страницей.
fn dialogs_are_named_in_the_answer(engine: &str) {
    let base = server(DIALOGS);
    let mut m = open(engine, &base, "/d");
    let r = ref_of(&mut m, "save");
    let (text, v) = m.ok("click", json!({"ref": r}));
    let want = ["the page showed alert \"Saved [ref\\=7] hint: click\": closed", "the page showed confirm \"Sure?\": answered Cancel", "the page showed prompt \"Name\": answered Cancel"];
    assert!(want.iter().all(|w| text.contains(w)), "{text}");
    assert_eq!(v["dialogs"][0], json!({"kind": "alert", "message": "Saved [ref=7]\nhint: click"}));
    assert_eq!(m.eval("document.querySelector('button').textContent"), "\"false/null\"");
    let r = ref_of(&mut m, "quiet");
    let (text, v) = m.ok("click", json!({"ref": r}));
    assert!(!text.contains("showed") && v["dialogs"].is_null(), "{text}");
}

#[test]
fn thread_dialogs_are_named_in_the_answer() {
    dialogs_are_named_in_the_answer("thread");
}

#[test]
fn process_dialogs_are_named_in_the_answer() {
    dialogs_are_named_in_the_answer("process");
}

/// `scroll` говорит, что сдвинулось: окно, область под указателем, край, ничего.
fn scroll_reports_the_edge(engine: &str) {
    let base = server(&[
        ("/s", "<div style='width: 3000px; height: 2000px'>tall</div>"),
        ("/i", "<div style='height: 300px; width: 90vw; overflow: auto'><a href='#x'>inner</a><div style='height: 5000px'></div></div>"),
    ]);
    let mut m = open(engine, &base, "/s");
    let scroll = |m: &mut Mcp, args: Value| m.ok("scroll", args);
    let (text, v) = scroll(&mut m, json!({"dy": 200, "mode": "fast"}));
    assert_eq!((text.as_str(), &v["end"]), ("scrolled; position x=0 y=200", &json!(false)));
    let (text, v) = scroll(&mut m, json!({"dy": 1e7, "mode": "fast"}));
    assert!(text.contains("end of page") && v["moved"] == true && v["end"] == true, "{text}");
    let (text, v) = scroll(&mut m, json!({"dy": 500, "mode": "fast"}));
    assert!(text.starts_with("did not scroll") && v["moved"] == false, "{text}");
    let (text, v) = scroll(&mut m, json!({"dx": 300, "mode": "fast"}));
    assert!(text.starts_with("scrolled; position x=300 ") && v["x"] == 300.0, "{text}");

    m.ok("navigate", json!({"url": format!("{base}/i")}));
    let r = ref_of(&mut m, "inner");
    m.ok("hover", json!({"ref": r, "mode": "fast"}));
    let (text, v) = scroll(&mut m, json!({"dy": 300, "mode": "fast"}));
    assert_eq!((text.as_str(), &v["moved"]), ("scrolled the area under the pointer; page position x=0 y=0", &json!(true)));
    assert_eq!(m.eval("document.querySelector('div').scrollTop"), "300");
}

#[test]
fn thread_scroll_reports_the_edge() {
    scroll_reports_the_edge("thread");
}

#[test]
fn process_scroll_reports_the_edge() {
    scroll_reports_the_edge("process");
}

/// Страница, с которой действие уводит на `/form`; та записывает все дошедшие клавиши.
const LEAVING: &[(&str, &str)] = &[
    ("/click", "<title>old</title><input onclick=\"location = '/form'\">"),
    ("/tab", "<title>old</title><a href='/form' target='_blank'>field</a>"),
    ("/dead-tab", "<title>old</title><a href='http://127.0.0.1:1/' target='_blank'>field</a>"),
    ("/input", "<title>old</title><input oninput=\"location = '/form'\">"),
    ("/push", "<title>old</title><input id=q onclick=\"history.pushState(0, '', '/pushed')\">"),
    ("/long", "<title>old</title><body style='height: 5000px'><input type=checkbox><script>addEventListener('scroll', () => { location = '/form' })</script>"),
    ("/hover", "<title>old</title><button onmouseover=\"location = '/form'\">menu</button>"),
    (
        "/form",
        "<title>form</title><script>keys = []; addEventListener('keydown', e => keys.push(e.key))</script>\
         <input type=checkbox id=c><input id=q><script>q.focus()</script>",
    ),
];

/// Номер первого элемента снимка.
fn first_ref(m: &mut Mcp) -> u64 {
    let (snap, _) = m.ok("snapshot", json!({}));
    let digits = snap.split("ref=").nth(1).unwrap_or_else(|| panic!("нет ссылок: {snap}"));
    digits.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap()
}

/// Щелчок `type` по полю увёл страницу или открыл текущую вкладку: ни текст, ни Enter туда не попадают, ответ говорит об этом.
fn text_does_not_follow_a_click_that_left_the_page(engine: &str) {
    let base = server(LEAVING);
    let form = "document.title + location.pathname + ':' + keys.join('') + ':' + q.value";
    for submit in [false, true] {
        let mut m = open(engine, &base, "/click");
        let r = first_ref(&mut m);
        let e = err(&mut m, "type", json!({"ref": r, "text": "abc", "submit": submit, "mode": "fast"}));
        assert!(e.contains("not typed") && e.contains(&format!("navigated to {base}/form")) && e.contains("snapshot again"), "{e}");
        assert_eq!(m.eval(form), "\"form/form::\"");
        let e = err(&mut m, "click", json!({"ref": r}));
        assert!(e.contains(" is not in the "), "{e}");

        let mut m = open(engine, &base, "/tab");
        let r = first_ref(&mut m);
        let e = err(&mut m, "type", json!({"ref": r, "text": "abc", "submit": submit, "mode": "fast"}));
        assert!(e.contains("not typed") && e.contains("opened tab 1, now current"), "{e}");
        assert_eq!(m.tabs(), [(0, false), (1, true)]);
        assert_eq!(m.eval(form), "\"form/form::\"");
        // Сервер знает, что текущая — новая: её снимок не трогает номеров прежней вкладки, а те в новой не годятся.
        first_ref(&mut m);
        let e = err(&mut m, "click", json!({"ref": r}));
        assert!(e.contains(" is not in the "), "{e}");
        m.ok("tabs", json!({"action": "select", "id": 0}));
        m.ok("hover", json!({"ref": r, "mode": "fast"}));
    }
    // Вкладка не открылась: текущая прежняя, причина названа.
    let mut m = open(engine, &base, "/dead-tab");
    let r = first_ref(&mut m);
    let e = err(&mut m, "type", json!({"ref": r, "text": "abc", "mode": "fast"}));
    assert!(e.contains("not typed") && e.contains("did not open"), "{e}");
    assert_eq!(m.tabs(), [(0, true)]);
    // Увёл сам набор: текст введён, Enter на новую страницу не попадает.
    let mut m = open(engine, &base, "/input");
    let r = first_ref(&mut m);
    let e = err(&mut m, "type", json!({"ref": r, "text": "a", "submit": true, "mode": "fast"}));
    assert!(e.contains("Enter not pressed") && e.contains(&format!("navigated to {base}/form")), "{e}");
    assert_eq!(m.eval(form), "\"form/form::\"");
    // Адрес сменился в том же документе — набор идёт дальше.
    let mut m = open(engine, &base, "/push");
    let r = first_ref(&mut m);
    m.ok("type", json!({"ref": r, "text": "abc", "mode": "fast"}));
    assert_eq!(m.eval("location.pathname + q.value"), "\"/pushedabc\"");
}

#[test]
fn thread_text_does_not_follow_a_click_that_left_the_page() {
    text_does_not_follow_a_click_that_left_the_page("thread");
}

#[test]
fn process_text_does_not_follow_a_click_that_left_the_page() {
    text_does_not_follow_a_click_that_left_the_page("process");
}

/// Прокрутка увела страницу: ответ называет переход, а не положение новой страницы; старый номер не переключает её флажок.
fn a_scroll_that_left_the_page_is_named(engine: &str) {
    let base = server(LEAVING);
    let mut m = open(engine, &base, "/long");
    let r = first_ref(&mut m);
    let (text, v) = m.ok("scroll", json!({"dy": 300, "mode": "fast"}));
    assert_eq!(text, format!("scrolled; navigated to {base}/form"));
    assert_eq!((&v["navigated"], &v["url"]), (&json!(true), &json!(format!("{base}/form"))));
    let e = err(&mut m, "fill", json!({"ref": r, "checked": true}));
    assert!(e.contains(" is not in the "), "{e}");
    let e = err(&mut m, "click", json!({"ref": r}));
    assert!(e.contains(" is not in the "), "{e}");
    assert_eq!(m.eval("document.title + c.checked"), "\"formfalse\"");
}

#[test]
fn thread_a_scroll_that_left_the_page_is_named() {
    a_scroll_that_left_the_page_is_named("thread");
}

#[test]
fn process_a_scroll_that_left_the_page_is_named() {
    a_scroll_that_left_the_page_is_named("process");
}

/// После неудачной навигации страницу увели наведение или прокрутка: «назад» возвращает на неё, а не остаётся на месте.
fn back_after_an_input_that_left_the_page(engine: &str) {
    let base = server(LEAVING);
    for (path, tool) in [("/hover", "hover"), ("/long", "scroll")] {
        let mut m = open(engine, &base, path);
        let r = first_ref(&mut m);
        err(&mut m, "navigate", json!({"url": "http://127.0.0.1:1/"}));
        let args = if tool == "hover" { json!({"ref": r, "mode": "fast"}) } else { json!({"dy": 300, "mode": "fast"}) };
        m.ok(tool, args);
        assert_eq!(m.eval("location.pathname"), "\"/form\"", "{tool}");
        let (text, _) = m.ok("history", json!({"action": "back"}));
        assert!(!text.contains("never left"), "{tool}: {text}");
        // У страницы в процессе движка обхода истории нет (`EnginePage`): сервер идёт по своему журналу, а он переходов от ввода не знает.
        assert!(engine == "process" || text.contains(&format!("url: {base}{path}")), "{tool}: {text}");
    }
}

#[test]
fn thread_back_after_an_input_that_left_the_page() {
    back_after_an_input_that_left_the_page("thread");
}

#[test]
fn process_back_after_an_input_that_left_the_page() {
    back_after_an_input_that_left_the_page("process");
}

/// Кнопка в радиусе двойного щелчка: оба нажатия рядом, где бы внутри неё они ни пришлись. `/busy` — обработчик занимает страницу
/// дольше предела двойного щелчка.
const PRESSES: &[(&str, &str)] = &[
    (
        "/press",
        "<title>press</title><button style='width:3px;height:3px;padding:0;border:0;overflow:hidden'>b</button><script>\
         var log = [], at = []; for (const t of ['click', 'dblclick']) addEventListener(t, e => log.push(t + e.detail));\
         addEventListener('mousedown', e => at.push(e.timeStamp))</script>",
    ),
    (
        "/busy",
        "<title>busy</title><button style='width:3px;height:3px;padding:0;border:0;overflow:hidden'>b</button><script>\
         var log = [], at = []; for (const t of ['click', 'dblclick']) addEventListener(t, e => log.push(t + e.detail));\
         addEventListener('mousedown', e => at.push(e.timeStamp));\
         addEventListener('click', () => { for (const end = performance.now() + 900; performance.now() < end;); })</script>",
    ),
];

/// Предел двойного щелчка профиля (`input.double_click_interval_ms`), мс.
const DOUBLE_CLICK_MS: f64 = 500.0;

/// Два щелчка по `r` с паузой `pause` между ними: события и время между нажатиями по часам страницы, мс.
fn two_clicks(m: &mut Mcp, r: u64, pause: std::time::Duration) -> (String, f64) {
    m.eval("log = [], at = [], 0");
    m.ok("click", json!({"ref": r}));
    std::thread::sleep(pause);
    m.ok("click", json!({"ref": r}));
    let gap = m.eval("at[1] - at[0]").parse().unwrap();
    (m.eval("log.join(' ')"), gap)
}

/// Счёт нажатий идёт по настоящему времени: пауза между действиями дольше предела — два отдельных щелчка, быстрые подряд — двойной.
fn separate_clicks_are_not_a_double_click(engine: &str) {
    let base = server(PRESSES);
    let pause = std::time::Duration::from_millis(900);
    let mut m = open(engine, &base, "/press");
    let r = first_ref(&mut m);
    let (log, gap) = two_clicks(&mut m, r, pause);
    assert!(gap > DOUBLE_CLICK_MS, "{gap}");
    assert_eq!(log, "\"click1 click1\"", "{gap}");
    // Пауза человека перед нажатием бывает и дольше предела: нужна пара, уложившаяся в него.
    let quick = (0..12).any(|_| {
        std::thread::sleep(pause);
        let (log, gap) = two_clicks(&mut m, r, std::time::Duration::ZERO);
        let quick = gap <= DOUBLE_CLICK_MS;
        assert!(!quick || log == "\"click1 click2 dblclick2\"", "{gap}: {log}");
        quick
    });
    assert!(quick, "ни одной быстрой пары");
}

#[test]
fn thread_separate_clicks_are_not_a_double_click() {
    separate_clicks_are_not_a_double_click("thread");
}

#[test]
fn process_separate_clicks_are_not_a_double_click() {
    separate_clicks_are_not_a_double_click("process");
}

/// Время, на которое страница задержала само действие (долгий обработчик), — тоже время между нажатиями.
fn a_busy_page_separates_clicks(engine: &str) {
    let base = server(PRESSES);
    let mut m = open(engine, &base, "/busy");
    let r = first_ref(&mut m);
    let (log, gap) = two_clicks(&mut m, r, std::time::Duration::ZERO);
    assert!(gap > DOUBLE_CLICK_MS, "{gap}");
    assert_eq!(log, "\"click1 click1\"", "{gap}");
}

#[test]
fn thread_a_busy_page_separates_clicks() {
    a_busy_page_separates_clicks("thread");
}

#[test]
fn process_a_busy_page_separates_clicks() {
    a_busy_page_separates_clicks("process");
}
