//! Объекты окна без навигации между документами и без раскладки: панели
//! (`BarProp`), `history` (история сеанса одного документа), `performance` (HR Time,
//! User Timing), `crypto`, `visualViewport`. Поведение — по HTML и спецификациям;
//! тексты ошибок и порядок событий сверены с Chrome 157 (`./x chrome`).
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use untra_page::{LoadOptions, Page, RunLimits, Url};
use untra_profile::Profile;

fn profile() -> Profile {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    untra_profile::load(text).expect("пример профиля")
}

fn load_html(html: &str, url: &str, profile: Option<Profile>) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(url).expect("URL теста")),
        profile: profile.map(Arc::new),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(html.as_bytes(), opts).expect("загрузка")
}

/// Страница с профилем после событий загрузки.
fn load(url: &str) -> Page {
    let mut p = load_html("<!DOCTYPE html>", url, Some(profile()));
    idle(&mut p);
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits {
        max_tasks: 1000,
        max_time: Duration::from_secs(5),
    });
}

/// Исход выражения: `String(v)` или `Имя: сообщение`.
fn out(p: &mut Page, expr: &str) -> String {
    ev(p, &format!("(() => {{ try {{ return String({expr}); }} catch (e) {{ return e.name + ': ' + e.message; }} }})()"))
}

#[test]
fn bar_props() {
    let mut p = load("https://a.test/");
    assert_eq!(
        ev(
            &mut p,
            "const bars = ['locationbar', 'menubar', 'personalbar', 'scrollbars', 'statusbar', 'toolbar'];
             [bars.map(b => window[b].visible).join(),
              bars.every(b => window[b] === window[b] && window[b] instanceof BarProp),
              new Set(bars.map(b => window[b])).size,
              Object.keys(toolbar).length].join('|')"
        ),
        "true,true,true,true,true,true|true|6|0"
    );
    // `[Replaceable]`: присваивание — собственное свойство данных окна.
    assert_eq!(ev(&mut p, "toolbar = 5; [toolbar, Object.getOwnPropertyDescriptor(window, 'toolbar').value].join()"), "5,5");
    assert_eq!(
        out(&mut p, "Object.getOwnPropertyDescriptor(BarProp.prototype, 'visible').get.call({})"),
        "TypeError: Illegal invocation"
    );
}

#[test]
fn fresh_history() {
    let mut p = load("https://a.test/p");
    assert_eq!(
        ev(&mut p, "[history.length, history.state, history.scrollRestoration, history === window.history].join()"),
        "1,,auto,true"
    );
    assert_eq!(ev(&mut p, "history.state === null"), "true");
    // Неверное значение перечисления — молча игнорируется.
    assert_eq!(
        ev(&mut p, "history.scrollRestoration = 'manual'; const a = history.scrollRestoration; history.scrollRestoration = 'bogus'; a + ',' + history.scrollRestoration"),
        "manual,manual"
    );
}

#[test]
fn push_and_replace_state() {
    let mut p = load("https://a.test/dir/p?x=1");
    assert_eq!(
        ev(
            &mut p,
            "globalThis.o = {a: [1], d: new Date(3)}; history.pushState(o, 'title', 'q?y=2');
             [history.length, location.href, document.URL, history.state !== o, history.state === history.state,
              JSON.stringify(history.state), history.state.d.getTime()].join('|')"
        ),
        "2|https://a.test/dir/q?y=2|https://a.test/dir/q?y=2|true|true|{\"a\":[1],\"d\":\"1970-01-01T00:00:00.003Z\"}|3"
    );
    // `replaceState` — та же длина; без URL — URL прежний; `null` — состояние `null`.
    assert_eq!(
        ev(&mut p, "history.replaceState(null, ''); [history.length, location.pathname + location.search, history.state].join('|')"),
        "2|/dir/q?y=2|"
    );
    // Пустой URL — тот же документ; фрагмент — запись без `hashchange`.
    assert_eq!(
        ev(&mut p, "history.pushState(1, '', ''); history.pushState(2, '', '#f'); [history.length, location.hash, history.state].join()"),
        "4,#f,2"
    );
    // Состояние сохраняет `scrollRestoration` активной записи.
    assert_eq!(
        ev(&mut p, "history.scrollRestoration = 'manual'; history.pushState(3, ''); history.scrollRestoration"),
        "manual"
    );
}

#[test]
fn push_state_errors() {
    let mut p = load("https://a.test/");
    let cases = [
        (
            "history.pushState(null, '', 'https://b.test/')",
            "SecurityError: Failed to execute 'pushState' on 'History': A history state object with URL 'https://b.test/' cannot be created in a document with origin 'https://a.test' and URL 'https://a.test/'.",
        ),
        (
            "history.replaceState(null, '', 'http://a.test/')",
            "SecurityError: Failed to execute 'replaceState' on 'History': A history state object with URL 'http://a.test/' cannot be created in a document with origin 'https://a.test' and URL 'https://a.test/'.",
        ),
        (
            "history.pushState(function f(){}, '')",
            "DataCloneError: Failed to execute 'pushState' on 'History': function f(){} could not be cloned.",
        ),
        (
            "history.pushState(document, '')",
            "DataCloneError: Failed to execute 'pushState' on 'History': HTMLDocument object could not be cloned.",
        ),
        (
            "history.pushState(Symbol('x'), '')",
            "DataCloneError: Failed to execute 'pushState' on 'History': Symbol(x) could not be cloned.",
        ),
        ("history.pushState({get a() { throw new RangeError('boo'); }}, '')", "RangeError: boo"),
        (
            "history.pushState(1)",
            "TypeError: Failed to execute 'pushState' on 'History': 2 arguments required, but only 1 present.",
        ),
    ];
    for (expr, want) in cases {
        assert_eq!(out(&mut p, expr), want, "{expr}");
    }
    // Ошибки записей не добавили.
    assert_eq!(ev(&mut p, "[history.length, location.href, history.state].join()"), "1,https://a.test/,");
}

/// Переход по записям — задачей: `popstate` сразу при переходе, `hashchange` —
/// следующей задачей; порядок как в Chrome 157.
#[test]
fn traversal_order() {
    let mut p = load_html(
        "<script>
           globalThis.r = [];
           addEventListener('popstate', e => r.push('pop:' + JSON.stringify(e.state) + ':' + (e.state === history.state) + ':' + location.hash + ':' + e.isTrusted + e.bubbles + e.cancelable + (e instanceof PopStateEvent)));
           addEventListener('hashchange', e => r.push('hc:' + e.oldURL.slice(15) + '>' + e.newURL.slice(15)));
         </script>",
        "https://a.test/",
        None,
    );
    idle(&mut p);
    ev(
        &mut p,
        "history.pushState({n: 1}, '', '#a'); history.pushState({n: 2}, '', '#b');
         r.push('len' + history.length); history.back(); r.push('sync:' + location.hash);
         Promise.resolve().then(() => r.push('micro')); 0",
    );
    idle(&mut p);
    ev(&mut p, "r.push('t1:' + location.hash + ':' + JSON.stringify(history.state)); location.hash = 'c'; r.push('len' + history.length + ':' + history.state); 0");
    idle(&mut p);
    ev(&mut p, "history.go(-1); 0");
    idle(&mut p);
    ev(&mut p, "r.push('t3:' + location.hash + ':' + JSON.stringify(history.state)); history.go(5); 0");
    idle(&mut p);
    ev(&mut p, "r.push('t4:' + location.hash + ':len' + history.length); history.forward(); 0");
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "r.push('t5:' + location.hash); r.join(' ')"),
        "len3 sync:#b micro pop:{\"n\":1}:true:#a:truefalsefalsetrue hc:#b>#a t1:#a:{\"n\":1} \
pop:null:true:#c:truefalsefalsetrue len3:null hc:#a>#c pop:{\"n\":1}:true:#a:truefalsefalsetrue hc:#c>#a \
t3:#a:{\"n\":1} t4:#a:len3 pop:null:true:#c:truefalsefalsetrue hc:#a>#c t5:#c"
    );
    // Тот же URL при переходе — `popstate` без `hashchange`.
    ev(&mut p, "r.length = 0; history.pushState('x', ''); history.back(); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "r.join(' ')"), "pop:null:true:#c:truefalsefalsetrue");
}

#[test]
fn fragment_navigation_and_history() {
    let mut p = load("https://a.test/p");
    // `hash = ''` без фрагмента — ничего, записи нет.
    assert_eq!(ev(&mut p, "location.hash = ''; [history.length, location.href].join()"), "1,https://a.test/p");
    assert_eq!(ev(&mut p, "location.hash = 'x'; [history.length, location.hash].join()"), "2,#x");
    // Тот же фрагмент — ничего; тот же URL через `href` — замена.
    assert_eq!(ev(&mut p, "location.hash = 'x'; location.href = location.href; history.length"), "2");
    // `replace` — замена активной записи.
    assert_eq!(ev(&mut p, "location.replace('#y'); [history.length, location.hash].join()"), "2,#y");
    assert_eq!(ev(&mut p, "location.assign('#z'); [history.length, location.hash].join()"), "3,#z");
    // Состояние фрагментной записи — `null`, прежнее не переносится.
    assert_eq!(ev(&mut p, "history.pushState({s: 1}, ''); location.hash = 'w'; [history.length, history.state].join()"), "5,");
}

/// До `load` навигация к фрагменту заменяет запись (HTML «Location-object
/// navigate»: документ ещё не загружен полностью).
#[test]
fn fragment_navigation_before_load_replaces() {
    let mut p = load_html(
        "<script>location.hash = 'early'; globalThis.len = history.length;</script>",
        "https://a.test/",
        None,
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "[len, history.length, location.hash].join()"), "1,1,#early");
    assert_eq!(ev(&mut p, "location.hash = 'late'; history.length"), "2");
}

#[test]
fn popstate_event_constructor() {
    let mut p = load("https://a.test/");
    assert_eq!(
        ev(
            &mut p,
            "const o = {}; const a = new PopStateEvent('popstate'); const b = new PopStateEvent('x', {state: o, bubbles: true, hasUAVisualTransition: true});
             [a.state, b.state === o, b.bubbles, a.hasUAVisualTransition, b.hasUAVisualTransition, b.isTrusted, a instanceof Event].join()"
        ),
        ",true,true,false,true,false,true"
    );
}

#[test]
fn performance_time() {
    let mut p = load("https://a.test/");
    let host_now = SystemTime::now().duration_since(UNIX_EPOCH).expect("часы").as_secs_f64() * 1000.0;
    let origin: f64 = ev(&mut p, "performance.timeOrigin").parse().expect("число");
    assert!((origin - host_now).abs() < 60_000.0, "timeOrigin {origin} и часы хоста {host_now}");
    // Шаг 100 мкс; тот же объект; `toJSON`.
    assert_eq!(
        ev(
            &mut p,
            "[performance === window.performance, Number.isInteger(Math.round(performance.timeOrigin * 10)),
              JSON.stringify(Object.keys(performance.toJSON())), performance.toJSON().timeOrigin === performance.timeOrigin,
              performance instanceof EventTarget].join()"
        ),
        "true,true,[\"timeOrigin\",\"timing\",\"navigation\"],true,true"
    );
    // Виртуальные часы: время — от создания окна; `Event.timeStamp` — тот же источник.
    assert_eq!(ev(&mut p, "performance.now()"), "0");
    ev(
        &mut p,
        "globalThis.seen = []; setTimeout(() => { seen.push(performance.now(), new Event('x').timeStamp); setTimeout(() => seen.push(performance.now()), 2.5); }, 1000); 0",
    );
    idle(&mut p);
    // Срок таймера — `long` (2.5 → 2).
    assert_eq!(ev(&mut p, "seen.join()"), "1000,1000,1002");
    assert_eq!(
        ev(&mut p, "let ok = true, last = performance.now(); for (let i = 0; i < 1000; i++) { const t = performance.now(); ok = ok && t >= last; last = t; } ok"),
        "true"
    );
}

#[test]
fn performance_events() {
    let mut p = load("https://a.test/");
    assert_eq!(
        ev(
            &mut p,
            "const r = []; performance.addEventListener('x', e => r.push(e.target === performance, e.currentTarget === performance, e.composedPath().length));
             performance.onx = 1; performance.onresourcetimingbufferfull = () => r.push('h');
             performance.dispatchEvent(new Event('x')); performance.dispatchEvent(new Event('resourcetimingbufferfull'));
             [r.join(), typeof performance.onresourcetimingbufferfull].join('|')"
        ),
        "true,true,1,h|function"
    );
}

#[test]
fn user_timing() {
    let mut p = load("https://a.test/");
    ev(&mut p, "setTimeout(() => {}, 10); 0");
    idle(&mut p);
    let cases = [
        (
            "(() => { const m = performance.mark('a', {startTime: 5, detail: {x: 1}}); return [m instanceof PerformanceMark, m.entryType, m.startTime, m.duration, m.detail.x, m.detail === m.detail, JSON.stringify(m.toJSON())].join('|'); })()",
            "true|mark|5|0|1|true|{\"name\":\"a\",\"entryType\":\"mark\",\"startTime\":5,\"duration\":0}",
        ),
        ("performance.mark('b').startTime", "10"),
        ("performance.mark('b2', {detail: null}).detail", "null"),
        ("JSON.stringify(performance.measure('m1', 'a').toJSON())", "{\"name\":\"m1\",\"entryType\":\"measure\",\"startTime\":5,\"duration\":5}"),
        ("[performance.measure('m7', {start: 1, duration: 2}).startTime, performance.getEntriesByName('m7')[0].duration].join()", "1,2"),
        ("JSON.stringify(performance.measure('m8', {duration: 2, end: 10}).toJSON())", "{\"name\":\"m8\",\"entryType\":\"measure\",\"startTime\":8,\"duration\":2}"),
        ("performance.measure('m10', {start: 'a', end: 'navigationStart'}).duration", "-5"),
        ("performance.measure('m11', undefined, 'a').startTime", "0"),
        ("performance.measure('m12').duration", "10"),
        ("performance.measure('m13', {detail: 7, start: 'b'}).detail", "7"),
        (
            "performance.mark('navigationStart')",
            "SyntaxError: Failed to execute 'mark' on 'Performance': 'navigationStart' is part of the PerformanceTiming interface, and cannot be used as a mark name.",
        ),
        ("performance.mark('n', {startTime: -1})", "TypeError: Failed to execute 'mark' on 'Performance': 'n' cannot have a negative start time."),
        ("performance.measure('m2', 'nope')", "SyntaxError: Failed to execute 'measure' on 'Performance': The mark 'nope' does not exist."),
        (
            "performance.measure('m3', {start: 1}, 'a')",
            "TypeError: Failed to execute 'measure' on 'Performance': If a non-empty PerformanceMeasureOptions object was passed, |end_mark| must not be passed.",
        ),
        (
            "performance.measure('m4', {detail: 1})",
            "TypeError: Failed to execute 'measure' on 'Performance': If a non-empty PerformanceMeasureOptions object was passed, at least one of its 'start' or 'end' properties must be present.",
        ),
        (
            "performance.measure('m5', {start: 1, end: 3, duration: 1})",
            "TypeError: Failed to execute 'measure' on 'Performance': If a non-empty PerformanceMeasureOptions object was passed, it must not have all of its 'start', 'duration', and 'end' properties defined",
        ),
        ("performance.measure('m6', {start: -1})", "TypeError: Failed to execute 'measure' on 'Performance': 'm6' cannot have a negative time stamp."),
        ("performance.mark('q', {detail: function(){}})", "DataCloneError: Failed to execute 'mark' on 'Performance': function(){} could not be cloned."),
        (
            "new PerformanceMark('navigationStart')",
            "SyntaxError: Failed to construct 'PerformanceMark': 'navigationStart' is part of the PerformanceTiming interface, and cannot be used as a mark name.",
        ),
        ("[new PerformanceMark('x').startTime, performance.getEntriesByName('x').length].join()", "10,0"),
        ("JSON.stringify(performance.getEntriesByType('mark').map(e => e.name + '@' + e.startTime))", "[\"a@5\",\"b@10\",\"b2@10\"]"),
        ("performance.getEntries().map(e => e.name).join()", "https://a.test/,visible,m11,m12,m7,a,m1,m10,m8,b,b2,m13"),
        ("[performance.getEntriesByName('a', 'measure').length, performance.getEntriesByName('a').length, performance.getEntries() !== performance.getEntries()].join()", "0,1,true"),
        ("(performance.clearMarks('a'), performance.getEntriesByType('mark').length)", "2"),
        ("(performance.clearMeasures('m1'), performance.getEntriesByType('measure').length)", "6"),
        ("(performance.clearMarks(), performance.clearMeasures(), performance.getEntries().map(e => e.entryType).join())", "navigation,visibility-state"),
    ];
    for (expr, want) in cases {
        assert_eq!(out(&mut p, expr), want, "{expr}");
    }
}

#[test]
fn crypto_random() {
    let mut p = load("https://a.test/");
    let cases = [
        ("(() => { const a = new Uint8Array(64); return crypto.getRandomValues(a) === a && a.some(x => x !== 0); })()", "true"),
        ("(() => { const a = new BigUint64Array(4); crypto.getRandomValues(a); return a.some(x => x !== 0n); })()", "true"),
        ("crypto.getRandomValues(new Uint32Array(16384)).length", "16384"),
        ("crypto.getRandomValues(new Uint8Array(0)).length", "0"),
        // Срез: байты вне представления не тронуты.
        ("(() => { const b = new Uint8Array(8); crypto.getRandomValues(new Uint8Array(b.buffer, 2, 4)); return [b[0], b[1], b[6], b[7]].join(); })()", "0,0,0,0"),
        (
            "crypto.getRandomValues(new Float64Array(1))",
            "TypeMismatchError: Failed to execute 'getRandomValues' on 'Crypto': The provided ArrayBufferView is of type 'Float64', which is not an integer array type.",
        ),
        (
            "crypto.getRandomValues(new DataView(new ArrayBuffer(1)))",
            "TypeMismatchError: Failed to execute 'getRandomValues' on 'Crypto': The provided ArrayBufferView is of type 'DataView', which is not an integer array type.",
        ),
        (
            "crypto.getRandomValues(new Uint8Array(65537))",
            "QuotaExceededError: Failed to execute 'getRandomValues' on 'Crypto': The ArrayBufferView's byte length (65537) exceeds the number of bytes of entropy available via this API (65536).",
        ),
        (
            "crypto.getRandomValues(new ArrayBuffer(4))",
            "TypeError: Failed to execute 'getRandomValues' on 'Crypto': parameter 1 is not of type 'ArrayBufferView'.",
        ),
        (
            "crypto.getRandomValues(new Uint8Array(new WebAssembly.Memory({initial: 1, maximum: 1, shared: true}).buffer, 0, 4))",
            "TypeError: Failed to execute 'getRandomValues' on 'Crypto': The provided ArrayBufferView value must not be shared.",
        ),
        (
            "crypto.getRandomValues(new Uint8Array(new ArrayBuffer(4, {maxByteLength: 8})))",
            "TypeError: Failed to execute 'getRandomValues' on 'Crypto': The provided ArrayBufferView value must not be resizable.",
        ),
        ("crypto.getRandomValues()", "TypeError: Failed to execute 'getRandomValues' on 'Crypto': 1 argument required, but only 0 present."),
        // Отсоединённый — длина 0, без ошибки.
        ("(() => { const b = new ArrayBuffer(8); const a = new Uint8Array(b); b.transfer(); return crypto.getRandomValues(a).length; })()", "0"),
        ("crypto === window.crypto", "true"),
    ];
    for (expr, want) in cases {
        assert_eq!(out(&mut p, expr), want, "{expr}");
    }
    assert_eq!(
        ev(
            &mut p,
            "const ids = Array.from({length: 50}, () => crypto.randomUUID());
             [ids.every(u => /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(u)), new Set(ids).size].join()"
        ),
        "true,50"
    );
    // `randomUUID` — `[SecureContext]`: в небезопасном контексте его нет.
    drop(p);
    let mut p = load("http://a.test/");
    assert_eq!(ev(&mut p, "[typeof crypto.getRandomValues, 'randomUUID' in crypto].join()"), "function,false");
}

#[test]
fn visual_viewport() {
    let prof = profile();
    let (w, h) = (prof.screen.window.inner_width, prof.screen.window.inner_height);
    let mut p = load("https://a.test/");
    assert_eq!(
        ev(
            &mut p,
            "const v = visualViewport; [v.width, v.height, v.offsetLeft, v.offsetTop, v.pageLeft, v.pageTop, v.scale,
              v === visualViewport, v.onresize, v instanceof EventTarget, v.width === innerWidth].join()"
        ),
        format!("{w},{h},0,0,0,0,1,true,,true,true")
    );
    assert_eq!(
        ev(&mut p, "const r = []; visualViewport.onresize = () => r.push('h'); visualViewport.addEventListener('resize', e => r.push(e.target === visualViewport)); visualViewport.dispatchEvent(new Event('resize')); r.join()"),
        "h,true"
    );
    // Без профиля размеры — заглушки (`undefined`), остальное — состояние.
    drop(p);
    let mut p = load_html("<!DOCTYPE html>", "https://a.test/", None);
    assert_eq!(ev(&mut p, "[visualViewport.width, visualViewport.scale].join()"), ",1");
}

/// Предел истории (Chrome 157: 50 записей; старейшие отбрасываются) и обход у
/// границы; два `back()` подряд — `popstate, hashchange, popstate, hashchange`
/// (очередь обходов HTML; сверено `./x chrome`).
#[test]
fn history_limit_and_traversal_queue() {
    let mut p = load("https://a.test/");
    assert_eq!(
        ev(&mut p, "for (let i = 0; i < 60; i++) history.pushState(i, '', '#p' + i); [history.length, history.state].join()"),
        "50,59"
    );
    ev(&mut p, "history.go(-49); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "[history.state, location.hash].join()"), "10,#p10");
    ev(&mut p, "history.back(); history.go(-50); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "[history.state, history.length].join()"), "10,50");
    ev(&mut p, "history.go(49); 0");
    idle(&mut p);
    assert_eq!(ev(&mut p, "history.pushState('n', ''); [history.length, history.state].join()"), "50,n");
    ev(
        &mut p,
        "globalThis.log = []; onpopstate = () => log.push('pop' + location.hash);
         onhashchange = () => log.push('hc' + location.hash);
         history.back(); history.back(); 0",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "pop#p59,pop#p58,hc#p58");
    ev(
        &mut p,
        "log.length = 0; history.pushState(1, '', '#x'); history.pushState(2, '', '#y'); history.pushState(3, '', '#z');
         history.back(); history.back(); 0",
    );
    idle(&mut p);
    assert_eq!(ev(&mut p, "log.join()"), "pop#y,hc#y,pop#x,hc#x");
}

/// HTML «completely loaded» — после рассылки `load`: навигация к фрагменту в
/// слушателе `load` заменяет запись, позже — добавляет (Chrome 157).
#[test]
fn fragment_navigation_in_load_replaces() {
    let mut p = load_html(
        "<!DOCTYPE html><script>addEventListener('load', () => { const l = history.length; location.hash = 'x';
           globalThis.inLoad = history.length - l; });</script>",
        "https://a.test/",
        Some(profile()),
    );
    idle(&mut p);
    assert_eq!(
        ev(&mut p, "const l = history.length; location.hash = 'y'; [inLoad, history.length - l].join()"),
        "0,1"
    );
}

/// `crypto.subtle` — один объект `SubtleCrypto` на `Crypto` (Chrome 157);
/// в небезопасном контексте атрибута нет (`[SecureContext]`).
#[test]
fn crypto_subtle() {
    let mut p = load("https://a.test/");
    assert_eq!(
        ev(
            &mut p,
            "[crypto.subtle === crypto.subtle, crypto.subtle.constructor.name, Object.prototype.toString.call(crypto.subtle),
              crypto.subtle instanceof SubtleCrypto, typeof crypto.subtle.digest].join()"
        ),
        "true,SubtleCrypto,[object SubtleCrypto],true,function"
    );
    drop(p);
    let mut p = load("http://a.test/");
    assert_eq!(ev(&mut p, "String(crypto.subtle)"), "undefined");
}
