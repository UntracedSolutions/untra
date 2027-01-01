//! `DOMException` (WebIDL §3.14): конструктор, `name`/`message`/`code`, форма
//! экземпляра и исключения платформы — настоящие `DOMException` текущего
//! контекста со стеком места броска. Значения сверены с Chrome 157 (`./x chrome`).
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load(url: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse(url).expect("URL теста")),
        profile: None,
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

/// Пойманное исключение `expr`: конструктор, имя, код, `instanceof`, своё `stack`.
fn caught(p: &mut Page, expr: &str) -> String {
    ev(
        p,
        &format!(
            "(() => {{ try {{ {expr}; return 'нет исключения'; }} catch (e) {{
                const d = Object.getOwnPropertyDescriptor(e, 'stack');
                return [e.constructor.name, e.name, e.code, e instanceof DOMException, e instanceof Error,
                        Object.prototype.toString.call(e), String(e) === e.name + ': ' + e.message,
                        Object.getOwnPropertyNames(e).join(), typeof d.get, typeof d.set, d.enumerable,
                        d.configurable, e.stack.startsWith(String(e))].join('|');
            }} }})()"
        ),
    )
}

#[test]
fn constructor_and_members() {
    let mut p = load("https://a.test/");
    assert_eq!(
        ev(
            &mut p,
            "const e = new DOMException('m', 'SyntaxError');
             [Object.getOwnPropertyNames(e).length, typeof e.stack, Object.prototype.toString.call(e),
              e instanceof Error, String(e), e.code, Error.prototype.toString.call(e),
              new DOMException('x', 'Foo').code, new DOMException().name, JSON.stringify(new DOMException().message),
              new DOMException(undefined, undefined).name, DOMException.length, new DOMException(null, null).name,
              new DOMException('a', 'QuotaExceededError').constructor === DOMException,
              new DOMException('a', 'QuotaExceededError').code].join('|')"
        ),
        "0|undefined|[object DOMException]|true|SyntaxError: m|12|SyntaxError: m|0|Error|\"\"|Error|0|null|true|22"
    );
    assert_eq!(
        ev(
            &mut p,
            "const r = [];
             try { DOMException(); } catch (e) { r.push(e.message); }
             try { Object.getOwnPropertyDescriptor(DOMException.prototype, 'name').get.call({}); }
             catch (e) { r.push(e.message); }
             r.join('|')"
        ),
        "Failed to construct 'DOMException': Please use the 'new' operator, this DOM object constructor cannot be called as a function.|Illegal invocation"
    );
}

#[test]
fn legacy_codes() {
    let mut p = load("https://a.test/");
    // WebIDL §3.14.1: каждой константе с именем в таблице — тот же код.
    assert_eq!(
        ev(
            &mut p,
            "const names = {INDEX_SIZE_ERR: 'IndexSizeError', HIERARCHY_REQUEST_ERR: 'HierarchyRequestError',
               WRONG_DOCUMENT_ERR: 'WrongDocumentError', INVALID_CHARACTER_ERR: 'InvalidCharacterError',
               NO_MODIFICATION_ALLOWED_ERR: 'NoModificationAllowedError', NOT_FOUND_ERR: 'NotFoundError',
               NOT_SUPPORTED_ERR: 'NotSupportedError', INUSE_ATTRIBUTE_ERR: 'InUseAttributeError',
               INVALID_STATE_ERR: 'InvalidStateError', SYNTAX_ERR: 'SyntaxError',
               INVALID_MODIFICATION_ERR: 'InvalidModificationError', NAMESPACE_ERR: 'NamespaceError',
               INVALID_ACCESS_ERR: 'InvalidAccessError', TYPE_MISMATCH_ERR: 'TypeMismatchError',
               SECURITY_ERR: 'SecurityError', NETWORK_ERR: 'NetworkError', ABORT_ERR: 'AbortError',
               URL_MISMATCH_ERR: 'URLMismatchError', QUOTA_EXCEEDED_ERR: 'QuotaExceededError',
               TIMEOUT_ERR: 'TimeoutError', INVALID_NODE_TYPE_ERR: 'InvalidNodeTypeError',
               DATA_CLONE_ERR: 'DataCloneError'};
             Object.entries(names).filter(([c, n]) => new DOMException('', n).code !== DOMException[c]).join()"
        ),
        ""
    );
}

#[test]
fn quota_exceeded_error() {
    let mut p = load("https://a.test/");
    assert_eq!(
        ev(
            &mut p,
            "const q = new QuotaExceededError('m', {quota: 1, requested: 2});
             const d = new QuotaExceededError();
             [q.name, q.code, q.message, q.quota, q.requested, Object.getOwnPropertyNames(q).length,
              QuotaExceededError.length, JSON.stringify(d.message), d.quota, q instanceof DOMException,
              new QuotaExceededError('m', {quota: -1}).quota].join('|')"
        ),
        "QuotaExceededError|22|m|1|2|0|0|\"\"||true|-1"
    );
}

#[test]
fn platform_throws() {
    let mut p = load("https://a.test/");
    let common = "|true|true|[object {tag}]|true|stack|function|function|false|true|true";
    let cases = [
        ("document.body.appendChild(document)", "DOMException|HierarchyRequestError|3"),
        ("document.body.removeChild(document.createElement('p'))", "DOMException|NotFoundError|8"),
        ("document.createElement('a b')", "DOMException|InvalidCharacterError|5"),
        ("location.href = 'http://['", "DOMException|SyntaxError|12"),
        ("location.protocol = '1'", "DOMException|SyntaxError|12"),
        ("history.pushState(null, '', 'https://b.test/')", "DOMException|SecurityError|18"),
        ("history.pushState(() => 1, '')", "DOMException|DataCloneError|25"),
        ("performance.mark('navigationStart')", "DOMException|SyntaxError|12"),
        ("performance.measure('m', 'нет')", "DOMException|SyntaxError|12"),
        ("crypto.getRandomValues(new Float32Array(1))", "DOMException|TypeMismatchError|17"),
        ("crypto.getRandomValues(new Uint8Array(70000))", "QuotaExceededError|QuotaExceededError|22"),
    ];
    for (expr, want) in cases {
        let tag = want.split('|').next().unwrap_or_default();
        assert_eq!(caught(&mut p, expr), format!("{want}{}", common.replace("{tag}", tag)), "{expr}");
    }
    // Исключение квоты — объект производного интерфейса: `quota`/`requested` — `null`.
    assert_eq!(
        ev(
            &mut p,
            "(() => { try { crypto.getRandomValues(new Uint8Array(70000)); } catch (e) {
                return [String(e.quota), String(e.requested), Object.getPrototypeOf(QuotaExceededError.prototype) === DOMException.prototype,
                        e.message].join('|'); } })()"
        ),
        "null|null|true|Failed to execute 'getRandomValues' on 'Crypto': The ArrayBufferView's byte length (70000) exceeds the number of bytes of entropy available via this API (65536)."
    );
}

#[test]
fn rejection_and_report() {
    let mut p = load("https://a.test/");
    // Повторная рассылка из слушателя: исключение слушателя сообщается (`error`), а не
    // бросается наружу; `ErrorEvent.error` — `DOMException`, сообщение — `Uncaught Имя: …`.
    assert_eq!(
        ev(
            &mut p,
            "let got = [];
             window.onerror = (msg, f, l, c, err) => { got.push(msg, err instanceof DOMException, err.name); return true; };
             const e = new Event('x');
             document.addEventListener('x', () => document.dispatchEvent(e));
             document.dispatchEvent(e);
             got.join('|')"
        ),
        "Uncaught InvalidStateError: Failed to execute 'dispatchEvent' on 'EventTarget': The event is already being dispatched.|true|InvalidStateError"
    );
    // Пустое имя — только сообщение (Chrome 157: `Uncaught q`).
    assert_eq!(
        ev(
            &mut p,
            "got = [];
             window.onerror = (msg) => { got.push(msg); return true; };
             setTimeout(() => { throw new DOMException('q', ''); });
             setTimeout(() => { throw new DOMException('', 'N'); });
             'ok'"
        ),
        "ok"
    );
    p.run_until_idle(RunLimits { max_tasks: 100, max_time: Duration::from_secs(5) });
    assert_eq!(ev(&mut p, "got.join('|')"), "Uncaught q|Uncaught N");
    // Части текста — `Get(name)`/`Get(message)`: собственные данные и геттер страницы
    // важнее внутренних полей; пустые оба — `Uncaught ` с пробелом (сверено с
    // Chrome 157, `ErrorEvent.message`).
    ev(
        &mut p,
        "got = [];
         window.onerror = (msg) => { got.push(JSON.stringify(msg)); return true; };
         const mk = (m, n, f) => { const e = new DOMException(m, n); f(e); return e; };
         for (const e of [
           mk('', '', () => {}),
           mk('a', 'AbortError', e => Object.defineProperty(e, 'message', {value: 'X'})),
           mk('a', 'AbortError', e => Object.defineProperty(e, 'name', {value: 'Y'})),
           mk('a', 'AbortError', e => Object.defineProperty(e, 'message', {get() { return 'G'; }})),
           mk('a', 'AbortError', e => { e.message = 'Z'; }),
           mk('a', 'AbortError', e => Object.defineProperty(e, 'message', {value: ''})),
           mk('a', 'AbortError', e => Object.defineProperty(e, 'message', {value: 5})),
           mk('', '', e => Object.defineProperty(e, 'message', {value: 'X'})),
         ]) setTimeout(() => { throw e; });
         0",
    );
    p.run_until_idle(RunLimits { max_tasks: 100, max_time: Duration::from_secs(5) });
    assert_eq!(
        ev(&mut p, "got.join(' | ')"),
        r#""Uncaught " | "Uncaught AbortError: X" | "Uncaught Y: a" | "Uncaught AbortError: G" | "Uncaught AbortError: a" | "Uncaught AbortError" | "Uncaught AbortError: 5" | "Uncaught X""#
    );
}

/// Делегат сериализатора: модуль и общая память WebAssembly — `DataCloneError`
/// с текстом Chrome 157, без заглушек крейта `v8` («Deno serializer: …»).
#[test]
fn clone_refusals() {
    let mut p = load("https://a.test/");
    assert_eq!(
        ev(
            &mut p,
            "const m = new WebAssembly.Module(new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]));
             const mem = new WebAssembly.Memory({initial: 1, maximum: 1, shared: true});
             const out = [];
             for (const v of [m, mem.buffer, mem, {a: [m]}]) {
               try { history.pushState(v, ''); out.push('нет'); }
               catch (e) { out.push(e.constructor.name + '/' + e.name + ': ' + e.message); }
             }
             out.join('\\n')"
        ),
        "DOMException/DataCloneError: Failed to execute 'pushState' on 'History': A WebAssembly.Module can not be serialized for storage.\n\
         DOMException/DataCloneError: Failed to execute 'pushState' on 'History': A SharedArrayBuffer can not be serialized for storage.\n\
         DOMException/DataCloneError: Failed to execute 'pushState' on 'History': A SharedArrayBuffer can not be serialized for storage.\n\
         DOMException/DataCloneError: Failed to execute 'pushState' on 'History': A WebAssembly.Module can not be serialized for storage."
    );
}

/// `[Serializable]` `DOMException` и `QuotaExceededError` (HTML «serializable
/// objects»): клон — новый объект того же интерфейса с именем, сообщением, `code`
/// и `quota`/`requested`, без `stack` и собственных свойств (Chrome 157) — и для
/// хранения (`history`), и нет (`performance.mark`).
#[test]
fn clone_dom_exception() {
    let mut p = load("https://a.test/");
    assert_eq!(
        ev(
            &mut p,
            "const e = new DOMException('a', 'AbortError'); e.extra = 1;
             history.pushState(e, ''); const s = history.state;
             history.replaceState(new QuotaExceededError('m', {quota: 5, requested: 7}), ''); const t = history.state;
             history.replaceState(new QuotaExceededError('n'), ''); const u = history.state;
             history.replaceState(new DOMException(), ''); const v = history.state;
             let x; try { document.createElement('1'); } catch (err) { x = err; }
             history.replaceState({x}, ''); const w = history.state.x;
             const m = performance.mark('y', {detail: new DOMException('a', 'b')}).detail;
             JSON.stringify([String(s), s.name, s.message, s.code, s === e, s.extra, Object.getOwnPropertyNames(s),
               Object.getPrototypeOf(s) === DOMException.prototype, String(t), t.code, t.quota, t.requested,
               t instanceof QuotaExceededError, u.quota, u.requested, v.name, v.message, v.code,
               typeof x.stack, typeof w.stack, w.name, String(m), m === history.state])"
        ),
        r#"["AbortError: a","AbortError","a",20,false,null,[],true,"QuotaExceededError: m",22,5,7,true,null,null,"Error","",0,"string","undefined","InvalidCharacterError","b: a",false]"#
    );
}

/// Клон не для хранения (`performance.mark` `detail`, HTML «StructuredSerialize»):
/// модуль WebAssembly — новый объект модуля, общая память — текст Chrome 157 без
/// межсайтовой изоляции; для хранения (`history`) — прежние отказы.
#[test]
fn clone_not_for_storage() {
    let mut p = load("https://a.test/");
    assert_eq!(
        ev(
            &mut p,
            "const mod = new WebAssembly.Module(new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]));
             const mem = new WebAssembly.Memory({initial: 1, maximum: 1, shared: true});
             const r = [];
             const d = performance.mark('t', {detail: {a: mod}}).detail;
             r.push(String(d.a), d.a === mod, d.a instanceof WebAssembly.Module, WebAssembly.Module.exports(d.a).length);
             for (const v of [mem, mem.buffer]) {
               try { performance.mark('v', {detail: v}); r.push('нет'); } catch (e) { r.push(e.name + ': ' + e.message); }
             }
             try { history.pushState(mod, ''); r.push('нет'); } catch (e) { r.push(e.name + ': ' + e.message); }
             r.join('\\n')"
        ),
        "[object WebAssembly.Module]\nfalse\ntrue\n0\n\
         DataCloneError: Failed to execute 'mark' on 'Performance': SharedArrayBuffer transfer requires self.crossOriginIsolated.\n\
         DataCloneError: Failed to execute 'mark' on 'Performance': SharedArrayBuffer transfer requires self.crossOriginIsolated.\n\
         DataCloneError: Failed to execute 'pushState' on 'History': A WebAssembly.Module can not be serialized for storage."
    );
}

/// Без межсайтовой изоляции конструктора `SharedArrayBuffer` на глобальном объекте
/// нет (Chrome 157: `ReferenceError`), общая память WebAssembly — есть.
#[test]
fn no_shared_array_buffer_global() {
    let mut p = load("https://a.test/");
    assert_eq!(
        ev(
            &mut p,
            "const r = [typeof SharedArrayBuffer, 'SharedArrayBuffer' in globalThis, crossOriginIsolated,
               Object.getOwnPropertyNames(globalThis).includes('SharedArrayBuffer'),
               new WebAssembly.Memory({initial: 1, maximum: 1, shared: true}).buffer.constructor.name];
             try { SharedArrayBuffer; } catch (e) { r.push(e.name + ': ' + e.message); }
             r.join()"
        ),
        "undefined,false,false,false,SharedArrayBuffer,ReferenceError: SharedArrayBuffer is not defined"
    );
}
