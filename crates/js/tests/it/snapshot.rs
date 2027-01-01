//! Снимок контекста (ADR 007): построение и запуск в одном процессе и в
//! дочернем, таблица внешних ссылок, флаги, ошибки построения.
#![forbid(unsafe_code)]

use crate::snap;

use snap::{IFACES, PAGE, ev, item, refs, run};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Instant;
use untra_js::{Fallible, Runtime, testing};
use untra_js_core::glue::{self, snapshot};
use untra_js_core::v8::{self, FunctionCallbackArguments, Local, PinScope, Value};

const LAZY: u32 = 10;

fn init() {
    untra_js::init(untra_js::InitOptions::default());
}

/// Снимок с контекстом `snap::context` (строится один раз на процесс; до
/// создания `Runtime` на потоке).
fn blob() -> &'static [u8] {
    static BLOB: OnceLock<&'static [u8]> = OnceLock::new();
    init();
    BLOB.get_or_init(|| {
        let b = snapshot::build(refs(), |s| snap::context(s, LAZY));
        Box::leak(b.into_boxed_slice())
    })
}

fn from_snapshot() -> Runtime {
    snapshot::runtime_from_snapshot(blob(), refs()).unwrap()
}

/// Сценарий страницы без снимка (вариант C).
fn page_without_snapshot() -> String {
    init();
    let mut rt = Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = snap::context(hs, LAZY);
        ev(&mut v8::ContextScope::new(hs, ctx), PAGE)
    })
}

fn page_from_snapshot(rt: &mut Runtime) -> String {
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = snapshot::context_from_snapshot(hs);
        let s = &mut v8::ContextScope::new(hs, ctx);
        assert!(glue::context_mark(s, 1), "отметка снимка потеряна");
        assert!(!glue::context_mark(s, 2));
        ev(s, PAGE)
    })
}

#[test]
fn snapshot_page_matches_no_snapshot() {
    let mut rt = from_snapshot();
    let got = page_from_snapshot(&mut rt);
    drop(rt);
    let want = page_without_snapshot();
    assert_eq!(got, want);
    assert!(want.contains("|17|got:x|Thing|0|1|TypeError|"), "{want}");
    assert!(want.contains("lazy3:3|lazy0:0|lazy9:9"), "{want}");
}

/// Собственные ключи глобального объекта контекста клея.
fn global_keys(s: &mut PinScope<'_, '_>) -> Vec<String> {
    ev(s, "Object.getOwnPropertyNames(globalThis).join()")
        .split(',')
        .map(str::to_owned)
        .collect()
}

/// Расхождение путей, которое ядро не исправляет (находка для клея, ADR 019):
/// глобальные V8, зависящие от флагов (`Temporal`, `WebAssembly`,
/// `SharedArrayBuffer` и др.), при построении снимка не ставятся и добавляются
/// при создании контекста из снимка — в конец порядка ключей, после свойств
/// клея. Набор ключей и порядок остальных — те же.
#[test]
fn snapshot_global_key_order_differs_only_by_experimental_globals() {
    let mut rt = from_snapshot();
    let snap_keys = rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = snapshot::context_from_snapshot(hs);
        global_keys(&mut v8::ContextScope::new(hs, ctx))
    });
    drop(rt);
    init();
    let mut rt = Runtime::new();
    let keys = rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = snap::context(hs, LAZY);
        global_keys(&mut v8::ContextScope::new(hs, ctx))
    });
    let (mut a, mut b) = (snap_keys.clone(), keys.clone());
    a.sort();
    b.sort();
    assert_eq!(a, b, "набор ключей");
    let moved: Vec<&String> = snap_keys
        .iter()
        .skip_while(|k| *k != "origValues")
        .skip(1)
        .collect();
    // V8 152.2.0: Temporal, SuppressedError, DisposableStack,
    // AsyncDisposableStack, Float16Array, SharedArrayBuffer, WebAssembly.
    assert!(moved.iter().any(|k| *k == "Temporal"), "{snap_keys:?}");
    assert!(moved.iter().any(|k| *k == "WebAssembly"), "{snap_keys:?}");
    let without = |v: &[String]| {
        v.iter()
            .filter(|k| !moved.contains(k))
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(without(&snap_keys), without(&keys));
}

#[test]
fn snapshot_wraps_and_provider_and_bind_global() {
    fn other<'s>(
        _s: &mut PinScope<'s, '_>,
        _a: FunctionCallbackArguments<'s>,
    ) -> Fallible<Option<Local<'s, Value>>> {
        Ok(None)
    }
    fn provider(s: &mut PinScope<'_, '_>, name: &'static str) -> Fallible<()> {
        if glue::interface_template(s, name).is_none() {
            assert_eq!(name, "Other", "поставщик для интерфейса из снимка");
            let t = glue::function_template(s, other, 0, None);
            glue::register_interface(s, name, t);
        }
        Ok(())
    }
    let mut rt = from_snapshot();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        // Шаблоны снимка попадают в реестр с первым контекстом снимка.
        assert!(glue::interface_template(hs, "Thing").is_none());
        glue::set_interface_provider(hs, provider);
        let ctx = snapshot::context_from_snapshot(hs);
        let s = &mut v8::ContextScope::new(hs, ctx);
        assert!(glue::interface_template(s, "Thing").is_some());
        // Обёртка по шаблону из снимка: поставщик доводит пару, шаблон тот же.
        let gc = item(s, "Thing");
        let o = glue::to_js(s, gc);
        let k = v8::String::new(s, "w").unwrap();
        ctx.global(s).set(s, k.into(), o.into());
        assert_eq!(
            ev(s, "w instanceof Thing && w.twice(1) === 15 && w.name"),
            "got:undefined"
        );
        let back = glue::unwrap_any(s, o).and_then(|a| a.downcast::<snap::Item>());
        assert!(back.is_some_and(|b| untra_js::Gc::ptr_eq(b, gc)));
        // Интерфейс не из снимка — от поставщика.
        let gc = item(s, "Other");
        let o = glue::to_js(s, gc);
        assert!(glue::interface_template(s, "Other").is_some());
        assert!(o.is_api_wrapper());
        // Объект за глобальным объектом контекста из снимка.
        let win = item(s, "Window");
        glue::bind_global(s, ctx, win);
        let g = ctx.global(s);
        let back = glue::unwrap_any(s, g).and_then(|a| a.downcast::<snap::Item>());
        assert!(back.is_some_and(|b| untra_js::Gc::ptr_eq(b, win)));
        testing::collect_garbage(glue::cx(s));
        assert_eq!(ev(s, "w.twice(2)"), "16");
    });
}

#[test]
fn snapshot_contexts_are_independent() {
    let mut rt = from_snapshot();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let a = snapshot::context_from_snapshot(hs);
        let b = snapshot::context_from_snapshot(hs);
        let ta = {
            let s = &mut v8::ContextScope::new(hs, a);
            assert_eq!(ev(s, "globalThis.x = 1; lazy2 = 'mine'; Thing.y = 2; lazy2"), "mine");
            assert!(glue::context_mark(s, 1));
            assert!(!glue::context_mark(s, 5));
            run(s, "Thing")
        };
        let s = &mut v8::ContextScope::new(hs, b);
        let k = v8::String::new(s, "ta").unwrap();
        b.global(s).set(s, k.into(), ta);
        assert_eq!(
            ev(s, "[typeof x, lazy2, String(Thing.y), ta !== Thing].join()"),
            "undefined,lazy2:2,undefined,true"
        );
        assert!(glue::context_mark(s, 1));
        assert!(!glue::context_mark(s, 5), "отметка чужого контекста");
        // Чистый контекст того же изолята — без клея.
        let c = glue::new_context(s, None);
        let s = &mut v8::ContextScope::new(s, c);
        assert_eq!(ev(s, "typeof Thing + typeof lazy0"), "undefinedundefined");
        assert!(!glue::context_mark(s, 1));
    });
}

/// Контекст из снимка на прежнем глобальном прокси (Blink
/// `V8ContextSnapshot::CreateContextFromSnapshot` с `global_proxy_` при навигации):
/// прокси тот же, глобальный объект, отметки и интерфейсы — как у нового контекста
/// снимка; размер прокси сверяется с контекстом снимка.
#[test]
fn snapshot_context_reuses_global_proxy() {
    let mut rt = from_snapshot();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let a = snapshot::context_from_snapshot(hs);
        let proxy = a.global(hs);
        {
            let s = &mut v8::ContextScope::new(hs, a);
            assert_eq!(ev(s, "globalThis.x = 1; lazy2 = 'mine'; Thing.y = 2; lazy2"), "mine");
            assert!(!glue::context_mark(s, 5));
        }
        let b = snapshot::context_from_snapshot_reusing(hs, a);
        assert!(b.global(hs) == proxy, "прокси тот же");
        {
            let s = &mut v8::ContextScope::new(hs, b);
            assert_eq!(
                ev(s, "[typeof x, lazy2, String(Thing.y), globalThis === this].join()"),
                "undefined,lazy2:2,undefined,true"
            );
            assert!(glue::context_mark(s, 1), "отметка снимка потеряна");
            assert!(!glue::context_mark(s, 5), "отметка прежнего контекста");
        }
        // Обычный контекст на прокси снимка (размер тот же — без полей), и обратно.
        let c = glue::new_context_reusing(hs, None, b);
        assert!(c.global(hs) == proxy);
        {
            let s = &mut v8::ContextScope::new(hs, c);
            assert_eq!(ev(s, "typeof Thing + typeof lazy0"), "undefinedundefined");
            assert!(!glue::context_mark(s, 1));
        }
        let d = snapshot::context_from_snapshot_reusing(hs, c);
        assert!(d.global(hs) == proxy);
        let s = &mut v8::ContextScope::new(hs, d);
        assert_eq!(ev(s, "typeof Thing + ':' + lazy3"), "function:lazy3:3");
        // Прокси другого размера — паника до V8, контекст не тронут.
        let t = v8::ObjectTemplate::new(s);
        t.set_internal_field_count(2);
        let other = glue::new_context(s, Some(t));
        let r = catch_unwind(AssertUnwindSafe(|| snapshot::context_from_snapshot_reusing(s, other)));
        assert!(r.is_err());
        assert!(other.global(s).get_creation_context(s).is_some_and(|c| c == other));
    });
    drop(rt);
    // Не из снимка — паника.
    init();
    let mut rt = Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let a = glue::new_context(hs, None);
        let r = catch_unwind(AssertUnwindSafe(|| snapshot::context_from_snapshot_reusing(hs, a)));
        assert!(r.is_err());
    });
}

#[test]
fn snapshot_rejects_mismatched_refs_and_garbage() {
    let b = blob();
    let fewer = snapshot::ExternalRefs::new()
        .callback(snap::ctor)
        .data_callback(snap::twice)
        .callback(snap::getter);
    let e = snapshot::runtime_from_snapshot(b, fewer).err().unwrap();
    assert!(
        matches!(&e, snapshot::SnapshotError::ExternalRefs { index: 3, .. }),
        "{e}"
    );
    let swapped = snapshot::ExternalRefs::new()
        .data_callback(snap::twice)
        .callback(snap::ctor)
        .callback(snap::getter)
        .lazy(snap::lazy_value);
    let e = snapshot::runtime_from_snapshot(b, swapped).err().unwrap();
    assert!(e.to_string().contains("записи 0"), "{e}");
    let e = snapshot::runtime_from_snapshot(b"not a snapshot at all", refs())
        .err()
        .unwrap();
    assert!(matches!(e, snapshot::SnapshotError::Format(_)), "{e}");
    let cut: &'static [u8] = Box::leak(b[..40].to_vec().into_boxed_slice());
    let e = snapshot::runtime_from_snapshot(cut, refs()).err().unwrap();
    assert!(matches!(e, snapshot::SnapshotError::Format(_)), "{e}");
    // Блоб V8 обрезан (в том числе короче смещения строки версии внутри
    // блоба) или испорчен одним байтом — ошибка до передачи V8, не падение.
    for keep in [b.len() - 1, b.len() - 4096, b.len() / 2] {
        let cut: &'static [u8] = Box::leak(b[..keep].to_vec().into_boxed_slice());
        let e = snapshot::runtime_from_snapshot(cut, refs()).err().unwrap();
        assert!(e.to_string().contains("длина блоба"), "{e}");
    }
    // Обрезка сразу за заголовком: от блоба остаются байты (раньше — `CHECK`
    // в `StartupData::is_valid`).
    let mut blob_cut = 0;
    for keep in (8..8192).step_by(8) {
        let cut: &'static [u8] = Box::leak(b[..keep].to_vec().into_boxed_slice());
        let e = snapshot::runtime_from_snapshot(cut, refs()).err().unwrap();
        assert!(matches!(e, snapshot::SnapshotError::Format(_)), "{e}");
        blob_cut += usize::from(e.to_string().contains("длина блоба"));
    }
    assert!(blob_cut > 0, "заголовок длиннее 8 КБ: обрезка блоба не проверена");
    for at in [b.len() - 1, b.len() / 2 + 1, b.len() - b.len() / 4] {
        let mut v = b.to_vec();
        v[at] ^= 0x40;
        let bad: &'static [u8] = Box::leak(v.into_boxed_slice());
        let e = snapshot::runtime_from_snapshot(bad, refs()).err().unwrap();
        assert!(e.to_string().contains("хеш блоба"), "{e}");
    }
    // После отказов изолят из снимка создаётся.
    drop(from_snapshot());
}

fn panic_text(r: std::thread::Result<Vec<u8>>) -> String {
    let p = r.expect_err("построение должно упасть");
    p.downcast_ref::<String>()
        .cloned()
        .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_default()
}

/// Построение с ошибкой — на своём потоке: изолят создателя остаётся.
fn failing_build(f: fn(&mut PinScope<'_, '_>)) -> String {
    init();
    std::thread::spawn(move || {
        panic_text(catch_unwind(AssertUnwindSafe(|| {
            snapshot::build(refs(), |s| {
                let ctx = glue::new_context(s, None);
                f(&mut v8::ContextScope::new(s, ctx));
                ctx
            })
        })))
    })
    .join()
    .unwrap()
}

fn unlisted<'s>(
    _s: &mut PinScope<'s, '_>,
    _a: FunctionCallbackArguments<'s>,
) -> Fallible<Option<Local<'s, Value>>> {
    Ok(None)
}

fn unlisted_lazy<'s>(
    _s: &mut PinScope<'s, '_>,
    _n: Local<'s, v8::Name>,
    _d: u32,
) -> Fallible<Option<Local<'s, Value>>> {
    Ok(None)
}

#[test]
fn snapshot_build_rejects_unlisted_callbacks_and_wrappers() {
    let m = failing_build(|s| {
        glue::function_template(s, unlisted, 0, None);
    });
    assert!(m.contains("unlisted") && m.contains("не внесён в таблицу"), "{m}");
    let m = failing_build(|s| {
        glue::function(s, unlisted, 0);
    });
    assert!(m.contains("не внесён в таблицу"), "{m}");
    let m = failing_build(|s| {
        // Тот же тип, другой вид: колбэк с данными не из таблицы.
        glue::function_with_data(s, snap::twice, 1, 0);
        let g = s.get_current_context().global(s);
        let k = v8::String::new(s, "z").unwrap();
        glue::lazy_data_property(s, g, k.into(), unlisted_lazy, 0, v8::PropertyAttribute::NONE);
    });
    assert!(m.contains("unlisted_lazy"), "{m}");
    let m = failing_build(|s| {
        struct Unlisted;
        impl glue::Collection for Unlisted {
            const INTERFACE: &'static str = "Unlisted";
            const INDEXED: bool = true;
            const NAMED: bool = false;
        }
        let t = v8::ObjectTemplate::new(s);
        glue::collection::<Unlisted>(s, t, 0);
    });
    assert!(m.contains("Unlisted") && m.contains("Collection") && m.contains("не внесён в таблицу"), "{m}");
    let m = failing_build(|s| {
        snap::templates(s);
        let gc = item(s, "Thing");
        glue::to_js(s, gc);
    });
    assert!(m.contains("обёртка Thing при построении"), "{m}");
    let m = failing_build(|s| {
        let ctx = s.get_current_context();
        let w = item(s, "Window");
        glue::bind_global(s, ctx, w);
    });
    assert!(m.contains("обёртка Window"), "{m}");
    let m = failing_build(|s| {
        let o = v8::Object::new(s);
        std::mem::forget(glue::GlobalRef::new(s, o));
    });
    assert!(m.contains("пережили построение"), "{m}");
}

/// Коллекция по шаблону снимка: перехватчики из таблицы внешних ссылок.
#[test]
fn snapshot_collection_matches_no_snapshot() {
    let page = |s: &mut PinScope<'_, '_>| {
        let gc = item(s, "Coll");
        let o = glue::to_js(s, gc);
        let g = s.get_current_context().global(s);
        let k = v8::String::new(s, "c").unwrap();
        g.set(s, k.into(), o.into());
        let gc = item(s, "Coll2");
        let o = glue::to_js(s, gc);
        let k = v8::String::new(s, "d").unwrap();
        g.set(s, k.into(), o.into());
        ev(s, snap::COLL_PAGE)
    };
    let mut rt = from_snapshot();
    let got = rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = snapshot::context_from_snapshot(hs);
        page(&mut v8::ContextScope::new(hs, ctx))
    });
    drop(rt);
    init();
    let mut rt = Runtime::new();
    let want = rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = snap::context(hs, LAZY);
        page(&mut v8::ContextScope::new(hs, ctx))
    });
    assert_eq!(got, want);
    assert_eq!(want, "i0:5|i1:5||n:5|0,1|0,1,n|false|true|0,1,2|20|0");
}

#[test]
fn external_refs_reject_duplicates() {
    let r = catch_unwind(|| refs().callback(snap::ctor));
    assert!(r.is_err());
    let r = catch_unwind(|| refs().collection::<snap::Coll>());
    assert!(r.is_err());
    let r = catch_unwind(|| {
        fn lazy<F: glue::LazyCallback>(f: F) -> F {
            f
        }
        let a = lazy(|_s, _n, _d| Ok(None));
        let b = lazy(|_s, _n, _d| Ok(Some(v8::undefined(_s).into())));
        snapshot::ExternalRefs::new().lazy(a).lazy(b)
    });
    assert!(r.is_err(), "два замыкания одной функции различимы только по адресу");
}

fn react_ok<'s>(cx: &mut untra_js::Scope<'s, '_>, a: &untra_js::Args<'s>) -> Fallible<untra_js::JsValue<'s>> {
    let t = a.get(0).to_string_lossy(cx);
    Ok(untra_js::JsValue::string(cx, &format!("ok:{t}")))
}

fn react_err<'s>(cx: &mut untra_js::Scope<'s, '_>, a: &untra_js::Args<'s>) -> Fallible<untra_js::JsValue<'s>> {
    let t = a.get(0).to_string_lossy(cx);
    Ok(untra_js::JsValue::string(cx, &format!("err:{t}")))
}

fn promise<'s>(s: &mut PinScope<'s, '_>, name: &str) -> untra_js::ScriptPromise<'s> {
    glue::js_value(run(s, name)).as_promise().expect("промис")
}

/// Реакции `ScriptPromise` на ожидающие промисы при построении снимка: тела
/// клея берутся из таблицы, внутреннее тело ядра («пропустить значение»
/// `upon_rejection`) — без участия клея; после запуска из снимка реакции
/// срабатывают.
#[test]
fn snapshot_keeps_promise_reactions() {
    init();
    let refs = || snapshot::ExternalRefs::new().native(react_ok).native(react_err);
    let b = snapshot::build(refs(), |s| {
        let ctx = glue::new_context(s, None);
        let cs = &mut v8::ContextScope::new(s, ctx);
        run(
            cs,
            "globalThis.st = {}; for (const k of 'abcde') globalThis[k] = new Promise((res, rej) => st[k] = { res, rej }); 0",
        );
        let g = glue::js_value(run(cs, "globalThis")).as_object().expect("глобальный");
        let u = untra_js::JsValue::undefined(glue::cx(cs));
        let (a, b, c) = (promise(cs, "a"), promise(cs, "b"), promise(cs, "c"));
        let (d, e) = (promise(cs, "d"), promise(cs, "e"));
        let derived = [
            ("da", a.then(glue::cx(cs), react_ok, react_err, u)),
            ("db", b.upon_fulfillment(glue::cx(cs), react_ok, u)),
            ("dc", c.upon_rejection(glue::cx(cs), react_err, u)),
            ("dd", d.upon_rejection(glue::cx(cs), react_err, u)),
            ("de", e.upon_fulfillment(glue::cx(cs), react_ok, u)),
        ];
        for (k, d) in derived {
            let d = d.expect("реакция");
            assert_eq!(g.create_data_property(glue::cx(cs), k, d.into()), Ok(true));
        }
        ctx
    });
    let b: &'static [u8] = Box::leak(b.into_boxed_slice());
    let mut rt = snapshot::runtime_from_snapshot(b, refs()).unwrap();
    let got = rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = snapshot::context_from_snapshot(hs);
        let s = &mut v8::ContextScope::new(hs, ctx);
        run(
            s,
            "st.a.res(1); st.b.res(2); st.c.rej(3); st.d.res(4); st.e.rej(5); globalThis.out = [];
             for (const k of ['da', 'db', 'dc', 'dd', 'de']) globalThis[k].then(v => out.push(k + '=' + v), e => out.push(k + '!' + e)); 0",
        );
        glue::microtask_checkpoint(s);
        ev(s, "out.join()")
    });
    assert_eq!(got, "da=ok:1,db=ok:2,dc=err:3,dd=4,de!5");
}

// --- Дочерний процесс: другие адреса (ASLR), другие флаги ---

const CHILD_FILE: &str = "UNTRA_SNAPSHOT_FILE";
const CHILD_FLAGS: &str = "UNTRA_SNAPSHOT_FLAGS";

fn child(flags: &str) -> String {
    // Свой файл на вызов: тесты с детьми идут параллельно в одном процессе.
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("untra-snapshot-{}-{n}.bin", std::process::id()));
    std::fs::write(&path, blob()).unwrap();
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "snapshot::snapshot_child_entry", "--ignored", "--nocapture"])
        .env(CHILD_FILE, &path)
        .env(CHILD_FLAGS, flags)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(out.status.success(), "{text}\n{}", String::from_utf8_lossy(&out.stderr));
    text.lines()
        .find_map(|l| l.strip_prefix("CHILD:"))
        .unwrap_or_else(|| panic!("нет ответа ребёнка: {text}"))
        .to_string()
}

#[test]
fn snapshot_runs_in_child_process() {
    let got = child("");
    assert_eq!(got, page_without_snapshot());
}

#[test]
fn snapshot_rejects_other_flags_in_child_process() {
    let got = child("--expose-gc");
    assert!(got.starts_with("ERR:снимок: флаги V8 «»"), "{got}");
}

/// Вход дочернего процесса (сам по себе ничего не делает).
#[test]
#[ignore]
fn snapshot_child_entry() {
    let Ok(path) = std::env::var(CHILD_FILE) else {
        return;
    };
    glue::init_with_flags(&std::env::var(CHILD_FLAGS).unwrap_or_default());
    let b: &'static [u8] = Box::leak(std::fs::read(path).unwrap().into_boxed_slice());
    match snapshot::runtime_from_snapshot(b, refs()) {
        Ok(mut rt) => println!("CHILD:{}", page_from_snapshot(&mut rt)),
        Err(e) => println!("CHILD:ERR:{e}"),
    }
}

// --- Замер (не ворота): `cargo test --release -p untra-js --test it -- --ignored snapshot::measure --nocapture` ---

#[test]
#[ignore]
fn measure_context_creation() {
    const N: u32 = 1000;
    const ROUNDS: u32 = 50;
    init();
    let t = Instant::now();
    let b = Box::leak(
        snapshot::build(refs(), |s| snap::context(s, N)).into_boxed_slice(),
    );
    let build = t.elapsed();
    let ms = |d: std::time::Duration| d.as_secs_f64() * 1000.0;

    let t = Instant::now();
    let mut rt = Runtime::new();
    let rt_c = t.elapsed();
    let (first_c, per_c) = rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let t = Instant::now();
        snap::context(hs, N);
        let first = t.elapsed();
        let t = Instant::now();
        for _ in 0..ROUNDS {
            v8::scope!(let s, &mut *hs);
            snap::context(s, N);
        }
        (first, t.elapsed() / ROUNDS)
    });
    drop(rt);

    let t = Instant::now();
    let mut rt = snapshot::runtime_from_snapshot(b, refs()).unwrap();
    let rt_s = t.elapsed();
    let (first_s, per_s) = rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let t = Instant::now();
        snapshot::context_from_snapshot(hs);
        let first = t.elapsed();
        let t = Instant::now();
        for _ in 0..ROUNDS {
            v8::scope!(let s, &mut *hs);
            snapshot::context_from_snapshot(s);
        }
        (first, t.elapsed() / ROUNDS)
    });
    println!(
        "снимок {} КБ, построение {:.1} мс; {N} ленивых, {} шаблонов\n\
         без снимка: Runtime {:.2} мс, первый контекст {:.2} мс, следующий {:.3} мс\n\
         со снимком: Runtime {:.2} мс, первый контекст {:.2} мс, следующий {:.3} мс",
        b.len() / 1024,
        ms(build),
        IFACES.len(),
        ms(rt_c),
        ms(first_c),
        ms(per_c),
        ms(rt_s),
        ms(first_s),
        ms(per_s),
    );
}
