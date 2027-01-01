//! Форма без поведения (ADR 018): доводка на контекст, узкий жадный набор,
//! пустой экземпляр и заглушки. Реализация `DomTypes` — тестовая: один тип на
//! все интерфейсы среза, члены не должны вызываться на пустых экземплярах.
//!
//! Тест собирает копию крейта (`src/conv.rs`, `src/shape.rs`) с привязками
//! всего IDL Chromium по своему срезу (`tests/shape.toml`): рост манифеста
//! страницы тест не трогает.
#![forbid(unsafe_code)]
// Копия крейта: часть таблиц и функций срезу теста не нужна.
#![allow(dead_code)]

#[path = "../src/conv.rs"]
mod conv;
#[path = "../src/reflect.rs"]
mod reflect;
#[path = "../src/shape.rs"]
mod shape;

include!(concat!(env!("OUT_DIR"), "/shape_test.rs"));

use shape::{ContextInfo, Platform, stub_hits};
use untra_js::{Fallible, Gc, GcCell, JsObject, JsValue, Member, Scope, Trace, Wrappable, WrapperSlot};
use untra_js_core::glue as js_glue;
use untra_js_core::v8::{self, PinScope};

#[derive(Trace)]
struct Obj {
    wrapper: WrapperSlot,
    #[no_trace]
    iface: &'static str,
    /// У окна — документ, у документа — корневой элемент.
    doc: Member<Obj>,
    /// Атрибуты содержимого элемента (хук `ContentAttributes`).
    #[no_trace]
    attrs: GcCell<Vec<(String, String)>>,
}

impl Wrappable for Obj {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        self.iface
    }
}

fn obj<'s>(cx: &mut Scope<'s, '_>, iface: &'static str) -> Gc<'s, Obj> {
    Gc::new(
        cx,
        Obj {
            wrapper: WrapperSlot::new(),
            iface,
            doc: Member::empty(),
            attrs: GcCell::new(Vec::new()),
        },
    )
}

struct T;

impl DomTypes for T {
    type Window = Obj;
    type EventTarget = Obj;
    type Node = Obj;
    type Document = Obj;
    type Event = Obj;
    type Element = Obj;
    type HTMLElement = Obj;
    type Request = Obj;
    type DedicatedWorkerGlobalScope = Obj;
}

fn never() -> ! {
    panic!("член реализации не вызывается в этом тесте")
}

impl EventTargetMethods<T> for Obj {
    fn add_event_listener<'s>(
        _: Gc<'s, Self>,
        _: &mut Scope<'s, '_>,
        _: String,
        _: Option<JsObject<'s>>,
        _: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        never()
    }
}
impl NodeMethods<T> for Obj {}
impl DocumentMethods<T> for Obj {
    fn document_element<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Obj>> {
        if let Some(e) = this.doc.get(cx) {
            return Some(e);
        }
        let e = obj(cx, "HTMLDivElement");
        this.doc.set(cx, Some(e));
        Some(e)
    }
}
impl ElementMethods<T> for Obj {
    fn get_attribute<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Option<String> {
        this.attrs.with(cx, |a| a.iter().find(|(k, _)| *k == name).map(|(_, v)| v.clone()))
    }
}
impl HTMLElementMethods<T> for Obj {}
impl DedicatedWorkerGlobalScopeMethods<T> for Obj {}

/// Макет хука: атрибуты в порядке добавления, URL — как есть.
impl reflect::ContentAttributes for Obj {
    fn content_attribute<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<String> {
        this.attrs.with(cx, |a| a.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone()))
    }
    fn set_content_attribute<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: String) {
        this.attrs.with(cx, |a| match a.iter_mut().find(|(k, _)| k == name) {
            Some(x) => x.1 = value,
            None => a.push((name.to_string(), value)),
        });
    }
    fn remove_content_attribute<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) {
        this.attrs.with(cx, |a| a.retain(|(k, _)| k != name));
    }
    fn resolve_url<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, url: &str) -> Option<String> {
        Some(url.to_string())
    }
    // Отражённые элементы форме не нужны: ссылок нет.
    fn element_attribute<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, _: &'static str) -> Option<untra_js::AnyGc<'s>> {
        None
    }
    fn set_element_attribute<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, _: &'static str, _: Option<untra_js::AnyGc<'s>>) {}
    fn element_array_attribute<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, _: &'static str) -> Option<Vec<untra_js::AnyGc<'s>>> {
        None
    }
    fn set_element_array_attribute<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, _: &'static str, _: Option<Vec<untra_js::AnyGc<'s>>>) {}
}
impl EventMethods<T> for Obj {
    fn type_<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> String {
        never()
    }
}
/// Макет: `method` — что реализация получила в `init` (`-` — члена нет).
impl RequestMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, _: RequestOrString<'s, T>, init: RequestInit<'s>) -> Fallible<Gc<'s, Self>> {
        let o = obj(cx, "Request");
        let method = init.method.unwrap_or_else(|| "-".into());
        o.attrs.with(cx, |a| a.push(("method".into(), method)));
        Ok(o)
    }
    fn method<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.attrs.with(cx, |a| a.iter().find(|(k, _)| k == "method").map(|(_, v)| v.clone()).unwrap_or_default())
    }
}
impl WindowMethods<T> for Obj {
    fn document<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Obj> {
        this.doc.get(cx).expect("у окна есть документ")
    }
    /// Макет: `[value, ...options.transfer]` — что дошло до реализации.
    fn structured_clone<'s>(
        _: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        value: JsValue<'s>,
        options: StructuredSerializeOptions<'s>,
    ) -> Fallible<JsValue<'s>> {
        let mut items = vec![value];
        items.extend(options.transfer.into_iter().map(JsValue::from));
        Ok(JsObject::array(cx, &items).into())
    }
}

/// Один изолят, `n` безопасных контекстов (как у `untra-page`: глобальный объект —
/// `Window` с документом); `f` — в каждом контексте по очереди.
fn contexts(n: usize, f: impl FnMut(&mut PinScope<'_, '_>, usize)) {
    contexts_with(&vec![true; n], f);
}

/// Один изолят (платформа хоста), контекст на каждый элемент `secure`.
fn contexts_with(secure: &[bool], mut f: impl FnMut(&mut PinScope<'_, '_>, usize)) {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = js_glue::runtime_pin(rs);
        let gt = crate::glue::install::<T>(hs, Platform::host(), crate::GlobalKind::Window).expect("установка");
        // Повторная установка: та же платформа — можно, другая — ошибка.
        assert!(crate::glue::install::<T>(hs, Platform::host(), crate::GlobalKind::Window).is_ok());
        let other = if Platform::host() == Platform::Win { Platform::Mac } else { Platform::Win };
        assert!(crate::glue::install::<T>(hs, other, crate::GlobalKind::Window).is_err());
        // ADR 018 п. 7: жадно — только `Window`, `EventTarget`, `Node`, `Document`.
        for name in ["Window", "EventTarget", "Node", "Document"] {
            assert!(
                js_glue::interface_template(hs, name).is_some(),
                "{name} не жадный"
            );
        }
        for name in ["Element", "HTMLElement", "Text", "Event", "HTMLDocument"] {
            assert!(
                js_glue::interface_template(hs, name).is_none(),
                "{name} жадный"
            );
        }
        for (i, &secure) in secure.iter().enumerate() {
            let ctx = js_glue::new_context(hs, Some(gt));
            let s = &mut v8::ContextScope::new(hs, ctx);
            let global = ctx.global(s);
            crate::glue::expose(s, global, ContextInfo { secure });
            let doc = obj(js_glue::cx(s), "HTMLDocument");
            let win = obj(js_glue::cx(s), "Window");
            win.doc.set(js_glue::cx(s), Some(doc));
            js_glue::bind_global(s, ctx, win);
            // Как `untra-page`: кэш `[CachedAccessor=kWindowDocument]` — документ окна.
            let key = js_glue::cached_accessor_key(s, shape::CACHED_WINDOW_DOCUMENT);
            let d = js_glue::to_js(s, doc);
            js_glue::set_cached_value(s, ctx, key, d.into());
            f(s, i);
        }
    });
}

/// ADR 043 п. 3: изолят вида `DedicatedWorkerGlobalScope` — интерфейсы и члены,
/// выставленные в `DedicatedWorker` (`[Exposed]` по `[Global]`), без окна.
#[test]
fn worker_global() {
    use crate::GlobalKind;
    let ok = |kind| crate::glue::interface_objects(kind).iter().copied().collect::<std::collections::BTreeSet<_>>();
    let (win, worker) = (ok(GlobalKind::Window), ok(GlobalKind::DedicatedWorkerGlobalScope));
    for n in ["Window", "Node", "Document", "webkitURL"] {
        assert!(!worker.contains(n), "{n} в воркере");
    }
    for n in ["DedicatedWorkerGlobalScope", "WorkerGlobalScope", "WorkerNavigator", "WorkerLocation"] {
        assert!(worker.contains(n) && !win.contains(n), "{n}: не только в воркере");
    }
    for n in ["Worker", "EventTarget", "Performance"] {
        assert!(worker.contains(n) && win.contains(n), "{n}: не в обоих");
    }
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = js_glue::runtime_pin(rs);
        let kind = GlobalKind::DedicatedWorkerGlobalScope;
        let gt = crate::glue::install::<T>(hs, Platform::host(), kind).expect("установка");
        // Вид — параметр изолята, как платформа: другой — ошибка, тот же — можно.
        assert!(crate::glue::install::<T>(hs, Platform::host(), kind).is_ok());
        assert!(crate::glue::install::<T>(hs, Platform::host(), GlobalKind::Window).is_err());
        // Жадный набор вида: `Node` и `Document` — только у окна.
        for (name, eager) in [("DedicatedWorkerGlobalScope", true), ("EventTarget", true), ("Window", false), ("Node", false)] {
            assert_eq!(js_glue::interface_template(hs, name).is_some(), eager, "{name}");
        }
        let ctx = js_glue::new_context(hs, Some(gt));
        let s = &mut v8::ContextScope::new(hs, ctx);
        let global = ctx.global(s);
        crate::glue::expose(s, global, ContextInfo { secure: true });
        let me = obj(js_glue::cx(s), "DedicatedWorkerGlobalScope");
        js_glue::bind_global(s, ctx, me);
        for (src, want) in [
            ("[typeof Window, typeof Document, typeof Node, typeof webkitURL].join()", "undefined,undefined,undefined,undefined"),
            ("[typeof WorkerNavigator, typeof WorkerLocation, typeof Worker].join()", "function,function,function"),
            ("Object.getPrototypeOf(globalThis) === DedicatedWorkerGlobalScope.prototype", "true"),
            // `trustedTypes` — член `WorkerGlobalScope`, а не выделенного воркера (и общего).
            (
                "[Object.getOwnPropertyNames(WorkerGlobalScope.prototype).includes('trustedTypes'), Object.getOwnPropertyNames(DedicatedWorkerGlobalScope.prototype).includes('trustedTypes')].join()",
                "true,false",
            ),
            ("Object.getPrototypeOf(DedicatedWorkerGlobalScope.prototype) === WorkerGlobalScope.prototype", "true"),
            ("Object.getPrototypeOf(WorkerGlobalScope.prototype) === EventTarget.prototype", "true"),
            // Член `[Exposed=Window]` интерфейса `(Window,Worker)` — только у окна.
            ("['now' in Performance.prototype, 'timing' in Performance.prototype].join()", "true,false"),
            ("Object.getOwnPropertyNames(globalThis).includes('Window')", "false"),
            // `[LegacyWindowAlias]` (WebIDL) — только на `Window`: у воркера `URL` без `webkitURL`.
            ("[typeof URL, 'webkitURL' in globalThis].join()", "function,false"),
        ] {
            assert_eq!(ev(s, src), want, "{src}");
        }
        // `[Exposed(Window F, DedicatedWorker G)]` — в воркере решает `G`.
        for (iface, feature) in PAIRS.iter().map(|&(i, _, w)| (i, w)) {
            let want = if untra_bindings::runtime_enabled(feature, untra_bindings::Platform::host()) { "function" } else { "undefined" };
            assert_eq!(ev(s, &format!("typeof {iface}")), want, "{iface} ({feature})");
        }
    });
}

/// Интерфейсы `[Exposed(Window F, DedicatedWorker G)]`: интерфейс, `F`, `G`.
const PAIRS: &[(&str, &str, &str)] = &[
    ("PerformanceScriptTiming", "StableBlinkFeatures", "LongAnimationFrameWorker"),
    ("Profiler", "ProfilerAPI", "ProfilerAPIForDedicatedWorker"),
];

/// Признак пары — в её глобальных: в окне решает `F` (в воркере — `G`,
/// `worker_global`); пары выбраны так, что `F` и `G` на платформе расходятся.
#[test]
fn exposed_pair_feature_window() {
    for &(iface, f, g) in PAIRS {
        let on = |n| untra_bindings::runtime_enabled(n, untra_bindings::Platform::host());
        assert_ne!(on(f), on(g), "{iface}: {f} и {g} совпадают — пара ничего не проверяет");
    }
    contexts(1, |s, _| {
        for &(iface, feature, _) in PAIRS {
            let want = if untra_bindings::runtime_enabled(feature, untra_bindings::Platform::host()) { "function" } else { "undefined" };
            assert_eq!(ev(s, &format!("typeof {iface}")), want, "{iface} ({feature})");
        }
        // `[LegacyWindowAlias]` — на окне.
        assert_eq!(ev(s, "webkitURL === URL"), "true");
    });
}

/// Окно не изменилось со вторым глобальным (ADR 043): интерфейсы окна и порядок
/// ключей `globalThis` — против списков сборки до него (`tests/data/`:
/// `INTERFACE_OBJECTS` и ключи `globalThis` дампа `harness/collect/shape.js`, по платформе;
/// порядок ключей — по шаблону и плану окна ADR 118, без перестановок `untra-page`).
#[test]
fn window_unchanged() {
    let lines = |t: &'static str| t.lines().collect::<Vec<_>>();
    let names = crate::glue::interface_objects(crate::GlobalKind::Window);
    assert_eq!(names, lines(include_str!("data/window_interfaces.txt")).as_slice());
    contexts(1, |s, _| {
        let keys = ev(s, "Object.getOwnPropertyNames(globalThis).join('\\n')");
        // `SharedArrayBuffer` (встроенный V8) у страницы снимает `untra-page`, не привязки.
        let keys: Vec<&str> = keys.lines().filter(|&k| k != "SharedArrayBuffer").collect();
        // Списки — ключи `globalThis` эталона shape платформы (`./x ref <платформа>/<версия>/
        // shape/objects/globalThis/k/<i>/0`) без `chrome` (ставит `untra-page`) и с четырьмя
        // встроенными V8 15.2 (`SuppressedError`, `DisposableStack`, `AsyncDisposableStack`,
        // `Float16Array`) сразу после `Temporal`, где их ставит движок: на места эталона их
        // переносит перенумерация `untra-page` (ADR 118 п. 3). Linux — без Bluetooth* и
        // BarcodeDetector, Windows — без BarcodeDetector.
        let want = match untra_bindings::Platform::host() {
            untra_bindings::Platform::Linux => include_str!("data/window_global_keys.linux.txt"),
            untra_bindings::Platform::Win => include_str!("data/window_global_keys.win.txt"),
            p => panic!("нет списка ключей окна для {p:?}"),
        };
        assert_eq!(keys, lines(want));
    });
}

fn ev(scope: &mut PinScope<'_, '_>, src: &str) -> String {
    v8::tc_scope!(let tc, scope);
    let s = v8::String::new(tc, src).unwrap();
    match v8::Script::compile(tc, s, None).and_then(|s| s.run(tc)) {
        Some(v) => v.to_rust_string_lossy(tc),
        None => {
            let e = tc.exception().map(|e| e.to_rust_string_lossy(tc));
            panic!("{src}: исключение {e:?}")
        }
    }
}

/// Исход вызова для страницы: `ok:<typeof>` или `Имя:сообщение`.
fn outcome(s: &mut PinScope<'_, '_>, call: &str) -> String {
    ev(
        s,
        &format!(
            "try {{ 'ok:' + typeof ({call}) }} catch (e) {{ e.constructor.name + ':' + e.message }}"
        ),
    )
}

/// Форма, которую задаёт доводка (`finish`), а не шаблон.
const FINISHED: &[&str] = &[
    // `__proto__` объекта интерфейса — объект родителя (жадный и ленивые).
    "Object.getPrototypeOf(HTMLElement) === Element",
    "Object.getPrototypeOf(Element) === Node",
    "Object.getPrototypeOf(Document) === Node",
    // Член группы контекста (`[SecureContext]`) — после `constructor`.
    "(k => k.indexOf('clipboard') > k.indexOf('constructor'))(Object.getOwnPropertyNames(Navigator.prototype))",
    // `@@unscopables` — объект без прототипа.
    "Object.getPrototypeOf(Element.prototype[Symbol.unscopables]) === null",
    "Element.prototype[Symbol.unscopables].append === true",
    // Обёртка интерфейса вне жадного набора — шаблон от поставщика, доводка в контексте.
    "Object.getPrototypeOf(document) === HTMLDocument.prototype",
    "document.constructor === HTMLDocument && Object.getPrototypeOf(HTMLDocument) === Document",
    "Object.getOwnPropertyNames(document).includes('location')",
    "Object.getPrototypeOf(new Document()) === Document.prototype",
];

/// Правило `content/child/runtime_features.cc`: `LegacyAbstractRange` — строгая
/// инверсия `OpaqueRange` (стабилен): контейнеры — у `NodeRange`, предка
/// `Range` и `StaticRange`, а не у `AbstractRange`.
#[test]
fn runtime_features_rules_apply() {
    contexts(1, |s, _| {
        let has = |s: &mut PinScope<'_, '_>, o: &str| {
            ev(
                s,
                &format!(
                    "['startContainer', 'endContainer'].map(k => Object.hasOwn({o}.prototype, k) + ':' + (k in {o}.prototype)).join()"
                ),
            )
        };
        assert_eq!(has(s, "AbstractRange"), "false:false,false:false");
        assert_eq!(has(s, "NodeRange"), "true:true,true:true");
        assert_eq!(has(s, "StaticRange"), "false:true,false:true");
        assert_eq!(ev(s, "Object.getPrototypeOf(Range.prototype) === NodeRange.prototype"), "true");
    });
}

#[test]
fn every_context_gets_the_same_shape() {
    let mut seen: Vec<String> = Vec::new();
    contexts(2, |s, i| {
        for e in FINISHED {
            assert_eq!(ev(s, e), "true", "контекст {i}: {e}");
        }
        let keys = ev(
            s,
            "[Navigator, Element, HTMLElement, Document, HTMLDocument, EventTarget]
               .map(c => Reflect.ownKeys(c).concat(Reflect.ownKeys(c.prototype)).map(String).join()).join(';')",
        );
        seen.push(keys);
    });
    assert_eq!(seen[0], seen[1], "форма во втором контексте другая");
}

/// ADR 060: изолированный мир окна (Blink `DOMWrapperWorld`, Playwright
/// `Page.createIsolatedWorld`) — свой контекст на те же шаблоны, `Window` и документ:
/// форма глобального как у главного мира, свои объекты интерфейсов и свои обёртки
/// (свойство обёртки одного мира другому не видно).
#[test]
fn isolated_world_same_shape_own_wrappers() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = js_glue::runtime_pin(rs);
        let gt = crate::glue::install::<T>(hs, Platform::host(), crate::GlobalKind::Window).expect("установка");
        let main = js_glue::new_context(hs, Some(gt));
        let world = js_glue::new_world(hs);
        let iso = js_glue::new_context_in_world(hs, Some(gt), world);
        let s = &mut v8::ContextScope::new(hs, main);
        let doc = obj(js_glue::cx(s), "HTMLDocument");
        let win = obj(js_glue::cx(s), "Window");
        win.doc.set(js_glue::cx(s), Some(doc));
        let mut docs = Vec::new();
        for ctx in [main, iso] {
            let s = &mut v8::ContextScope::new(s, ctx);
            let global = ctx.global(s);
            crate::glue::expose(s, global, ContextInfo { secure: true });
            js_glue::bind_global(s, ctx, win);
            let key = js_glue::cached_accessor_key(s, shape::CACHED_WINDOW_DOCUMENT);
            let d = js_glue::to_js(s, doc);
            js_glue::set_cached_value(s, ctx, key, d.into());
            docs.push(d);
        }
        assert!(docs[0] != docs[1], "документ в мирах — разные обёртки");
        let keys = "Object.getOwnPropertyNames(globalThis).join()";
        let probe = "[Object.getPrototypeOf(document) === HTMLDocument.prototype, typeof document.mark].join()";
        let main_keys = ev(s, keys);
        let main_view = ev(s, &format!("document.mark = 1; {probe}"));
        let (iso_keys, iso_view) = {
            let s = &mut v8::ContextScope::new(s, iso);
            (ev(s, keys), ev(s, probe))
        };
        assert!(main_keys == iso_keys, "форма глобального мира другая");
        assert_eq!(main_view, "true,number");
        assert_eq!(iso_view, "true,undefined");
        // Прототип обёртки мира — из его контекста.
        let k = v8::String::new(s, "isoDoc").unwrap();
        main.global(s).set(s, k.into(), docs[1].into());
        assert_eq!(ev(s, "[isoDoc === document, Object.getPrototypeOf(isoDoc) === HTMLDocument.prototype].join()"), "false,false");
    });
}

/// `[SecureContext]` — по контексту, шаблоны общие: в небезопасном контексте того же
/// изолята нет члена экземпляра глобального (`caches`), члена прототипа из группы
/// контекста (`Navigator.prototype.serviceWorker`, интерфейс ленивый), объекта
/// интерфейса (`ServiceWorkerContainer`); порядок контекстов «безопасный,
/// небезопасный, безопасный» — доводка одного не протекает в другой.
#[test]
fn secure_context_is_per_context() {
    let probe = "[Object.hasOwn(globalThis, 'caches'), 'serviceWorker' in Navigator.prototype,
                  typeof ServiceWorkerContainer, typeof Navigator,
                  Reflect.ownKeys(Navigator.prototype).length]
                 .join()";
    let mut seen: Vec<String> = Vec::new();
    contexts_with(&[true, false, true], |s, _| seen.push(ev(s, probe)));
    let head = |v: &str| v.rsplit_once(',').map(|(h, _)| h.to_string()).unwrap_or_default();
    assert_eq!(head(&seen[0]), "true,true,function,function");
    assert_eq!(head(&seen[1]), "false,false,undefined,function");
    assert_eq!(seen[2], seen[0], "небезопасный контекст изменил форму следующего");
}

/// Член словаря `sequence<object>` (`StructuredSerializeOptions.transfer = []`,
/// WebIDL §3.2.21): массив и любое итерируемое — список объектов как есть;
/// не итерируемое и элемент не объект — `TypeError`; `undefined`, пропуск члена
/// и пропуск словаря — значение по умолчанию (пустой список).
#[test]
fn dictionary_sequence_of_objects() {
    contexts(1, |s, _| {
        ev(s, "globalThis.a = {}; globalThis.b = [];");
        for (call, want) in [
            ("(r => r.length === 3 && r[0] === 1 && r[1] === a && r[2] === b)(structuredClone(1, {transfer: [a, b]}))", "true"),
            ("(r => r.length === 2 && r[1] === a)(structuredClone(1, {transfer: new Set([a])}))", "true"),
            (
                "(r => r.length === 3 && r[1] === a && r[2] === b)(structuredClone(1, {transfer: {*[Symbol.iterator]() { yield a; yield b; }}}))",
                "true",
            ),
            ("structuredClone(1, {transfer: undefined}).length", "1"),
            ("structuredClone(1, {}).length", "1"),
            ("structuredClone(1, undefined).length", "1"),
            ("structuredClone(1).length", "1"),
        ] {
            assert_eq!(ev(s, call), want, "{call}");
        }
        for (call, want) in [
            (
                "structuredClone(1, {transfer: 5})",
                "TypeError:Failed to execute 'structuredClone' on 'Window': Failed to read the 'transfer' property from 'StructuredSerializeOptions': The provided value cannot be converted to a sequence.",
            ),
            (
                "structuredClone(1, {transfer: {}})",
                "TypeError:Failed to execute 'structuredClone' on 'Window': Failed to read the 'transfer' property from 'StructuredSerializeOptions': The object must have a callable @@iterator property.",
            ),
            (
                "structuredClone(1, {transfer: [1]})",
                "TypeError:Failed to execute 'structuredClone' on 'Window': Failed to read the 'transfer' property from 'StructuredSerializeOptions': Failed to convert value to 'object'.",
            ),
        ] {
            assert_eq!(outcome(s, call), want, "{call}");
        }
    });
}

/// Отражённые атрибуты `Element`/`HTMLElement` по IDL Blink (`reflect = true`,
/// ADR 026): имена атрибутов содержимого (`[Reflect=class]`, `aria_*` → `aria-*`),
/// перечисляемые (`inputMode`, `popover`), `boolean` (`inert`); форма — как у
/// заглушек: те же ключи и дескрипторы прототипов. Ожидания — Chrome 157 (`./x chrome`).
#[test]
fn reflected_element_attributes() {
    contexts(1, |s, _| {
        ev(s, "globalThis.e = document.documentElement; 0");
        for (expr, want) in [
            ("Object.getPrototypeOf(e) === HTMLDivElement.prototype", "true"),
            ("(e.id = 'a', e.className = 'b c', e.title = 't', e.lang = 'en', e.ariaValueNow = '3', e.slot = 's', [e.id, e.className, e.title, e.lang, e.ariaValueNow, e.slot].join())", "a,b c,t,en,3,s"),
            ("['id', 'class', 'title', 'lang', 'aria-valuenow', 'slot'].map(n => e.getAttribute(n)).join()", "a,b c,t,en,3,s"),
            ("JSON.stringify([e.inputMode, e.popover, e.inert, e.accessKey])", "[\"\",null,false,\"\"]"),
            ("(e.inert = true, e.inputMode = 'TEXT', e.popover = '', [e.inert, e.inputMode, e.popover].join())", "true,text,auto"),
            ("(e.popover = 'x', e.popover)", "manual"),
            ("(e.popover = null, e.inert = false, JSON.stringify([e.popover, e.inert]))", "[null,false]"),
            (
                "(d => [d.get.name, d.set.name, d.get.length, d.set.length, d.enumerable, d.configurable].join())(Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'title'))",
                "get title,set title,0,1,true,true",
            ),
            ("Object.getOwnPropertyDescriptor(Element.prototype, 'id').get.call(document)", "Illegal invocation"),
            ("Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'title').set.call(e)", "Failed to set the 'title' property on 'HTMLElement': 1 argument required, but only 0 present."),
            // Без `[Reflect]` и не nullable — без проверки числа аргументов (Blink).
            ("Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'translate').set.call(e)", "undefined"),
            ("Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'autocapitalize').set.call(e)", "undefined"),
        ] {
            let got = ev(s, &format!("try {{ String({expr}) }} catch (x) {{ x.message }}"));
            assert_eq!(got, want, "{expr}");
        }
    });
}

/// Члены `[Global]` без `Signature`: получатель — экземпляр глобального
/// интерфейса, а не любой объект платформы; у реализованного — до преобразования
/// аргументов (WebIDL §3.7.6). `window` здесь — заглушка: атрибут с типом `[Global]`
/// отдаёт `undefined` (пустого экземпляра окна нет), поэтому дескриптор — с `globalThis`.
#[test]
fn global_member_receiver() {
    contexts(1, |s, _| {
        for (expr, want) in [
            ("alert.call(document)", "Illegal invocation"),
            ("Object.getOwnPropertyDescriptor(globalThis, 'name').get.call(document.documentElement)", "Illegal invocation"),
            ("(globalThis.n = 0, structuredClone.call(document, 1, {get transfer() { n++; return []; }}))", "Illegal invocation"),
            ("n", "0"),
            ("structuredClone.call(globalThis, 2)", "2"),
            ("structuredClone(3)", "3"),
            ("[alert(), alert.call(globalThis), alert.call(undefined)].join()", ",,"),
        ] {
            let got = ev(s, &format!("try {{ String({expr}) }} catch (x) {{ x.message }}"));
            assert_eq!(got, want, "{expr}");
        }
    });
}

/// Заглушка атрибута `[LegacyLenientThis]` (`HTMLElement.prototype.onmouseenter`,
/// обработчики не в срезе): чужой получатель — `undefined` до проверки числа
/// аргументов (WebIDL §3.7.6). Неизменяемый [[Prototype]] (WebIDL §3.7.3, §3.8.1;
/// HTML #location-setprototypeof): глобальный объект, прототипы `Window` и его
/// предков, `Location` — да; прочие прототипы — нет.
#[test]
fn lenient_this_stub_and_immutable_prototype() {
    contexts(1, |s, _| {
        ev(s, "globalThis.e = document.documentElement; globalThis.d = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'onmouseenter'); 0");
        for (expr, want) in [
            ("[d.get.call({}), d.set.call({}), d.set.call(document, null), d.get.call(e)].join()", ",,,"),
            ("d.set.call(e)", "Failed to set the 'onmouseenter' property on 'HTMLElement': 1 argument required, but only 0 present."),
            // Тип без варианта Rust (`ObservableArray<T>`): число аргументов сеттера —
            // по IDL, как Blink `make_check_argument_length` (не nullable, не словарь —
            // без проверки).
            ("Object.getOwnPropertyDescriptor(Document.prototype, 'adoptedStyleSheets').set.call(document)", "undefined"),
            (
                "[globalThis, Window.prototype, Object.getPrototypeOf(Window.prototype), EventTarget.prototype, location, Location.prototype].map(o => Reflect.setPrototypeOf(o, {})).join()",
                "false,false,false,false,false,false",
            ),
            (
                "[Node.prototype, Document.prototype, Event.prototype].map(o => (p => Reflect.setPrototypeOf(o, null) && Reflect.setPrototypeOf(o, p))(Object.getPrototypeOf(o))).join()",
                "true,true,true",
            ),
        ] {
            let got = ev(s, &format!("try {{ String({expr}) }} catch (x) {{ x.message }}"));
            assert_eq!(got, want, "{expr}");
        }
    });
}

/// `document.all` (HTML `#the-htmlallcollection-interface`, как Blink `interface.py`):
/// экземпляр `HTMLAllCollection` — [[IsHTMLDDA]] (`typeof` — `undefined`, `== null`),
/// вызов как функции — `legacycaller` операции `item` (здесь заглушка: `undefined`).
#[test]
fn html_all_collection_undetectable() {
    contexts(1, |s, _| {
        for (expr, want) in [
            ("typeof document.all", "undefined"),
            ("[document.all == null, document.all === undefined, !document.all, document.all ?? 1].join()", "true,false,true,[object HTMLAllCollection]"),
            ("[Object.getPrototypeOf(document.all) === HTMLAllCollection.prototype, document.all === document.all].join()", "true,true"),
            ("[document.all(0), document.all('x', 1), typeof document.all.item].join()", ",,function"),
            ("typeof document.documentElement", "object"),
        ] {
            let got = ev(s, &format!("try {{ String({expr}) }} catch (x) {{ x.message }}"));
            assert_eq!(got, want, "{expr}");
        }
    });
}

/// ADR 028: таблица `html_tag_names.json5` — интерфейс по умолчанию, `interfaceName`,
/// `JSInterfaceName`, класс без IDL (обёртка `HTMLElement`, как Chrome 157: `search`),
/// неизвестный тег и регистр.
#[test]
fn html_tag_interfaces() {
    contexts(1, |_, _| {
        for (tag, want) in [
            ("a", Some("HTMLAnchorElement")),
            ("div", Some("HTMLDivElement")),
            ("html", Some("HTMLHtmlElement")),
            ("blockquote", Some("HTMLQuoteElement")),
            ("bdi", Some("HTMLElement")),
            ("search", Some("HTMLElement")),
            ("applet", Some("HTMLUnknownElement")),
            ("foo", None),
            ("A", None),
            ("x-y", None),
        ] {
            assert_eq!(shape::html_element_interface(tag), want, "{tag}");
        }
        assert_eq!(shape::HTML_FALLBACK_INTERFACE, "HTMLUnknownElement");
    });
}

/// ADR 028: таблицы `svg_tag_names.json5` и `mathml_tag_names.json5` — имя по умолчанию по
/// `NameStyleConverter` (`feFuncA` → `SVGFEFuncAElement`), `interfaceName`,
/// `JSInterfaceName`, запасной `fallbackJSInterfaceName`; ожидания — Chrome 157
/// (`Object.prototype.toString` у `createElementNS`).
#[test]
fn svg_mathml_tag_interfaces() {
    contexts(1, |_, _| {
        for (tag, want) in [
            ("a", "SVGAElement"),
            ("svg", "SVGSVGElement"),
            ("path", "SVGPathElement"),
            ("g", "SVGGElement"),
            ("feBlend", "SVGFEBlendElement"),
            ("feFuncA", "SVGFEFuncAElement"),
            ("feDropShadow", "SVGFEDropShadowElement"),
            ("mpath", "SVGMPathElement"),
            ("tspan", "SVGTSpanElement"),
            ("animateColor", "SVGElement"),
            ("set", "SVGSetElement"),
            ("textPath", "SVGTextPathElement"),
            ("foreignObject", "SVGForeignObjectElement"),
            ("discard", "SVGElement"),
            ("PATH", "SVGElement"),
        ] {
            assert_eq!(shape::svg_element_interface(tag), want, "{tag}");
        }
        for tag in ["math", "mi", "a", "annotation-xml", "foo"] {
            assert_eq!(shape::mathml_element_interface(tag), "MathMLElement", "{tag}");
        }
    });
}

#[test]
fn empty_instance_and_stubs() {
    let count = |iface: &str, member: &str| {
        stub_hits()
            .iter()
            .find(|(i, m, _)| *i == iface && *m == member)
            .map_or(0, |h| h.2)
    };
    contexts(1, |s, _| {
        // ADR 018 п. 2: реализованный член предка на чужом и на пустом экземпляре.
        for this in ["new URLSearchParams()", "new EventTarget()"] {
            assert_eq!(
                outcome(
                    s,
                    &format!(
                        "EventTarget.prototype.addEventListener.call({this}, 'x', () => {{}})"
                    )
                ),
                "TypeError:Illegal invocation",
                "{this}"
            );
        }
        assert_eq!(
            outcome(
                s,
                "Object.getOwnPropertyDescriptor(Event.prototype, 'type').get.call(new UIEvent('x'))"
            ),
            "TypeError:Illegal invocation"
        );
        // Заглушка — `undefined`, срабатывание считается. Точное число — по журналу
        // потока (ADR 035): `stub_hits` общий на процесс, его растят и соседние тесты.
        let taken = |want: &[(&str, u32)]| {
            let got = shape::take_unimplemented();
            let got: Vec<(&str, u32)> = got.iter().map(|(n, c)| (n.as_str(), *c)).collect();
            assert_eq!(got, want);
        };
        shape::set_unimplemented_log(true);
        shape::take_unimplemented();
        let before = count("URLSearchParams", "sort");
        assert_eq!(
            outcome(s, "new URLSearchParams().sort()"),
            "ok:undefined"
        );
        taken(&[("URLSearchParams.constructor", 1), ("URLSearchParams.sort", 1)]);
        assert!(count("URLSearchParams", "sort") > before);
        // Член `Promise<T>` — промис (ожидающий); ошибка получателя — отклонённый.
        assert_eq!(ev(s, "new Response().text() instanceof Promise"), "true");
        taken(&[("Response.constructor", 1), ("Response.text", 1)]);
        ev(
            s,
            "Response.prototype.text.call({}).catch(e => globalThis.rejected = e.constructor.name + ':' + e.message)",
        );
        s.perform_microtask_checkpoint();
        assert_eq!(
            ev(s, "globalThis.rejected"),
            "TypeError:Failed to execute 'text' on 'Response': Illegal invocation"
        );
        // Непрошедший проверку счётчик не трогает.
        taken(&[]);
        shape::set_unimplemented_log(false);
        // Операция `Promise<T>`, перегруженная в IDL: число аргументов — до
        // получателя (диспетчер перегрузок Blink), в том числе когда выставлена
        // одна перегрузка; без перегрузок — получатель первым.
        let rejected = |s: &mut PinScope<'_, '_>, call: &str| {
            ev(
                s,
                &format!(
                    "globalThis.rejected = 'pending'; ({call}).catch(e => globalThis.rejected = e.message)"
                ),
            );
            s.perform_microtask_checkpoint();
            ev(s, "globalThis.rejected")
        };
        for (call, want) in [
            (
                "CookieStore.prototype.delete.call({})",
                "Failed to execute 'delete' on 'CookieStore': 1 argument required, but only 0 present.",
            ),
            (
                "NavigatorLogin.prototype.setStatus.call({})",
                "Failed to execute 'setStatus' on 'NavigatorLogin': 1 argument required, but only 0 present.",
            ),
            (
                "CookieStore.prototype.delete.call({}, 'x')",
                "Failed to execute 'delete' on 'CookieStore': Illegal invocation",
            ),
            (
                "CacheStorage.prototype.match.call({})",
                "Failed to execute 'match' on 'CacheStorage': Illegal invocation",
            ),
        ] {
            assert_eq!(rejected(s, call), want, "{call}");
        }
        // Счётчик странице не виден.
        assert_eq!(
            ev(
                s,
                "Reflect.ownKeys(globalThis).some(k => /^stub|hits$/i.test(String(k)))"
            ),
            "false"
        );
    });
}

/// Член словаря с условием «никогда» (`RequestInit.adAuctionHeaders`: признак
/// `AdInterestGroupAPI` выключен) отсутствует, как в Blink: не читается из
/// объекта, а словарь поддержан — `init` у `new Request(url, init)` доходит до
/// реализации. Остальные члены читаются по алфавиту, каждый один раз.
#[test]
fn dictionary_member_never_exposed_is_absent() {
    contexts(1, |s, _| {
        ev(
            s,
            "globalThis.reads = [];
             globalThis.init = new Proxy({method: 'POST', adAuctionHeaders: true}, {
               get(t, k, r) { if (typeof k === 'string') reads.push(k); return Reflect.get(t, k, r); },
             }); 0",
        );
        assert_eq!(ev(s, "new Request('https://a.test/', init).method"), "POST");
        assert_eq!(ev(s, "reads.includes('adAuctionHeaders')"), "false");
        assert_eq!(ev(s, "reads.includes('method') && reads.includes('signal') && reads.includes('body')"), "true");
        assert_eq!(ev(s, "reads.join() === [...reads].sort().join() && new Set(reads).size === reads.length"), "true");
        // Геттер члена «никогда» не исполняется; без `init` — значения по умолчанию.
        assert_eq!(
            ev(s, "new Request('https://a.test/', {get adAuctionHeaders() { throw new Error('read') }}).method"),
            "-"
        );
        assert_eq!(ev(s, "new Request('https://a.test/').method"), "-");
        assert_eq!(
            outcome(s, "new Request('https://a.test/', 5)"),
            "TypeError:Failed to construct 'Request': The provided value is not of type 'RequestInit'."
        );
    });
}

/// ADR 035: журнал «вызвано, но не реализовано» — выключен по умолчанию, пишет
/// метод, геттер, сеттер и конструктор-пустышку, отдаёт по убыванию и очищается.
#[test]
fn unimplemented_log() {
    const CALLS: &str = "const p = new URLSearchParams(); p.sort(); p.sort(); p.sort(); \
                         p.size; document.title = 'x'; 0";
    contexts(1, |s, _| {
        ev(s, CALLS);
        assert!(shape::take_unimplemented().is_empty(), "журнал выключен");
        shape::set_unimplemented_log(true);
        ev(s, &format!("{{ {CALLS} }}"));
        ev(s, "new URLSearchParams().sort()");
        // Ошибка проверки получателя — не срабатывание заглушки.
        assert_eq!(
            outcome(s, "URLSearchParams.prototype.sort.call({})"),
            "TypeError:Illegal invocation"
        );
        let want = [
            ("URLSearchParams.sort", 4),
            ("URLSearchParams.constructor", 2),
            ("Document.title", 1),
            ("URLSearchParams.size", 1),
        ];
        let got = shape::take_unimplemented();
        let got: Vec<(&str, u32)> = got.iter().map(|(n, c)| (n.as_str(), *c)).collect();
        assert_eq!(got, want);
        assert!(shape::take_unimplemented().is_empty(), "журнал очищен");
        shape::set_unimplemented_log(false);
        ev(s, "new URLSearchParams().sort()");
        assert!(shape::take_unimplemented().is_empty(), "журнал выключен");
        // Невыданные записи остаются этому изоляту.
        shape::set_unimplemented_log(true);
        ev(s, "new URLSearchParams(), 0");
    });
    // Новый изолят на том же потоке: флаг потока остаётся, записи прежнего — нет.
    contexts(1, |s, _| {
        assert!(shape::take_unimplemented().is_empty(), "журнал прежнего изолята");
        ev(s, "new URLSearchParams(), 0");
        assert_eq!(shape::take_unimplemented(), [("URLSearchParams.constructor".to_string(), 1)]);
    });
    shape::set_unimplemented_log(false);
}

/// Микробенчмарк горячего пути таблиц: `inherits` (поиск имени объекта и номер
/// обхода внутри отрезка предка). Не ворота: запуск
/// `cargo test --release -p untra-bindings --test shape inherits_speed -- --ignored --nocapture`.
#[test]
#[ignore = "микробенчмарк: запускать с --release -- --ignored --nocapture"]
fn inherits_speed() {
    use std::hint::black_box;
    const CALLS: u32 = 4_000_000;
    let pairs = [
        ("HTMLDivElement", "Node", true),
        ("HTMLDivElement", "EventTarget", true),
        ("Text", "Element", false),
        ("Document", "Node", true),
        ("HTMLInputElement", "HTMLElement", true),
        ("SVGSVGElement", "HTMLElement", false),
        ("AbortSignal", "EventTarget", true),
        ("Response", "Response", true),
    ];
    let pairs = pairs.map(|(a, b, w)| (a, shape::iface_no(b).expect("интерфейс"), w));
    let want = pairs.iter().filter(|p| p.2).count() as u32 * (CALLS / pairs.len() as u32);
    let mut best = f64::INFINITY;
    for _ in 0..5 {
        let t = std::time::Instant::now();
        let mut n = 0;
        for k in 0..CALLS {
            let (a, b, _) = pairs[k as usize % pairs.len()];
            if shape::inherits(black_box(a), black_box(b)) {
                n += 1;
            }
        }
        best = best.min(t.elapsed().as_nanos() as f64 / f64::from(CALLS));
        assert_eq!(n, want);
    }
    eprintln!("inherits: {best:.1} нс на вызов (лучший из 5 по {CALLS} вызовов)");
}
