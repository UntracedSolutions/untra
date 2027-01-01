//! Пользовательские элементы (HTML §4.13, ADR 100) и самостоятельные цели событий:
//! `new EventTarget()` и пустые экземпляры наследников `EventTarget` (`window.navigation`).

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits};

fn load(html: &str) -> Page {
    let opts = LoadOptions { virtual_time: true, ..LoadOptions::DEFAULT };
    crate::testfonts::setup();
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// DOM §2.7: `new EventTarget()` — цель со слушателями; Blink `EventTarget::Create`.
#[test]
fn event_target_constructor() {
    let mut p = load("<!DOCTYPE html>");
    let src = "(() => { const t = new EventTarget(); const r = [];
        t.addEventListener('x', e => r.push(e.type + ':' + (e.target === t) + ':' + (e.currentTarget === t)));
        const ok = t.dispatchEvent(new Event('x'));
        const f = () => r.push('f'); t.addEventListener('y', f); t.removeEventListener('y', f);
        t.dispatchEvent(new Event('y'));
        return r.join(' ') + ' ' + ok + ' ' + Object.prototype.toString.call(t); })()";
    assert_eq!(ev(&mut p, src), "x:true:true true [object EventTarget]");
}

/// Пустой экземпляр наследника `EventTarget` (`window.navigation`) — цель событий,
/// а не `Illegal invocation` (Angular `registerNavigationListeners`).
#[test]
fn navigation_is_event_target() {
    let mut p = load("<!DOCTYPE html>");
    let src = "(() => { const n = window.navigation; const r = [];
        n.addEventListener('currententrychange', e => r.push(e.type));
        n.dispatchEvent(new Event('currententrychange'));
        n.removeEventListener('currententrychange', () => {});
        return r.join(' ') + ' ' + (n instanceof EventTarget) + ' ' + Object.prototype.toString.call(n); })()";
    assert_eq!(ev(&mut p, src), "currententrychange true [object Navigation]");
}

/// Определение до разбора: элемент создаётся синхронно, `connectedCallback` наполняет
/// его (образец mdBook `toc.js`).
#[test]
fn define_before_parse() {
    let html = "<!DOCTYPE html><script>
        globalThis.log = [];
        class Box extends HTMLElement {
            constructor() { super(); log.push('ctor:' + this.isConnected); }
            connectedCallback() { log.push('conn'); this.innerHTML = '<ol><li>a</li><li>b</li></ol>'; }
        }
        customElements.define('x-box', Box);
        </script><x-box id=b></x-box>";
    let mut p = load(html);
    assert_eq!(ev(&mut p, "log.join(' ')"), "ctor:false conn");
    assert_eq!(ev(&mut p, "document.querySelectorAll('#b li').length"), "2");
    assert_eq!(ev(&mut p, "customElements.get('x-box').name"), "Box");
    assert_eq!(ev(&mut p, "document.getElementById('b') instanceof customElements.get('x-box')"), "true");
    assert_eq!(ev(&mut p, "document.querySelectorAll(':defined#b').length"), "1");
}

/// Определение после разбора: апгрейд кандидатов в порядке дерева, `whenDefined`,
/// `attributeChangedCallback` по `observedAttributes`.
#[test]
fn upgrade_and_reactions() {
    let html = "<!DOCTYPE html><x-a id=one k=1></x-a><x-a id=two></x-a>";
    let mut p = load(html);
    assert_eq!(ev(&mut p, "document.querySelectorAll(':not(:defined)').length"), "2");
    let src = "globalThis.log = [];
        customElements.whenDefined('x-a').then(c => log.push('defined:' + c.name));
        class A extends HTMLElement {
            static get observedAttributes() { return ['k']; }
            constructor() { super(); log.push('ctor:' + this.id); }
            attributeChangedCallback(n, o, v) { log.push('attr:' + this.id + ':' + n + ':' + o + ':' + v); }
            connectedCallback() { log.push('conn:' + this.id); }
            disconnectedCallback() { log.push('disc:' + this.id); }
        }
        customElements.define('x-a', A);
        document.getElementById('one').setAttribute('k', '2');
        document.getElementById('two').remove();
        'ok'";
    assert_eq!(ev(&mut p, src), "ok");
    p.run_until_idle(RunLimits { max_tasks: 100, max_time: Duration::from_secs(1) });
    assert_eq!(
        ev(&mut p, "log.join(' ')"),
        "ctor:one attr:one:k:null:1 conn:one ctor:two conn:two attr:one:k:1:2 disc:two defined:A"
    );
}

/// `new X()` для определённого класса и ошибки `define` (тексты Blink).
#[test]
fn construct_and_errors() {
    let mut p = load("<!DOCTYPE html>");
    let src = "class B extends HTMLElement {}
        customElements.define('x-b', B);
        const b = new B();
        const r = [b.localName, b instanceof HTMLElement, b.isConnected];
        try { new HTMLElement(); } catch (e) { r.push(e.constructor.name + ':' + e.message); }
        try { customElements.define('x-b', class extends HTMLElement {}); } catch (e) { r.push(e.name); }
        try { customElements.define('nodash', class extends HTMLElement {}); } catch (e) { r.push(e.name); }
        r.join(' ')";
    assert_eq!(
        ev(&mut p, src),
        "x-b true false TypeError:Failed to construct 'HTMLElement': Illegal constructor NotSupportedError SyntaxError"
    );
}

/// `createElement(name, {is})`/`createElementNS` (Blink `CreateElementForBinding`) и
/// `HTMLUnknownElement` у элемента, чей конструктор не удался.
#[test]
fn is_option_and_failed_element() {
    let mut p = load("<!DOCTYPE html>");
    let src = "class A extends HTMLAnchorElement {}
        customElements.define('my-a', A, { extends: 'a' });
        const r = [];
        const e = document.createElement('a', { is: 'my-a' });
        r.push(e.constructor === A, e.getAttribute('is'));
        r.push(document.createElementNS('http://www.w3.org/1999/xhtml', 'a', { is: 'my-a' }) instanceof A);
        r.push(document.createElement('a', 'my-a') instanceof A);
        const u = document.createElement('a', { is: 'later-a' });
        class L extends HTMLAnchorElement {}
        customElements.define('later-a', L, { extends: 'a' });
        document.body.append(u);
        r.push(u instanceof L);
        window.onerror = () => true;
        customElements.define('bad-el', class extends HTMLElement { constructor() { return {}; } });
        const f = document.createElement('bad-el');
        r.push(f instanceof HTMLUnknownElement, f.localName);
        r.join(' ')";
    assert_eq!(ev(&mut p, src), "true  true false true true bad-el");
}

/// Значение `is` у элемента не-HTML пространства имён (Blink
/// `CreateUncustomizedOrUndefinedElementTemplate`) и в HTML-сериализации без атрибута
/// `is` (Blink `MarkupAccumulator`, первым атрибутом).
#[test]
fn is_value_serialization() {
    let mut p = load("<!DOCTYPE html>");
    let src = "const d = document.createElement('div');
        const a = document.createElement('a', { is: 'my-a' });
        a.setAttribute('href', '#');
        const b = document.createElement('b', { is: 'my-b' });
        b.setAttribute('is', 'other');
        const g = document.createElementNS('http://www.w3.org/2000/svg', 'g', { is: 'my-g' });
        d.append(a, b, g);
        [d.innerHTML, a.matches(':defined'), g.matches(':defined'), g.getAttribute('is')].join(' ')";
    assert_eq!(
        ev(&mut p, src),
        "<a is=\"my-a\" href=\"#\"></a><b is=\"other\"></b><g is=\"my-g\"></g> false true "
    );
}

/// `[CEReactions]` у именованных и индексных сеттеров и удалителей: реакции исполняются
/// до возврата из члена, а не из резервной очереди. Ответы — Chrome for Testing 157.
#[test]
fn reactions_of_collection_setters() {
    let mut p = load("<!DOCTYPE html><body>");
    let src = "let log = []; const out = [];
        customElements.define('x-o', class extends HTMLElement {
            static get observedAttributes() { return ['style', 'data-a']; }
            attributeChangedCallback(n, o, v) { log.push([n, o, v]); }
            connectedCallback() { log.push('connected'); }
            disconnectedCallback() { log.push('disconnected'); }
        });
        const T = {
            'style.opacity': e => { e.style.opacity = '0.3'; },
            'style[margin-top]': e => { e.style['margin-top'] = '1px'; },
            'style.webkitTransform': e => { e.style.webkitTransform = 'none'; },
            'Reflect.set': e => { Reflect.set(e.style, 'opacity', '0.3'); },
            'Object.assign': e => { Object.assign(e.style, { opacity: '0.3' }); },
            'defineProperty': e => { Object.defineProperty(e.style, 'opacity',
                { value: '0.3', configurable: true, enumerable: true, writable: true }); },
            'dataset.a': e => { e.dataset.a = '1'; },
            'delete dataset.a': e => { e.setAttribute('data-a', '1'); log = []; delete e.dataset.a; },
        };
        for (const [k, f] of Object.entries(T)) {
            const e = document.createElement('x-o');
            log = []; f(e); out.push(k + ' ' + JSON.stringify(log));
        }
        const s = document.createElement('select'); document.body.append(s);
        const o = document.createElement('option'); o.append(document.createElement('x-o'));
        log = []; s.options[0] = o; out.push('options[0]=o ' + JSON.stringify(log));
        log = []; s.options[0] = null; out.push('options[0]=null ' + JSON.stringify(log));
        log = []; s[0] = o; out.push('select[0]=o ' + JSON.stringify(log));
        log = []; s[0] = null; out.push('select[0]=null ' + JSON.stringify(log));
        out.join('\\n')";
    assert_eq!(
        ev(&mut p, src),
        r#"style.opacity [["style",null,"opacity: 0.3;"]]
style[margin-top] [["style",null,"margin-top: 1px;"]]
style.webkitTransform [["style",null,"transform: none;"]]
Reflect.set [["style",null,"opacity: 0.3;"]]
Object.assign [["style",null,"opacity: 0.3;"]]
defineProperty [["style",null,"opacity: 0.3;"]]
dataset.a [["data-a",null,"1"]]
delete dataset.a [["data-a","1",null]]
options[0]=o ["connected"]
options[0]=null ["disconnected"]
select[0]=o ["connected"]
select[0]=null ["disconnected"]"#
    );
}

/// Два присваивания стиля подряд у элемента, который в `attributeChangedCallback` пишет
/// `this.style = v`: каждая реакция — внутри своего присваивания, круга до переполнения
/// стека нет. Ответ — Chrome for Testing 157.
#[test]
fn style_setter_reactions_do_not_recurse() {
    let mut p = load("<!DOCTYPE html><body><script>
        globalThis.ERR = []; globalThis.N = 0;
        addEventListener('error', e => { ERR.push(e.message); });
        customElements.define('x-i', class extends HTMLElement {
            static get observedAttributes() { return ['style']; }
            attributeChangedCallback(n, o, v) { N++; if (o !== v) this.style = v; }
        });
        const e1 = document.createElement('x-i');
        e1.style.transform = 'rotate(180deg)'; e1.style.opacity = '0.3';
        globalThis.SYNC = N;
        </script>");
    assert_eq!(
        ev(&mut p, "[SYNC, N, ERR.length, e1.getAttribute('style')].join('|')"),
        "4|4|0|transform: rotate(180deg); opacity: 0.3;"
    );
}

/// Три `<details is>` и реакция без своей области: `summary.click()` меняет `open`, а `click()`
/// не `[CEReactions]` — реакция встаёт в очередь области, которая открыта вокруг.
const DETAILS: &str = "
        globalThis.out = []; const L = s => out.push(s); let cb = () => {};
        customElements.define('x-d', class extends HTMLDetailsElement {
            static observedAttributes = ['open', 'k'];
            attributeChangedCallback(n) { L('>' + this.id); cb(this); L('<' + this.id); }
        }, { extends: 'details' });
        const mk = id => {
            const d = document.createElement('details', { is: 'x-d' });
            d.id = id; d.innerHTML = '<summary>s</summary>'; document.body.append(d); return d;
        };
        const a = mk('a'), b = mk('b'), c = mk('c'), hit = d => d.firstChild.click();
        const div = document.createElement('div'); document.body.append(div);";

/// Исключение страницы из `[CEReactions]` (Blink `CEReactionsScope`: `TryCatch` и `ReThrow`): реакции
/// исполняются до возврата, вызвавший получает исходное исключение, ошибка реакции — в `onerror`.
/// Ответы — Chrome for Testing 157.
#[test]
fn reactions_keep_page_exception() {
    let mut p = load("<!DOCTYPE html><body>");
    let src = "
        onerror = (m, u, l, col, e) => { L('onerror ' + m + ' ' + (e === last)); return true; };
        let last; const E = m => last = new Error(m);
        const bad = (e, ...ds) => ({ toString() { ds.forEach(hit); throw e; } });
        const sinks = {
            dataset: v => { div.dataset.x = v; }, style: v => { div.style.color = v; },
            reflect: v => { div.title = v; }, setter: v => { div.innerHTML = v; },
            method: v => div.setAttribute('q', v), variadic: v => div.append(v),
        };
        const run = (name, f) => {
            out.push('\\n' + name);
            try { f(); L('ok'); } catch (e) { L('caught ' + (e && e.message || e)); }
        };
        for (const [k, set] of Object.entries(sinks)) {
            cb = () => {};
            run(k + ' throw:', () => set(bad(E('E1'), a)));
            run(k + ' undefined:', () => set(bad(undefined, a)));
            cb = () => { try { throw 1; } catch { L('inner'); } };
            run(k + ' reaction catches:', () => set(bad(E('E1'), a)));
            cb = () => { throw E('R'); };
            run(k + ' reaction throws:', () => set({ toString() { hit(a); return 'v'; } }));
            run(k + ' both:', () => set(bad(Error('E1'), a, b)));
            cb = () => {};
            run(k + ' nested:', () => set({ toString() {
                hit(a);
                try { div.dataset.y = bad(E('E2'), b); } catch (e) { L('mid ' + e.message); }
                hit(c); throw E('E3');
            } }));
            cb = d => { if (d === a) try { div.title = bad(E('E4'), b); } catch (e) { L('in reaction ' + e.message); } };
            run(k + ' scope in reaction:', () => set(bad(E('E5'), a)));
            cb = () => {};
            addEventListener('z', () => set(bad(E('E6'), a)), { once: true });
            run(k + ' uncaught:', () => dispatchEvent(new Event('z')));
        }
        out.join(' ')";
    let got = ev(&mut p, &format!("{DETAILS}{src}"));
    let cases = [
        "throw: >a <a caught E1",
        "undefined: >a <a caught undefined",
        "reaction catches: >a inner <a caught E1",
        "reaction throws: >a onerror Uncaught Error: R true ok",
        "both: >a onerror Uncaught Error: R true >b onerror Uncaught Error: R true caught E1",
        "nested: >b <b mid E2 >a <a >c <c caught E3",
        "scope in reaction: >a >b <b in reaction E4 <a caught E5",
        "uncaught: >a <a onerror Uncaught Error: E6 true ok",
    ];
    let want: Vec<String> = ["dataset", "style", "reflect", "setter", "method", "variadic"]
        .iter()
        .flat_map(|k| cases.iter().map(move |c| format!("{k} {c}")))
        .collect();
    let got: Vec<&str> = got.trim().lines().map(str::trim).collect();
    assert_eq!(got, want);
}

/// Реакция, поставленная во время исполнения реакций без своей области, встаёт в конец той же
/// очереди (Blink `PopInvokingReactions`: очередь снимается после исполнения), а не в очередь
/// внешней области и не в резервную. Ответы — Chrome for Testing 157.
#[test]
fn reactions_enqueued_by_reactions() {
    let mut p = load("<!DOCTYPE html><body>");
    let src = "
        onerror = m => { L('onerror ' + m); return true; };
        const e = mk('e'), q = (...ds) => ({ toString() { ds.forEach(hit); return 'v'; } });
        const once = f => { let d = 0; return el => { if (!d) { d = 1; f(el); } }; };
        out.length = 0; let n = 0;
        const run = (name, f, react) => { out.push('\\n' + name); cb = react; f(); L('after'); };
        const set = (...ds) => () => { div.title = q(...ds); };
        run('new:', set(a), once(() => hit(b)));
        run('behind:', set(a, c), once(() => hit(b)));
        run('self:', set(a, c), once(() => hit(a)));
        run('queued:', set(a, c), once(() => hit(c)));
        run('chain:', set(a, e), d => { if (d === a) hit(b); else if (d === b) hit(c); });
        run('throw:', set(a, c), once(() => { hit(b); throw Error('R'); }));
        run('own scope:', set(a, c), once(() => { hit(e); b.setAttribute('k', n++); L('in'); }));
        run('nested scope:', set(a, e), once(() => { c.setAttribute('k', q(b)); L('in'); }));
        run('outer scope:', () => { div.title = { toString() { hit(e); div.lang = q(a); L('in'); return 'z'; } }; }, once(() => hit(b)));
        run('backup:', () => { hit(a); hit(c); }, once(() => hit(b)));
        'ok'";
    assert_eq!(ev(&mut p, &format!("{DETAILS}{src}")), "ok");
    p.run_until_idle(RunLimits { max_tasks: 100, max_time: Duration::from_secs(1) });
    let got = ev(&mut p, "out.join(' ')");
    let got: Vec<&str> = got.trim().lines().map(str::trim).collect();
    assert_eq!(
        got,
        [
            "new: >a <a >b <b after",
            "behind: >a <a >c <c >b <b after",
            "self: >a <a >a <a >c <c after",
            "queued: >a <a >c <c >c <c after",
            "chain: >a <a >e <e >b <b >c <c after",
            "throw: >a onerror Uncaught Error: R >c <c >b <b after",
            "own scope: >a >b <b in <a >c <c >e <e after",
            "nested scope: >a >b <b >c <c in <a >e <e after",
            "outer scope: >a <a >b <b in >e <e after",
            "backup: after >a <a >c <c >b <b",
        ]
    );
}

/// Прерывание сторожем внутри `div.title = …` с телом `toString()` `body` и колбэком реакций `react`:
/// журнал до прерывания и журнал следующего скрипта, который трогает `a`, `b` и `c`.
fn interrupted(body: &str, react: &str) -> (String, String) {
    let opts = LoadOptions {
        virtual_time: true,
        script_timeout: Some(Duration::from_millis(300)),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    let mut p = Page::load_with(b"<!DOCTYPE html><body>", opts).expect("загрузка");
    assert_eq!(ev(&mut p, &format!("{DETAILS} 'ok'")), "ok");
    let src = format!(
        "L('start'); cb = () => {{ {react} }};
         try {{ div.title = {{ toString() {{ {body} }} }}; L('after'); }} catch {{ L('caught'); }} finally {{ L('finally'); }}"
    );
    let e = ev(&mut p, &src);
    let log = ev(&mut p, "out.join(' ')");
    assert!(e.contains("terminated by the watchdog"), "{e}; {log}");
    let next = "out.length = 0; cb = () => {}; a.setAttribute('k', 1); b.setAttribute('k', 1);
        div.title = { toString() { hit(c); return 'w'; } }; out.join(' ') + ' ' + div.title";
    (log, ev(&mut p, next))
}

/// Прерывание сторожем проходит сквозь область `[CEReactions]`: скрипт не продолжается, страница
/// жива, следующая область работает. Реакции прерванной области не всплывают позже: Blink
/// `CustomElementReactionQueue::InvokeReactions` обнуляет реакцию до её вызова.
#[test]
fn watchdog_passes_through_reactions() {
    for (body, react, want) in [
        ("hit(a); for (;;);", "", "start"),
        ("hit(a); hit(b); return 'v';", "for (;;);", "start >a"),
    ] {
        let (log, next) = interrupted(body, react);
        assert_eq!((log.as_str(), next.as_str()), (want, ">a <a >b <b >c <c w"), "{body}");
    }
}

/// Тело бросило исключение, а реакция прервана сторожем: прерывание не заменяется исключением
/// тела — `catch` и `finally` страницы не исполняются.
#[test]
fn watchdog_in_reaction_after_exception() {
    let (log, next) = interrupted("hit(a); hit(b); throw Error('E');", "for (;;);");
    assert_eq!((log.as_str(), next.as_str()), ("start >a", ">a <a >b <b >c <c w"));
}
