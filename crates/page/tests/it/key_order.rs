//! ADR 019: порядок собственных ключей встроенных объектов как в V8 целевого Chrome;
//! значения и атрибуты — те же, что в контексте без перестановки.
#![forbid(unsafe_code)]

use untra_js_core::glue;
use untra_js_core::v8;

/// Ожидаемый порядок (эталон Chrome 157): ключ стоит прямо перед соседом.
const MOVES: &[(&str, &str, &str)] = &[
    ("Math", "f16round", "fround"),
    ("Math", "sumPrecise", "tan"),
    ("DataView.prototype", "getFloat16", "getFloat32"),
    ("DataView.prototype", "setFloat16", "getFloat32"),
    ("Intl.Locale.prototype", "variants", "baseName"),
    ("globalThis", "SuppressedError", "globalThis"),
    ("globalThis", "Float16Array", "DataView"),
    ("globalThis", "DisposableStack", "decodeURI"),
    ("globalThis", "AsyncDisposableStack", "decodeURI"),
];

/// Все собственные ключи объекта по порядку `Reflect.ownKeys`, с дескриптором строкой.
fn describe(path: &str) -> String {
    format!(
        "(() => {{ const o = '{path}'.split('.').reduce((o, n) => o[n], globalThis); \
         const f = v => typeof v === 'function' ? 'fn ' + v.name + '/' + v.length \
           + ' ' + Function.prototype.toString.call(v) : typeof v + ' ' + String(v); \
         return Reflect.ownKeys(o).map(k => {{ const d = Object.getOwnPropertyDescriptor(o, k); \
           return [String(k), 'value' in d ? 'value ' + f(d.value) + ' w=' + d.writable \
             : 'get ' + f(d.get) + ' set ' + f(d.set), 'e=' + d.enumerable, \
             'c=' + d.configurable].join(' | '); }}).join('\\n'); }})()"
    )
}

/// Дескрипторы в контексте без перестановки (тот же изолят-процесс, те же флаги).
fn plain(srcs: &[String]) -> Vec<String> {
    untra_page::init(untra_page::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, ctx);
        srcs.iter()
            .map(|src| {
                let src = v8::String::new(s, src).unwrap();
                let v = v8::Script::compile(s, src, None).unwrap().run(s).unwrap();
                v.to_rust_string_lossy(s)
            })
            .collect()
    })
}

fn key(line: &str) -> &str {
    line.split(" | ").next().unwrap()
}

#[test]
fn builtin_key_order_as_in_target_chrome() {
    let paths = ["Math", "DataView.prototype", "Intl.Locale.prototype"];
    let srcs: Vec<String> = paths.iter().map(|p| describe(p)).collect();
    let before = plain(&srcs);
    let mut p = untra_page::Page::load(b"<!DOCTYPE html>");
    for (path, before) in paths.iter().zip(before) {
        let after = p.evaluate(&describe(path)).unwrap();
        let mut want: Vec<&str> = before.lines().collect();
        for &(o, k, b) in MOVES.iter().filter(|m| m.0 == *path) {
            let from = want.iter().position(|l| key(l) == k).unwrap();
            let line = want.remove(from);
            let to = want.iter().position(|l| key(l) == b).unwrap();
            want.insert(to, line);
            assert_ne!(from, to, "{o}.{k} уже на месте без перестановки");
        }
        let got: Vec<&str> = after.lines().collect();
        assert_eq!(got, want, "{path}");
    }
    for (path, run) in [
        ("Math", "f16round,fround"),
        ("Math", "sumPrecise,tan"),
        ("DataView.prototype", "getFloat16,setFloat16,getFloat32"),
        ("Intl.Locale.prototype", "variants,baseName"),
    ] {
        let names = p
            .evaluate(&format!("Object.getOwnPropertyNames({path}).join()"))
            .unwrap();
        assert!(names.contains(run), "{path}: {names}");
    }
}

#[test]
fn moved_builtins_still_work() {
    let mut p = untra_page::Page::load(b"<!DOCTYPE html>");
    let cases = [
        ("Math.f16round(1.5)", "1.5"),
        ("Math.f16round(1.337)", "1.3369140625"),
        ("new DataView(new ArrayBuffer(2)).getFloat16(0)", "0"),
        (
            "(() => { const d = new DataView(new ArrayBuffer(2)); d.setFloat16(0, 1.5); \
             return d.getFloat16(0); })()",
            "1.5",
        ),
        ("new Intl.Locale('ca-ES-valencia').variants", "valencia"),
        ("Math.fround(5.5) + Math.abs(-1)", "6.5"),
        ("DataView.prototype.getFloat16.call(1)", ""),
    ];
    for (src, want) in cases {
        match p.evaluate(src) {
            Ok(v) => assert_eq!(v, want, "{src}"),
            Err(e) => assert!(want.is_empty() && e.contains("TypeError"), "{src}: {e}"),
        }
    }
}

/// Пересобранный `Math` (ADR 019 п. 5): тот же прототип, расширяемость, `toString`, место и
/// дескриптор свойства `Math` у глобального объекта; оптимизированный код видит новый объект.
#[test]
fn rebuilt_math_is_in_place() {
    let checks = [
        "Object.getPrototypeOf(Math) === Object.prototype",
        "Object.isExtensible(Math)",
        "Object.prototype.toString.call(Math)",
        "JSON.stringify(Object.getOwnPropertyDescriptor(globalThis, 'Math'), \
         ['writable', 'enumerable', 'configurable'])",
        "Math.max(1, 2) + ' ' + Math.PI + ' ' + Math.f16round(1.5)",
        "Reflect.ownKeys(Math).length",
        "String(Reflect.ownKeys(Math).at(-1))",
        "(() => { const f = x => Math.sin(x) + Math.f16round(x); let s = 0; \
         for (let i = 0; i < 200000; i++) s += f(i % 100); return s; })()",
    ];
    let global = "Object.getOwnPropertyNames(globalThis).join()".to_string();
    let srcs: Vec<String> = checks
        .iter()
        .map(|c| c.to_string())
        .chain([global.clone()])
        .collect();
    let want = plain(&srcs);
    let mut p = untra_page::Page::load(b"<!DOCTYPE html>");
    for (src, want) in srcs.iter().zip(&want).take(checks.len()) {
        assert_eq!(&p.evaluate(src).unwrap(), want, "{src}");
    }
    assert_eq!(want[2], "[object Math]");
    // Место `Math` среди ключей глобального объекта, общих с контекстом без перестановки.
    let page = p.evaluate(&global).unwrap();
    let mut plain_keys: Vec<&str> = want[checks.len()].split(',').collect();
    for &(_, k, b) in MOVES.iter().filter(|m| m.0 == "globalThis") {
        let from = plain_keys.iter().position(|x| *x == k).unwrap();
        let x = plain_keys.remove(from);
        let to = plain_keys.iter().position(|x| *x == b).unwrap();
        plain_keys.insert(to, x);
        assert_ne!(from, to, "{k} уже на месте без перестановки");
    }
    let page_keys: Vec<&str> = page.split(',').collect();
    let common = |a: &[&str], b: &[&str]| -> Vec<String> {
        a.iter().filter(|k| b.contains(k)).map(|k| k.to_string()).collect()
    };
    let (a, b) = (common(&page_keys, &plain_keys), common(&plain_keys, &page_keys));
    assert!(a.iter().any(|k| k == "Math"));
    assert_eq!(a, b);
    // Горячий код после пересборки видит замену метода на новом объекте.
    assert_eq!(
        p.evaluate(
            "(() => { const f = x => Math.sin(x); for (let i = 0; i < 200000; i++) f(i); \
             Math.sin = () => 42; return f(1); })()"
        )
        .unwrap(),
        "42"
    );
}

/// ADR 118: встроенные V8, безусловные свойства Blink (объекты интерфейсов, затем члены
/// окна), свойства V8 после снимка, объект `chrome` — в порядке Chrome 157.
#[test]
fn global_order_as_in_target_chrome() {
    let mut p = untra_page::Page::load(b"<!DOCTYPE html>");
    let keys = p.evaluate("Object.getOwnPropertyNames(globalThis).join()").unwrap();
    let keys: Vec<&str> = keys.split(',').collect();
    let at = |k: &str| keys.iter().position(|x| *x == k).unwrap_or_else(|| panic!("нет {k}"));
    let order = ["console", "Option", "AbortController", "window", "Temporal", "WebAssembly", "chrome"];
    for w in order.windows(2) {
        assert!(at(w[0]) < at(w[1]), "{} после {}", w[0], w[1]);
    }
    assert_eq!(at("console") + 1, at("Option"));
    assert_eq!(at("AbortController") + 1, at("window"));
    assert_eq!(at("Temporal") + 1, at("WebAssembly"));
    assert_eq!(at("WebAssembly") + 1, at("chrome"));
}

/// ADR 118: безусловные члены окна — на шаблоне глобального объекта, получатель
/// проверяется (WebIDL §3.7.6, Chrome: `TypeError: Illegal invocation`).
#[test]
fn window_members_check_receiver() {
    let mut p = untra_page::Page::load(b"<!DOCTYPE html>");
    let got = p
        .evaluate(
            "(() => { try { Object.getOwnPropertyDescriptor(window, 'name').get.call({}); return 'нет ошибки'; } \
             catch (e) { return e.constructor.name + ': ' + e.message; } })()",
        )
        .unwrap();
    assert_eq!(got, "TypeError: Illegal invocation");
}

/// ADR 118: перенумерация ключей глобального объекта не читает ленивые свойства —
/// `Temporal` (ленивое свойство V8: пространство имён из ~250 функций строится при
/// первом чтении) после загрузки ещё не построен, как у Chrome.
#[test]
fn renumbering_keeps_temporal_lazy() {
    let mut p = untra_page::Page::load(b"<!DOCTYPE html>");
    let used = |p: &mut untra_page::Page, src: &str| {
        p.evaluate(src).unwrap();
        p.collect_garbage_precise();
        p.heap_stats().v8_used as i64
    };
    let base = used(&mut p, "void 0");
    // Контроль — цена самого вызова `evaluate` (скрипт в кэше компиляции).
    let control = used(&mut p, "void 1");
    let temporal = used(&mut p, "void Temporal") - control;
    assert!(
        temporal > 8 * 1024,
        "Temporal уже построен: прирост {temporal} Б (контроль {} Б)",
        control - base
    );
}
