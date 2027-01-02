//! Злоупотребления API untra-js (ADR 014): по тесту на найденный обход.
//!
//! Злоупотребление либо не компилируется (`tests/compile_fail/*.rs`,
//! проверяются `tests/compile_fail.rs` по коду ошибки и строке), либо
//! паникует до чтения памяти. Всё здесь идёт под стрессом GC: флаги V8 и полная
//! сборка перед каждым выделением в куче cppgc.
#![forbid(unsafe_code)]

use std::panic::{AssertUnwindSafe, catch_unwind};
use untra_js::{
    Fallible, Gc, JsObject, Member, MemberVec, Root, Runtime, Scope, Trace, TracedRef, WeakMember,
    Wrappable, WrapperSlot, testing,
};
use untra_js_core::glue::{self, GlobalRef};
use untra_js_core::v8::{self, FunctionCallbackArguments, Local, PinScope, Value};

const PLACE: &str = "вне объекта кучи cppgc";

fn setup() {
    untra_js::init(untra_js::InitOptions { stress_gc: true });
    testing::set_gc_stress(1);
}

/// Область с контекстом в `rt`.
fn in_context<R>(rt: &mut Runtime, f: impl FnOnce(&mut Scope<'_, '_>) -> R) -> R {
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = glue::new_context(hs, None);
        let s = &mut v8::ContextScope::new(hs, ctx);
        f(glue::cx(s))
    })
}

/// Свежий `Runtime` на поток теста.
fn with_context<R>(f: impl FnOnce(&mut Scope<'_, '_>) -> R) -> R {
    setup();
    let mut rt = Runtime::new();
    in_context(&mut rt, f)
}

fn js_object<'s>(s: &mut Scope<'s, '_>) -> JsObject<'s> {
    glue::js_object(v8::Object::new(glue::pin(s)))
}

// ---------- 1. `Gc` в `Vec`/`Box` на куче malloc ----------

#[derive(Trace)]
struct F1 {
    id: u32,
}

/// Объект только теста `f1_…`: счёт `live_of` — на процесс, а `F1` выделяют
/// и тесты в соседних потоках.
#[derive(Trace)]
struct F1Own {
    id: u32,
}

#[inline(never)]
fn fill<'s>(s: &mut Scope<'s, '_>, v: &mut Vec<Gc<'s, F1Own>>, n: u32) {
    for id in 0..n {
        v.push(Gc::new(s, F1Own { id }));
    }
}

/// Мусор во вложенных областях: его ссылки уходят из стека корней. Отдельный
/// кадр — после возврата адресов мусора нет в живой части стека.
#[inline(never)]
fn f1_garbage(s: &mut Scope<'_, '_>) {
    for _ in 0..20 {
        untra_js::nested(s, |s| {
            Gc::new(s, F1Own { id: 1000 });
        });
    }
}

/// Затирает нулями стек ниже текущего кадра: кадры сборщика, которые лягут
/// туда, не унаследуют старых адресов из прежних вызовов (консервативный обход
/// стека видит и неинициализированные слоты).
#[inline(never)]
fn wipe_stack() {
    let mut buf = [0usize; 32 * 1024];
    std::hint::black_box(&mut buf);
}

/// Сборка со стеком без старых адресов (сборка — тоже отдельный кадр).
#[inline(never)]
fn f1_collect(s: &mut Scope<'_, '_>) {
    wipe_stack();
    testing::collect_garbage(s);
}

/// Тело области: всё, что касается адресов `F1Own`, — в этом кадре.
#[inline(never)]
fn f1_body(s: &mut Scope<'_, '_>) {
    let mut v = Vec::new();
    fill(s, &mut v, 100);
    let boxed: Box<Gc<'_, F1Own>> = Box::new(v[7]);
    f1_garbage(s);
    f1_collect(s);
    // Объекты из Vec живы все, мусор собран весь.
    assert_eq!(testing::live_of("F1Own").0, 100);
    for (i, g) in v.iter().enumerate() {
        assert_eq!(g.id, i as u32);
    }
    assert_eq!(boxed.id, 7);
}

#[test]
fn f1_gc_in_vec_and_box_keeps_object() {
    setup();
    let mut rt = Runtime::new();
    in_context(&mut rt, f1_body);
    // За границей `Runtime::scope` стек корней пуст: объекты собираются.
    assert_eq!(testing::root_count(), 0);
    wipe_stack();
    rt.scope(testing::collect_garbage);
    assert_eq!(testing::live_of("F1Own").0, 0, "после области живых F1Own");
}

// ---------- 2. `Member`/`WeakMember` вне GC-объекта ----------

#[derive(Trace)]
struct F2 {
    id: u32,
    next: Member<F2>,
    weak: WeakMember<F2>,
    list: Vec<Member<F2>>,
    boxed: Box<Member<F2>>,
}

fn f2<'s>(s: &mut Scope<'s, '_>, id: u32) -> Gc<'s, F2> {
    Gc::new(
        s,
        F2 {
            id,
            next: Member::empty(),
            weak: WeakMember::empty(),
            list: vec![Member::empty()],
            boxed: Box::new(Member::empty()),
        },
    )
}

#[test]
#[should_panic(expected = "вне объекта кучи cppgc")]
fn f2_member_on_stack_panics() {
    with_context(|s| {
        let g = f2(s, 1);
        let m = Member::empty();
        m.set(s, Some(g));
    });
}

#[test]
#[should_panic(expected = "вне объекта кучи cppgc")]
fn f2_weak_member_on_stack_panics() {
    with_context(|s| {
        let m = WeakMember::<F2>::empty();
        m.get(s);
    });
}

#[test]
#[should_panic(expected = "вне объекта кучи cppgc")]
fn f2_member_in_vec_field_panics() {
    with_context(|s| {
        let (a, b) = (f2(s, 1), f2(s, 2));
        a.list[0].set(s, Some(b));
    });
}

#[test]
#[should_panic(expected = "вне объекта кучи cppgc")]
fn f2_member_in_box_field_panics() {
    with_context(|s| {
        let a = f2(s, 1);
        a.boxed.get(s);
    });
}

thread_local! {
    static TL_MEMBER: Member<F2> = Member::empty();
}

#[test]
#[should_panic(expected = "вне объекта кучи cppgc")]
fn f2_member_in_thread_local_panics() {
    with_context(|s| {
        let g = f2(s, 1);
        TL_MEMBER.with(|m| m.set(s, Some(g)));
    });
}

#[test]
#[should_panic(expected = "вне объекта кучи cppgc")]
fn f2_member_vec_on_stack_panics() {
    with_context(|s| {
        let g = f2(s, 1);
        let v = MemberVec::new();
        v.push(s, g);
    });
}

#[test]
fn f2_member_in_object_keeps_target() {
    with_context(|s| {
        let head = untra_js::nested(s, |s| {
            let a = f2(s, 1);
            let b = f2(s, 2);
            a.next.set(s, Some(b));
            a.weak.set(s, Some(b));
            Root::new(a)
        });
        testing::collect_garbage(s);
        let a = head.get(s);
        let b = a.next.get(s).expect("b жив через Member");
        assert_eq!(b.id, 2);
        assert!(a.weak.get(s).is_some_and(|w| Gc::ptr_eq(w, b)));
    });
}

// ---------- 3. `Trace`: только compile-fail (tests/compile_fail/f3_*.rs) ----------

// ---------- 4. `WrapperSlot` вне объекта ----------

#[derive(Trace)]
struct F4 {
    id: u32,
}

thread_local! {
    static SHARED_SLOT: &'static WrapperSlot = Box::leak(Box::new(WrapperSlot::new()));
}

impl Wrappable for F4 {
    fn wrapper_slot(&self) -> &WrapperSlot {
        SHARED_SLOT.with(|s| *s)
    }
    fn interface_name(&self) -> &'static str {
        "F4"
    }
}

#[test]
#[should_panic(expected = "вернул слот вне объекта")]
fn f4_shared_wrapper_slot_panics() {
    with_context(|s| {
        let a = Gc::new(s, F4 { id: 1 });
        let _b = Gc::new(s, F4 { id: 2 });
        untra_js::to_js(s, a);
    });
}

// ---------- 5. Второй изолят и чужая область ----------

#[test]
#[should_panic(expected = "второй Runtime")]
fn f5_second_runtime_on_thread_panics() {
    setup();
    let _a = Runtime::new();
    let _b = Runtime::new();
}

// `Root` с областью другого `Runtime` — в `f5_f8_roots_across_runtimes`.

// ---------- 6. `TracedRef` вне размещённого объекта ----------

#[derive(Trace)]
struct F6 {
    cb: TracedRef,
    list: Vec<TracedRef>,
}

#[test]
#[should_panic(expected = "вне объекта кучи cppgc")]
fn f6_traced_ref_on_stack_panics() {
    with_context(|s| {
        let o = js_object(s);
        let t = TracedRef::empty();
        t.set(s, Some(o.into()));
    });
}

#[test]
#[should_panic(expected = "вне объекта кучи cppgc")]
fn f6_traced_ref_in_vec_field_panics() {
    with_context(|s| {
        let o = js_object(s);
        let g = Gc::new(
            s,
            F6 {
                cb: TracedRef::empty(),
                list: vec![TracedRef::empty()],
            },
        );
        g.list[0].set(s, Some(o.into()));
    });
}

#[test]
fn f6_traced_ref_in_object_keeps_value() {
    with_context(|s| {
        let g = untra_js::nested(s, |s| {
            let g = Gc::new(
                s,
                F6 {
                    cb: TracedRef::empty(),
                    list: Vec::new(),
                },
            );
            let o = js_object(s);
            let p = glue::pin(s);
            let k = v8::String::new(p, "k").unwrap();
            let v = v8::Integer::new(p, 42);
            glue::object_local(o).set(p, k.into(), v.into());
            g.cb.set(s, Some(o.into()));
            Root::new(g)
        });
        untra_js::nested(s, |s| {
            testing::collect_garbage(s);
            let o = g.get(s).cb.get(s).expect("объект JS жив через TracedRef");
            let v = o.as_object().unwrap().get(s, "k").unwrap();
            assert_eq!(v.to_string_lossy(s), "42");
        });
    });
}

// ---------- 5 и 8. `Root` и границы `Runtime` ----------

#[derive(Trace)]
struct F8 {
    id: u32,
}

fn root_in(rt: &mut Runtime, id: u32) -> Root<F8> {
    in_context(rt, |s| Root::new(Gc::new(s, F8 { id })))
}

/// Единственный тест, оставляющий изоляты: счётчик `leaked_runtimes` общий.
#[test]
fn f5_f8_roots_across_runtimes() {
    setup();
    let base = testing::leaked_runtimes();
    let mut rt1 = Runtime::new();
    let r1 = root_in(&mut rt1, 1);
    let g1 = rt1.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let ctx = glue::new_context(hs, None);
        GlobalRef::new(hs, ctx)
    });
    assert_eq!(in_context(&mut rt1, |s| r1.get(s).id), 1);
    drop(rt1);
    assert_eq!(
        testing::leaked_runtimes(),
        base + 1,
        "rt1 оставлен: живы r1, g1"
    );

    // (5) Корень мёртвого Runtime с областью нового — паника, а не чтение.
    let mut rt2 = Runtime::new();
    let p = catch_unwind(AssertUnwindSafe(|| in_context(&mut rt2, |s| r1.get(s).id)));
    assert!(p.is_err(), "Root::get с чужой областью должен паниковать");
    // (C) То же для хендла V8 вне области (`GlobalRef`, замена `v8::Global`).
    let p = catch_unwind(AssertUnwindSafe(|| {
        rt2.scope(|rs| {
            g1.get(glue::runtime_pin(rs));
        })
    }));
    assert!(
        p.is_err(),
        "GlobalRef::get с чужой областью должен паниковать"
    );
    // (8) Корень rt1 не влияет на счёт rt2: rt2 без своих корней освобождается.
    drop(rt2);
    assert_eq!(testing::leaked_runtimes(), base + 1, "rt2 освобождён");

    // (8) И наоборот: освобождение r1 не обнуляет счёт rt3.
    let mut rt3 = Runtime::new();
    let r3 = root_in(&mut rt3, 3);
    drop(r1);
    drop(g1);
    drop(rt3);
    assert_eq!(testing::leaked_runtimes(), base + 2, "rt3 оставлен: жив r3");
    drop(r3);

    let mut rt4 = Runtime::new();
    let r4 = root_in(&mut rt4, 4);
    drop(r4);
    drop(rt4);
    assert_eq!(testing::leaked_runtimes(), base + 2, "rt4 освобождён");
}

// ---------- Вызов JS с уровня 3: исключение и паника ----------

fn boom<'s>(
    _scope: &mut PinScope<'s, '_>,
    _args: FunctionCallbackArguments<'s>,
) -> Fallible<Option<Local<'s, Value>>> {
    panic!("бум")
}

fn run<'s>(s: &mut Scope<'s, '_>, src: &str) -> untra_js::JsValue<'s> {
    let p = glue::pin(s);
    let src = v8::String::new(p, src).unwrap();
    let v = v8::Script::compile(p, src, None).unwrap().run(p).unwrap();
    glue::js_value(v)
}

#[test]
fn call_reports_exception_and_panic() {
    with_context(|s| {
        let f = run(s, "(function (x) { return x + 1; })")
            .as_function()
            .unwrap();
        let one = run(s, "1");
        let r = f.call(s, one, &[one]).expect("без исключения");
        assert_eq!(r.to_string_lossy(s), "2");

        let f = run(s, "(function () { throw new TypeError('t'); })")
            .as_function()
            .unwrap();
        let e = f.call(s, one, &[]).expect_err("исключение");
        assert_eq!(e.to_string_lossy(s), "TypeError: t");

        // Паника в колбэке, вызванном из JS, — исключение, а не авария.
        let b = glue::function(glue::pin(s), boom, 0).unwrap();
        let e = glue::js_function(b)
            .call(s, one, &[])
            .expect_err("исключение");
        assert_eq!(e.to_string_lossy(s), "Error: Internal error.");
        // Изолят после этого исправен.
        assert_eq!(run(s, "6 * 7").to_string_lossy(s), "42");
    });
}

/// Текст и место паники, скрытые от страницы, остаются в stderr процесса.
#[test]
fn panic_details_go_to_stderr() {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "call_reports_exception_and_panic", "--nocapture"])
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(err.contains("untra internal error: бум"), "{err}");
    assert!(err.contains("abuse.rs:"), "{err}");
}

#[test]
fn get_reports_exception_from_getter() {
    with_context(|s| {
        let o = run(
            s,
            "({ a: 1, get b() { throw new RangeError('g'); }, \
               get c() { throw undefined; } })",
        )
        .as_object()
        .unwrap();
        assert_eq!(o.get(s, "a").expect("значение").to_string_lossy(s), "1");
        let e = o.get(s, "b").expect_err("исключение геттера");
        assert_eq!(e.to_string_lossy(s), "RangeError: g");
        let e = o.get(s, "c").expect_err("брошен undefined");
        assert!(e.is_undefined());
        // Исключение поймано: следующий вызов JS исполняется.
        assert!(o.get(s, "zz").expect("нет свойства").is_undefined());
        assert_eq!(run(s, "6 * 7").to_string_lossy(s), "42");
    });
}

#[test]
fn place_message_is_stable() {
    // Сообщение паники, на которое опираются тесты выше.
    let m = catch_unwind(|| {
        with_context(|s| {
            MemberVec::<F1>::new().len(s);
        })
    })
    .expect_err("паника");
    let text = m.downcast_ref::<String>().cloned().unwrap_or_default();
    assert!(text.contains(PLACE), "{text}");
}

// ---------- Клей генератора: ленивое свойство и колбэк с данными ----------

thread_local! {
    static LAZY_CALLS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn lazy_calls() -> u32 {
    LAZY_CALLS.with(std::cell::Cell::get)
}

/// `data`: 1 — паника, 2 — `Err`, иначе объект `{ data }` с GC-объектом
/// внутри тела (стек корней усекается на выходе).
fn lazy_body<'s>(
    scope: &mut PinScope<'s, '_>,
    _name: Local<'s, v8::Name>,
    data: u32,
) -> Fallible<Option<Local<'s, Value>>> {
    LAZY_CALLS.with(|c| c.set(c.get() + 1));
    match data {
        1 => panic!("лень"),
        2 => Err(untra_js::Error::Type("ленивое".into())),
        _ => {
            let g = Gc::new(glue::cx(scope), F1 { id: data });
            let o = v8::Object::new(scope);
            let k = v8::String::new(scope, "data").unwrap();
            let d = v8::Integer::new_from_unsigned(scope, g.id);
            o.set(scope, k.into(), d.into());
            Ok(Some(o.into()))
        }
    }
}

fn lazy(s: &mut Scope<'_, '_>, name: &str, data: u32, attr: v8::PropertyAttribute) {
    let p = glue::pin(s);
    let g = p.get_current_context().global(p);
    let k = v8::String::new(p, name).unwrap();
    assert_eq!(
        glue::lazy_data_property(p, g, k.into(), lazy_body, data, attr),
        Some(true)
    );
}

fn ev(s: &mut Scope<'_, '_>, src: &str) -> String {
    let v = run(s, src);
    v.to_string_lossy(s)
}

#[test]
fn lazy_panic_and_err_become_exceptions() {
    with_context(|s| {
        LAZY_CALLS.with(|c| c.set(0));
        lazy(s, "boom", 1, v8::PropertyAttribute::NONE);
        lazy(s, "bad", 2, v8::PropertyAttribute::NONE);
        let read = |s: &mut Scope<'_, '_>, n: &str| {
            ev(
                s,
                &format!("try {{ {n}; 'нет исключения' }} catch (e) {{ String(e) }}"),
            )
        };
        for round in 1..=2 {
            assert_eq!(read(s, "boom"), "Error: Internal error.");
            assert_eq!(read(s, "bad"), "TypeError: ленивое");
            // Свойство осталось ленивым: каждое чтение снова зовёт тело.
            assert_eq!(lazy_calls(), 2 * round);
        }
        assert_eq!(testing::root_count(), 0);
        assert_eq!(ev(s, "6 * 7"), "42");
    });
}

#[test]
fn lazy_value_is_computed_once_and_survives_gc() {
    with_context(|s| {
        LAZY_CALLS.with(|c| c.set(0));
        lazy(s, "obj", 7, v8::PropertyAttribute::DONT_ENUM);
        assert_eq!(ev(s, "obj === globalThis.obj && obj === obj"), "true");
        assert_eq!(lazy_calls(), 1);
        testing::collect_garbage(s);
        testing::collect_garbage(s);
        assert_eq!(ev(s, "obj.data"), "7");
        assert_eq!(lazy_calls(), 1);
        // GC-объект из тела не удержан стеком корней.
        assert_eq!(testing::root_count(), 0);
    });
}

#[test]
fn lazy_property_deleted_or_redefined_by_page() {
    with_context(|s| {
        LAZY_CALLS.with(|c| c.set(0));
        lazy(s, "a", 3, v8::PropertyAttribute::NONE);
        lazy(s, "b", 3, v8::PropertyAttribute::NONE);
        lazy(s, "c", 3, v8::PropertyAttribute::NONE);
        lazy(
            s,
            "d",
            3,
            v8::PropertyAttribute::DONT_DELETE | v8::PropertyAttribute::READ_ONLY,
        );
        assert_eq!(
            ev(s, "delete globalThis.a + ',' + ('a' in globalThis)"),
            "true,false"
        );
        assert_eq!(ev(s, "c = 5; c"), "5");
        assert_eq!(lazy_calls(), 0);
        let def = "Object.defineProperty(globalThis, 'b', { get() { return 9; } }); b";
        assert_eq!(ev(s, def), "9");
        assert_eq!(ev(s, "delete globalThis.d"), "false");
        assert_eq!(
            ev(
                s,
                "(function () { 'use strict'; try { d = 1; } catch (e) { return e.name; } })()"
            ),
            "TypeError"
        );
        assert_eq!(ev(s, "d.data"), "3");
        // Тело не звали для удалённого и переписанных страницей свойств.
        assert!(lazy_calls() <= 2, "вызовов: {}", lazy_calls());
        testing::collect_garbage(s);
        assert_eq!(ev(s, "[typeof a, b, c, d.data].join()"), "undefined,9,5,3");
    });
}

fn with_id<'s>(
    scope: &mut PinScope<'s, '_>,
    args: FunctionCallbackArguments<'s>,
    data: u32,
) -> Fallible<Option<Local<'s, Value>>> {
    // Выделение в куче cppgc под стрессом GC: сборка посреди тела.
    let g = Gc::new(glue::cx(scope), F1 { id: data });
    let a = args.get(0).uint32_value(scope).unwrap_or(0);
    Ok(Some(
        v8::Integer::new_from_unsigned(scope, g.id * 100 + a).into(),
    ))
}

#[test]
fn data_callback_after_gc() {
    with_context(|s| {
        let p = glue::pin(s);
        let arr = v8::Array::new(p, 0);
        for id in 0..50u32 {
            let f = if id % 2 == 0 {
                glue::function_with_data(p, with_id, id, 1).unwrap()
            } else {
                let t = glue::function_template_with_data(p, with_id, id, 1, None);
                t.get_function(p).unwrap()
            };
            arr.set_index(p, id, f.into());
        }
        let g = p.get_current_context().global(p);
        let k = v8::String::new(p, "fs").unwrap();
        g.set(p, k.into(), arr.into());
        testing::collect_garbage(s);
        testing::collect_garbage(s);
        let sum = ev(s, "fs.map((f, i) => f(i % 7)).reduce((a, b) => a + b, 0)");
        let want: u32 = (0..50u32).map(|i| i * 100 + i % 7).sum();
        assert_eq!(sum, want.to_string());
        // Страница не подменяет данные: ни свойства, ни `bind`/`call`.
        let tamper = "fs[3].data = 1; Object.defineProperty(fs[3], 'length', { value: 9 }); \
                      fs[3].call({}, 1) + ',' + fs[3].bind(null)(2) + ',' + Reflect.apply(fs[3], 0, [3])";
        assert_eq!(ev(s, tamper), "301,302,303");
        assert_eq!(testing::root_count(), 0);
    });
}

// ---------- Клей генератора: перехватчики коллекции ----------

#[derive(Trace)]
struct Shelf {
    wrapper: WrapperSlot,
    books: MemberVec<Book>,
}

#[derive(Trace)]
struct Book {
    wrapper: WrapperSlot,
    id: u32,
}

impl Wrappable for Shelf {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Shelf"
    }
}

impl Wrappable for Book {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Book"
    }
}

thread_local! {
    /// Режим тела коллекции: 1 — паника, 2 — `Err`.
    static SHELF_MODE: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn shelf<'s>(scope: &mut PinScope<'s, '_>, h: Local<'s, v8::Object>) -> Fallible<Option<Gc<'s, Shelf>>> {
    // Выделение в куче cppgc под стрессом GC: сборка посреди тела.
    Gc::new(glue::cx(scope), F1 { id: 0 });
    match SHELF_MODE.with(std::cell::Cell::get) {
        1 => panic!("полка"),
        2 => Err(untra_js::Error::Type("полка".into())),
        _ => Ok(glue::unwrap_any(scope, h).and_then(|a| a.downcast::<Shelf>())),
    }
}

/// Полка: индексы — книги (обёртки `Book`), имена — `b<id>`.
struct ShelfColl;

impl glue::Collection for ShelfColl {
    const INTERFACE: &'static str = "Shelf";
    const INDEXED: bool = true;
    const NAMED: bool = true;

    fn length<'s>(scope: &mut PinScope<'s, '_>, h: Local<'s, v8::Object>, _d: u32) -> Fallible<u32> {
        let Some(sh) = shelf(scope, h)? else { return Ok(0) };
        Ok(sh.books.len(glue::cx(scope)) as u32)
    }
    fn item<'s>(scope: &mut PinScope<'s, '_>, h: Local<'s, v8::Object>, i: u32, _d: u32) -> Fallible<Option<Local<'s, Value>>> {
        let Some(sh) = shelf(scope, h)? else { return Ok(None) };
        let Some(b) = sh.books.get(glue::cx(scope), i as usize) else { return Ok(None) };
        Ok(Some(glue::try_to_js(scope, b)?.into()))
    }
    fn names<'s>(scope: &mut PinScope<'s, '_>, h: Local<'s, v8::Object>, _d: u32) -> Fallible<Vec<String>> {
        let Some(sh) = shelf(scope, h)? else { return Ok(Vec::new()) };
        let cx = glue::cx(scope);
        Ok((0..sh.books.len(cx)).filter_map(|i| sh.books.get(cx, i)).map(|b| format!("b{}", b.id)).collect())
    }
    fn named<'s>(scope: &mut PinScope<'s, '_>, h: Local<'s, v8::Object>, n: &str, d: u32) -> Fallible<Option<Local<'s, Value>>> {
        let Some(i) = n.strip_prefix('b').and_then(|x| x.parse::<u32>().ok()) else { return Ok(None) };
        Self::item(scope, h, i, d)
    }
}

fn noop_cb<'s>(_s: &mut PinScope<'s, '_>, _a: FunctionCallbackArguments<'s>) -> Fallible<Option<Local<'s, Value>>> {
    Ok(None)
}

/// Шаблоны `Shelf` (с коллекцией) и `Book`, на глобальном — `shelf` из `n` книг.
fn shelf_page(s: &mut Scope<'_, '_>, n: u32) {
    let p = glue::pin(s);
    for name in ["Shelf", "Book"] {
        let t = glue::function_template(p, noop_cb, 0, None);
        t.set_class_name(v8::String::new(p, name).unwrap());
        if name == "Shelf" {
            let inst = t.instance_template(p);
            glue::collection::<ShelfColl>(p, inst, 0);
        }
        glue::register_interface(p, name, t);
    }
    untra_js::nested(s, |s| {
        let sh = Gc::new(s, Shelf { wrapper: WrapperSlot::new(), books: MemberVec::new() });
        for id in 0..n {
            let b = Gc::new(s, Book { wrapper: WrapperSlot::new(), id });
            sh.books.push(s, b);
        }
        let o = untra_js::to_js(s, sh);
        let g = run(s, "globalThis").as_object().unwrap();
        assert_eq!(g.create_data_property(s, "shelf", o.into()), Ok(true));
    });
}

#[test]
fn collection_panic_and_err_become_exceptions() {
    with_context(|s| {
        shelf_page(s, 3);
        let base = testing::root_count();
        let read = |s: &mut Scope<'_, '_>, e: &str| {
            ev(s, &format!("try {{ String({e}) }} catch (x) {{ String(x) }}"))
        };
        for round in 0..2 {
            SHELF_MODE.with(|m| m.set(1));
            for e in ["shelf[0]", "0 in shelf", "shelf.b1", "Object.keys(shelf)", "delete shelf[1]"] {
                assert_eq!(read(s, e), "Error: Internal error.", "{round} {e}");
            }
            SHELF_MODE.with(|m| m.set(2));
            for e in ["shelf[2]", "Object.getOwnPropertyNames(shelf)", "'b0' in shelf"] {
                assert_eq!(read(s, e), "TypeError: полка", "{round} {e}");
            }
            SHELF_MODE.with(|m| m.set(0));
            assert_eq!(read(s, "Object.keys(shelf)"), "0,1,2,b0,b1,b2");
            assert_eq!(testing::root_count(), base, "стек корней не усечён");
        }
    });
}

#[test]
fn collection_items_survive_gc() {
    with_context(|s| {
        SHELF_MODE.with(|m| m.set(0));
        shelf_page(s, 20);
        // Обёртки книг — те же между обращениями и после сборок.
        assert_eq!(ev(s, "globalThis.first = shelf[0]; globalThis.mid = shelf.b10; first === shelf[0] && mid === shelf[10]"), "true");
        testing::collect_garbage(s);
        testing::collect_garbage(s);
        assert_eq!(
            ev(s, "first === shelf[0] && mid === shelf.b10 && Array.from({length: 20}, (_, i) => shelf[i]).every((b, i) => b === shelf['b' + i])"),
            "true"
        );
        assert_eq!(ev(s, "delete globalThis.first; delete globalThis.mid; shelf[19] !== shelf[18]"), "true");
        testing::collect_garbage(s);
        assert_eq!(ev(s, "Object.keys(shelf).length"), "40");
    });
}

// ---------- Уровень 3: значение JS → объект реализации (`JsValue::downcast`) ----------

/// Объект реализации с интерфейсом по полю: `Item` и потомок `SubItem` — один тип Rust.
#[derive(Trace)]
struct Item {
    wrapper: WrapperSlot,
    #[no_trace]
    iface: &'static str,
    id: u32,
}

impl Wrappable for Item {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        self.iface
    }
}

/// Другой тип Rust (другой интерфейс).
#[derive(Trace)]
struct Other {
    wrapper: WrapperSlot,
}

impl Wrappable for Other {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Other"
    }
}

/// Шаблоны `Item`, `SubItem` (наследует `Item`) и `Other` изолята.
fn item_templates(p: &mut PinScope<'_, '_>) {
    let item = glue::function_template(p, noop_cb, 0, None);
    item.set_class_name(v8::String::new(p, "Item").unwrap());
    glue::register_interface(p, "Item", item);
    let sub = glue::function_template(p, noop_cb, 0, None);
    sub.set_class_name(v8::String::new(p, "SubItem").unwrap());
    sub.inherit(item);
    glue::register_interface(p, "SubItem", sub);
    let other = glue::function_template(p, noop_cb, 0, None);
    other.set_class_name(v8::String::new(p, "Other").unwrap());
    glue::register_interface(p, "Other", other);
}

/// На глобальном: `item`, `sub`, `other` — обёртки; `Item` — функция шаблона
/// (`new Item()` — пустой экземпляр без объекта реализации).
fn item_page(s: &mut Scope<'_, '_>) {
    item_templates(glue::pin(s));
    untra_js::nested(s, |s| {
        let g = run(s, "globalThis").as_object().unwrap();
        for (key, iface, id) in [("item", "Item", 1), ("sub", "SubItem", 2)] {
            let it = Gc::new(s, Item { wrapper: WrapperSlot::new(), iface, id });
            let o = untra_js::to_js(s, it);
            assert_eq!(g.create_data_property(s, key, o.into()), Ok(true));
        }
        let ot = Gc::new(s, Other { wrapper: WrapperSlot::new() });
        let o = untra_js::to_js(s, ot);
        assert_eq!(g.create_data_property(s, "other", o.into()), Ok(true));
        let p = glue::pin(s);
        let f = glue::interface_template(p, "Item").unwrap().get_function(p).unwrap();
        let f = glue::js_value(f.into());
        assert_eq!(g.create_data_property(s, "Item", f), Ok(true));
    });
}

/// Не объект платформы — `None`, и проверка не исполняет код страницы: чужой
/// (обычный) объект, подменённый прототип (`setPrototypeOf`, `Object.create`),
/// прокси над обёрткой (с ловушками и отозванный), функция, примитивы, пустой
/// экземпляр шаблона, глобальный объект без привязки. Под стрессом GC.
#[test]
fn downcast_rejects_what_is_not_a_platform_object() {
    with_context(|s| {
        item_page(s);
        let base = testing::root_count();
        run(s, "globalThis.traps = 0; globalThis.h = { get() { traps++ }, getPrototypeOf() { traps++; return null }, has() { traps++ }, ownKeys() { traps++; return [] }, getOwnPropertyDescriptor() { traps++ } }; 0");
        for src in [
            "({})",
            "Object.setPrototypeOf({}, Object.getPrototypeOf(item))",
            "Object.create(item)",
            "Object.setPrototypeOf(new Error(), Object.getPrototypeOf(item))",
            "new Proxy(item, h)",
            "new Proxy(sub, {})",
            "(r => (r.revoke(), r.proxy))(Proxy.revocable(item, {}))",
            "(function () {})",
            "Item",
            "new Item()",
            "globalThis",
            "undefined",
            "null",
            "1",
            "'item'",
            "Symbol()",
            "10n",
        ] {
            let v = run(s, src);
            assert!(v.downcast::<Item>(s).is_none(), "{src}");
            assert!(v.downcast::<Other>(s).is_none(), "{src}");
            assert_eq!(testing::root_count(), base, "{src}: стек корней");
        }
        assert_eq!(ev(s, "traps"), "0", "ловушки прокси не исполняются");
    });
}

/// Тип проверяется по `TypeId`: объект другого интерфейса (другой тип Rust) —
/// `None`; потомок (шаблон наследует, тип тот же) — `Some`; обёртки созданы в
/// другом контексте изолята — подходят. Ссылка укоренена: сборки и мусор между
/// приведением и чтением её не портят.
#[test]
fn downcast_checks_type_and_keeps_object() {
    setup();
    let mut rt = Runtime::new();
    rt.scope(|rs| {
        let hs = glue::runtime_pin(rs);
        let c1 = glue::new_context(hs, None);
        let c2 = glue::new_context(hs, None);
        let (item, sub, other) = {
            let s2 = &mut v8::ContextScope::new(hs, c2);
            let s2 = glue::cx(s2);
            item_page(s2);
            (run(s2, "item"), run(s2, "sub"), run(s2, "other"))
        };
        let s1 = &mut v8::ContextScope::new(hs, c1);
        let s = glue::cx(s1);
        let base = testing::root_count();
        let it = item.downcast::<Item>(s).expect("обёртка другого контекста");
        // Потомок: шаблон `SubItem` наследует `Item`, тип Rust тот же.
        let su = sub.downcast::<Item>(s).expect("потомок");
        // Объект другого интерфейса (другой тип Rust) — и в обратную сторону.
        assert!(other.downcast::<Item>(s).is_none());
        assert!(item.downcast::<Other>(s).is_none() && sub.downcast::<Other>(s).is_none());
        let ot = other.downcast::<Other>(s).expect("Other");
        // Как хендл `v8::Local`: каждое приведение (и неудачное — объект платформы
        // другого типа) занимает ячейку стека корней до конца области.
        assert_eq!(testing::root_count(), base + 6, "ссылки `downcast` — на стеке корней");
        // Мусор и сборки: ссылки из `downcast` укоренены.
        f1_garbage(s);
        f1_collect(s);
        f1_collect(s);
        assert_eq!((it.id, it.iface, su.id, su.iface), (1, "Item", 2, "SubItem"));
        assert_eq!(ot.interface_name(), "Other");
        // Те же объекты при повторном приведении.
        assert!(Gc::ptr_eq(it, item.downcast::<Item>(s).unwrap()));
        assert!(!Gc::ptr_eq(it, su));
    });
}
