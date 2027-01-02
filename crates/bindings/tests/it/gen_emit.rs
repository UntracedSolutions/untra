//! Генератор привязок (`gen/emit.rs`): ошибки генератора на малом IDL.
#![forbid(unsafe_code)]

use crate::emit;
use crate::idl;
use crate::model;

use std::collections::{BTreeMap, BTreeSet};

/// Привязки IDL `src` со срезом `slice` (интерфейс → реализованные члены): код или ошибка.
fn emit(src: &str, slice: &[(&str, &[&str])]) -> Result<(String, String), String> {
    let defs = idl::parse(src).map_err(|e| format!("idl: {e}"))?;
    let (masks, ot) = (BTreeMap::new(), BTreeSet::new());
    let cx = model::Ctx { features: &masks, used: Default::default(), origin_trials: &ot, snapshot: &std::collections::BTreeSet::new() };
    let m = model::build(&[("t.idl".to_string(), defs)], &cx)?;
    let slice: BTreeMap<String, BTreeSet<String>> = slice
        .iter()
        .map(|(i, ms)| (i.to_string(), ms.iter().map(|s| s.to_string()).collect()))
        .collect();
    let none = BTreeSet::new();
    emit::Gen::new(&m, &slice, &none, &none, &none)?.emit()
}

/// Глобальный интерфейс малого IDL: имя `Window` в `[Exposed]` — из его `[Global]`.
const GLOBAL: &str = "[Global=Window, Exposed=Window] interface Window {};";

/// Имя `[Exposed]`, которого нет ни в одном `[Global]`, — ошибка генератора.
#[test]
fn exposed_unknown_global() {
    let e = emit(&format!("{GLOBAL}\n[Exposed=Worker] interface X {{}};"), &[]).unwrap_err();
    assert_eq!(e, "t.idl:2: [Exposed]: «Worker» нет ни в одном [Global]");
}

/// `[LegacyLenientThis]` (WebIDL §3.7.6) — только у обычного атрибута: у статического —
/// ошибка генератора, у обычного — привязки строятся (атрибут — заглушка: проверка общая).
#[test]
fn legacy_lenient_this_on_static_attribute() {
    let idl = |stat: &str| {
        format!("{GLOBAL} [Exposed=Window] interface X {{ [LegacyLenientThis] {stat}readonly attribute long a; }};")
    };
    let e = emit(&idl("static "), &[("X", &[])]).unwrap_err();
    assert_eq!(e, "X.a: [LegacyLenientThis] у статического атрибута или атрибута пространства имён");
    emit(&idl(""), &[("X", &[])]).expect("обычный атрибут");
}

/// Статический атрибут среза — только простой геттер: метод трейта без `this`.
#[test]
fn static_attribute_plan() {
    let idl = |a: &str| format!("{GLOBAL} [Exposed=Window] interface X {{ static {a} a; }};");
    for m in ["a", "static a"] {
        let (code, _) = emit(&idl("readonly attribute long"), &[("X", &[m])]).expect("привязки");
        assert!(code.contains("fn a<'s>(cx: &mut untra_js::Scope<'s, '_>) -> i32;"), "метод без this: {m}");
    }
    for a in ["attribute long", "readonly attribute Promise<long>", "[CachedAccessor=kWindowProxy] readonly attribute long"] {
        let e = emit(&idl(a).replace("static [CachedAccessor=kWindowProxy]", "[CachedAccessor=kWindowProxy] static"), &[("X", &["a"])]).unwrap_err();
        assert!(e.starts_with("X.a: "), "{e}");
    }
}

/// `[Exposed]` члена миксина у не-глобального интерфейса (Blink `interface.py`
/// `global_names_for_member`): выставленность интерфейса с признаком статически не
/// известна — член по контексту; без признака и шире интерфейса — безусловный.
#[test]
fn mixin_exposed_member_group() {
    let src = format!(
        "{GLOBAL}\n[Global=(Worker,DedicatedWorker), Exposed=DedicatedWorker] interface DedicatedWorkerGlobalScope {{}};\n\
         [Exposed=(Window,Worker)] interface mixin M {{ attribute long e; }};\n\
         [Exposed(Window F, DedicatedWorker F)] interface S {{ readonly attribute long s; }};\n\
         [Exposed=Window] interface T {{}};\n\
         S includes M;\nT includes M;"
    );
    let defs = idl::parse(&src).expect("idl");
    let masks = BTreeMap::from([("F".to_string(), u8::MAX)]);
    let ot = BTreeSet::new();
    let cx = model::Ctx { features: &masks, used: Default::default(), origin_trials: &ot, snapshot: &BTreeSet::new() };
    let m = model::build(&[("t.idl".to_string(), defs)], &cx).expect("модель");
    let group = |i: &str, n: &str| m.ifaces[i].members.iter().find(|x| x.m.name == n).expect("член").group.clone();
    assert!(matches!(group("S", "e"), model::Group::Context(_)));
    assert_eq!(group("S", "s"), model::Group::Always);
    assert_eq!(group("T", "e"), model::Group::Always);
}

/// Привязки IDL `src` (признак `F` включён) со срезом `slice` и интерфейсами снимка `snap`.
fn emit_snap(src: &str, slice: &[(&str, &[&str])], snap: &[&str]) -> Result<(String, String), String> {
    let defs = idl::parse(src).map_err(|e| format!("idl: {e}"))?;
    let masks = BTreeMap::from([("F".to_string(), u8::MAX)]);
    let (ot, snapshot) = (BTreeSet::new(), snap.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>());
    let cx = model::Ctx { features: &masks, used: Default::default(), origin_trials: &ot, snapshot: &snapshot };
    let m = model::build(&[("t.idl".to_string(), defs)], &cx)?;
    let slice: BTreeMap<String, BTreeSet<String>> = slice
        .iter()
        .map(|(i, ms)| (i.to_string(), ms.iter().map(|s| s.to_string()).collect()))
        .collect();
    let none = BTreeSet::new();
    emit::Gen::new(&m, &slice, &none, &none, &none)?.emit()
}

/// Не-глобальный интерфейс снимка контекста Blink: группа `[RuntimeEnabled]` — после
/// групп контекста и на готовый объект (`late`); вне снимка и у глобального — до них.
#[test]
fn snapshot_feature_groups_after_context() {
    let src = format!(
        "{GLOBAL}\n[Exposed=Window] interface D {{ readonly attribute long a; [SecureContext] readonly attribute long s; [RuntimeEnabled=F] readonly attribute long f; }};"
    );
    let line = |snap: &[&str]| {
        let (code, order) = emit_snap(&src, &[("D", &[])], snap).expect("привязки");
        let late = code.matches("late: true").count();
        (order.lines().find(|l| l.starts_with("D: ")).expect("порядок D").to_string(), late)
    };
    assert_eq!(line(&[]), ("D: a f s".to_string(), 1));
    assert_eq!(line(&["D"]), ("D: a s f".to_string(), 2));
}

/// `[CachedAccessor]` у реализованного атрибута не-глобального интерфейса — ошибка.
#[test]
fn cached_accessor_only_on_global() {
    let src = format!("{GLOBAL}\n[Exposed=Window] interface D {{ [CachedAccessor=kWindowProxy] readonly attribute long a; }};");
    let e = emit_snap(&src, &[("D", &["a"])], &[]).unwrap_err();
    assert_eq!(e, "D.a: [CachedAccessor] только у глобального интерфейса");
}

/// Большой словарь в объединении — в `Box` (порог clippy `large_enum_variant`), малый
/// и прочие члены — по значению; преобразование и значение по умолчанию строят `Box`.
#[test]
fn union_dictionary_is_boxed() {
    let src = format!(
        "{GLOBAL}\ndictionary K {{ DOMString a; DOMString b; DOMString c; DOMString d; DOMString e; DOMString f; DOMString g; DOMString h; DOMString i; }};\n\
         [Exposed=Window] interface X {{ undefined f(optional (DOMString or K) v = {{}}); }};"
    );
    let (code, _) = emit(&src, &[("X", &["f"])]).expect("привязки");
    assert!(code.contains("Box<K"), "вариант словаря без Box");
    assert!(code.contains("String(String)") || code.contains("(String),"), "строка по значению");
    assert!(code.contains("Box::new("), "конструктор Box");
    // Малый словарь — по значению (порог clippy не достигнут).
    let small = format!("{GLOBAL}\ndictionary K {{ DOMString a; }};\n[Exposed=Window] interface X {{ undefined f(optional (DOMString or K) v = {{}}); }};");
    let (code, _) = emit(&small, &[("X", &["f"])]).expect("привязки");
    assert!(!code.contains("Box<K"), "малый словарь в Box");
}

/// `null_ret` у `readonly`-атрибута необнуляемого интерфейса (Blink `HTMLElement::labels`
/// отдаёт `nullptr`): геттер трейта — `Option<…>`; у изменяемого атрибута и у исхода
/// не-интерфейса — ошибка генератора.
#[test]
fn null_ret_readonly_attribute() {
    let src = format!(
        "{GLOBAL}\n[Exposed=Window] interface L {{}};\n\
         [Exposed=Window] interface X {{ readonly attribute L r; attribute L w; readonly attribute long n; }};"
    );
    let run = |m: &str| {
        let defs = idl::parse(&src).map_err(|e| format!("idl: {e}"))?;
        let (masks, ot) = (BTreeMap::new(), BTreeSet::new());
        let cx = model::Ctx { features: &masks, used: Default::default(), origin_trials: &ot, snapshot: &BTreeSet::new() };
        let md = model::build(&[("t.idl".to_string(), defs)], &cx)?;
        let set = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<BTreeSet<String>>();
        let slice = BTreeMap::from([("L".to_string(), set(&[])), ("X".to_string(), set(&[m]))]);
        let nr = BTreeMap::from([("X".to_string(), set(&[m]))]);
        let none = BTreeSet::new();
        emit::Gen::new(&md, &slice, &none, &none, &none)?.null_ret(&nr)?.emit()
    };
    let (code, _) = run("r").expect("readonly-атрибут");
    let code = code.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(code.contains("-> Option<untra_js::Gc<'s, D::L>>;"), "геттер не Option");
    assert_eq!(run("w").unwrap_err(), "X.w: null_ret — только операция или readonly-атрибут необнуляемого интерфейса");
    assert_eq!(run("n").unwrap_err(), "X.n: null_ret — только операция или readonly-атрибут необнуляемого интерфейса");
}

/// Исход `polymorphic`-интерфейса: объект не того типа Rust — `Error::Type`
/// (ошибка реализации), а не паника, как у элемента `Vec<AnyGc>`.
#[test]
fn polymorphic_result_wrong_type_is_type_error() {
    let src = format!("{GLOBAL}\n[Exposed=Window] interface P {{}};\n[Exposed=Window] interface Q {{ P get(); readonly attribute P? a; }};");
    let defs = idl::parse(&src).expect("idl");
    let (masks, ot) = (BTreeMap::new(), BTreeSet::new());
    let cx = model::Ctx { features: &masks, used: Default::default(), origin_trials: &ot, snapshot: &BTreeSet::new() };
    let m = model::build(&[("t.idl".to_string(), defs)], &cx).expect("модель");
    let slice: BTreeMap<String, BTreeSet<String>> = BTreeMap::from([
        ("Window".to_string(), BTreeSet::new()),
        ("P".to_string(), BTreeSet::new()),
        ("Q".to_string(), BTreeSet::from(["get".to_string(), "a".to_string()])),
    ]);
    let none = BTreeSet::new();
    let poly = BTreeSet::from(["P".to_string()]);
    let (code, _) = emit::Gen::new(&m, &slice, &none, &none, &poly).expect("генератор").emit().expect("привязки");
    let at = code.find("P: object {} does not implement the interface").expect("ветка чужого типа");
    let tail = code[at..].split("\n}\n").next().expect("тело функции");
    assert!(tail.contains("Err(untra_js::Error::internal("), "{tail}");
    assert!(!code.contains("panic!(\"P: объект"), "паника в исходе");
    // Перевод — одна невстраиваемая функция на интерфейс, члены её только зовут (с получателем).
    assert_eq!(code.matches("#[inline(never)]\nfn poly_to_js_p<'s, D: DomTypes>(").count(), 1, "общая функция");
    assert_eq!(code.matches("poly_to_js_p::<D>(scope, ").count(), 2, "вызовы из членов");
    assert!(!code.contains("poly_to_js_p::<D>(scope, r, None)"), "вызов без получателя");
    assert_eq!(code.matches("P: object {} does not implement the interface").count(), 1, "повтор перевода");
}

/// `overloads = ["constructor"]` без поддержки — ошибка генератора, а не молчаливый
/// выбор первой перегрузки: одна перегрузка в IDL, вариативный аргумент, разные условия.
#[test]
fn constructor_overloads_unsupported() {
    let run = |ctors: &str| {
        let src = format!("{GLOBAL} [Exposed=Window] interface X {{ {ctors} }};");
        let defs = idl::parse(&src).map_err(|e| format!("idl: {e}"))?;
        let (masks, ot) = (BTreeMap::new(), BTreeSet::new());
        let cx = model::Ctx { features: &masks, used: Default::default(), origin_trials: &ot, snapshot: &BTreeSet::new() };
        let m = model::build(&[("t.idl".to_string(), defs)], &cx)?;
        let set: BTreeSet<String> = ["constructor".to_string()].into();
        let slice = BTreeMap::from([("X".to_string(), set.clone())]);
        let over = BTreeMap::from([("X".to_string(), set)]);
        let none = BTreeSet::new();
        emit::Gen::new(&m, &slice, &none, &none, &none)?.overloads(&over)?.emit()
    };
    assert_eq!(run("constructor(long a);").unwrap_err(), "X.constructor: overloads — в IDL одна перегрузка");
    assert_eq!(
        run("constructor(long a); constructor(DOMString s, long... rest);").unwrap_err(),
        "X.constructor: overloads — вариативный аргумент не поддержан"
    );
    run("constructor(long a, long b); constructor(sequence<long> d, long w, optional long h);").expect("две перегрузки");
}

/// Объединение с перечислением и другим строковым типом (или вторым перечислением)
/// недопустимо по WebIDL — ошибка генератора; с числом — допустимо.
#[test]
fn union_enum_with_string_rejected() {
    let run = |ty: &str| {
        let src = format!("{GLOBAL} enum E {{ \"a\" }}; enum F {{ \"b\" }}; [Exposed=Window] interface X {{ undefined go({ty} v); }};");
        let defs = idl::parse(&src).map_err(|e| format!("idl: {e}"))?;
        let (masks, ot) = (BTreeMap::new(), BTreeSet::new());
        let cx = model::Ctx { features: &masks, used: Default::default(), origin_trials: &ot, snapshot: &BTreeSet::new() };
        let m = model::build(&[("t.idl".to_string(), defs)], &cx)?;
        let set: BTreeSet<String> = ["go".to_string()].into();
        let slice = BTreeMap::from([("X".to_string(), set)]);
        let none = BTreeSet::new();
        emit::Gen::new(&m, &slice, &none, &none, &none)?.emit().map(|(c, _)| c)
    };
    assert!(run("(unsigned long or E)").expect("с числом").contains("EOrUnsignedLong"));
    for bad in ["(DOMString or E)", "(E or F)"] {
        let e = run(bad).expect_err(bad);
        assert_eq!(e, "X.go: нет поддержанной перегрузки", "{bad}");
    }
}

/// `null_ret` у операции из `overloads` (Blink `Document::open` с окном): `Option<T>` у каждой
/// перегрузки; перегрузка с исходом не-интерфейса — ошибка генератора.
#[test]
fn null_ret_overloads() {
    let run = |ops: &str| {
        let src = format!("{GLOBAL} [Exposed=Window] interface L {{}}; [Exposed=Window] interface X {{ {ops} }};");
        let defs = idl::parse(&src).map_err(|e| format!("idl: {e}"))?;
        let (masks, ot) = (BTreeMap::new(), BTreeSet::new());
        let cx = model::Ctx { features: &masks, used: Default::default(), origin_trials: &ot, snapshot: &BTreeSet::new() };
        let m = model::build(&[("t.idl".to_string(), defs)], &cx)?;
        let set: BTreeSet<String> = ["go".to_string()].into();
        let slice = BTreeMap::from([("L".to_string(), BTreeSet::new()), ("X".to_string(), set.clone())]);
        let list = BTreeMap::from([("X".to_string(), set)]);
        let none = BTreeSet::new();
        emit::Gen::new(&m, &slice, &none, &none, &none)?.overloads(&list)?.null_ret(&list)?.emit()
    };
    let (code, _) = run("X go(optional long a = 0); [RaisesException] L go(double x, double y);").expect("исходы — интерфейсы");
    let code = code.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(code.contains("a: i32) -> Option<untra_js::Gc<'s, D::X>>;"), "первая перегрузка");
    assert!(code.contains("x: f64, y: f64) -> untra_js::Fallible<Option<untra_js::Gc<'s, D::L>>>;"), "вторая перегрузка");
    assert_eq!(
        run("X go(long a); long go(double x, double y);").unwrap_err(),
        "X.go: null_ret — только исход необнуляемого интерфейса"
    );
}

/// `overloads` с `Promise<T>`: исход — у всех перегрузок или ни у одной (WebIDL §2.5.3),
/// `pending` — только у перегрузок с `Promise<T>`; иначе ошибка генератора.
#[test]
fn promise_overloads_plan() {
    let run = |ops: &str, pending: bool| {
        let src = format!("{GLOBAL} [Exposed=Window] interface X {{ {ops} }};");
        let defs = idl::parse(&src).map_err(|e| format!("idl: {e}"))?;
        let (masks, ot) = (BTreeMap::new(), BTreeSet::new());
        let cx = model::Ctx { features: &masks, used: Default::default(), origin_trials: &ot, snapshot: &BTreeSet::new() };
        let m = model::build(&[("t.idl".to_string(), defs)], &cx)?;
        let set: BTreeSet<String> = ["go".to_string()].into();
        let slice = BTreeMap::from([("X".to_string(), set.clone())]);
        let over = BTreeMap::from([("X".to_string(), set.clone())]);
        let pend = if pending { BTreeMap::from([("X".to_string(), set)]) } else { BTreeMap::new() };
        let none = BTreeSet::new();
        emit::Gen::new(&m, &slice, &none, &none, &none)?.overloads(&over)?.pending(&pend)?.emit()
    };
    assert_eq!(
        run("Promise<long> go(long a); long go(DOMString s, long b);", false).unwrap_err(),
        "X.go: overloads — Promise<T> не у всех перегрузок"
    );
    assert_eq!(
        run("long go(long a); long go(DOMString s, long b);", true).unwrap_err(),
        "X.go: pending — только член Promise<T>"
    );
    let two = "Promise<long> go(optional long a = 0); Promise<long> go(double x, double y);";
    let (code, _) = run(two, false).expect("Promise<T> у всех перегрузок");
    let code = code.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(code.contains("fn go_2<'s>(this: untra_js::Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>, x: f64, y: f64) -> untra_js::Fallible<i32>;"), "метод перегрузки");
    let (code, _) = run(two, true).expect("pending");
    let code = code.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(code.contains("x: f64, y: f64) -> untra_js::Fallible<untra_js::JsPromise<'s>>;"), "pending — промис реализации");
}

/// `frozen_same`: только атрибут `readonly` типа `FrozenArray<T>` без `[SaveSameObject]`/
/// `[CachedAttribute]`; иначе ошибка генератора. Годный — запоминается на обёртке.
#[test]
fn frozen_same_plan() {
    let run = |attr: &str| {
        let src = format!("{GLOBAL} [Exposed=Window] interface X {{ {attr} }};");
        let defs = idl::parse(&src).map_err(|e| format!("idl: {e}"))?;
        let (masks, ot) = (BTreeMap::new(), BTreeSet::new());
        let cx = model::Ctx { features: &masks, used: Default::default(), origin_trials: &ot, snapshot: &BTreeSet::new() };
        let m = model::build(&[("t.idl".to_string(), defs)], &cx)?;
        let set: BTreeSet<String> = ["a".to_string()].into();
        let slice = BTreeMap::from([("X".to_string(), set.clone())]);
        let frozen = BTreeMap::from([("X".to_string(), set)]);
        let none = BTreeSet::new();
        emit::Gen::new(&m, &slice, &none, &none, &none)?.frozen_same(&frozen)?.emit()
    };
    let err = "X.a: frozen_same — только атрибут readonly FrozenArray<T> без [SaveSameObject]/[CachedAttribute], optional и [CheckSecurity]";
    assert_eq!(run("readonly attribute DOMString a;").unwrap_err(), err);
    assert_eq!(run("[SaveSameObject] readonly attribute FrozenArray<long> a;").unwrap_err(), err);
    let (code, _) = run("readonly attribute FrozenArray<long> a;").expect("FrozenArray<T>");
    assert!(code.contains("crate::conv::kept("), "массив запоминается на обёртке");
    let (code, _) = run("readonly attribute FrozenArray<long>? a;").expect("FrozenArray<T>?");
    assert!(code.contains("crate::conv::kept("), "и у FrozenArray<T>?");
}

/// Атрибут-заглушка с типом интерфейса `[Global]` (`documentPictureInPicture.window`,
/// `DocumentPictureInPictureEvent.window`) — обычная заглушка `Get` (`undefined`), а не
/// пустой экземпляр: экземпляр `[Global]` бывает только глобальным объектом контекста,
/// иначе геттеры `[CachedAccessor]` на нём роняют V8 (`LookupCachedProperty`). Прочий
/// не-nullable интерфейс — по-прежнему пустой экземпляр.
#[test]
fn global_typed_stub_attribute_is_plain_get() {
    let src = format!(
        "{GLOBAL}\n[Exposed=Window] interface L {{}};\n\
         [Exposed=Window] interface P {{ readonly attribute Window w; readonly attribute L l; }};"
    );
    let (code, _) = emit(&src, &[("P", &[])]).expect("привязки");
    let code = code.split_whitespace().collect::<Vec<_>>().join(" ");
    let objects = code.matches("crate::shape::StubKind::Object {").count();
    assert_eq!(objects, 1, "пустой экземпляр — только у P.l");
    assert!(code.contains("crate::shape::StubKind::Get,"), "P.w — заглушка Get");
}

/// `sequence<I>`, `I` — интерфейс вне среза: только исход операции (`getAnimations()`) —
/// `Vec<JsObject>`, элементы — объекты как есть. Аргумент, `Promise<sequence<I>>`, атрибут
/// `FrozenArray<I>`, сам `I` и перегрузки — по-прежнему ошибка генератора.
#[test]
fn foreign_sequence_only_as_operation_result() {
    let run = |m: &str| {
        let src = format!("{GLOBAL} [Exposed=Window] interface L {{}}; [Exposed=Window] interface X {{ {m} }};");
        emit(&src, &[("X", &["go"])])
    };
    let (code, _) = run("sequence<L> go();").expect("исход sequence<I>");
    let code = code.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        code.contains("fn go<'s>(this: untra_js::Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>) -> Vec<untra_js::JsObject<'s>>;"),
        "метод трейта"
    );
    assert!(code.contains("untra_js_core::glue::object_local(x0).into()"), "элемент — объект как есть");
    for m in ["L go();", "undefined go(sequence<L> a);", "Promise<sequence<L>> go();", "FrozenArray<L> go();"] {
        assert_eq!(run(m).unwrap_err(), "X.go: нет поддержанной перегрузки", "{m}");
    }
    assert!(run("readonly attribute FrozenArray<L> go;").is_err(), "атрибут");
}
