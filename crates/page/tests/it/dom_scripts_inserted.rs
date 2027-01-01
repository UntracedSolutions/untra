#![forbid(unsafe_code)]
//! HTML «prepare the script element» для `script`, вставленного не разборщиком
//! (`untra-dom`, `script.rs`): inline исполняется при подключении, внешний грузится и
//! получает `load`/`error`, повторная вставка не исполняет, внешние — по готовности.

use std::collections::HashMap;
use std::time::Duration;
use untra_page::{LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Url};

const DOC: &str = "https://a.test/dir/page.html";

/// Загрузчик в памяти: путь → (тело, задержка ответа); `.xhtml` — XHTML, иначе скрипт;
/// остальное — 404.
struct MemLoader {
    routes: HashMap<String, (&'static str, u64)>,
}

impl ResourceLoader for MemLoader {
    fn start(&self, request: Request, reply: Reply) {
        let (status, body, delay) = match self.routes.get(request.url.as_str()) {
            Some((body, delay)) => (200, *body, *delay),
            None => (404, "", 0),
        };
        let content_type =
            if request.url.path().ends_with(".xhtml") { "application/xhtml+xml" } else { "text/javascript" };
        let response = Response {
            nav: None,
            status,
            headers: vec![("content-type".into(), content_type.into())],
            body: body.as_bytes().to_vec(),
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Default::default(),
        };
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(delay));
            reply.send(Ok(response));
        });
    }
}

fn page(routes: &[(&str, &'static str, u64)], body: &str) -> Page {
    let base = Url::parse(DOC).unwrap();
    let loader = MemLoader {
        routes: routes.iter().map(|(u, b, d)| (base.join(u).unwrap().to_string(), (*b, *d))).collect(),
    };
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(base),
        loader: Some(std::sync::Arc::new(loader)),
        ..LoadOptions::DEFAULT
    };
    let html = format!(
        "<!DOCTYPE html><body><script>globalThis.log = []; \
         document.addEventListener('load', e => e.target.id && log.push('load ' + e.target.id), true); \
         document.addEventListener('error', e => log.push('error ' + e.target.id), true); \
         addEventListener('load', () => log.push('win load'));</script>{body}"
    );
    Page::load_with(html.as_bytes(), opts).expect("загрузка")
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn log(p: &mut Page) -> String {
    p.evaluate("log.join(' | ')").unwrap()
}

/// Inline — синхронно при подключении (`currentScript` — элемент); вне документа — нет,
/// при подключении предка — да; повторная вставка, копия начатого и `innerHTML` не
/// исполняют; копия не начатого и `createContextualFragment` — исполняют.
#[test]
fn inline_on_connect() {
    let mut p = page(&[], "");
    p.evaluate(
        "{ const s = document.createElement('script'); s.id = 's1'; \
           s.appendChild(document.createTextNode(\"log.push('run ' + document.currentScript.id)\")); \
           log.push('before'); document.body.appendChild(s); log.push('after'); \
           s.remove(); document.body.appendChild(s); \
           document.body.appendChild(s.cloneNode(true)); \
           const d = document.createElement('div'); const t = document.createElement('script'); \
           t.id = 's2'; t.appendChild(document.createTextNode(\"log.push('nested')\")); d.appendChild(t); \
           const fresh = t.cloneNode(true); fresh.id = 'copy'; \
           log.push('detached'); document.body.appendChild(d); \
           document.body.appendChild(fresh); \
           const h = document.createElement('div'); h.innerHTML = \"<script>log.push('inner')<\\/script>\"; \
           document.body.appendChild(h); \
           const f = document.createRange().createContextualFragment(\"<script>log.push('contextual')<\\/script>\"); \
           document.body.appendChild(f); }",
    )
    .unwrap();
    assert_eq!(log(&mut p), "win load | before | run s1 | after | detached | nested | nested | contextual");
}

/// Пустой подключённый начинается при вставке ребёнка (один раз); подключённый пустой
/// без `src` — при записи `src`; разобранный разборщиком и перенесённый — не исполняется,
/// пустой разобранный теряет «parser-inserted»; копия скрипта `DOMParser` — начата.
#[test]
fn children_changed_src_and_parser_inserted() {
    let mut p = page(&[("a.js", "log.push('A')", 0)], "<script id=p>log.push('parsed')</script><script id=q></script>");
    p.evaluate(
        "{ const s = document.createElement('script'); document.body.appendChild(s); log.push('empty'); \
           s.appendChild(document.createTextNode(\"log.push('child')\")); \
           s.appendChild(document.createTextNode(\"log.push('second')\")); \
           const e = document.createElement('script'); e.id = 'e'; document.body.appendChild(e); \
           e.src = 'a.js'; \
           document.body.appendChild(document.getElementById('p')); \
           document.getElementById('q').appendChild(document.createTextNode(\"log.push('late')\")); \
           const dp = new DOMParser().parseFromString(\"<script>log.push('dp')<\\/script>\", 'text/html'); \
           document.body.appendChild(document.importNode(dp.querySelector('script'), true)); }",
    )
    .unwrap();
    idle(&mut p);
    assert_eq!(log(&mut p), "parsed | win load | empty | child | late | A | load e");
}

/// Внешние: `load` после исполнения, `error` при 404 и пустом `src`; без `async` у
/// созданного скриптом («force async») — по готовности, а не по порядку вставки;
/// `load` окна ждёт вставленные во время разбора.
#[test]
fn external_load_error_and_order() {
    let mut p = page(
        &[("slow.js", "log.push('slow')", 300), ("fast.js", "log.push('fast')", 0)],
        "<script>for (const [id, src] of [['slow', 'slow.js'], ['fast', 'fast.js'], ['missing', 'missing.js'], ['empty', '']]) { \
           const s = document.createElement('script'); s.id = id; s.src = src; document.head.appendChild(s); } \
           log.push('inserted');</script>",
    );
    idle(&mut p);
    let got = log(&mut p);
    assert!(got.starts_with("inserted | "), "{got}");
    for (a, b) in [("fast", "load fast"), ("load fast", "slow"), ("slow", "load slow"), ("load slow", "win load")] {
        let (i, j) = (got.find(a).unwrap(), got.find(b).unwrap());
        assert!(i < j, "{a} раньше {b}: {got}");
    }
    assert!(got.contains("error missing") && got.contains("error empty"), "{got}");
}

/// Внешний скрипт, перенесённый до ответа в другой документ, не исполняется и событий не
/// получает — и `load`, и `error`; возвращённый до ответа — исполняется; `load` окна не ждёт
/// вечно.
#[test]
fn moved_to_other_document_before_execution() {
    let mut p = page(
        &[("a.js", "log.push('a')", 300), ("back.js", "log.push('back')", 300)],
        "<script>const other = document.implementation.createHTMLDocument(''); \
         for (const [id, src] of [['a', 'a.js'], ['missing', 'missing.js'], ['back', 'back.js']]) { \
           const s = document.createElement('script'); s.id = id; s.src = src; \
           s.onload = () => log.push('onload ' + id); s.onerror = () => log.push('onerror ' + id); \
           document.head.appendChild(s); other.body.appendChild(s); \
           if (id === 'back') document.head.appendChild(s); }</script>",
    );
    idle(&mut p);
    assert_eq!(log(&mut p), "back | load back | onload back | win load");
}

/// XHTML-документ (разбор XML): вставленный скриптом inline тоже исполняется.
#[test]
fn xhtml_document() {
    let page = "<html xmlns=\"http://www.w3.org/1999/xhtml\"><body><script>globalThis.log = [];</script></body></html>";
    let url = Url::parse(DOC).unwrap().join("x.xhtml").unwrap();
    let loader = MemLoader { routes: HashMap::from([(url.to_string(), (page, 0))]) };
    let opts = LoadOptions { virtual_time: true, loader: Some(std::sync::Arc::new(loader)), ..LoadOptions::DEFAULT };
    let mut p = Page::load_url(url, opts).expect("загрузка");
    idle(&mut p);
    p.evaluate(
        "{ const s = document.createElementNS('http://www.w3.org/1999/xhtml', 'script'); \
           s.appendChild(document.createTextNode(\"log.push('x')\")); document.body.appendChild(s); }",
    )
    .unwrap();
    assert_eq!(log(&mut p), "x");
}

/// Снят «force async» (запись и удаление атрибута `async`;
/// см. также `script_async`): очередь «по порядку» (Blink `ScriptRunner`,
/// `kInOrder`) — медленный первый держит готовый второй, ошибка загрузки — `error` в свой
/// черёд; `async` рядом исполняется по готовности; `load` окна — после всех.
#[test]
fn in_order_queue() {
    let mut p = page(
        &[
            ("one.js", "log.push('one')", 300),
            ("two.js", "log.push('two')", 0),
            ("four.js", "log.push('four')", 100),
            ("free.js", "log.push('free')", 0),
        ],
        "<script>for (const [id, src, order] of [['one', 'one.js', 1], ['two', 'two.js', 1], ['three', 'missing.js', 1], \
           ['free', 'free.js', 0], ['four', 'four.js', 1]]) { \
           const s = document.createElement('script'); s.id = id; s.src = src; if (order) { s.setAttribute('async', ''); s.removeAttribute('async'); } \
           document.head.appendChild(s); } \
           log.push('inserted');</script>",
    );
    idle(&mut p);
    assert_eq!(
        log(&mut p),
        "inserted | free | load free | one | load one | two | load two | error three | four | load four | win load"
    );
}

/// Готовый к моменту постановки (вставлен после загрузки окна) — исполняется задачей, не
/// синхронно; после `load` окна `load` не повторяется.
#[test]
fn in_order_after_window_load() {
    let mut p = page(&[("a.js", "log.push('a')", 0), ("b.js", "log.push('b')", 50)], "");
    idle(&mut p);
    p.evaluate(
        "for (const n of ['b', 'a']) { const s = document.createElement('script'); s.id = n; s.src = n + '.js'; \
           s.setAttribute('async', ''); s.removeAttribute('async'); document.body.appendChild(s); } log.push('sync');",
    )
    .unwrap();
    idle(&mut p);
    assert_eq!(log(&mut p), "win load | sync | b | load b | a | load a");
}

/// Члены `HTMLScriptElement`, которые Blink переопределяет у скрипта (`text`,
/// `textContent`, `innerText`), — реальные: запись задаёт текст, вставка его исполняет;
/// `text` — «child text content» (без текста потомков-элементов), `null` — пустая строка.
#[test]
fn script_text_members() {
    let mut p = page(&[], "");
    p.evaluate(
        "{ const a = document.createElement('script'); a.textContent = \"log.push('tc')\"; \
           document.body.append(a); \
           const b = document.createElement('script'); b.text = \"log.push('text')\"; \
           log.push(b.textContent === b.text); document.body.append(b); \
           const c = document.createElement('script'); c.innerText = \"log.push('it')\"; \
           log.push(c.childNodes.length); document.body.append(c); \
           const d = document.createElement('script'); d.append('x', document.createElement('i'), 'y'); \
           d.lastChild.previousSibling.textContent = 'z'; \
           log.push(d.text + ' ' + d.textContent + ' ' + d.innerText.length); \
           d.textContent = null; log.push(JSON.stringify(d.textContent)); \
           d.innerText = null; log.push(JSON.stringify(d.text)); }",
    )
    .unwrap();
    assert_eq!(log(&mut p), "win load | tc | true | text | 1 | it | xy xzy 3 | \"\" | \"\"");
}

/// `async` (Blink `IsAsync`/`setAsync`): созданный скриптом — `true` («force async»),
/// разобранный — `false`; запись снимает «force async» и без изменения атрибута, атрибут
/// снимает его тоже.
#[test]
fn script_async() {
    let mut p = page(&[], "");
    p.evaluate(
        "{ const r = []; const a = document.createElement('script'); r.push(a.async); \
           a.async = false; r.push(a.async, a.hasAttribute('async')); a.async = true; \
           r.push(a.async, a.getAttribute('async')); a.async = false; r.push(a.async); \
           const b = document.createElement('script'); b.setAttribute('async', 'x'); \
           b.removeAttribute('async'); r.push(b.async, document.scripts[0].async); \
           log.push(r.join()); }",
    )
    .unwrap();
    assert_eq!(log(&mut p), "win load | true,false,false,true,,false,false,false");
}
