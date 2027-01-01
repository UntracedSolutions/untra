//! ES-модули ядра (`glue::module`): карта модулей realm, загрузка графа через
//! тестовый загрузчик в памяти, ошибки как в Chrome, top-level await,
//! `import.meta`, `import()`, карты импорта, реферер и параметры запросов.
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use untra_js::event_loop::{self, RunLimits, Uncaught};
use untra_js::{Runtime, Scope, testing};
use untra_js_core::glue::module::{self, FetchOptions, ModuleFetch, ModuleLoader, ModuleScript, ModuleSource, ModuleType};
use untra_js_core::glue::{self, GlobalRef};
use untra_js_core::v8::{self, PinScope};

thread_local! {
    static FILES: RefCell<HashMap<String, (String, String)>> = RefCell::new(HashMap::new());
    static FETCHED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// Запросы: URL, реферер, учётные данные, политика реферера.
    static REQUESTS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static ERRORS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static DONE: RefCell<Vec<Option<ModuleScript>>> = const { RefCell::new(Vec::new()) };
    static PARTITION: RefCell<Option<String>> = const { RefCell::new(None) };
}

const BASE: &str = "https://a.test/dir/";

/// Загрузчик в памяти: URL с `://` и пути от корня или каталога базы.
struct Loader;

/// Разбор URL теста (не WHATWG): схема `x://хост/путь`, `/`, `./`, `../`.
fn join(input: &str, base: Option<&str>) -> Option<String> {
    if let Some(i) = input.find("://") {
        return input[..i].chars().all(|c| c.is_ascii_alphabetic()).then(|| input.to_owned());
    }
    let base = base?;
    let i = base.find("://")? + 3;
    let host_end = base[i..].find('/').map_or(base.len(), |j| i + j);
    let origin = &base[..host_end];
    let mut parts: Vec<&str> = if input.starts_with('/') {
        Vec::new()
    } else {
        let path = &base[host_end..];
        let dir = &path[..path.rfind('/').unwrap_or(0)];
        dir.split('/').filter(|p| !p.is_empty()).collect()
    };
    let segs: Vec<&str> = input.split('/').collect();
    for (k, p) in segs.iter().enumerate() {
        match *p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
        if k + 1 == segs.len() && (p.is_empty() || *p == "." || *p == "..") && !parts.is_empty() {
            return Some(format!("{origin}/{}/", parts.join("/")));
        }
    }
    Some(format!("{origin}/{}", parts.join("/")))
}

impl ModuleLoader for Loader {
    fn parse_url(&self, input: &str, base: Option<&str>) -> Option<String> {
        join(input, base)
    }
    fn base_url(&self, _cx: &mut Scope<'_, '_>) -> Option<String> {
        Some(format!("{BASE}page.html"))
    }
    /// Тип не JS — в журнале с именем типа; MIME JSON — только у `.json`.
    fn fetch(&self, cx: &mut Scope<'_, '_>, url: &str, ty: ModuleType, done: ModuleFetch) {
        let entry = match ty {
            ModuleType::JavaScript => url.to_owned(),
            ty => format!("{url} {}", ty.as_str()),
        };
        FETCHED.with(|f| f.borrow_mut().push(entry));
        let o = done.options();
        let req = format!(
            "{} <- {} {} {}",
            url.trim_start_matches(BASE),
            done.referrer().map_or("client", |r| r.trim_start_matches(BASE)),
            if o.include_credentials { "include" } else { "same-origin" },
            o.referrer_policy
        );
        REQUESTS.with(|r| r.borrow_mut().push(req));
        let src = FILES.with(|f| f.borrow().get(url).cloned());
        let src = src.filter(|(u, _)| ty != ModuleType::Json || u.ends_with(".json"));
        event_loop::post_task(cx, event_loop::TaskSource::Networking, move |cx| {
            done.finish(cx, src.map(|(url, text)| ModuleSource { url, text }));
            Ok(())
        });
    }
    fn code_cache_partition(&self, _cx: &mut Scope<'_, '_>) -> Option<String> {
        PARTITION.with(|p| p.borrow().clone())
    }
}

static LOADER: Loader = Loader;

fn error_hook(_cx: &mut Scope<'_, '_>, u: &Uncaught<'_>) {
    ERRORS.with(|e| e.borrow_mut().push(u.message.clone()));
}

struct Env {
    rt: Runtime,
    ctx: GlobalRef<v8::Context>,
}

fn env(files: &[(&str, &str)]) -> Env {
    untra_js::init(untra_js::InitOptions { stress_gc: false });
    FILES.with(|f| {
        let mut f = f.borrow_mut();
        f.clear();
        for (u, t) in files {
            f.insert(format!("{BASE}{u}"), (format!("{BASE}{u}"), (*t).to_owned()));
        }
    });
    FETCHED.with(|f| f.borrow_mut().clear());
    REQUESTS.with(|r| r.borrow_mut().clear());
    ERRORS.with(|e| e.borrow_mut().clear());
    DONE.with(|d| d.borrow_mut().clear());
    let mut rt = Runtime::new();
    let ctx = rt.scope(|rs| {
        event_loop::set_error_hook(rs, error_hook);
        let hs = glue::runtime_pin(rs);
        module::set_loader(hs, &LOADER);
        let ctx = glue::new_context(hs, None);
        GlobalRef::new(hs, ctx)
    });
    Env { rt, ctx }
}

impl Env {
    fn with<R>(&mut self, f: impl for<'s, 'i> FnOnce(&mut PinScope<'s, 'i>) -> R) -> R {
        let ctx = &self.ctx;
        self.rt.scope(|rs| {
            let hs = glue::runtime_pin(rs);
            let c = ctx.get(hs);
            let s = &mut v8::ContextScope::new(hs, c);
            f(s)
        })
    }

    fn eval(&mut self, src: &str) -> String {
        self.with(|s| {
            let r = {
                v8::tc_scope!(let tc, s);
                let code = v8::String::new(tc, src).unwrap();
                let name = v8::String::new(tc, &format!("{BASE}classic.js")).unwrap().into();
                let opts = module::host_options(tc, BASE, &Default::default());
                let origin = v8::ScriptOrigin::new(tc, name, 0, 0, false, -1, None, false, false, false, Some(opts));
                match v8::Script::compile(tc, code, Some(&origin)).and_then(|x| x.run(tc)) {
                    Some(v) => v.to_rust_string_lossy(tc),
                    None => format!("throw:{}", tc.exception().unwrap().to_rust_string_lossy(tc)),
                }
            };
            glue::microtask_checkpoint(s);
            r
        })
    }

    fn run(&mut self) {
        self.rt.scope(|rs| event_loop::run_until_idle(rs, RunLimits::default()));
    }

    /// Граф внешнего модуля: загрузка до конца.
    fn fetch(&mut self, url: &str) -> bool {
        self.fetch_with(url, FetchOptions::default())
    }

    fn fetch_with(&mut self, url: &str, options: FetchOptions) -> bool {
        let url = format!("{BASE}{url}");
        self.with(|s| module::fetch_graph(glue::cx(s), &url, options, Box::new(|_, m| DONE.with(|d| d.borrow_mut().push(m)))));
        self.run();
        DONE.with(|d| d.borrow().last().is_some_and(Option::is_some))
    }

    fn inline(&mut self, text: &str) {
        self.with(|s| {
            module::inline_graph(
                glue::cx(s),
                text,
                &format!("{BASE}page.html"),
                BASE,
                0,
                Default::default(),
                Box::new(|_, m| DONE.with(|d| d.borrow_mut().push(m))),
            )
        });
        self.run();
    }

    /// Исполняет последний загруженный граф и цикл до простоя.
    fn run_last(&mut self) {
        let m = DONE.with(|d| d.borrow_mut().pop()).flatten().expect("граф загружен");
        self.with(|s| {
            m.run(glue::cx(s));
        });
        self.run();
    }

    fn get(&mut self, expr: &str) -> String {
        self.eval(expr)
    }

    /// `<script type=importmap>` документа `page.html`: предупреждения консоли.
    fn import_map(&mut self, text: &str) -> Vec<String> {
        self.with(|s| {
            let mut w = Vec::new();
            module::register_import_map(glue::cx(s), text, &format!("{BASE}page.html"), &mut |m| w.push(m.to_owned()));
            w
        })
    }
}

fn fetched() -> Vec<String> {
    FETCHED.with(|f| f.borrow().iter().map(|u| u.trim_start_matches(BASE).to_owned()).collect())
}

fn errors() -> Vec<String> {
    ERRORS.with(|e| e.borrow().clone())
}

#[test]
fn static_graph_order_and_single_fetch() {
    let mut e = env(&[
        ("main.js", "import { a } from './a.js'; import { b } from '../dir/sub/b.js'; globalThis.log.push('main:' + a + b);"),
        ("a.js", "globalThis.log.push('a'); export const a = 1;"),
        ("sub/b.js", "import { a } from '/dir/a.js'; globalThis.log.push('b' + a); export const b = 2;"),
    ]);
    e.eval("globalThis.log = []");
    assert!(e.fetch("main.js"));
    assert_eq!(fetched(), ["main.js", "a.js", "sub/b.js"]);
    assert_eq!(e.get("log.join()"), "");
    e.run_last();
    assert_eq!(e.get("log.join()"), "a,b1,main:12");
    assert!(errors().is_empty(), "{:?}", errors());
    // Повторная загрузка — из карты realm, без сети.
    assert!(e.fetch("main.js"));
    assert_eq!(fetched().len(), 3);
    e.run_last();
    assert_eq!(e.get("log.length"), "3");
}

#[test]
fn cycle_links_and_evaluates() {
    let mut e = env(&[
        ("x.js", "import { y } from './y.js'; export const x = 'x'; globalThis.r = y();"),
        ("y.js", "import { x } from './x.js'; export function y() { return 'y' + x; }"),
    ]);
    assert!(e.fetch("x.js"));
    e.run_last();
    assert_eq!(e.get("r"), "yx");
}

#[test]
fn syntax_error_is_reported_on_run() {
    let mut e = env(&[("m.js", "import './bad.js'; globalThis.ran = 1;"), ("bad.js", "let let = 1;")]);
    assert!(e.fetch("m.js"));
    assert!(errors().is_empty());
    e.run_last();
    assert_eq!(e.get("typeof ran"), "undefined");
    assert_eq!(errors(), ["Uncaught SyntaxError: Unexpected strict mode reserved word"]);
}

#[test]
fn bare_specifier_is_type_error() {
    let mut e = env(&[("m.js", "import 'lodash';")]);
    assert!(e.fetch("m.js"));
    assert_eq!(fetched(), ["m.js"]);
    e.run_last();
    assert_eq!(
        errors(),
        ["Uncaught TypeError: Failed to resolve module specifier \"lodash\". Relative references must start with either \"/\", \"./\", or \"../\"."]
    );
}

#[test]
fn invalid_attribute_key_is_syntax_error() {
    let mut e = env(&[("m.js", "import './a.js' with { foo: 'bar' };"), ("a.js", "")]);
    assert!(e.fetch("m.js"));
    e.run_last();
    assert_eq!(errors(), ["Uncaught SyntaxError: Invalid attribute key \"foo\"."]);
}

#[test]
fn missing_dependency_fails_graph() {
    let mut e = env(&[("m.js", "import './gone.js';")]);
    assert!(!e.fetch("m.js"));
    assert!(!e.fetch("gone.js"));
    assert_eq!(fetched(), ["m.js", "gone.js"]);
}

#[test]
fn link_error_reported() {
    let mut e = env(&[("m.js", "import { nope } from './a.js';"), ("a.js", "export const a = 1;")]);
    assert!(e.fetch("m.js"));
    e.run_last();
    assert_eq!(
        errors(),
        ["Uncaught SyntaxError: The requested module './a.js' does not provide an export named 'nope'"]
    );
}

#[test]
fn top_level_await_and_rejection() {
    let mut e = env(&[
        ("t.js", "globalThis.step = 1; await null; globalThis.step = 2;"),
        ("r.js", "await null; throw new RangeError('late');"),
    ]);
    assert!(e.fetch("t.js"));
    e.run_last();
    assert_eq!(e.get("step"), "2");
    assert!(e.fetch("r.js"));
    e.run_last();
    assert_eq!(errors(), ["Uncaught RangeError: late"]);
}

#[test]
fn inline_module_and_import_meta() {
    let mut e = env(&[("sub/m.js", "export const u = import.meta.url; export const r = import.meta.resolve('./z.js');")]);
    e.inline(
        "import { u, r } from './sub/m.js';
         globalThis.out = [u, r, import.meta.url, import.meta.resolve.name, import.meta.resolve.length, String(import.meta.resolve)].join('|');
         try { import.meta.resolve('bare'); } catch (x) { globalThis.err = String(x); }",
    );
    e.run_last();
    assert_eq!(
        e.get("out"),
        format!("{BASE}sub/m.js|{BASE}sub/z.js|{BASE}|resolve|1|function resolve() {{ [native code] }}")
    );
    assert_eq!(
        e.get("err"),
        "TypeError: Failed to resolve module specifier bare: Relative references must start with either \"/\", \"./\", or \"../\"."
    );
}

#[test]
fn dynamic_import() {
    let mut e = env(&[
        ("sub/d.js", "export default 'D'; export const rel = () => import('./e.js');"),
        ("sub/e.js", "export const e = 'E';"),
        ("bad.js", "export export;"),
        ("throws.js", "throw new Error('boom');"),
    ]);
    e.eval(
        "globalThis.out = [];
         const note = p => p.then(v => out.push('ok'), x => out.push(String(x)));
         import('./sub/d.js').then(ns => { out.push(ns.default); return ns.rel(); }).then(ns => out.push(ns.e));
         note(import('lodash'));
         note(import('./missing.js'));
         note(import('./bad.js'));
         note(import('./throws.js'));
         note(import('./sub/e.js', { with: { type: 'json' } }));
         note(import('./sub/e.js', { with: { type: 'foo' } }));",
    );
    e.run();
    let out = e.get("out.join('\\n')");
    let mut lines: Vec<&str> = out.lines().collect();
    lines.sort();
    let mut want = vec![
        "D",
        "E",
        "TypeError: Failed to resolve module specifier 'lodash'",
        &*Box::leak(format!("TypeError: Failed to fetch dynamically imported module: {BASE}missing.js").into_boxed_str()),
        "SyntaxError: Unexpected token 'export'",
        "Error: boom",
        &*Box::leak(format!("TypeError: Failed to fetch dynamically imported module: {BASE}sub/e.js").into_boxed_str()),
        "TypeError: \"foo\" is not a valid module type.",
    ];
    want.sort();
    assert_eq!(lines, want);
    // Модуль загружен один раз, пространство имён одно.
    e.eval("Promise.all([import('./sub/e.js'), import('./sub/e.js')]).then(([a, b]) => globalThis.same = a === b)");
    e.run();
    assert_eq!(e.get("same"), "true");
    assert_eq!(fetched().iter().filter(|u| *u == "sub/e.js").count(), 1);
    assert!(errors().is_empty(), "{:?}", errors());
}

#[test]
fn realms_have_separate_maps() {
    let mut e = env(&[("c.js", "globalThis.n = (globalThis.n || 0) + 1;")]);
    assert!(e.fetch("c.js"));
    e.run_last();
    let other = e.rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = glue::new_context(hs, None);
        GlobalRef::new(hs, ctx)
    });
    let first = std::mem::replace(&mut e.ctx, other);
    assert!(e.fetch("c.js"));
    e.run_last();
    assert_eq!(fetched(), ["c.js", "c.js"]);
    assert_eq!(e.get("n"), "1");
    e.ctx = first;
    e.rt.scope(testing::collect_garbage);
    assert_eq!(e.get("n"), "1");
}

/// Навигация на прежнем глобальном прокси (`glue::new_context_reusing`): карта модулей
/// — у realm, а не у прокси. Новый документ загружает модуль заново; загрузка старого,
/// завершённая после навигации, — неудача без исполнения; `import()` старого кода —
/// отказ «inactive browsing context» (как кадр без `Modulator` у Blink).
#[test]
fn reused_global_proxy_gets_fresh_module_map() {
    let mut e = env(&[
        ("a.js", "globalThis.ran = (globalThis.ran || 0) + 1; export const v = 1;"),
        ("b.js", "globalThis.ranB = 1;"),
    ]);
    assert!(e.fetch("a.js"));
    e.run_last();
    assert_eq!(e.get("ran"), "1");
    let old_fn = e.with(|s| {
        let f: v8::Local<v8::Function> = {
            let src = v8::String::new(s, "(() => import('./a.js'))").unwrap();
            v8::Script::compile(s, src, None).unwrap().run(s).unwrap().try_into().unwrap()
        };
        GlobalRef::new(s, f)
    });
    // Загрузка старого документа не завершена к навигации.
    let b = format!("{BASE}b.js");
    e.with(|s| module::fetch_graph(glue::cx(s), &b, Default::default(), Box::new(|_, m| DONE.with(|d| d.borrow_mut().push(m)))));
    let old = e.with(|s| GlobalRef::new(s, s.get_current_context()));
    e.ctx = e.rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let old = old.get(hs);
        let new = glue::new_context_reusing(hs, None, old);
        GlobalRef::new(hs, new)
    });
    e.run();
    assert!(DONE.with(|d| d.borrow_mut().pop()).is_some_and(|m| m.is_none()), "загрузка старого документа");
    assert_eq!(e.get("typeof ran + typeof ranB"), "undefinedundefined");

    assert!(e.fetch("a.js"));
    assert_eq!(fetched(), ["a.js", "b.js", "a.js"], "карта прежнего realm у нового");
    e.run_last();
    assert_eq!(e.get("ran"), "1");

    let msg = e.with(|s| {
        let f = old_fn.get(s);
        let undef = v8::undefined(s).into();
        let p: v8::Local<v8::Promise> = f.call(s, undef, &[]).unwrap().try_into().unwrap();
        assert_eq!(p.state(), v8::PromiseState::Rejected);
        let r: v8::Local<v8::Object> = p.result(s).try_into().unwrap();
        let k = v8::String::new(s, "message").unwrap();
        r.get(s, k.into()).unwrap().to_rust_string_lossy(s)
    });
    assert_eq!(msg, "Cannot import module from an inactive browsing context.");
    assert!(errors().is_empty(), "{:?}", errors());
}

/// Модули JSON и текста (Blink `ModuleTypeFromRequest`,
/// `ValueWrapperSyntheticModuleScript`): синтетический модуль с экспортом
/// `default`, ключ карты — URL и тип, ошибка `JSON.parse` — ошибка разбора.
#[test]
fn json_and_text_modules() {
    let mut e = env(&[
        ("data.json", "{\"a\": [1, 2], \"s\": \"x\"}"),
        ("bad.json", "{oops}"),
        ("note.txt", "hello\nworld"),
        (
            "main.js",
            "import data from './data.json' with { type: 'json' };
             import txt from './note.txt' with { type: 'text' };
             import raw from './data.json' with { type: 'text' };
             globalThis.log.push(JSON.stringify(data), txt, raw, typeof raw);",
        ),
    ]);
    e.eval("globalThis.log = []");
    assert!(e.fetch("main.js"));
    assert_eq!(fetched(), ["main.js", "data.json JSON", "note.txt TEXT", "data.json TEXT"]);
    e.run_last();
    assert_eq!(e.get("log.join('|')"), "{\"a\":[1,2],\"s\":\"x\"}|hello\nworld|{\"a\": [1, 2], \"s\": \"x\"}|string");
    assert!(errors().is_empty(), "{:?}", errors());

    e.eval(
        "globalThis.out = [];
         const note = p => p.then(v => out.push(v), x => out.push(String(x)));
         note(Promise.all([import('./data.json', { with: { type: 'json' } }), import('./data.json', { with: { type: 'json' } })])
           .then(([a, b]) => [Object.keys(a).join(), a === b, a.default === b.default, a.default.a[1]].join()));
         note(import('./note.txt', { with: { type: 'text' } }).then(ns => ns.default.length));
         note(import('./bad.json', { with: { type: 'json' } }));
         note(import('./note.txt', { with: { type: 'json' } }));
         note(import('./data.json', { with: { type: 'css' } }));",
    );
    e.run();
    let bad = e.get("(() => { try { JSON.parse('{oops}'); } catch (x) { return String(x); } })()");
    assert!(bad.starts_with("SyntaxError: "), "{bad}");
    let out = e.get("out.join('\\n')");
    let mut lines: Vec<&str> = out.lines().collect();
    lines.sort();
    let missing = format!("TypeError: Failed to fetch dynamically imported module: {BASE}note.txt");
    let mut want = vec!["default,true,true,2", "11", bad.as_str(), missing.as_str(), "TypeError: \"css\" is not a valid module type."];
    want.sort();
    assert_eq!(lines, want);
    // Один JSON-модуль на realm: повторный `import()` — из карты.
    assert_eq!(fetched().iter().filter(|u| *u == "data.json JSON").count(), 1);

    // Именованного экспорта у JSON-модуля нет — ошибка связывания.
    e.inline("import { a } from './data.json' with { type: 'json' };");
    e.run_last();
    let errs = errors();
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(errs[0].contains("SyntaxError") && errs[0].contains("does not provide an export named 'a'"), "{errs:?}");
}

/// Кэш кода модулей процесса (аудит 049 №5): модуль ~2 МБ во втором `Runtime`
/// компилируется с принятым кэшем первого, итог тот же; другой раздел и другой
/// текст той же длины по тому же URL кэш не берут.
#[test]
fn module_code_cache_across_runtimes() {
    let big: String = (0..40_000).map(|i| format!("export function f{i}(x) {{ return x + {i}; }}\n")).collect();
    let main = format!("{big}globalThis.r = f39999(1) + f7(2);");
    assert!(main.len() > 1_500_000);
    let run = |part: &str, text: &str| {
        PARTITION.with(|p| *p.borrow_mut() = Some(part.to_owned()));
        let mut e = env(&[("big.js", text)]);
        assert!(e.fetch("big.js"));
        e.run_last();
        assert!(errors().is_empty(), "{:?}", errors());
        e.get("r")
    };
    let h0 = testing::module_code_cache_hits();
    assert_eq!(run("https://a.test", &main), "40009");
    assert_eq!(testing::module_code_cache_hits(), h0);
    assert_eq!(run("https://a.test", &main), "40009");
    assert_eq!(testing::module_code_cache_hits(), h0 + 1);
    assert_eq!(run("https://b.test", &main), "40009");
    assert_eq!(testing::module_code_cache_hits(), h0 + 1);
    let other = main.replace("f7(2)", "f7(3)");
    assert_eq!(other.len(), main.len());
    assert_eq!(run("https://a.test", &other), "40010");
    assert_eq!(testing::module_code_cache_hits(), h0 + 1);
    PARTITION.with(|p| *p.borrow_mut() = None);
}

#[test]
fn import_map_resolves_bare_prefix_and_url_keys() {
    let mut e = env(&[
        ("main.js", "import { a } from 'lib'; import { b } from 'pkg/b.js'; import { c } from './c.js'; globalThis.r = a + b + c;"),
        ("lib/a.js", "export const a = 'a';"),
        ("vendor/pkg/b.js", "export const b = 'b';"),
        ("real-c.js", "export const c = 'c';"),
    ]);
    let w = e.import_map(r#"{"imports": {"lib": "./lib/a.js", "pkg/": "./vendor/pkg/", "./c.js": "./real-c.js"}}"#);
    assert!(w.is_empty(), "{w:?}");
    assert!(e.fetch("main.js"));
    assert_eq!(fetched(), ["main.js", "lib/a.js", "vendor/pkg/b.js", "real-c.js"]);
    e.run_last();
    assert_eq!(e.get("r"), "abc");
    e.eval("import('lib').then(ns => globalThis.d = ns.a)");
    e.run();
    assert_eq!(e.get("d"), "a");
    assert!(errors().is_empty(), "{:?}", errors());
}

#[test]
fn import_map_scopes_null_and_backtracking() {
    let mut e = env(&[
        ("scoped/m.js", "import { x } from 'x'; globalThis.r = x + import.meta.resolve('x');"),
        ("x1.js", "export const x = 1;"),
        ("x2.js", "export const x = 2;"),
    ]);
    let w = e.import_map(
        r#"{"imports": {"x": "./x1.js", "blocked": null, "up/": "./up/"}, "scopes": {"./scoped/": {"x": "./x2.js"}}}"#,
    );
    assert_eq!(w, ["Ignored an import map value of \"blocked\": Invalid value type."]);
    assert!(e.fetch("scoped/m.js"));
    e.run_last();
    assert_eq!(e.get("r"), format!("2{BASE}x2.js"));
    e.inline("import { x } from 'x'; globalThis.t = x;");
    e.run_last();
    assert_eq!(e.get("t"), "1");
    e.inline("import 'blocked';");
    e.run_last();
    e.inline("import 'up/../evil.js';");
    e.run_last();
    assert_eq!(
        errors(),
        [
            "Uncaught TypeError: Failed to resolve module specifier \"blocked\". Import Map: \"blocked\" matches with \"blocked\" but is blocked by a null value",
            "Uncaught TypeError: Failed to resolve module specifier \"up/../evil.js\". Import Map: \"up/../evil.js\" matches with \"up/\" but is blocked due to backtracking",
        ]
    );
    assert!(!fetched().iter().any(|u| u.contains("evil")));
}

#[test]
fn import_map_parse_errors_and_warnings() {
    let mut e = env(&[]);
    for bad in ["{", "[]", r#"{"imports": []}"#, r#"{"scopes": {"./s/": 1}}"#] {
        assert!(e.import_map(bad).is_empty());
    }
    assert_eq!(
        errors(),
        [
            "Uncaught SyntaxError: Failed to parse import map: invalid JSON",
            "Uncaught TypeError: Failed to parse import map: not an object",
            "Uncaught TypeError: Failed to parse import map: \"imports\" top-level key must be a JSON object.",
            "Uncaught TypeError: Failed to parse import map: the value of the scope with prefix \"./s/\" must be a JSON object.",
        ]
    );
    let w = e.import_map(
        r#"{"imports": {"": "./a.js", "a": "b", "c/": "./c", "d": 1, "e": ""}, "integrity": {"lib": "sha384-x", "./i.js": 2}}"#,
    );
    assert_eq!(
        w,
        [
            "Ignored an import map key \"\": specifier keys cannot be the empty string.",
            "Ignored an import map value of \"a\": Bare specifier: b",
            "Ignored an import map value of \"c/\": Since specifierKey ended in a slash, so must the address: ./c",
            "Ignored an import map value of \"d\": Invalid value type.",
            "Ignored an import map value of \"e\": Invalid URL: ",
            "Ignored an import map value of \"lib\": Integrity key is not a valid absolute URL or relative URL starting with '/', './', or '../'",
            "Ignored an import map value of \"./i.js\": Integrity value is not a string.",
        ]
    );
    // Неизвестный ключ верхнего уровня: Blink 157 шаг 9 не делает
    // (`import_map.cc:398`, TODO) — без предупреждения.
    assert!(e.import_map(r#"{"imports": {}, "imprts": {"x": "./x.js"}}"#).is_empty());
}

#[test]
fn import_map_merge_drops_conflicting_rules() {
    let mut e = env(&[("a1.js", "export default 1;"), ("p/q.js", "export default 'q';")]);
    assert!(e.import_map(r#"{"imports": {"a": "./a1.js"}, "integrity": {"./a1.js": "sha256-x"}}"#).is_empty());
    e.inline("import a from 'a'; import q from './p/q.js'; globalThis.r = a + q;");
    e.run_last();
    assert_eq!(e.get("r"), "1q");
    let w = e.import_map(
        r#"{"imports": {"a": "./a2.js", "b": "./b.js", "./p/": "./other/"}, "scopes": {"./": {"a": "./a3.js", "z": "./z.js"}}, "integrity": {"./a1.js": "sha256-y"}}"#,
    );
    assert_eq!(
        w,
        [
            "An import map scope rule for specifier 'a' was removed, as it conflicted with already resolved module specifiers.",
            "An import map integrity rule for url 'https://a.test/dir/a1.js' was removed, as it conflicted with already defined integrity rules.",
            "An import map rule for specifier 'a' was removed, as it conflicted with already resolved module specifiers.",
            format!("An import map rule for specifier '{BASE}p/' was removed, as it conflicted with already resolved module specifiers.").as_str(),
        ]
    );
    assert_eq!(
        e.import_map(r#"{"imports": {"b": "./b2.js"}}"#),
        ["An import map rule for specifier 'b' was removed, as it conflicted with an existing rule."]
    );
    assert!(errors().is_empty(), "{:?}", errors());
}

/// «resolved module set» пополняет только разрешение с итогом: «голый»
/// спецификатор без правила — нет (поздняя карта с правилом для него действует);
/// правило, заблокированное картой (`null`), — да, как у Blink 157
/// (`ModulatorImplBase::ResolveModuleSpecifier`: `result` — пустой `KURL`, шаг 13.1
/// выполняется), и поздняя карта его не перекрывает.
#[test]
fn resolved_set_after_failed_resolution() {
    let mut e = env(&[("lib.js", "export default 'lib';")]);
    assert_eq!(
        e.import_map(r#"{"imports": {"blk": null}}"#),
        ["Ignored an import map value of \"blk\": Invalid value type."]
    );
    e.inline("import('lib').then(() => globalThis.r1 = 'ok', e => globalThis.r1 = e.name); import('blk').catch(e => globalThis.r2 = e.name);");
    e.run_last();
    assert_eq!(e.get("r1 + ' ' + r2"), "TypeError TypeError");
    assert!(fetched().is_empty(), "{:?}", fetched());
    assert_eq!(
        e.import_map(r#"{"imports": {"lib": "./lib.js", "blk": "./lib.js"}}"#),
        ["An import map rule for specifier 'blk' was removed, as it conflicted with already resolved module specifiers."]
    );
    e.inline("import('lib').then(m => globalThis.r3 = m.default); import('blk').catch(e => globalThis.r4 = e.name);");
    e.run_last();
    assert_eq!(e.get("r3 + ' ' + r4"), "lib TypeError");
    assert!(errors().is_empty(), "{:?}", errors());
}

#[test]
fn referrer_and_fetch_options_propagate() {
    let mut e = env(&[
        ("main.js", "import './a.js'; globalThis.p = import('./d.js');"),
        ("a.js", "import './sub/b.js';"),
        ("sub/b.js", ""),
        ("d.js", ""),
        ("i.js", ""),
    ]);
    let options = FetchOptions { include_credentials: true, referrer_policy: "no-referrer".into() };
    assert!(e.fetch_with("main.js", options));
    e.run_last();
    e.inline("import './i.js';");
    let reqs = REQUESTS.with(|r| r.borrow().clone());
    assert_eq!(
        reqs,
        [
            "main.js <- client include no-referrer",
            "a.js <- main.js include no-referrer",
            "sub/b.js <- a.js include no-referrer",
            "d.js <- main.js include no-referrer",
            "i.js <-  same-origin ",
        ]
    );
}
