//! Преобразования WebIDL ↔ JS у реализованных членов (WebIDL §3.2, §3.7.6):
//! числа, `any`/`object`, колбэки и обработчики событий, перечисления,
//! последовательности, значения по умолчанию, вариативные аргументы,
//! `Promise<T>`; тексты ошибок Chrome, порядок преобразования аргументов.
//!
//! Тест собирает копию крейта (`src/conv.rs`, `src/shape.rs`) с привязками
//! тестового манифеста (`tests/implemented.toml`, IDL — `tests/conv.idl`):
//! тестовые интерфейсы в привязки страницы не попадают.
#![forbid(unsafe_code)]
// Копия крейта: часть таблиц формы и функций тестовому IDL не нужна.
#![allow(dead_code)]

#[path = "../src/conv.rs"]
mod conv;
#[path = "../src/reflect.rs"]
mod reflect;
#[path = "../src/shape.rs"]
mod shape;

include!(concat!(env!("OUT_DIR"), "/conv_test.rs"));

use untra_js::{
    AnyGc, Error, Fallible, Gc, GcCell, JsBuffer, JsFunction, JsObject, JsValue, Member, MemberVec, Scope, Trace,
    TracedPromise, TracedRef, Wrappable, WrapperSlot,
};
use untra_js_core::glue as js_glue;
// Как в корне крейта (`untra_bindings::Intercept`): трейты называют `crate::Intercept`.
use untra_js_core::glue::Intercept;
use untra_js_core::v8::{self, PinScope};

#[derive(Trace)]
struct Obj {
    wrapper: WrapperSlot,
    #[no_trace]
    iface: &'static str,
    #[no_trace]
    log: GcCell<String>,
    #[no_trace]
    nums: GcCell<Vec<(&'static str, f64)>>,
    #[no_trace]
    modes: GcCell<(ConvKind, Option<ConvKind>)>,
    callback: TracedRef,
    onfoo: TracedRef,
    onerror: TracedRef,
    /// Обработчики `HandlerTest` по номеру имени (`handler_slot`).
    handlers: [TracedRef; 5],
    /// Элементы и имена коллекций (`CollTest`, `CollIter`, `CollOver`).
    #[no_trace]
    items: GcCell<Vec<String>>,
    #[no_trace]
    names: GcCell<Vec<String>>,
    /// Значение именованного свойства `CollTest` — один объект.
    child: Member<Obj>,
    /// Вызовы геттера `frozenList` (тот же объект — без повторного вызова).
    #[no_trace]
    reads: GcCell<u32>,
    /// `[CachedAttribute=isMaybeFrozenDirty]`: `maybeFrozen` сменился (`renew()`).
    #[no_trace]
    dirty: GcCell<bool>,
    /// Части `GenOver` (значения-объекты записей).
    parts: MemberVec<Obj>,
    /// Атрибуты содержимого (`ReflTest`): хук `ContentAttributes`.
    #[no_trace]
    attrs: GcCell<Vec<(String, String)>>,
    /// Явно заданные элементы атрибутов `peer` и `peers` (`Element`) и признак
    /// «явный список задан» по имени.
    peer: MemberVec<Obj>,
    peers: MemberVec<Obj>,
    #[no_trace]
    explicit: GcCell<Vec<&'static str>>,
    /// Промис атрибута `ConvTest.closed` (`pending`): создаётся при первом чтении.
    closed: TracedPromise,
    /// Окно объекта (как окно документа узла; пусто — отсоединён) и
    /// происхождение окна: хук `DomTypes::allow_access`.
    home: Member<Obj>,
    #[no_trace]
    origin: GcCell<&'static str>,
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
            log: GcCell::new(String::new()),
            nums: GcCell::new(Vec::new()),
            modes: GcCell::new((ConvKind::Alpha, None)),
            callback: TracedRef::empty(),
            onfoo: TracedRef::empty(),
            onerror: TracedRef::empty(),
            handlers: std::array::from_fn(|_| TracedRef::empty()),
            items: GcCell::new(Vec::new()),
            names: GcCell::new(Vec::new()),
            child: Member::empty(),
            reads: GcCell::new(0),
            dirty: GcCell::new(true),
            parts: MemberVec::new(),
            attrs: GcCell::new(Vec::new()),
            peer: MemberVec::new(),
            peers: MemberVec::new(),
            explicit: GcCell::new(Vec::new()),
            closed: TracedPromise::empty(),
            home: Member::empty(),
            origin: GcCell::new(""),
        },
    )
}

struct T;

thread_local! {
    /// Ход области `[CEReactions]`: `[` — вход, `]` — выход, между ними — вызовы методов.
    static CE_LOG: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    /// Скрипт «реакций»: его исполняет выход из области.
    static CE_REACT: std::cell::Cell<&'static str> = const { std::cell::Cell::new("") };
}

fn ce_log(s: &str) {
    CE_LOG.with(|l| l.borrow_mut().push_str(s));
}

impl DomTypes for T {
    type WindowProperties = Obj;
    type Window = Obj;
    type SecTest = Obj;
    type ConvTest = Obj;
    type HandlerTest = Obj;
    type CollTest = Obj;
    type CollIter = Obj;
    type PairIter = Obj;
    type ValueIter = Obj;
    type AsyncValueIter = Obj;
    type AsyncPairIter = Obj;
    type GenTest = Obj;
    type GenAnon = Obj;
    type CollOver = Obj;
    type CollMap = Obj;
    type CollStore = Obj;
    type CollRaise = Obj;
    type FactTest = Obj;
    type CollBase = Obj;
    type CollForm = Obj;
    type CollOpts = Obj;
    type CollPlain = Obj;
    type CollSheets = Obj;
    type CollSheetsSub = Obj;
    type CollFormEl = Obj;
    type GenPart = Obj;
    type GenOver = Obj;
    type ReflTest = Obj;
    type Element = Obj;
    type ReflChild = Obj;
    type ReflOff = Obj;
    type OpsNoArgs = Obj;
    type SameName = Obj;
    type SeqIface = Obj;
    type CtorOver = Obj;
    type CtorDict = Obj;
    type UnionEnum = Obj;
    type UndefUnion = Obj;

    /// Область `[CEReactions]` — скобки в `CE_LOG`; снятие при панике — `!`.
    fn ce_push(_cx: &mut Scope<'_, '_>) {
        ce_log("[");
    }
    fn ce_pop(cx: &mut Scope<'_, '_>) {
        ce_log("]");
        let src = CE_REACT.get();
        if !src.is_empty() {
            ev(js_glue::pin(cx), src);
        }
    }
    fn ce_abort(_cx: &mut Scope<'_, '_>) {
        ce_log("!");
    }

    /// Доступ — окна одного происхождения; объект без окна (отсоединён) — отказ.
    fn allow_access<'s>(cx: &mut Scope<'s, '_>, accessing: Option<untra_js::AnyGc<'s>>, target: untra_js::AnyGc<'s>) -> bool {
        let (Some(a), Some(t)) = (accessing.and_then(|a| a.downcast::<Obj>()), target.downcast::<Obj>()) else {
            return false;
        };
        let Some(home) = t.home.get(cx) else {
            return false;
        };
        a.origin.with(cx, |o| *o) == home.origin.with(cx, |o| *o)
    }
}

/// Кадры окна: `items` — их число, кадр — `child` (без него — само окно).
impl WindowMethods<T> for Obj {
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.items.with(cx, |v| v.len() as u32)
    }
    fn indexed_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, Self>> {
        if index >= this.items.with(cx, |v| v.len() as u32) {
            return None;
        }
        Some(this.child.get(cx).unwrap_or(this))
    }
}

/// Именованные свойства окна: имена — `names`, значение — обёртка `child`
/// (без него — само окно).
impl WindowPropertiesMethods<T> for Obj {
    fn named_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Option<untra_js::JsObject<'s>> {
        if !this.names.with(cx, |v| v.contains(&name)) {
            return None;
        }
        let o = this.child.get(cx).unwrap_or(this);
        Some(untra_js::to_js(cx, o))
    }
    fn supported_names<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        this.names.with(cx, |v| v.clone())
    }
}

/// `SecTest`: цель — `child`; `secured`/`securedOp` — та же цель с
/// `[CheckSecurity=ReturnValue]`.
impl SecTestMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        Ok(obj(cx, "SecTest"))
    }
    fn target<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Self>> {
        this.child.get(cx)
    }
    fn set_target<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Option<Gc<'s, Self>>) {
        this.child.set(cx, value);
    }
    fn secured<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Self>> {
        this.child.get(cx)
    }
    fn secured_op<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Self>> {
        this.child.get(cx)
    }
}

/// Сеттер числа: значение в журнал (как его получила реализация) и в хранилище.
fn put(this: Gc<'_, Obj>, cx: &mut Scope<'_, '_>, name: &'static str, shown: String, v: f64) {
    this.log.with(cx, |l| l.push_str(&format!("{name}={shown};")));
    this.nums.with(cx, |n| {
        n.retain(|(k, _)| *k != name);
        n.push((name, v));
    });
}

fn get(this: Gc<'_, Obj>, cx: &mut Scope<'_, '_>, name: &str) -> f64 {
    this.nums
        .with(cx, |n| n.iter().find(|(k, _)| *k == name).map(|x| x.1))
        .unwrap_or(0.0)
}

macro_rules! num_attr {
    ($get:ident, $set:ident, $t:ty) => {
        fn $get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> $t {
            get(this, cx, stringify!($get)) as $t
        }
        fn $set<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: $t) {
            put(this, cx, stringify!($get), format!("{value:?}"), value as f64)
        }
    };
}

fn handler<'s>(r: &TracedRef, cx: &mut Scope<'s, '_>) -> Option<JsObject<'s>> {
    r.get(cx).and_then(|v| v.as_object())
}

fn handler_slot(name: &str) -> usize {
    match name {
        "onalpha" => 0,
        "onbeta" => 1,
        "ongamma" => 2,
        "ondelta" => 3,
        "onlenient" => 4,
        _ => panic!("неожиданное имя обработчика {name}"),
    }
}

impl HandlerTestMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        Ok(obj(cx, "HandlerTest"))
    }
    fn take_log<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.log.with(cx, std::mem::take)
    }
    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        this.log.with(cx, |l| l.push_str(&format!("get {name};")));
        handler(&this.handlers[handler_slot(name)], cx)
    }
    fn set_event_handler<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        name: &'static str,
        value: Option<JsObject<'s>>,
    ) {
        this.log.with(cx, |l| l.push_str(&format!("set {name};")));
        this.handlers[handler_slot(name)].set(cx, value.map(Into::into));
    }
    fn onexplicit<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<JsObject<'s>> {
        this.log.with(cx, |l| l.push_str("explicit;"));
        None
    }
    fn set_onexplicit<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, _value: Option<JsObject<'s>>) {
        this.log.with(cx, |l| l.push_str("set explicit;"));
    }
    fn rep_impl<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> i32 {
        42
    }
    fn lenient_impl<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> i32 {
        7
    }
}

impl ConvTestMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, seed: i32) -> Fallible<Gc<'s, Self>> {
        let o = obj(cx, "ConvTest");
        o.log.with(cx, |l| l.push_str(&format!("seed={seed};")));
        Ok(o)
    }
    fn take_log<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.log.with(cx, std::mem::take)
    }
    num_attr!(b, set_b, i8);
    num_attr!(o, set_o, u8);
    num_attr!(s, set_s, i16);
    num_attr!(us, set_us, u16);
    num_attr!(l, set_l, i32);
    num_attr!(ul, set_ul, u32);
    num_attr!(ll, set_ll, i64);
    num_attr!(ull, set_ull, u64);
    num_attr!(f, set_f, f32);
    num_attr!(uf, set_uf, f32);
    num_attr!(d, set_d, f64);
    num_attr!(ud, set_ud, f64);
    num_attr!(el, set_el, i32);
    num_attr!(eull, set_eull, u64);
    num_attr!(co, set_co, u8);
    num_attr!(cll, set_cll, i64);
    num_attr!(es, set_es, i16);

    fn ints<'s>(
        _: Gc<'s, Self>,
        _: &mut Scope<'s, '_>,
        b: i8,
        o: u8,
        s: i16,
        us: u16,
        l: i32,
        ul: u32,
        ll: i64,
        ull: u64,
    ) -> String {
        format!("{b} {o} {s} {us} {l} {ul} {ll} {ull}")
    }
    fn floats<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, f: f32, uf: f32, d: f64, ud: f64) -> String {
        format!("{f:?} {uf:?} {d:?} {ud:?}")
    }
    fn ranges<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, e: i32, c: u16, big: u64) -> String {
        format!("{e} {c} {big}")
    }
    fn order<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, a: i32, b: String, c: f64) -> String {
        assert!(b != "panic", "паника операции");
        this.log.with(cx, |l| l.push_str("order;"));
        format!("{a} {b} {c}")
    }
    fn echo<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, v: JsValue<'s>) -> JsValue<'s> {
        v
    }
    fn echo_object<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, o: JsObject<'s>) -> JsObject<'s> {
        o
    }
    fn maybe_object<'s>(
        _: Gc<'s, Self>,
        _: &mut Scope<'s, '_>,
        o: Option<JsObject<'s>>,
    ) -> Option<JsObject<'s>> {
        o
    }
    fn nothing<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: JsValue<'s>) {
        let s = v.to_string_lossy(cx);
        this.log.with(cx, |l| l.push_str(&format!("nothing={s};")));
    }
    fn bytes<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, s: String) -> String {
        s
    }
    fn null_empty<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, s: String) -> String {
        format!("[{s}]")
    }
    fn call<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        cb: JsFunction<'s>,
        v: JsValue<'s>,
    ) -> JsValue<'s> {
        let recv = untra_js::to_js(cx, this).into();
        match cb.call(cx, recv, &[v]) {
            Ok(r) | Err(r) => r,
        }
    }
    fn callback<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<JsFunction<'s>> {
        this.callback.get(cx).and_then(|v| v.as_function())
    }
    fn set_callback<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Option<JsFunction<'s>>) {
        this.callback.set(cx, value.map(JsValue::from));
    }
    fn onfoo<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<JsObject<'s>> {
        handler(&this.onfoo, cx)
    }
    fn set_onfoo<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Option<JsObject<'s>>) {
        this.onfoo.set(cx, value.map(JsValue::from));
    }
    fn onerror<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<JsObject<'s>> {
        handler(&this.onerror, cx)
    }
    fn set_onerror<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Option<JsObject<'s>>) {
        this.onerror.set(cx, value.map(JsValue::from));
    }
    fn kind<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, k: ConvKind) -> ConvKind {
        k
    }
    fn mode<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> ConvKind {
        this.modes.with(cx, |m| m.0)
    }
    fn set_mode<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: ConvKind) {
        this.modes.with(cx, |m| m.0 = value);
    }
    fn maybe_mode<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<ConvKind> {
        this.modes.with(cx, |m| m.1)
    }
    fn set_maybe_mode<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Option<ConvKind>) {
        this.modes.with(cx, |m| m.1 = value);
    }
    fn defaults<'s>(
        _: Gc<'s, Self>,
        _: &mut Scope<'s, '_>,
        a: i32,
        b: String,
        c: bool,
        k: ConvKind,
        d: Option<f64>,
        e: f64,
        s: Vec<i32>,
    ) -> String {
        format!("{a} {b:?} {c} {k:?} {d:?} {e} {s:?}")
    }
    fn optionals<'s>(
        _: Gc<'s, Self>,
        _: &mut Scope<'s, '_>,
        a: Option<i32>,
        b: Option<Option<String>>,
    ) -> String {
        format!("{a:?} {b:?}")
    }
    fn rest<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, first: String, rest: Vec<i32>) -> String {
        format!("{first} {rest:?}")
    }
    fn longs<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, s: Vec<i32>) -> Vec<i32> {
        s
    }
    fn nested<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, s: Vec<Vec<String>>) -> Vec<Vec<String>> {
        s
    }
    fn frozen<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, s: Vec<String>) -> String {
        s.join(",")
    }
    fn kinds<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, s: Vec<ConvKind>) -> Vec<ConvKind> {
        s
    }
    fn later<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, x: i32) -> Fallible<i32> {
        Ok(x * 2)
    }
    fn fail<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, type_error: bool) -> Fallible<()> {
        if type_error {
            Err(Error::Type("boom".into()))
        } else {
            Ok(())
        }
    }
    fn fail_raises<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> Fallible<String> {
        Err(Error::Type("raised".into()))
    }
    fn ready<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Obj>> {
        Ok(this)
    }
    fn fail_dom<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> Fallible<()> {
        Err(Error::Dom {
            name: "NotFoundError",
            message: "dom".into(),
        })
    }
    fn handler_arg<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, h: Option<JsObject<'s>>) -> String {
        match h {
            None => "null".into(),
            Some(o) if o.as_function().is_some() => "function".into(),
            Some(_) => "object".into(),
        }
    }
    fn pick<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        handler: ConvCallbackOrString<'s>,
        n: i32,
        rest: Vec<JsValue<'s>>,
    ) -> Fallible<String> {
        let rest: Vec<String> = rest.into_iter().map(|v| v.to_string_lossy(cx)).collect();
        let h = match handler {
            ConvCallbackOrString::ConvCallback(f) => {
                let recv = untra_js::to_js(cx, this).into();
                let r = match f.call(cx, recv, &[]) {
                    Ok(r) | Err(r) => r,
                };
                format!("fn:{}", r.to_string_lossy(cx))
            }
            ConvCallbackOrString::String(s) => format!("str:{s}"),
        };
        Ok(format!("{h} {n} [{}]", rest.join(",")))
    }
    fn either<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, v: ConvCallbackOrString<'s>) -> String {
        match v {
            ConvCallbackOrString::ConvCallback(_) => "fn".into(),
            ConvCallbackOrString::String(s) => format!("str:{s}"),
        }
    }
    fn dict_arg<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, d: ConvDict<'s, T>) -> String {
        let opt = |cx: &mut Scope<'s, '_>, v: Option<JsValue<'s>>| match v {
            None => "absent".to_string(),
            Some(v) => v.to_string_lossy(cx),
        };
        let anything = d.anything.to_string_lossy(cx);
        let bare = opt(cx, d.bare);
        let obj = match d.obj {
            None => "absent",
            Some(None) => "null",
            Some(Some(o)) => o.iface,
        };
        if let Some(p) = d.later {
            let _ = p.create_data_property(cx, "seen", JsValue::from(p));
        }
        format!(
            "must={} {} anything={anything} bare={bare} kind={} inner=({}) obj={obj} foreign={} cb={} list={:?} later={}",
            d.must,
            base_text(&d.base),
            d.kind.as_str(),
            base_text(&d.inner),
            if d.foreign.is_some() { "obj" } else { "absent" },
            if d.cb.is_some() { "fn" } else { "absent" },
            d.list,
            if d.later.is_some() { "promise" } else { "absent" },
        )
    }
    fn base_arg<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, b: ConvBase) -> String {
        base_text(&b)
    }
    fn bool_or_dict<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, v: Option<BooleanOrConvBase>) -> String {
        match v {
            None => "none".into(),
            Some(BooleanOrConvBase::Boolean(b)) => format!("bool:{b}"),
            Some(BooleanOrConvBase::ConvBase(d)) => format!("dict:{}", base_text(&d)),
        }
    }
    fn req_or_bool<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, v: BooleanOrConvDict<'s, T>) -> String {
        match v {
            BooleanOrConvDict::Boolean(b) => format!("bool:{b}"),
            BooleanOrConvDict::ConvDict(d) => format!("dict:{}", d.must),
        }
    }
    fn obj_or_string<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, v: Option<ConvTestOrString<'s, T>>) -> String {
        match v {
            None => "null".into(),
            Some(ConvTestOrString::ConvTest(o)) => format!("obj:{}", o.iface),
            Some(ConvTestOrString::String(s)) => format!("str:{s}"),
        }
    }
    fn num_bool_fn<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, v: BooleanOrConvCallbackOrDouble<'s>) -> String {
        match v {
            BooleanOrConvCallbackOrDouble::Boolean(b) => format!("bool:{b}"),
            BooleanOrConvCallbackOrDouble::ConvCallback(_) => "fn".into(),
            BooleanOrConvCallbackOrDouble::Double(x) => format!("num:{x}"),
        }
    }
    fn obj_or_long<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, v: LongOrObject<'s>) -> String {
        match v {
            LongOrObject::Long(x) => format!("long:{x}"),
            LongOrObject::Object(o) => format!("obj:{}", o.as_function().is_some()),
        }
    }
    fn obj_or_fn<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, v: ConvCallbackOrConvTest<'s, T>) -> String {
        match v {
            ConvCallbackOrConvTest::ConvCallback(_) => "fn".into(),
            ConvCallbackOrConvTest::ConvTest(o) => format!("obj:{}", o.iface),
        }
    }
    fn make_out<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, full: bool) -> ConvOut {
        let pair = |name: Option<&str>, n| ConvPair { name: name.map(String::from), n };
        if !full {
            return ConvOut { base: pair(None, 5), list: None, flag: None, maybe: None, kind: None };
        }
        ConvOut {
            base: pair(Some("a"), 5),
            list: Some(vec![pair(Some("x"), 1), pair(None, 2)]),
            flag: Some(true),
            maybe: Some(None),
            kind: Some(ConvKind::BetaGamma),
        }
    }
    fn later_out<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> Fallible<ConvOut> {
        let base = ConvPair { name: None, n: 7 };
        Ok(ConvOut { base, list: Some(Vec::new()), flag: None, maybe: Some(Some("m".into())), kind: None })
    }
    /// Значение есть, только если `l` не 0 (источник значения `optional`).
    fn sometimes<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<i32> {
        let l = get(this, cx, "l") as i32;
        (l != 0).then_some(l)
    }
    fn peer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Obj>> {
        let l = get(this, cx, "l") as i32;
        (l != 0).then(|| coll(cx, "GenPart", vec![l.to_string()], Vec::new()))
    }
    fn view<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: untra_js::JsBuffer<'s>) -> String {
        buf_text(cx, v)
    }
    fn bytes_of<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: untra_js::JsBuffer<'s>) -> String {
        buf_text(cx, v)
    }
    fn shared_ok<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: untra_js::JsBuffer<'s>) -> String {
        format!("{}:{}:{}", v.kind().name(), v.byte_length(cx), v.is_shared(cx))
    }
    fn u8<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: untra_js::JsBuffer<'s>) -> String {
        buf_text(cx, v)
    }
    fn settle_later<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: i32) -> Fallible<untra_js::JsPromise<'s>> {
        if v < 0 {
            return Err(untra_js::Error::Range("negative".into()));
        }
        let p = untra_js::JsPromise::new(cx).expect("промис");
        let n = JsValue::number(cx, f64::from(v));
        p.resolve(cx, n).expect("исполнен");
        Ok(p)
    }
    fn closed<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<untra_js::JsPromise<'s>> {
        if let Some(p) = this.closed.get(cx) {
            return Ok(p);
        }
        let p = untra_js::JsPromise::new(cx).ok_or(Error::Thrown)?;
        this.closed.set(cx, Some(p));
        Ok(p)
    }
    fn settle_closed<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: i32) {
        let p = this.closed.get(cx).expect("closed прочитан");
        let n = JsValue::number(cx, f64::from(v));
        let r = if v < 0 { p.reject(cx, n) } else { p.resolve(cx, n) };
        r.expect("исполнен");
    }
    fn fill_bytes<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: untra_js::JsBuffer<'s>) -> untra_js::JsBuffer<'s> {
        let n = v.byte_length(cx);
        let src: Vec<u8> = (1..=n).map(|i| i as u8).collect();
        assert_eq!(v.write(cx, &src), n);
        v
    }
}

/// Вид, длина и байты буфера.
fn buf_text<'s>(cx: &mut Scope<'s, '_>, v: untra_js::JsBuffer<'s>) -> String {
    let bytes = v.to_vec(cx);
    format!("{}:{}:{:?}", v.kind().name(), v.byte_length(cx), bytes)
}

fn base_text(b: &ConvBase) -> String {
    format!("zeta={} alpha={:?} ranged={}", b.zeta, b.alpha, b.ranged)
}

/// Контекст с глобальным `Window` и `t = new ConvTest()`; `f` — проверки.
fn with_page(f: impl FnOnce(&mut PinScope<'_, '_>)) {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = js_glue::runtime_pin(rs);
        let gt = crate::glue::install::<T>(hs, crate::shape::Platform::host(), crate::GlobalKind::Window).expect("установка");
        let ctx = js_glue::new_context(hs, Some(gt));
        let s = &mut v8::ContextScope::new(hs, ctx);
        let global = ctx.global(s);
        crate::glue::expose(s, global, crate::shape::ContextInfo { secure: true });
        let win = obj(js_glue::cx(s), "Window");
        js_glue::bind_global(s, ctx, win);
        ev(s, "globalThis.t = new ConvTest(); t.takeLog(); 0");
        f(s);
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

/// Исход выражения: `String(v)` или `Имя:сообщение` исключения.
fn out(s: &mut PinScope<'_, '_>, expr: &str) -> String {
    ev(
        s,
        &format!("try {{ String({expr}) }} catch (e) {{ e.constructor.name + ':' + e.message }}"),
    )
}

/// Исход промиса: `ok:String(v)` или `Имя:сообщение` причины.
fn settle(s: &mut PinScope<'_, '_>, expr: &str) -> String {
    ev(
        s,
        &format!(
            "globalThis.settled = 'pending'; Promise.resolve().then(() => {expr}).then(\
               v => settled = 'ok:' + String(v), \
               e => settled = e.constructor.name + ':' + e.message); 0"
        ),
    );
    s.perform_microtask_checkpoint();
    ev(s, "settled")
}

/// Пары «выражение → исход» в одном контексте.
fn check(s: &mut PinScope<'_, '_>, cases: &[(&str, &str)]) {
    for (expr, want) in cases {
        assert_eq!(out(s, expr), *want, "{expr}");
    }
}

#[test]
fn integers() {
    with_page(|s| {
        check(
            s,
            &[
                // WebIDL §3.2.4.9: по модулю 2^n, знаковые — в дополнительном коде.
                ("t.ints(-129, 256, 32768, -1, 2**31, -1, 2**63, -1)",
                 "127 0 -32768 65535 -2147483648 4294967295 -9223372036854775808 18446744073709551615"),
                ("t.ints(NaN, Infinity, -0, '42', '0x10', 3.9, -3.9, {valueOf() { return 7 }})",
                 "0 0 0 42 16 3 -3 7"),
                ("t.ints(-Infinity, 2**32 + 5, -1.5, 1e30, 2**32 + 5, -(2**32) - 1, 1e30, 2**100 + 2**48)",
                 "0 5 -1 0 5 4294967295 5076964154930102272 281474976710656"),
                ("t.ints(0, 0, 0, 0, 0, 0, 2**53, 2**116 + 2**64)", "0 0 0 0 0 0 9007199254740992 0"),
                ("t.ints(true, null, undefined, [], [9], '', ' 12 ', 1n)",
                 "TypeError:Failed to execute 'ints' on 'ConvTest': Cannot convert a BigInt value to a number"),
                ("t.ints(true, null, undefined, [], [9], '', ' 12 ', '1')", "1 0 0 0 9 0 12 1"),
                // Ошибка V8 из `ToNumber` у примитива — с префиксом члена (Blink
                // `ExceptionPropagationCallback`), как у `ToString` символа.
                ("t.ints(Symbol(), 0, 0, 0, 0, 0, 0, 0)", "TypeError:Failed to execute 'ints' on 'ConvTest': Cannot convert a Symbol value to a number"),
                ("t.floats(Symbol(), 0, 0, 0)", "TypeError:Failed to execute 'floats' on 'ConvTest': Cannot convert a Symbol value to a number"),
                ("t.floats(0, 0, 1n, 0)", "TypeError:Failed to execute 'floats' on 'ConvTest': Cannot convert a BigInt value to a number"),
                // [EnforceRange]: усечение, затем диапазон; не конечное — ошибка.
                ("t.ranges(-2147483648.9, 70000, 2**53 - 1)", "-2147483648 65535 9007199254740991"),
                ("t.ranges(2**31, 0, 0)",
                 "TypeError:Failed to execute 'ranges' on 'ConvTest': Value is outside the 'long' value range."),
                ("t.ranges(0, 0, 2**53)",
                 "TypeError:Failed to execute 'ranges' on 'ConvTest': Value is outside the 'unsigned long long' value range."),
                ("t.ranges(0, 0, -1)",
                 "TypeError:Failed to execute 'ranges' on 'ConvTest': Value is outside the 'unsigned long long' value range."),
                ("t.ranges(NaN, 0, 0)",
                 "TypeError:Failed to execute 'ranges' on 'ConvTest': Value is not of type 'long'."),
                ("t.ranges(-Infinity, 0, 0)",
                 "TypeError:Failed to execute 'ranges' on 'ConvTest': Value is infinite and not of type 'long'."),
                ("t.ranges(-0.9, 0, 0)", "0 0 0"),
                // [Clamp]: в диапазон, затем к ближайшему чётному.
                ("t.ranges(0, 2.5, 0) + '|' + t.ranges(0, 3.5, 0) + '|' + t.ranges(0, -1, 0) + '|' + t.ranges(0, NaN, 0)",
                 "0 2 0|0 4 0|0 0 0|0 0 0"),
            ],
        );
        // Атрибуты: значение, полученное реализацией, и чтение обратно.
        check(
            s,
            &[
                ("(t.b = 200, t.o = -1, t.s = 1e5, t.us = -2, t.l = 2**32 + 1, t.ul = -1, t.ll = -1, t.ull = 2**64, t.takeLog())",
                 "b=-56;o=255;s=-31072;us=65534;l=1;ul=4294967295;ll=-1;ull=0;"),
                ("[t.b, t.o, t.s, t.us, t.l, t.ul, t.ll, t.ull].join()", "-56,255,-31072,65534,1,4294967295,-1,0"),
                ("(t.co = 300, t.cll = 2**60, t.co + ' ' + t.cll)", "255 9007199254740991"),
                ("t.el = 2**31",
                 "TypeError:Failed to set the 'el' property on 'ConvTest': Value is outside the 'long' value range."),
                ("t.eull = Infinity",
                 "TypeError:Failed to set the 'eull' property on 'ConvTest': Value is infinite and not of type 'unsigned long long'."),
                // `[EnforceRange]` перед `attribute` относится к типу.
                ("t.es = 40000",
                 "TypeError:Failed to set the 'es' property on 'ConvTest': Value is outside the 'short' value range."),
                ("(t.el = -5.5, t.es = -32768, t.el + ' ' + t.es)", "-5 -32768"),
            ],
        );
    });
}

#[test]
fn floats() {
    with_page(|s| {
        check(
            s,
            &[
                ("t.floats(0.1, 1e40, -0, NaN)", "0.1 inf -0.0 NaN"),
                ("t.floats(1, -Infinity, 1.5, -Infinity)", "1.0 -inf 1.5 -inf"),
                ("t.floats(3.4028235677973366e38, 0, 0, 0)",
                 "TypeError:Failed to execute 'floats' on 'ConvTest': The provided float value is non-finite."),
                ("t.floats(NaN, 0, 0, 0)",
                 "TypeError:Failed to execute 'floats' on 'ConvTest': The provided float value is non-finite."),
                ("t.floats(0, 0, Infinity, 0)",
                 "TypeError:Failed to execute 'floats' on 'ConvTest': The provided double value is non-finite."),
                ("t.floats(0, 0, '1e3', {valueOf() { return 2 }})", "0.0 0.0 1000.0 2.0"),
                ("t.d = NaN",
                 "TypeError:Failed to set the 'd' property on 'ConvTest': The provided double value is non-finite."),
                ("t.f = -Infinity",
                 "TypeError:Failed to set the 'f' property on 'ConvTest': The provided float value is non-finite."),
                ("(t.ud = NaN, t.uf = 1e300, t.d = -0, t.f = 0.1, [t.ud, t.uf, Object.is(t.d, -0), t.f].join())",
                 "NaN,Infinity,true,0.10000000149011612"),
            ],
        );
    });
}

#[test]
fn argument_order_and_side_effects() {
    with_page(|s| {
        ev(s, "globalThis.seen = []; 0");
        check(
            s,
            &[
                // Аргументы — по порядку; исключение третьего — после первых двух,
                // реализация не вызывается.
                ("t.order({valueOf() { seen.push('a'); return 1 }}, {toString() { seen.push('b'); return 'x' }}, {valueOf() { seen.push('c'); throw new RangeError('boom') }})",
                 "RangeError:boom"),
                ("seen.join() + '|' + t.takeLog()", "a,b,c|"),
                ("(seen = [], t.order({valueOf() { seen.push('a'); throw new Error('first') }}, {toString() { seen.push('b'); return '' }}, 0))",
                 "Error:first"),
                ("seen.join()", "a"),
                // Ошибка типа во втором — после побочного эффекта первого.
                ("(seen = [], t.ranges({valueOf() { seen.push('a'); return 1 }}, 0, -5))",
                 "TypeError:Failed to execute 'ranges' on 'ConvTest': Value is outside the 'unsigned long long' value range."),
                ("seen.join()", "a"),
                // Число аргументов проверяется до преобразования.
                ("(seen = [], t.order({valueOf() { seen.push('a'); return 1 }}))",
                 "TypeError:Failed to execute 'order' on 'ConvTest': 3 arguments required, but only 1 present."),
                ("seen.length", "0"),
                ("t.order(1.9, 2, 3.25) + '|' + t.takeLog()", "1 2 3.25|order;"),
                // Конструктор: значение по умолчанию и проверка `new`.
                ("new ConvTest(5).takeLog() + new ConvTest().takeLog()", "seed=5;seed=0;"),
                ("ConvTest()",
                 "TypeError:Failed to construct 'ConvTest': Please use the 'new' operator, this DOM object constructor cannot be called as a function."),
            ],
        );
    });
}

#[test]
fn any_object_strings() {
    with_page(|s| {
        check(
            s,
            &[
                ("(o => t.echo(o) === o)({})", "true"),
                ("t.echo(undefined) === undefined && t.echo(null) === null && t.echo(1n) === 1n", "true"),
                ("(f => t.echoObject(f) === f)(() => 1)", "true"),
                ("t.echoObject(1)",
                 "TypeError:Failed to execute 'echoObject' on 'ConvTest': parameter 1 is not of type 'object'."),
                ("t.echoObject(null)",
                 "TypeError:Failed to execute 'echoObject' on 'ConvTest': parameter 1 is not of type 'object'."),
                ("[t.maybeObject(), t.maybeObject(null), t.maybeObject(undefined)].join() === ',,'", "true"),
                ("(o => t.maybeObject(o) === o)([])", "true"),
                ("t.maybeObject('x')",
                 "TypeError:Failed to execute 'maybeObject' on 'ConvTest': parameter 1 is not of type 'object'."),
                ("t.nothing({toString() { return 'v' }}) === undefined && t.takeLog()", "nothing=v;"),
                ("t.bytes('a\\u00ff') === 'a\\u00ff'", "true"),
                ("t.bytes('\\u0100')",
                 "TypeError:Failed to execute 'bytes' on 'ConvTest': String contains non ISO-8859-1 code point."),
                ("t.nullEmpty(null) + t.nullEmpty(undefined) + t.nullEmpty(0)", "[][undefined][0]"),
            ],
        );
    });
}

#[test]
fn callbacks_and_event_handlers() {
    with_page(|s| {
        check(
            s,
            &[
                ("t.call(function (x) { return this === t && x + 1 }, 1)", "2"),
                ("t.call({}, 1)",
                 "TypeError:Failed to execute 'call' on 'ConvTest': parameter 1 is not of type 'Function'."),
                ("t.call(null, 1)",
                 "TypeError:Failed to execute 'call' on 'ConvTest': parameter 1 is not of type 'Function'."),
                ("t.callback", "null"),
                ("t.callback = 5",
                 "TypeError:Failed to set the 'callback' property on 'ConvTest': The provided value is not of type 'Function'."),
                ("(f => (t.callback = f, t.callback === f))(() => 0)", "true"),
                ("(t.callback = undefined, t.callback)", "null"),
                // [LegacyTreatNonObjectAsNull]: не объект — null, любой объект — обработчик.
                ("t.onfoo", "null"),
                ("(o => (t.onfoo = o, t.onfoo === o))({})", "true"),
                ("(f => (t.onfoo = f, t.onfoo === f))(() => 0)", "true"),
                ("(t.onfoo = 5, t.onfoo)", "null"),
                ("(t.onfoo = {}, t.onfoo = 'x', t.onfoo)", "null"),
                ("(o => (t.onerror = o, t.onerror === o))([])", "true"),
                ("(t.onerror = true, t.onerror)", "null"),
            ],
        );
    });
}

#[test]
fn event_handlers_from_manifest() {
    with_page(|s| {
        ev(s, "globalThis.h = new HandlerTest(); 0");
        check(
            s,
            &[
                // Свои, из миксина и partial — общие методы с именем атрибута.
                ("[h.onalpha, h.onbeta, h.ongamma, h.ondelta].join() + '|' + h.takeLog()",
                 ",,,|get onalpha;get onbeta;get ongamma;get ondelta;"),
                ("(f => (h.ongamma = f, h.ongamma === f))(() => 0)", "true"),
                ("(h.ondelta = 5, h.ondelta)", "null"),
                ("(o => (h.onbeta = o, h.onbeta === o))({})", "true"),
                ("h.takeLog()", "set ongamma;get ongamma;set ondelta;get ondelta;set onbeta;get onbeta;"),
                // Член манифеста — свой метод, не общий.
                ("(h.onexplicit = null, h.onexplicit, h.takeLog())", "set explicit;explicit;"),
                // Не обработчик — заглушка.
                ("(h.plain = 'x', String(h.plain) + h.takeLog())", "undefined"),
                ("(d => [d.get.name, d.get.length, d.set.name, d.set.length].join())(Object.getOwnPropertyDescriptor(HandlerTest.prototype, 'ongamma'))",
                 "get ongamma,0,set ongamma,1"),
                ("Object.getOwnPropertyDescriptor(HandlerTest.prototype, 'onalpha').get.call({})",
                 "TypeError:Illegal invocation"),
                ("Object.getOwnPropertyDescriptor(HandlerTest.prototype, 'ondelta').set.call(h)",
                 "TypeError:Failed to set the 'ondelta' property on 'HandlerTest': 1 argument required, but only 0 present."),
                ("h.takeLog()", ""),
                // WebIDL §3.7.6: `[LegacyLenientThis]` — чужой получатель даёт
                // `undefined` без вызова реализации; свой — как обычно.
                ("(f => (h.onlenient = f, h.onlenient === f))(() => 0)", "true"),
                ("h.takeLog()", "set onlenient;get onlenient;"),
                ("(d => [d.get.call({}), d.set.call(new ConvTest(), null), d.get.call(t)].join())(Object.getOwnPropertyDescriptor(HandlerTest.prototype, 'onlenient'))",
                 ",,"),
                ("h.takeLog()", ""),
                ("(d => [d.get.call(h), d.get.call({}), d.get.call(t)].join())(Object.getOwnPropertyDescriptor(HandlerTest.prototype, 'lenientImpl'))",
                 "7,,"),
            ],
        );
    });
}

#[test]
fn replaceable() {
    with_page(|s| {
        ev(s, "globalThis.h = new HandlerTest(); 0");
        check(
            s,
            &[
                // WebIDL §3.7.6: сеттер определяет собственное свойство данных.
                ("h.rep", "undefined"),
                ("(h.rep = 5, h.rep)", "5"),
                ("JSON.stringify(Object.getOwnPropertyDescriptor(h, 'rep'))",
                 "{\"value\":5,\"writable\":true,\"enumerable\":true,\"configurable\":true}"),
                ("(delete h.rep, Object.hasOwn(h, 'rep'))", "false"),
                ("h.repImpl", "42"),
                ("(h.repImpl = 'x', h.repImpl)", "x"),
                ("(delete h.repImpl, h.repImpl)", "42"),
                ("Object.getOwnPropertyDescriptor(HandlerTest.prototype, 'rep').set.call({}, 1)",
                 "TypeError:Illegal invocation"),
                ("Object.getOwnPropertyDescriptor(HandlerTest.prototype, 'repImpl').set.call(h)",
                 "TypeError:Failed to set the 'repImpl' property on 'HandlerTest': 1 argument required, but only 0 present."),
                ("Object.hasOwn(h, 'repImpl')", "false"),
                // Член `[Global]` — на глобальном объекте.
                ("(wrep = 3, wrep)", "3"),
                ("(d => typeof d.get + d.value)(Object.getOwnPropertyDescriptor(globalThis, 'wrep'))",
                 "undefined3"),
            ],
        );
    });
}

#[test]
fn enums() {
    with_page(|s| {
        check(
            s,
            &[
                ("[t.kind('alpha'), t.kind('beta-gamma'), t.kind('')].join('|')", "alpha|beta-gamma|"),
                ("t.kind({toString() { return 'alpha' }})", "alpha"),
                ("t.kind('Alpha')",
                 "TypeError:Failed to execute 'kind' on 'ConvTest': The provided value 'Alpha' is not a valid enum value of type ConvKind."),
                ("t.kind()",
                 "TypeError:Failed to execute 'kind' on 'ConvTest': 1 argument required, but only 0 present."),
                ("t.kind(undefined)",
                 "TypeError:Failed to execute 'kind' on 'ConvTest': The provided value 'undefined' is not a valid enum value of type ConvKind."),
                // Сеттер: неверное значение молча игнорируется (WebIDL §3.7.6).
                ("(t.mode = 'nope', t.mode)", "alpha"),
                ("(t.mode = 'beta-gamma', t.mode = 'nope', t.mode)", "beta-gamma"),
                ("t.mode = {toString() { throw new Error('ts') }}", "Error:ts"),
                ("(t.maybeMode = '', t.maybeMode === '')", "true"),
                ("(t.maybeMode = 'zzz', t.maybeMode === '')", "true"),
                ("(t.maybeMode = null, t.maybeMode)", "null"),
            ],
        );
    });
}

#[test]
fn defaults_optional_variadic() {
    with_page(|s| {
        check(
            s,
            &[
                ("t.defaults()", "7 \"x\" true BetaGamma None -inf []"),
                ("t.defaults(undefined, undefined, false, undefined, undefined, NaN)",
                 "7 \"x\" false BetaGamma None NaN []"),
                ("t.defaults(1, 'y', 0, '', 2.5, 1, [1, 2])", "1 \"y\" false Empty Some(2.5) 1 [1, 2]"),
                ("t.defaults(1, 'y', 0, '', null)", "1 \"y\" false Empty None -inf []"),
                ("t.defaults(1, 'y', 0, 'nope')",
                 "TypeError:Failed to execute 'defaults' on 'ConvTest': The provided value 'nope' is not a valid enum value of type ConvKind."),
                ("t.optionals()", "None None"),
                ("t.optionals(undefined, null)", "None Some(None)"),
                ("t.optionals(1, 'z')", "Some(1) Some(Some(\"z\"))"),
                ("t.rest('a')", "a []"),
                ("t.rest('a', 1, '2', 3.5)", "a [1, 2, 3]"),
                ("t.rest('a', 1, 2**31)",
                 "TypeError:Failed to execute 'rest' on 'ConvTest': Value is outside the 'long' value range."),
                ("t.rest()",
                 "TypeError:Failed to execute 'rest' on 'ConvTest': 1 argument required, but only 0 present."),
            ],
        );
    });
}

#[test]
fn sequences() {
    with_page(|s| {
        check(
            s,
            &[
                ("JSON.stringify(t.longs([1, '2', 3.7, -1]))", "[1,2,3,-1]"),
                ("Array.isArray(t.longs([])) && t.longs([]).length", "0"),
                ("JSON.stringify(t.longs(new Set([5, 6])))", "[5,6]"),
                ("JSON.stringify(t.longs((function* () { yield 1; yield 2 })()))", "[1,2]"),
                ("JSON.stringify(t.longs('12'))",
                 "TypeError:Failed to execute 'longs' on 'ConvTest': The provided value cannot be converted to a sequence."),
                ("t.longs(1)",
                 "TypeError:Failed to execute 'longs' on 'ConvTest': The provided value cannot be converted to a sequence."),
                ("t.longs({})",
                 "TypeError:Failed to execute 'longs' on 'ConvTest': The object must have a callable @@iterator property."),
                ("t.longs({length: 1, 0: 1})",
                 "TypeError:Failed to execute 'longs' on 'ConvTest': The object must have a callable @@iterator property."),
                // Тексты протокола итератора — Chrome 157 (`new Blob(…)`, `./x chrome`).
                ("t.longs({[Symbol.iterator]: 1})",
                 "TypeError:Failed to execute 'longs' on 'ConvTest': @@iterator must be a callable."),
                ("t.longs({[Symbol.iterator]() { return 1; }})",
                 "TypeError:Failed to execute 'longs' on 'ConvTest': Iterator object must be an object."),
                ("t.longs({[Symbol.iterator]() { return {}; }})",
                 "TypeError:Failed to execute 'longs' on 'ConvTest': Expected next() function on iterator."),
                ("t.longs({[Symbol.iterator]() { return {next() { return 1; }}; }})",
                 "TypeError:Failed to execute 'longs' on 'ConvTest': Expected iterator.next() to return an Object."),
                // Элементы — по мере обхода: исключение элемента прерывает обход.
                ("(globalThis.seen = [], t.longs({*[Symbol.iterator]() { seen.push(1); yield 1; seen.push(2); yield {valueOf() { throw new Error('el') }}; seen.push(3) }}))",
                 "Error:el"),
                ("seen.join()", "1,2"),
                // Массив — по индексам, без `@@iterator` (Blink `CreateIDLSequenceFromV8ArraySlow`):
                // свой и подменённый `Array.prototype[@@iterator]` не вызываются, длина — на каждом шаге.
                ("(a => (a[Symbol.iterator] = () => { throw 1; }, t.longs(a).join()))([1, 2])", "1,2"),
                ("(() => { const d = Array.prototype[Symbol.iterator]; let n = 0; Array.prototype[Symbol.iterator] = function () { n++; return d.call(this); }; try { return t.longs([3]).join() + ':' + n; } finally { Array.prototype[Symbol.iterator] = d; } })()", "3:0"),
                ("(() => { const a = [1, {valueOf() { a.push(9); return 2; }}]; return t.longs(a).join(); })()", "1,2,9"),
                ("t.longs(new Proxy([4], {})).join()", "4"),
                // Длина массива больше `Vector::MaxCapacity()` Blink — `RangeError` до
                // чтения элементов (`long` — 4 байта: (2³¹ − 2²¹) / 4 = 536346624).
                ("t.longs(new Array(2**32 - 1))",
                 "RangeError:Failed to execute 'longs' on 'ConvTest': Array length exceeds supported limit."),
                ("(() => { const a = []; a.length = 536346625; let n = 0; Object.defineProperty(a, 0, {get() { n++; return 1; }}); try { t.longs(a); } catch (e) { return e.name + ':' + n; } })()",
                 "RangeError:0"),
                ("t.nested([[], new Array(2**31)])",
                 "RangeError:Failed to execute 'nested' on 'ConvTest': Array length exceeds supported limit."),
                ("JSON.stringify(t.nested([['a'], [], ['b', 1]]))", "[[\"a\"],[],[\"b\",\"1\"]]"),
                ("t.nested([1])",
                 "TypeError:Failed to execute 'nested' on 'ConvTest': The provided value cannot be converted to a sequence."),
                ("t.frozen(['a', 'b']) + t.frozen(new Map([[1, 2]]).keys())", "a,b1"),
                ("(r => Array.isArray(r) && !Object.isFrozen(r))(t.kinds([]))", "true"),
                ("JSON.stringify(t.kinds(['alpha', '']))", "[\"alpha\",\"\"]"),
                ("t.kinds(['alpha', 'nope'])",
                 "TypeError:Failed to execute 'kinds' on 'ConvTest': The provided value 'nope' is not a valid enum value of type ConvKind."),
            ],
        );
    });
}

#[test]
fn promises() {
    with_page(|s| {
        assert_eq!(out(s, "t.later(5) instanceof Promise"), "true");
        assert_eq!(settle(s, "t.later(5)"), "ok:10");
        assert_eq!(settle(s, "t.later('3')"), "ok:6");
        // Ошибки проверок и преобразования — отклонённый промис, не исключение.
        assert_eq!(out(s, "t.later() instanceof Promise"), "true");
        assert_eq!(
            settle(s, "t.later()"),
            "TypeError:Failed to execute 'later' on 'ConvTest': 1 argument required, but only 0 present."
        );
        assert_eq!(
            settle(s, "t.later({valueOf() { throw new RangeError('v') }})"),
            "RangeError:v"
        );
        assert_eq!(
            ev(s, "globalThis.e1 = new Error('same'); t.later({valueOf() { throw e1 }}).catch(e => globalThis.same = e === e1); 0"),
            "0"
        );
        s.perform_microtask_checkpoint();
        assert_eq!(ev(s, "same"), "true");
        assert_eq!(
            settle(s, "ConvTest.prototype.later.call({}, 1)"),
            "TypeError:Failed to execute 'later' on 'ConvTest': Illegal invocation"
        );
        assert_eq!(settle(s, "t.fail(false)"), "ok:undefined");
        assert_eq!(settle(s, "t.fail(true)"), "TypeError:boom");
        assert_eq!(
            settle(s, "t.failRaises()"),
            "TypeError:Failed to execute 'failRaises' on 'ConvTest': raised"
        );
        assert_eq!(settle(s, "t.ready.then(r => r === t)"), "ok:true");
        assert_eq!(
            settle(s, "Object.getOwnPropertyDescriptor(ConvTest.prototype, 'ready').get.call({})"),
            "TypeError:Failed to read the 'ready' property from 'ConvTest': Illegal invocation"
        );
        // Причина `DOMException` — тот же построитель, что у брошенной ошибки: с `name`.
        assert_eq!(
            settle(s, "t.failDom().catch(e => [e instanceof Error, e.name, e.message].join('|'))"),
            "ok:true|NotFoundError|dom"
        );
    });
}

/// Проверки реализованного члена (WebIDL §3.7.6): получатель, затем число
/// аргументов — у сеттера атрибута и у операции, как у заглушек.
#[test]
fn receiver_then_argument_count() {
    with_page(|s| {
        check(
            s,
            &[
                // Сеттер не-nullable типа числа аргументов не проверяет (Blink
                // `make_check_argument_length`): `undefined` — значение.
                ("(Object.getOwnPropertyDescriptor(ConvTest.prototype, 'b').set.call(t), t.b)", "0"),
                ("Object.getOwnPropertyDescriptor(ConvTest.prototype, 'b').set.call({})",
                 "TypeError:Illegal invocation"),
                ("Object.getOwnPropertyDescriptor(ConvTest.prototype, 'mode').set.call(t)", "undefined"),
                ("(Object.getOwnPropertyDescriptor(ConvTest.prototype, 'b').set.call(t, 5), t.b)", "5"),
                ("t.takeLog()", "b=0;b=5;"),
                ("ConvTest.prototype.order.call({})", "TypeError:Illegal invocation"),
                ("t.order()",
                 "TypeError:Failed to execute 'order' on 'ConvTest': 3 arguments required, but only 0 present."),
            ],
        );
    });
}

/// `[LegacyTreatNonObjectAsNull]` аргументом — как у сеттера: любой объект,
/// не объект — `null`; объединение и перегрузки «функция / строка».
#[test]
fn handler_arguments_and_function_or_string() {
    with_page(|s| {
        check(
            s,
            &[
                ("t.handlerArg({})", "object"),
                ("t.handlerArg([])", "object"),
                ("t.handlerArg(() => 0)", "function"),
                ("t.handlerArg(5)", "null"),
                ("t.handlerArg(null)", "null"),
                ("t.handlerArg(undefined)", "null"),
                // Вызываемое — функция, остальное — строка (WebIDL §3.2.24, §3.7.5).
                ("t.pick(function () { return this === t }, 5, 'a', 2)", "fn:true 5 [a,2]"),
                ("t.pick('code')", "str:code 0 []"),
                ("t.pick({toString() { return 'obj' }}, '7')", "str:obj 7 []"),
                ("t.pick(null, undefined, undefined)", "str:null 0 [undefined]"),
                ("t.pick({toString() { throw new RangeError('ts') }})", "RangeError:ts"),
                ("t.pick()",
                 "TypeError:Failed to execute 'pick' on 'ConvTest': 1 argument required, but only 0 present."),
                ("ConvTest.prototype.pick.length", "1"),
                ("t.either(() => 1)", "fn"),
                ("t.either(class {})", "fn"),
                ("t.either(42)", "str:42"),
                ("t.either(undefined)", "str:undefined"),
            ],
        );
    });
}

/// Словари (WebIDL §3.2.17): члены по алфавиту, сначала предок; значения по
/// умолчанию, `required`, вложенный словарь, `undefined`/`null` — пустой
/// словарь, не объект — ошибка; тексты Chrome с членом словаря.
#[test]
fn dictionaries() {
    with_page(|s| {
        let d = "must=true zeta=1 alpha=None ranged=3 anything=null bare=absent kind=alpha inner=(zeta=1 alpha=None ranged=3) obj=absent foreign=absent cb=absent list=None later=absent";
        let pre = "TypeError:Failed to execute 'dictArg' on 'ConvTest'";
        check(
            s,
            &[
                ("t.dictArg({must: 1})", d),
                ("t.dictArg(Object.assign(() => 0, {must: 'x'}))", d),
                ("t.dictArg(Object.create({must: true}))", d),
                ("t.dictArg({must: 0, zeta: '7', alpha: 5, ranged: 9, anything: 'a', bare: undefined, kind: '', inner: {alpha: 'in'}, obj: null, foreign: new ConvForeign(), cb: () => 0, list: [1, '2'], later: 1})",
                 "must=false zeta=7 alpha=Some(\"5\") ranged=9 anything=a bare=absent kind= inner=(zeta=1 alpha=Some(\"in\") ranged=3) obj=null foreign=obj cb=fn list=Some([1, 2]) later=promise"),
                ("t.dictArg({must: 1, obj: t, bare: null}).split(' ').filter(x => /^(obj|bare)=/.test(x)).join()", "bare=null,obj=ConvTest"),
                ("(() => { const p = Promise.resolve(1); t.dictArg({must: 1, later: p}); return p.seen === p })()", "true"),
                ("t.dictArg()", &format!("{pre}: 1 argument required, but only 0 present.")),
                ("t.dictArg({})", &format!("{pre}: Failed to read the 'must' property from 'ConvDict': Required member is undefined.")),
                // Словарь с `required`: `null`/`undefined` — не того типа (Blink `has_required_member`).
                ("t.dictArg(null)", &format!("{pre}: The provided value is not of type 'ConvDict'.")),
                ("t.dictArg(undefined)", &format!("{pre}: The provided value is not of type 'ConvDict'.")),
                ("[t.reqOrBool({must: 1}), t.reqOrBool(0)].join()", "dict:true,bool:false"),
                ("t.reqOrBool(null)", "TypeError:Failed to execute 'reqOrBool' on 'ConvTest': The provided value is not of type 'ConvDict'."),
                ("t.reqOrBool(undefined)", "TypeError:Failed to execute 'reqOrBool' on 'ConvTest': The provided value is not of type 'ConvDict'."),
                ("t.dictArg(5)", &format!("{pre}: The provided value is not of type 'ConvDict'.")),
                ("t.dictArg('x')", &format!("{pre}: The provided value is not of type 'ConvDict'.")),
                ("t.dictArg({must: 1, ranged: 70000})", &format!("{pre}: Failed to read the 'ranged' property from 'ConvBase': Value is outside the 'unsigned short' value range.")),
                ("t.dictArg({must: 1, inner: 3})", &format!("{pre}: Failed to read the 'inner' property from 'ConvDict': The provided value is not of type 'ConvBase'.")),
                ("t.dictArg({must: 1, inner: {ranged: -1}})", &format!("{pre}: Failed to read the 'inner' property from 'ConvDict': Failed to read the 'ranged' property from 'ConvBase': Value is outside the 'unsigned short' value range.")),
                ("t.dictArg({must: 1, obj: {}})", &format!("{pre}: Failed to read the 'obj' property from 'ConvDict': Failed to convert value to 'ConvTest'.")),
                ("t.dictArg({must: 1, foreign: {}})", &format!("{pre}: Failed to read the 'foreign' property from 'ConvDict': Failed to convert value to 'ConvForeign'.")),
                ("t.dictArg({must: 1, foreign: t})", &format!("{pre}: Failed to read the 'foreign' property from 'ConvDict': Failed to convert value to 'ConvForeign'.")),
                ("t.dictArg({must: 1, cb: 1})", &format!("{pre}: Failed to read the 'cb' property from 'ConvDict': The provided value is not of type 'Function'.")),
                ("t.dictArg({must: 1, kind: 'x'})", &format!("{pre}: Failed to read the 'kind' property from 'ConvDict': The provided value 'x' is not a valid enum value of type ConvKind.")),
                ("t.dictArg({must: 1, list: 1})", &format!("{pre}: Failed to read the 'list' property from 'ConvDict': The provided value cannot be converted to a sequence.")),
                ("t.baseArg()", "zeta=1 alpha=None ranged=3"),
                ("t.baseArg(undefined)", "zeta=1 alpha=None ranged=3"),
                ("t.baseArg(null)", "zeta=1 alpha=None ranged=3"),
                ("t.baseArg({zeta: undefined, alpha: undefined})", "zeta=1 alpha=None ranged=3"),
                ("t.baseArg(true)", "TypeError:Failed to execute 'baseArg' on 'ConvTest': The provided value is not of type 'ConvBase'."),
            ],
        );
        // Порядок чтения: предок, затем свои — по алфавиту; вложенный — в своём месте.
        let order = "(() => { const log = []; const spy = (o, tag) => new Proxy(o, { get(x, k) { if (typeof k === 'string') log.push(tag + k); return x[k] } });                      t.dictArg(spy({must: 1, inner: spy({}, 'inner.')}, '')); return log.join() })()";
        assert_eq!(
            out(s, order),
            "alpha,ranged,zeta,anything,bare,cb,foreign,inner,inner.alpha,inner.ranged,inner.zeta,kind,later,list,must,obj"
        );
        // Исключение геттера выходит как есть; следующие члены не читаются.
        let thrown = "(() => { const log = []; try { t.dictArg({ must: 1, get kind() { log.push('kind'); throw new RangeError('g') }, get later() { log.push('later') } }) } catch (e) { log.push(e.message) } return log.join() })()";
        assert_eq!(out(s, thrown), "kind,g");
        // Аргументы — слева направо: словарь читается в своём месте.
        assert_eq!(out(s, "(() => { let n = 0; return t.baseArg({ get zeta() { return ++n } }) + ' ' + n })()"), "zeta=1 alpha=None ranged=3 1");
    });
}

/// Объединения (WebIDL §3.2.24): словарь, интерфейс среза, функция-колбэк,
/// `object`, `boolean`, числа и строка — по шагам алгоритма; `null` и
/// `undefined`; ошибка без подходящего члена.
#[test]
fn unions() {
    with_page(|s| {
        check(
            s,
            &[
                ("t.boolOrDict()", "none"),
                ("t.boolOrDict(undefined)", "none"),
                ("t.boolOrDict(null)", "dict:zeta=1 alpha=None ranged=3"),
                ("t.boolOrDict(true)", "bool:true"),
                ("t.boolOrDict(0)", "bool:false"),
                ("t.boolOrDict('x')", "bool:true"),
                ("t.boolOrDict({zeta: 5})", "dict:zeta=5 alpha=None ranged=3"),
                ("t.boolOrDict(() => 0)", "dict:zeta=1 alpha=None ranged=3"),
                ("t.boolOrDict({ranged: -1})", "TypeError:Failed to execute 'boolOrDict' on 'ConvTest': Failed to read the 'ranged' property from 'ConvBase': Value is outside the 'unsigned short' value range."),
                ("t.objOrString(t)", "obj:ConvTest"),
                ("t.objOrString('a')", "str:a"),
                ("t.objOrString(null)", "null"),
                ("t.objOrString(undefined)", "null"),
                ("t.objOrString({})", "str:[object Object]"),
                ("t.objOrString(new ConvForeign())", "str:[object ConvForeign]"),
                ("t.objOrString({ toString() { throw new RangeError('ts') } })", "RangeError:ts"),
                ("t.numBoolFn(1.5)", "num:1.5"),
                ("t.numBoolFn(true)", "bool:true"),
                ("t.numBoolFn(() => 0)", "fn"),
                ("t.numBoolFn('2')", "num:2"),
                ("t.numBoolFn(null)", "num:0"),
                ("t.numBoolFn({})", "TypeError:Failed to execute 'numBoolFn' on 'ConvTest': The provided double value is non-finite."),
                ("t.objOrLong({})", "obj:false"),
                ("t.objOrLong(() => 0)", "obj:true"),
                ("t.objOrLong(5)", "long:5"),
                ("t.objOrLong('7')", "long:7"),
                ("t.objOrLong(2 ** 40)", "TypeError:Failed to execute 'objOrLong' on 'ConvTest': Value is outside the 'long' value range."),
                ("t.objOrFn(t)", "obj:ConvTest"),
                ("t.objOrFn(() => 0)", "fn"),
                ("t.objOrFn({})", "TypeError:Failed to execute 'objOrFn' on 'ConvTest': The provided value is not of type '(ConvCallback or ConvTest)'."),
                ("t.objOrFn(1)", "TypeError:Failed to execute 'objOrFn' on 'ConvTest': The provided value is not of type '(ConvCallback or ConvTest)'."),
            ],
        );
    });
}

/// Словарь-исход (WebIDL «dictionary → JS»): новый обычный объект, члены предка
/// первыми, свои по алфавиту, отсутствующие не ставятся; в промисе — так же.
/// `optional`: `None` — поведение заглушки (`undefined`, счётчик `stub_hits`).
#[test]
fn dictionary_results_and_optional() {
    with_page(|s| {
        check(
            s,
            &[
                ("JSON.stringify(t.makeOut(true))",
                 r#"{"n":5,"name":"a","flag":true,"kind":"beta-gamma","list":[{"n":1,"name":"x"},{"n":2}],"maybe":null}"#),
                ("JSON.stringify(t.makeOut(false))", r#"{"n":5}"#),
                ("Object.getPrototypeOf(t.makeOut(false)) === Object.prototype", "true"),
                ("t.makeOut(false) === t.makeOut(false)", "false"),
                ("Object.getOwnPropertyDescriptor(t.makeOut(true), 'flag').writable", "true"),
            ],
        );
        assert_eq!(settle(s, "t.laterOut().then(JSON.stringify)"), r#"ok:{"n":7,"list":[],"maybe":"m"}"#);
        let hits = || {
            crate::shape::stub_hits()
                .into_iter()
                .find(|(i, m, _)| *i == "ConvTest" && *m == "sometimes")
                .map_or(0, |x| x.2)
        };
        let before = hits();
        check(
            s,
            &[
                ("t.sometimes", "undefined"),
                ("Object.getOwnPropertyDescriptor(ConvTest.prototype, 'sometimes').get.call({})",
                 "TypeError:Illegal invocation"),
            ],
        );
        assert_eq!(hits(), before + 1);
        check(s, &[("t.l = 3, t.sometimes", "3")]);
        assert_eq!(hits(), before + 1);
        // Интерфейс (`WritableStreamDefaultController.signal`): `None` — `undefined`
        // («значения нет», как `window.navigator` без профиля), `Some` — объект.
        let peer_hits = || {
            crate::shape::stub_hits()
                .into_iter()
                .find(|(i, m, _)| *i == "ConvTest" && *m == "peer")
                .map_or(0, |x| x.2)
        };
        let before = peer_hits();
        check(
            s,
            &[
                ("(t.l = 0, t.peer)", "undefined"),
                ("(t.l = 4, t.peer.label + (t.peer instanceof GenPart))", "4true"),
            ],
        );
        assert_eq!(peer_hits(), before + 1);
    });
}

/// Атрибут-заглушка с типом «не-nullable интерфейс без реализации» (уточнение
/// ADR 018 п. 1–2; в том числе интерфейс среза): пустой экземпляр, один на
/// (получатель, атрибут); кэш странице не виден, живёт с получателем; остальные
/// типы — `undefined`.
#[test]
fn object_attributes() {
    with_page(|s| {
        let hits = || {
            crate::shape::stub_hits()
                .into_iter()
                .find(|(i, m, _)| *i == "ObjHolder" && *m == "target")
                .map_or(0, |x| x.2)
        };
        let before = hits();
        ev(s, "globalThis.h = new ObjHolder(); globalThis.h2 = new ObjHolder(); 0");
        check(
            s,
            &[
                ("h.target === h.target", "true"),
                ("h.target !== h2.target && h.target !== h.other", "true"),
                ("Object.getPrototypeOf(h.target) === ObjTarget.prototype && h.target instanceof ObjTarget", "true"),
                ("Object.prototype.toString.call(h.target)", "[object ObjTarget]"),
                ("h.target.ping()", "undefined"),
                // Получатель — пустой экземпляр: правило то же, кэш на нём.
                ("h.target.next === h.target.next && h.target.next !== h.target", "true"),
                ("h.aliased instanceof ObjTarget && h.aliased !== h.target", "true"),
                // `[LegacyNoInterfaceObject]`: объекта на глобальном нет, экземпляр есть.
                ("typeof ObjNoObject + ',' + h.noObject.x + ',' + (h.noObject === h.noObject)", "undefined,undefined,true"),
                ("Object.getOwnPropertyNames(Object.getPrototypeOf(h.noObject)).join()", "x"),
                ("[h.maybe, h.num, h.either, h.hidden].every(v => v === undefined)", "true"),
                // Интерфейс среза — тоже пустой экземпляр (`TransformStream.readable`):
                // реализованные члены на нём — `Illegal invocation`, объекта реализации нет.
                ("h.sliced === h.sliced && Object.getPrototypeOf(h.sliced) === ConvTest.prototype", "true"),
                ("h.sliced.b", "TypeError:Illegal invocation"),
                ("h.sliced.takeLog()", "TypeError:Illegal invocation"),
                ("h.later instanceof Promise", "true"),
                // Статический атрибут и атрибут пространства имён — один объект на контекст.
                ("ObjHolder.shared === ObjHolder.shared && ObjHolder.shared instanceof ObjTarget", "true"),
                ("Object.getOwnPropertyDescriptor(ObjHolder, 'shared').get.call(1) === ObjHolder.shared", "true"),
                ("ObjSpace.shared === ObjSpace.shared && ObjSpace.shared !== ObjHolder.shared", "true"),
                // Кэш не виден странице.
                ("Reflect.ownKeys(h).length + Object.getOwnPropertySymbols(h).length", "0"),
                ("Object.getOwnPropertyDescriptor(ObjHolder.prototype, 'target').get.call({})", "TypeError:Illegal invocation"),
            ],
        );
        assert!(hits() > before);
        let n = hits();
        check(s, &[("h2.target === h2.target", "true")]);
        assert_eq!(hits(), n + 2);
        // Живёт, пока жив получатель; собирается вместе с ним.
        ev(
            s,
            "globalThis.kept = new WeakRef(h.target); \
             globalThis.lost = (() => { const x = new ObjHolder(); return [new WeakRef(x), new WeakRef(x.target)]; })(); 0",
        );
        s.perform_microtask_checkpoint();
        untra_js::testing::collect_garbage(js_glue::cx(s));
        check(
            s,
            &[
                ("kept.deref() === h.target", "true"),
                ("lost[0].deref() === undefined && lost[1].deref() === undefined", "true"),
            ],
        );
    });
}

// --- Коллекции (WebIDL §3.9) и `FrozenArray<T>` исходом ---

fn coll<'s>(cx: &mut Scope<'s, '_>, iface: &'static str, items: Vec<String>, names: Vec<String>) -> Gc<'s, Obj> {
    let o = obj(cx, iface);
    o.items.set(cx, items);
    o.names.set(cx, names);
    o
}

impl CollTestMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, items: Vec<String>, names: Vec<String>) -> Fallible<Gc<'s, Self>> {
        Ok(coll(cx, "CollTest", items, names))
    }
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.items.with(cx, |v| v.len() as u32)
    }
    fn item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<String> {
        this.items.with(cx, |v| v.get(index as usize).cloned())
    }
    fn named_item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Option<Gc<'s, Obj>> {
        if !this.names.with(cx, |v| v.contains(&name)) {
            return None;
        }
        if let Some(c) = this.child.get(cx) {
            return Some(c);
        }
        let c = obj(cx, "ConvTest");
        this.child.set(cx, Some(c));
        Some(c)
    }
    fn supported_names<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        this.names.with(cx, |v| v.clone())
    }
    fn frozen_list<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        this.reads.with(cx, |r| *r += 1);
        this.items.with(cx, |v| v.clone())
    }
    fn frozen_pairs<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Vec<ConvPair> {
        vec![ConvPair { name: Some("p".into()), n: 1 }, ConvPair { name: None, n: 2 }]
    }
    fn maybe_frozen<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Vec<String>> {
        this.dirty.set(cx, false);
        let v = this.items.with(cx, |v| v.clone());
        (!v.is_empty()).then_some(v)
    }
    fn is_maybe_frozen_dirty<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.dirty.with(cx, |d| *d)
    }
    fn fresh_list<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        this.items.with(cx, |v| v.clone())
    }
    fn renew<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        this.dirty.set(cx, true);
    }
    fn held_list<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        this.items.with(cx, |v| v.clone())
    }
    fn fresh_frozen<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Vec<i32> {
        vec![1, 2]
    }
    fn list<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        this.items.with(cx, |v| v.clone())
    }
}

impl CollIterMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, n: u32) -> Fallible<Gc<'s, Self>> {
        Ok(coll(cx, "CollIter", (0..n).map(|i| i.to_string()).collect(), vec!["foo".into()]))
    }
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.items.with(cx, |v| v.len() as u32)
    }
    fn indexed_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<i32> {
        (index < this.items.with(cx, |v| v.len() as u32)).then_some(index as i32 * 10)
    }
    fn named_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Option<String> {
        this.names.with(cx, |v| v.contains(&name)).then(|| format!("named:{name}"))
    }
    fn supported_names<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        this.names.with(cx, |v| v.clone())
    }
}

impl PairIterMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, keys: Vec<String>) -> Fallible<Gc<'s, Self>> {
        Ok(coll(cx, "PairIter", keys, Vec::new()))
    }
    fn add<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, key: String) {
        this.items.with(cx, |v| v.push(key));
    }
    fn remove_first<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        this.items.with(cx, |v| {
            if !v.is_empty() {
                v.remove(0);
            }
        });
    }
    fn iter_pair<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<(String, i32)> {
        this.items.with(cx, |v| v.get(index as usize).map(|k| (k.clone(), index as i32 * 10)))
    }
}

impl ValueIterMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, values: Vec<String>) -> Fallible<Gc<'s, Self>> {
        Ok(coll(cx, "ValueIter", values, Vec::new()))
    }
    fn iter_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<String> {
        this.items.with(cx, |v| v.get(index as usize).cloned())
    }
}

/// Состояние асинхронной итерации тестов: объект `{i, step}` (номер и шаг).
fn async_source<'s>(cx: &mut Scope<'s, '_>, i: f64, step: f64) -> Fallible<JsValue<'s>> {
    let o = JsObject::object(cx);
    for (k, v) in [("i", i), ("step", step)] {
        let v = JsValue::number(cx, v);
        o.create_data_property(cx, k, v).map_err(|_| Error::Thrown)?;
    }
    Ok(o.into())
}

/// Номер шага состояния `source` (и сдвиг на следующий).
fn async_step<'s>(cx: &mut Scope<'s, '_>, source: JsValue<'s>) -> Fallible<i64> {
    let o = source.as_object().expect("состояние — объект");
    let num = |cx: &mut Scope<'s, '_>, k: &str| o.get(cx, k).and_then(|v| v.to_number(cx)).map_err(|_| Error::Thrown);
    let (i, step) = (num(cx, "i")?, num(cx, "step")?);
    let next = JsValue::number(cx, i + step);
    o.create_data_property(cx, "i", next).map_err(|_| Error::Thrown)?;
    Ok(i as i64)
}

fn settled<'s>(cx: &mut Scope<'s, '_>, v: JsValue<'s>, ok: bool) -> Fallible<untra_js::JsPromise<'s>> {
    let p = untra_js::JsPromise::new(cx).ok_or(Error::Thrown)?;
    let r = if ok { p.resolve(cx, v) } else { p.reject(cx, v) };
    r.map_err(|_| Error::Thrown)?;
    Ok(p)
}

impl AsyncValueIterMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, values: Vec<String>) -> Fallible<Gc<'s, Self>> {
        Ok(coll(cx, "AsyncValueIter", values, Vec::new()))
    }
    fn take_log<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.log.with(cx, std::mem::take)
    }
    /// `gate` — промис страницы для значения `wait`.
    fn async_iter_init<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, options: AsyncIterOptions<'s>) -> Fallible<JsValue<'s>> {
        let n = this.items.with(cx, |v| v.len()) as f64;
        let o = if options.reverse { async_source(cx, n - 1.0, -1.0) } else { async_source(cx, 0.0, 1.0) }?;
        if let Some(g) = options.gate {
            o.as_object().expect("объект").create_data_property(cx, "gate", g).map_err(|_| Error::Thrown)?;
        }
        Ok(o)
    }
    /// Значения по порядку; `boom` — отклонение, `err` — ошибка реализации,
    /// `wait` — исход `gate`, `panic` — паника, `thrown` — `Error::Thrown` без
    /// исключения V8, за концом — `undefined`.
    fn async_iter_next<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, source: JsValue<'s>) -> Fallible<untra_js::JsPromise<'s>> {
        let i = async_step(cx, source)?;
        this.log.with(cx, |l| l.push_str(&format!("next:{i};")));
        let item = usize::try_from(i).ok().and_then(|i| this.items.with(cx, |v| v.get(i).cloned()));
        match item.as_deref() {
            None => {
                let u = JsValue::undefined(cx);
                settled(cx, u, true)
            }
            Some("boom") => {
                let e = JsValue::string(cx, "boom");
                settled(cx, e, false)
            }
            Some("err") => Err(Error::Type("err".into())),
            Some("panic") => panic!("паника шага"),
            Some("thrown") => Err(Error::Thrown),
            Some("wait") => {
                let g = source.as_object().expect("объект").get(cx, "gate").map_err(|_| Error::Thrown)?;
                settled(cx, g, true)
            }
            Some(s) => {
                let s = JsValue::string(cx, s);
                let r = crate::shape::async_iter_value(cx, s)?;
                settled(cx, r, true)
            }
        }
    }
    fn async_iter_return<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, _source: JsValue<'s>, value: JsValue<'s>) -> Fallible<untra_js::JsPromise<'s>> {
        let v = value.to_string_lossy(cx);
        this.log.with(cx, |l| l.push_str(&format!("return:{v};")));
        if v == "err" {
            return Err(Error::Type("err".into()));
        }
        let r = if v == "fail" { JsValue::string(cx, "fail") } else { JsValue::undefined(cx) };
        settled(cx, r, v != "fail")
    }
}

impl AsyncPairIterMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, keys: Vec<String>) -> Fallible<Gc<'s, Self>> {
        Ok(coll(cx, "AsyncPairIter", keys, Vec::new()))
    }
    fn async_iter_init<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, kind: crate::shape::IterKind, start: i32) -> Fallible<JsValue<'s>> {
        let o = async_source(cx, f64::from(start), 1.0)?;
        let k = JsValue::string(cx, &format!("{kind:?}"));
        o.as_object().expect("объект").create_data_property(cx, "kind", k).map_err(|_| Error::Thrown)?;
        Ok(o)
    }
    /// Пара `(ключ, номер * 10)` вида итератора.
    fn async_iter_next<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, source: JsValue<'s>) -> Fallible<untra_js::JsPromise<'s>> {
        let i = async_step(cx, source)?;
        let kind = source.as_object().expect("объект").get(cx, "kind").map_err(|_| Error::Thrown)?.to_string_lossy(cx);
        let kind = match kind.as_str() {
            "KeyValue" => crate::shape::IterKind::KeyValue,
            "Key" => crate::shape::IterKind::Key,
            _ => crate::shape::IterKind::Value,
        };
        let key = usize::try_from(i).ok().and_then(|i| this.items.with(cx, |v| v.get(i).cloned()));
        let r = match key {
            None => JsValue::undefined(cx),
            Some(k) => {
                let (k, v) = (JsValue::string(cx, &k), JsValue::number(cx, i as f64 * 10.0));
                crate::shape::async_iter_pair(cx, kind, k, v)?
            }
        };
        settled(cx, r, true)
    }
}

/// Значение `GenTest`: `items[0]` — `value`, `items[1]` — `data`.
fn gen_field(this: Gc<'_, Obj>, cx: &mut Scope<'_, '_>, i: usize) -> String {
    this.items.with(cx, |v| v.get(i).cloned().unwrap_or_default())
}

fn set_gen_field(this: Gc<'_, Obj>, cx: &mut Scope<'_, '_>, i: usize, s: String) {
    this.items.with(cx, |v| {
        v.resize(2, String::new());
        v[i] = s;
    })
}

fn pairs_text<V: std::fmt::Debug>(p: &[(String, V)]) -> String {
    p.iter().map(|(k, v)| format!("{k}={v:?}")).collect::<Vec<_>>().join(",")
}

impl GenTestMethods<T> for Obj {
    fn objects<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, list: Vec<JsObject<'s>>, d: GenObjects<'s>) -> String {
        format!(
            "{} {} {} {} {}",
            list.len(),
            d.one.is_some(),
            d.many.map_or(0, |v| v.len()),
            d.nested.map_or(0, |v| v.iter().map(Vec::len).sum()),
            d.by_name.map_or(0, |v| v.len()),
        )
    }
    fn obj<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsObject<'s> {
        match this.callback.get(cx).and_then(JsValue::as_object) {
            Some(o) => o,
            None => JsObject::object(cx),
        }
    }
    fn set_obj<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: JsObject<'s>) {
        this.callback.set(cx, Some(value.into()));
    }
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        Ok(coll(cx, "GenTest", vec!["v0".into(), String::new()], Vec::new()))
    }
    fn value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        gen_field(this, cx, 0)
    }
    fn set_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        set_gen_field(this, cx, 0, value)
    }
    fn init<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, init: RecordStringStringOrSequenceSequenceStringOrString) -> String {
        match init {
            RecordStringStringOrSequenceSequenceStringOrString::RecordStringString(p) => format!("rec:{}", pairs_text(&p)),
            RecordStringStringOrSequenceSequenceStringOrString::SequenceSequenceString(v) => format!("seq:{v:?}"),
            RecordStringStringOrSequenceSequenceStringOrString::String(s) => format!("str:{s:?}"),
        }
    }
    fn headers<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, init: RecordStringStringOrSequenceSequenceString) -> String {
        match init {
            RecordStringStringOrSequenceSequenceString::RecordStringString(p) => format!("rec:{}", pairs_text(&p)),
            RecordStringStringOrSequenceSequenceString::SequenceSequenceString(v) => format!("seq:{v:?}"),
        }
    }
    fn rec<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, r: Vec<(String, i32)>) -> String {
        pairs_text(&r)
    }
    fn rec_out<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> Vec<(String, i32)> {
        vec![("b".into(), 1), ("a".into(), 2), ("1".into(), 3)]
    }
    fn seq_or_long<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, v: LongOrSequenceLong) -> String {
        match v {
            LongOrSequenceLong::Long(n) => format!("long:{n}"),
            LongOrSequenceLong::SequenceLong(v) => format!("seq:{v:?}"),
        }
    }
    fn bool_or_dict_false<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, v: BooleanOrConvBase) -> String {
        match v {
            BooleanOrConvBase::Boolean(b) => format!("bool:{b}"),
            BooleanOrConvBase::ConvBase(d) => format!("dict:{}", base_text(&d)),
        }
    }
    fn num_or_str<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, v: LongOrString) -> String {
        match v {
            LongOrString::Long(n) => format!("long:{n}"),
            LongOrString::String(s) => format!("str:{s}"),
        }
    }
    fn str_or_num<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: LongOrString) -> String {
        Self::num_or_str(this, cx, v)
    }
    fn dict_or_null<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, v: ConvBaseOrLong) -> String {
        match v {
            ConvBaseOrLong::ConvBase(d) => format!("dict:{}", base_text(&d)),
            ConvBaseOrLong::Long(n) => format!("long:{n}"),
        }
    }
    fn kw<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, where_: String, type_: String, in_: i32, match_: bool) -> String {
        format!("{where_}:{type_}:{in_}:{match_}")
    }
    fn data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        gen_field(this, cx, 1)
    }
    fn set_data_<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        set_gen_field(this, cx, 1, value)
    }
    fn get_data_<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        format!("getData:{}", gen_field(this, cx, 1))
    }
    fn span<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: Option<untra_js::JsBuffer<'s>>) -> String {
        v.map_or("none".into(), |b| buf_text(cx, b))
    }
    fn shared_source<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, v: untra_js::JsBuffer<'s>) -> String {
        format!("{}:{}:{}", v.kind().name(), v.byte_length(cx), v.is_shared(cx))
    }
    fn bytes<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, s: String) -> untra_js::JsBuffer<'s> {
        untra_js::JsBuffer::new(cx, untra_js::BufferKind::Uint8, s.into_bytes()).expect("Uint8Array")
    }
    fn doubles<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64) -> untra_js::JsBuffer<'s> {
        let bytes = [x, -x].iter().flat_map(|v| v.to_le_bytes()).collect();
        untra_js::JsBuffer::new(cx, untra_js::BufferKind::Float64, bytes).expect("Float64Array")
    }
}

impl GenAnonMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        Ok(obj(cx, "GenAnon"))
    }
    fn to_string<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> String {
        "анон".into()
    }
}

impl CollOverMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        Ok(coll(cx, "CollOver", Vec::new(), vec!["shadowed".into(), "other".into()]))
    }
    fn shadowed<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        "из прототипа".into()
    }
    fn named_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Option<String> {
        this.names.with(cx, |v| v.contains(&name)).then(|| format!("named:{name}"))
    }
    fn supported_names<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        this.names.with(cx, |v| v.clone())
    }
}

/// Карта коллекций `CollMap`/`CollStore` — в `attrs`.
fn map_get(this: Gc<'_, Obj>, cx: &mut Scope<'_, '_>, name: &str) -> Option<String> {
    this.attrs.with(cx, |v| v.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone()))
}

fn map_set(this: Gc<'_, Obj>, cx: &mut Scope<'_, '_>, name: String, value: String) {
    this.log.with(cx, |l| l.push_str(&format!("set {name}={value};")));
    this.attrs.with(cx, |v| match v.iter_mut().find(|(k, _)| *k == name) {
        Some(e) => e.1 = value,
        None => v.push((name, value)),
    });
}

fn map_delete(this: Gc<'_, Obj>, cx: &mut Scope<'_, '_>, name: &str) -> bool {
    this.log.with(cx, |l| l.push_str(&format!("delete {name};")));
    this.attrs.with(cx, |v| {
        let n = v.len();
        v.retain(|(k, _)| k != name);
        n != v.len()
    })
}

fn map_names(this: Gc<'_, Obj>, cx: &mut Scope<'_, '_>) -> Vec<String> {
    this.attrs.with(cx, |v| v.iter().map(|(k, _)| k.clone()).collect())
}

impl CollMapMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        Ok(obj(cx, "CollMap"))
    }
    fn shadowed<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        "из прототипа".into()
    }
    fn named_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Option<String> {
        map_get(this, cx, &name)
    }
    fn named_set<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String, value: String) -> Fallible<Intercept> {
        ce_log("set");
        if name.contains('-') {
            return Err(Error::Dom {
                name: "SyntaxError",
                message: format!("'{name}' is not a valid property name."),
            });
        }
        assert!(name != "panic", "паника тела");
        // Имя не берётся (как неизвестное свойство у Blink `CSSStyleDeclaration`).
        if name.starts_with("plain") {
            return Ok(Intercept::DidNotIntercept);
        }
        map_set(this, cx, name, value);
        Ok(Intercept::Intercepted)
    }
    fn named_delete<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) {
        ce_log("delete");
        map_delete(this, cx, &name);
    }
    fn supported_names<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        map_names(this, cx)
    }
}

impl CollStoreMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        Ok(obj(cx, "CollStore"))
    }
    fn get_item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, key: String) -> Option<String> {
        map_get(this, cx, &key)
    }
    fn set_item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, key: String, value: i32) {
        ce_log("set");
        map_set(this, cx, key, value.to_string());
    }
    fn remove_item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, key: String) -> bool {
        ce_log("delete");
        // `keep` не удаляется: исход удалителя — исход `delete`.
        key != "keep" && map_delete(this, cx, &key)
    }
    fn supported_names<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        map_names(this, cx)
    }
}

impl CollRaiseMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, items: Vec<String>) -> Fallible<Gc<'s, Self>> {
        Ok(coll(cx, "CollRaise", items.clone(), items))
    }
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.items.with(cx, |v| v.len() as u32)
    }
    /// Элемент `bad` бросает: и по индексу, и по имени.
    fn indexed_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Fallible<Option<String>> {
        match this.items.with(cx, |v| v.get(index as usize).cloned()) {
            Some(x) if x == "bad" => Err(Error::Range("denied".into())),
            x => Ok(x),
        }
    }
    fn get_item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, key: String) -> Fallible<Option<String>> {
        if key == "bad" {
            return Err(Error::Range("denied".into()));
        }
        Ok(this.names.with(cx, |v| v.contains(&key)).then(|| format!("item:{key}")))
    }
    fn supported_names<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        this.names.with(cx, |v| v.clone())
    }
}

impl FactTestMethods<T> for Obj {
    fn factory_make_fact<'s>(cx: &mut Scope<'s, '_>, label: String, n: u32) -> Fallible<Gc<'s, Self>> {
        if label == "bad" {
            return Err(Error::Range("bad label".into()));
        }
        let o = obj(cx, "FactTest");
        o.log.with(cx, |l| *l = format!("{label}*{n}"));
        Ok(o)
    }
    fn label<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.log.with(cx, |l| l.clone())
    }
}

impl CollBaseMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, items: Vec<String>) -> Fallible<Gc<'s, Self>> {
        Ok(coll(cx, "CollBase", items.clone(), items))
    }
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.items.with(cx, |v| v.len() as u32)
    }
    fn item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<String> {
        this.items.with(cx, |v| v.get(index as usize).cloned())
    }
    fn named_item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Option<String> {
        this.names.with(cx, |v| v.contains(&name)).then(|| format!("named:{name}"))
    }
    fn supported_names<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        this.names.with(cx, |v| v.clone())
    }
}

impl CollFormMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, items: Vec<String>) -> Fallible<Gc<'s, Self>> {
        Ok(coll(cx, "CollForm", items.clone(), items))
    }
    fn named_item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Option<ConvTestOrString<'s, T>> {
        if !this.names.with(cx, |v| v.contains(&name)) {
            return None;
        }
        // Как `RadioNodeList`: имя `radio` — объект, иные — строка.
        Some(if name == "radio" { ConvTestOrString::ConvTest(obj(cx, "ConvTest")) } else { ConvTestOrString::String(format!("form:{name}")) })
    }
    fn indexed_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<String> {
        (index < this.items.with(cx, |v| v.len() as u32)).then(|| format!("form#{index}"))
    }
    fn supported_names<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        this.names.with(cx, |v| v.clone())
    }
}

impl CollOptsMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, items: Vec<String>) -> Fallible<Gc<'s, Self>> {
        Ok(coll(cx, "CollOpts", items.clone(), items))
    }
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.items.with(cx, |v| v.len() as u32)
    }
    fn set_length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: u32) -> Fallible<()> {
        if value > 100 {
            return Err(Error::Range("too long".into()));
        }
        this.items.with(cx, |v| v.resize(value as usize, String::new()));
        Ok(())
    }
    fn indexed_set<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32, value: Option<Gc<'s, Obj>>) -> Fallible<()> {
        ce_log("set");
        if index >= 100 {
            return Err(Error::Range("too far".into()));
        }
        let i = index as usize;
        let Some(o) = value else {
            this.items.with(cx, |v| if i < v.len() { v.remove(i); });
            return Ok(());
        };
        let label = format!("opt:{}", o.iface);
        this.items.with(cx, |v| {
            if i >= v.len() {
                v.resize(i + 1, String::new());
            }
            v[i] = label;
        });
        Ok(())
    }
}

impl CollPlainMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, items: Vec<String>) -> Fallible<Gc<'s, Self>> {
        Ok(coll(cx, "CollPlain", items.clone(), items))
    }
}

impl CollSheetsMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, items: Vec<String>) -> Fallible<Gc<'s, Self>> {
        Ok(coll(cx, "CollSheets", items.clone(), items))
    }
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.items.with(cx, |v| v.len() as u32)
    }
    fn item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<String> {
        this.items.with(cx, |v| v.get(index as usize).cloned())
    }
    fn named_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Option<Gc<'s, Obj>> {
        this.names.with(cx, |v| v.contains(&name)).then(|| obj(cx, "ConvTest"))
    }
    fn supported_names<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        this.names.with(cx, |v| v.clone())
    }
}

impl CollSheetsSubMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, items: Vec<String>) -> Fallible<Gc<'s, Self>> {
        Ok(coll(cx, "CollSheetsSub", items.clone(), items))
    }
}

impl CollFormElMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, items: Vec<String>) -> Fallible<Gc<'s, Self>> {
        Ok(coll(cx, "CollFormEl", items.clone(), items))
    }
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.items.with(cx, |v| v.len() as u32)
    }
    fn shadowed<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        "из прототипа".into()
    }
    fn indexed_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<String> {
        (index < this.items.with(cx, |v| v.len() as u32)).then(|| format!("el#{index}"))
    }
    fn named_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Option<ConvTestOrString<'s, T>> {
        this.names.with(cx, |v| v.contains(&name)).then(|| ConvTestOrString::String(format!("el:{name}")))
    }
    fn supported_names<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        this.names.with(cx, |v| v.clone())
    }
}

/// Все расхождения разом.
fn check_all(s: &mut PinScope<'_, '_>, cases: &[(&str, &str)]) {
    let bad: Vec<String> = cases
        .iter()
        .filter_map(|(e, want)| {
            let got = out(s, e);
            (got != *want).then(|| format!("{e}\n  получено: {got}\n  ожидалось: {want}"))
        })
        .collect();
    assert!(bad.is_empty(), "расхождения:\n{}", bad.join("\n"));
}

#[test]
fn collections() {
    with_page(|s| {
        ev(s, "globalThis.c = new CollTest(['a', 'b'], ['x', 'item']); 0");
        check_all(
            s,
            &[
                ("[c.length, c[0], c[1], c[2]].join()", "2,a,b,"),
                ("[0 in c, 2 in c, 'x' in c, 'y' in c].join()", "true,false,true,false"),
                ("c.x instanceof ConvTest && c.x === c.x && c.x === c.namedItem('x')", "true"),
                ("c.namedItem('nope')", "null"),
                // Имя не затеняет операцию прототипа.
                ("typeof c.item + ',' + c.item(1)", "function,b"),
                ("Object.keys(c).join()", "0,1"),
                ("Object.getOwnPropertyNames(c).join()", "0,1,x,item"),
                ("JSON.stringify(Object.getOwnPropertyDescriptor(c, 0))",
                 r#"{"value":"a","writable":false,"enumerable":true,"configurable":true}"#),
                ("Object.getOwnPropertyDescriptor(c, 'x').enumerable", "false"),
                ("(c[0] = 'z', c[0])", "a"),
                ("(function () { 'use strict'; c[0] = 'z'; })()", "TypeError:Failed to set an indexed property [0] on 'CollTest': Indexed property setter is not supported."),
                ("(function () { 'use strict'; c[5] = 'z'; })()", "TypeError:Failed to set an indexed property [5] on 'CollTest': Indexed property setter is not supported."),
                ("delete c[0] + ',' + delete c[9] + ',' + delete c.x", "false,true,false"),
                ("(function () { 'use strict'; return delete c[1]; })()", "TypeError:Failed to delete an indexed property [1] from 'CollTest': Index property deleter is not supported."),
                ("[...c].join() + '|' + Array.from(c).length", "a,b|2"),
                ("CollTest.prototype[Symbol.iterator] === Array.prototype.values", "true"),
                // `FrozenArray<T>` атрибута — один и тот же замороженный массив.
                ("c.frozenList === c.frozenList && Object.isFrozen(c.frozenList) && Array.isArray(c.frozenList)", "true"),
                ("c.frozenList.join()", "a,b"),
                ("c.frozenPairs === c.frozenPairs && Object.isFrozen(c.frozenPairs) && !Object.isFrozen(c.frozenPairs[0])", "true"),
                ("JSON.stringify(c.frozenPairs)", r#"[{"n":1,"name":"p"},{"n":2}]"#),
                ("c.maybeFrozen === c.maybeFrozen && Object.isFrozen(c.maybeFrozen)", "true"),
                // `[CachedAttribute]`: после смены (предикат реализации) — новый объект,
                // дальше снова тот же.
                ("(() => { const a = c.maybeFrozen; c.renew(); const b = c.maybeFrozen; return [a !== b, b === c.maybeFrozen, b.join()].join(); })()", "true,true,a,b"),
                // Без `[SaveSameObject]`/`[CachedAttribute]` — новый массив при каждом чтении
                // (Blink: `FrozenArray<T>` из вектора), как `navigator.userAgentData.brands`.
                ("c.freshList !== c.freshList && Object.isFrozen(c.freshList) && c.freshList.join() === 'a,b'", "true"),
                // `frozen_same`: тот же замороженный массив без расширенного атрибута IDL
                // (Blink `ResizeObserverEntry.contentBoxSize`), у каждой обёртки свой.
                ("c.heldList === c.heldList && Object.isFrozen(c.heldList) && c.heldList.join() === 'a,b'", "true"),
                ("new CollTest(['a']).heldList !== c.heldList", "true"),
                ("new CollTest([]).maybeFrozen", "null"),
                ("c.freshFrozen() !== c.freshFrozen() && Object.isFrozen(c.freshFrozen()) && c.freshFrozen().join() === '1,2'", "true"),
                ("c.list() !== c.list() && !Object.isFrozen(c.list())", "true"),
                // Тот же объект у каждой обёртки свой; чужой получатель — ошибка.
                ("new CollTest(['a']).frozenList !== c.frozenList", "true"),
                ("Object.getOwnPropertyDescriptor(CollTest.prototype, 'frozenList').get.call({})", "TypeError:Illegal invocation"),
                // Объект с перехватчиками V8 не замораживает и не делает нерасширяемым.
                ("Object.freeze(c)", "TypeError:Cannot freeze"),
                ("Object.preventExtensions(c)", "TypeError:Cannot prevent extensions"),
                ("Reflect.ownKeys(c).length", "4"),
            ],
        );
        // Геттер звали один раз: дальше — запомненный объект.
        ev(s, "globalThis.keep = c.frozenList; globalThis.held = c.heldList; 0");
        untra_js::testing::collect_garbage(js_glue::cx(s));
        check_all(s, &[("keep === c.frozenList && c.frozenList.join() === 'a,b' && held === c.heldList", "true")]);

        ev(s, "globalThis.i = new CollIter(3); 0");
        check_all(
            s,
            &[
                ("[i[0], i[1], i[2], i[3], i.length].join()", "0,10,20,,3"),
                ("[...i].join() + '|' + [...i.keys()].join() + '|' + [...i.entries()].join(';')", "0,10,20|0,1,2|0,0;1,10;2,20"),
                ("(() => { const r = []; i.forEach((v, k) => r.push(k + ':' + v)); return r.join(); })()", "0:0,1:10,2:20"),
                ("[i.foo, i.bar, Object.keys(i).join()].join('|')", "named:foo||0,1,2,foo"),
                ("CollIter.prototype.values === Array.prototype.values", "true"),
            ],
        );

        ev(s, "globalThis.v = new CollOver(); 0");
        check_all(
            s,
            &[
                ("v.shadowed + ',' + v.other", "named:shadowed,named:other"),
                ("Object.getOwnPropertyDescriptor(CollOver.prototype, 'shadowed').get.call(v)", "из прототипа"),
            ],
        );
    });
}

/// Наследование специальных операций и индексный сеттер (WebIDL §3.9):
/// `HTMLFormControlsCollection`, `HTMLOptionsCollection`.
#[test]
fn inherited_collections_and_indexed_setter() {
    with_page(|s| {
        ev(s, "globalThis.f = new CollForm(['a', 'radio']); globalThis.p = new CollPlain(['a']); 0");
        check_all(
            s,
            &[
                // Свои геттеры переопределяют предка, `length` — предка.
                ("[f.length, f[0], f[1], f[2]].join()", "2,form#0,form#1,"),
                ("[f.a, f.radio instanceof ConvTest, f.b].join()", "form:a,true,"),
                ("f.namedItem('a') + ',' + CollBase.prototype.namedItem.call(f, 'a')", "form:a,named:a"),
                ("f.namedItem('b')", "null"),
                // `[LegacyUnenumerableNamedProperties]` предка.
                ("Object.keys(f).join() + '|' + Object.getOwnPropertyNames(f).join()", "0,1|0,1,a,radio"),
                ("Object.getOwnPropertyDescriptor(f, 'a').enumerable", "false"),
                // Всё — предка.
                ("[p.length, p[0], p[1], p.a, 'a' in p, Object.keys(p).join()].join()", "1,a,,named:a,true,0"),
                ("(p[0] = 'z', p[0])", "a"),
            ],
        );
        ev(s, "globalThis.o = new CollOpts(['a', 'b']); globalThis.b = new CollBase(['a']); 0");
        check_all(
            s,
            &[
                ("[o.length, o[0], o[1], o.a].join()", "2,a,b,named:a"),
                // §3.9.1: при индексном сеттере индекс `writable`.
                ("JSON.stringify(Object.getOwnPropertyDescriptor(o, 0))",
                 r#"{"value":"a","writable":true,"enumerable":true,"configurable":true}"#),
                // §3.9.2: сеттер для любого индекса, в том числе за `length`.
                ("(o[1] = new ConvTest(), o[1])", "opt:ConvTest"),
                ("(o[3] = new ConvTest(), [o.length, o[2], o[3]].join())", "4,,opt:ConvTest"),
                ("(o[3] = null, o.length)", "3"),
                ("(function () { 'use strict'; o[0] = new ConvTest(); return o[0]; })()", "opt:ConvTest"),
                // Значение — до объекта; ошибки — в контексте индексного сеттера.
                ("o[0] = 5", "TypeError:Failed to set an indexed property [0] on 'CollOpts': parameter 2 is not of type 'ConvTest'."),
                ("o[100] = null", "RangeError:Failed to set an indexed property [100] on 'CollOpts': too far"),
                // §3.9.3: дескриптор данных — сеттер, доступа — отказ.
                ("(Object.defineProperty(o, 0, {value: null}), o.length)", "2"),
                ("Reflect.defineProperty(o, 0, {get() { return 1; }})", "true"),
                // §3.9.4: индексного удалителя нет.
                ("delete o[0] + ',' + delete o[9]", "false,true"),
                // Свой `length` с бросающим сеттером.
                ("(o.length = 1, Object.keys(o).join())", "0"),
                ("o.length = 1000", "RangeError:Failed to set the 'length' property on 'CollOpts': too long"),
                // Сеттер потомка — не у предка.
                ("(b[0] = new ConvTest(), b[0])", "a"),
                ("Object.getOwnPropertyDescriptor(b, 0).writable", "false"),
            ],
        );
    });
}

/// `[NotEnumerable]` у именованного геттера (Blink: `StyleSheetList`,
/// `HTMLFormElement`): перехватчик без запроса и перечислителя, дескриптор
/// `enumerable: false`, без удалителя `delete` имени — обычное удаление.
#[test]
fn not_enumerable_named_getter() {
    with_page(|s| {
        ev(s, "globalThis.sh = new CollSheets(['a', 'b']); globalThis.sub = new CollSheetsSub(['a']); globalThis.fe = new CollFormEl(['x', 'shadowed']); 0");
        let keys = |o: &str| format!("(() => {{ const r = []; for (const k in {o}) r.push(k); return r.join(); }})()");
        check_all(
            s,
            &[
                ("[sh.length, sh[0], sh[1], sh.a instanceof ConvTest, 'a' in sh, 'c' in sh].join()", "2,a,b,true,true,false"),
                ("sh.propertyIsEnumerable('a')", "false"),
                ("Object.keys(sh).join() + '|' + Object.getOwnPropertyNames(sh).join()", "0,1|0,1"),
                (&keys("sh"), "0,1,length,item"),
                ("JSON.stringify(Object.getOwnPropertyDescriptor(sh, 'a'), (k, v) => k === 'value' ? typeof v : v)",
                 r#"{"value":"object","writable":false,"enumerable":false,"configurable":true}"#),
                // Удалителя нет: `delete` не перехватывается — `true`, имя остаётся.
                ("[delete sh.a, 'a' in sh, delete sh[0], 0 in sh].join()", "true,true,false,true"),
                ("(function () { 'use strict'; return delete sh.a; })()", "true"),
                // Унаследованный геттер (ADR 032).
                ("[sub.a instanceof ConvTest, sub.propertyIsEnumerable('a'), Object.getOwnPropertyNames(sub).join(), delete sub.a, 'a' in sub].join()",
                 "true,false,0,true,true"),
                (&keys("sub"), "0,length,item"),
                // С `[LegacyOverrideBuiltIns]`: имя затеняет прототип, но не перечисляется.
                ("[fe[0], fe.x, fe.shadowed, fe.propertyIsEnumerable('x')].join()", "el#0,el:x,el:shadowed,false"),
                ("Object.keys(fe).join() + '|' + Object.getOwnPropertyNames(fe).join()", "0,1|0,1"),
                (&keys("fe"), "0,1,length,shadowed"),
                ("[delete fe.x, fe.x, delete fe.shadowed, fe.shadowed].join()", "true,el:x,true,el:shadowed"),
            ],
        );
    });
}

/// Именованные сеттер и удалитель (WebIDL §3.9.2–§3.9.4): `DOMStringMap` и `Storage`.
#[test]
fn named_setter_and_deleter() {
    with_page(|s| {
        ev(s, "globalThis.m = new CollMap(); globalThis.st = new CollStore(); 0");
        check_all(
            s,
            &[
                ("(m.fooBar = 1, m.fooBar)", "1"),
                ("JSON.stringify(Object.getOwnPropertyDescriptor(m, 'fooBar'))",
                 r#"{"value":"1","writable":true,"enumerable":true,"configurable":true}"#),
                // `[LegacyOverrideBuiltIns]`: запись имени атрибута прототипа — в карту.
                ("(m.shadowed = 's', m.shadowed)", "s"),
                ("(m[3] = 'i', m[3] + m['3'])", "ii"),
                ("Object.keys(m).join()", "fooBar,shadowed,3"),
                ("(() => { try { m['a-b'] = 1; } catch (e) { return e.name + ':' + e.message; } })()",
                 "SyntaxError:Failed to set a named property 'a-b' on 'CollMap': 'a-b' is not a valid property name."),
                ("(Object.defineProperty(m, 'd', {value: 'v'}), m.d)", "v"),
                // Сеттер не перехватил: собственное свойство со значением как есть, не имя карты
                // (ключи: собственные, затем имена — порядок сборщика ключей V8).
                ("(m.plainA = 1, [typeof m.plainA, Object.keys(m).join()].join())", "number,plainA,fooBar,shadowed,3,d"),
                ("(Object.defineProperty(m, 'plainB', {value: 2}), [m.plainB, m.propertyIsEnumerable('plainB')].join())", "2,false"),
                ("(() => { const k = Symbol(); m[k] = 'x'; return m[k] + Object.keys(m).length; })()", "x5"),
                ("[Reflect.defineProperty(m, 'g', {get() {}}), 'g' in m].join()", "true,false"),
                ("m.toString = 1", "1"),
                ("typeof m.toString", "string"),
                ("[delete m.fooBar, 'fooBar' in m, delete m.none].join()", "true,false,true"),
                ("(() => { const o = Object.create(m); o.q = 1; return [o.hasOwnProperty('q'), 'q' in m].join(); })()", "true,false"),
                // Без `[LegacyOverrideBuiltIns]`: операции — методы трейта.
                ("(st.a = 5, st.a)", "5"),
                ("st.getItem('a')", "5"),
                ("st.b = 2 ** 40", "TypeError:Failed to set a named property 'b' on 'CollStore': Value is outside the 'long' value range."),
                ("'b' in st", "false"),
                ("(st.keep = 1, delete st.keep)", "false"),
                ("(function () { 'use strict'; return delete st.keep; })()", "TypeError:Cannot delete property 'keep' of #<CollStore>"),
                ("[delete st.a, 'a' in st].join()", "true,false"),
            ],
        );
    });
}

/// `[CEReactions]` у индексного и именованного сеттера и удалителя (Blink
/// `make_steps_of_ce_reactions`): область — вокруг преобразования значения и вызова,
/// закрыта на каждом выходе; без `[CEReactions]` в IDL (`CollStore`) области нет.
#[test]
fn collection_ce_reactions() {
    with_page(|s| {
        ev(s, "globalThis.m = new CollMap(); globalThis.st = new CollStore(); globalThis.o = new CollOpts(['a']);
            globalThis.nest = { toString() { m.inner = 1; return 'v'; } };
            globalThis.boom = { toString() { m.inner = 1; throw new RangeError('boom'); } }; 0");
        let mut bad = Vec::new();
        for (src, want, scope) in [
            ("m.a = 1", "1", "[set]"),
            ("(Object.defineProperty(m, 'a', {value: 2}), m.a)", "2", "[set]"),
            ("delete m.a", "true", "[delete]"),
            // Сеттер не перехватил — область всё равно закрыта.
            ("(m.plainA = 1, typeof m.plainA)", "number", "[set]"),
            // Преобразование значения — внутри области.
            ("(m.b = nest, m.b)", "v", "[[set]set]"),
            ("m.c = boom", "RangeError:boom", "[[set]]"),
            ("(() => { try { m['a-b'] = 1; } catch (e) { return e.name; } })()", "SyntaxError", "[set]"),
            ("(o[0] = new ConvTest(), o[0])", "opt:ConvTest", "[set]"),
            ("(o[0] = null, o.length)", "0", "[set]"),
            ("o[0] = 5", "TypeError:Failed to set an indexed property [0] on 'CollOpts': parameter 2 is not of type 'ConvTest'.", "[]"),
            ("o[100] = null", "RangeError:Failed to set an indexed property [100] on 'CollOpts': too far", "[set]"),
            ("(st.a = 5, st.a)", "5", "set"),
            ("delete st.a", "true", "delete"),
        ] {
            CE_LOG.with(|l| l.borrow_mut().clear());
            let got = (out(s, src), CE_LOG.with(|l| l.borrow().clone()));
            if (got.0.as_str(), got.1.as_str()) != (want, scope) {
                bad.push(format!("{src}: {got:?}, ожидалось {:?}", (want, scope)));
            }
        }
        assert!(bad.is_empty(), "расхождения:\n{}", bad.join("\n"));
    });
}

/// Исключение преобразования значения переживает JS, который исполняет выход из области (Blink
/// `CEReactionsScope`: `TryCatch` и `ReThrow`), у коллекции, отражённого атрибута и атрибута реализации.
#[test]
fn ce_reactions_keep_exception() {
    with_page(|s| {
        ev(s, "globalThis.m = new CollMap(); globalThis.r = new ReflTest(); globalThis.n = 0;
            globalThis.err = new RangeError('boom'); globalThis.boom = { toString() { throw err; } };
            globalThis.same = f => { try { f(); return 'нет исключения'; } catch (e) { return e === err; } }; 0");
        CE_REACT.set("n++; try { null.x; } catch {} [1].map(String).join()");
        let got = out(s, "[same(() => { m.a = boom; }), same(() => { r.str = boom; }), same(() => { r.manual = boom; }), n].join()");
        CE_REACT.set("");
        assert_eq!(got, "true,true,true,3");
    });
}

/// Паника тела снимает очередь области без исполнения реакций; следующая область не задета.
#[test]
fn ce_reactions_panic() {
    with_page(|s| {
        ev(s, "globalThis.m = new CollMap(); 0");
        CE_LOG.with(|l| l.borrow_mut().clear());
        CE_REACT.set("globalThis.ran = (globalThis.ran || 0) + 1");
        assert_eq!(out(s, "m.panic = 1"), "Error:Internal error.");
        assert_eq!(out(s, "(m.a = 1, [m.a, ran].join())"), "1,1");
        CE_REACT.set("");
        assert_eq!(CE_LOG.with(|l| l.borrow().clone()), "[set![set]");
    });
}

/// Внутренняя ошибка и паника нативного тела для страницы — `Error` с нейтральным текстом:
/// ни имени движка, ни текста паники, ни путей в `message` и `stack`; страница работает дальше.
#[test]
fn panic_text_is_hidden() {
    with_page(|s| {
        ev(s, "globalThis.show = e => [Object.getPrototypeOf(e) === Error.prototype, e.message, \
                 /untra|паника|panic|thrown|[.]rs/i.test(e.message + e.stack)].join('|'); \
               globalThis.probe = f => { try { f(); return 'нет исключения'; } catch (e) { return show(e); } }; \
               globalThis.t = new ConvTest(); globalThis.m = new CollMap(); globalThis.g = new GenPart('panic-get'); \
               globalThis.names = {op: 'panic', ctor: 'panic-new'}; 0");
        let want = "true|Internal error.|false";
        for body in ["t.order(1, names.op, 2)", "g.label", "new GenPart(names.ctor)", "m[names.op] = 1"] {
            assert_eq!(out(s, &format!("probe(() => {{ {body} }})")), want, "{body}");
        }
        // Шаг асинхронной итерации: сразу и в реакции на прошлый промис.
        for values in ["['panic']", "['thrown']", "['a', 'panic']", "['a', 'thrown']"] {
            let first = if values.starts_with("['a'") { "it.next();" } else { "" };
            let got = settle(s, &format!("(() => {{ const it = new AsyncValueIter({values}).values(); {first} return it.next(); }})()"));
            assert_eq!(got, "Error:Internal error.", "{values}");
        }
        check(s, &[("t.order(1, 'b', 2)", "1 b 2"), ("new GenPart('ok').label", "ok"), ("(m.a = 1, m.a)", "1")]);
        assert_eq!(settle(s, "new AsyncValueIter(['a']).values().next().then(r => r.value)"), "ok:a");
    });
}

/// Бросающие геттеры коллекции (`[RaisesException]`, как `Storage.getItem`).
#[test]
fn raising_collection_getters() {
    with_page(|s| {
        ev(s, "globalThis.r = new CollRaise(['a', 'bad']); 0");
        check_all(
            s,
            &[
                ("[r.length, r[0], r.a, r.getItem('a'), r.getItem('none'), 'none' in r].join()", "2,a,item:a,item:a,,false"),
                ("r[1]", "RangeError:Failed to read an indexed property [1] from 'CollRaise': denied"),
                ("r.bad", "RangeError:Failed to read a named property 'bad' from 'CollRaise': denied"),
                ("r.getItem('bad')", "RangeError:Failed to execute 'getItem' on 'CollRaise': denied"),
                ("Object.getOwnPropertyDescriptor(r, 'bad')", "RangeError:Failed to read a named property 'bad' from 'CollRaise': denied"),
            ],
        );
    });
}

/// `[LegacyFactoryFunction]` (WebIDL §3.7.2): реализованная и заглушка.
#[test]
fn legacy_factory_functions() {
    with_page(|s| {
        check_all(
            s,
            &[
                ("[MakeFact.name, MakeFact.length, StubFact.name, StubFact.length].join()", "MakeFact,1,StubFact,1"),
                ("MakeFact.prototype === FactTest.prototype && StubFact.prototype === FactTest.prototype", "true"),
                ("(d => [d.writable, d.enumerable, d.configurable].join())(Object.getOwnPropertyDescriptor(MakeFact, 'prototype'))",
                 "false,false,false"),
                ("JSON.stringify(Object.getOwnPropertyDescriptor(globalThis, 'MakeFact'))",
                 r#"{"writable":true,"enumerable":false,"configurable":true}"#),
                ("new MakeFact('x').label", "x*2"),
                ("new MakeFact('y', 5).label", "y*5"),
                ("(() => { const f = new MakeFact('z'); return f instanceof FactTest && f.constructor === FactTest; })()", "true"),
                ("MakeFact('x')", "TypeError:Failed to construct 'MakeFact': Please use the 'new' operator, this DOM object constructor cannot be called as a function."),
                ("new MakeFact()", "TypeError:Failed to construct 'MakeFact': 1 argument required, but only 0 present."),
                ("new MakeFact('bad')", "RangeError:Failed to construct 'MakeFact': bad label"),
                ("new FactTest()", "TypeError:Failed to construct 'FactTest': Illegal constructor"),
                ("StubFact(1)", "TypeError:Failed to construct 'StubFact': Please use the 'new' operator, this DOM object constructor cannot be called as a function."),
                ("Object.getPrototypeOf(new StubFact(1)) === FactTest.prototype", "true"),
            ],
        );
    });
}

#[test]
fn iterators() {
    with_page(|s| {
        ev(s, "globalThis.pi = new PairIter(['a', 'b']); globalThis.P = Object.getPrototypeOf(pi.entries()); 0");
        check_all(
            s,
            &[
                ("JSON.stringify([...pi])", r#"[["a",0],["b",10]]"#),
                ("JSON.stringify([...pi.keys()])", r#"["a","b"]"#),
                ("JSON.stringify([...pi.values()])", "[0,10]"),
                ("pi[Symbol.iterator] === PairIter.prototype.entries", "true"),
                ("Reflect.ownKeys(P).map(String).join()", "next,Symbol(Symbol.toStringTag)"),
                ("P[Symbol.toStringTag]", "PairIter Iterator"),
                ("Object.prototype.toString.call(pi.keys())", "[object PairIter Iterator]"),
                ("Object.getPrototypeOf(P) === Object.getPrototypeOf(Object.getPrototypeOf([].values()))", "true"),
                ("JSON.stringify(Object.getOwnPropertyDescriptor(P, 'next'))", r#"{"writable":true,"enumerable":true,"configurable":true}"#),
                ("JSON.stringify(Object.getOwnPropertyDescriptor(P, Symbol.toStringTag))", r#"{"value":"PairIter Iterator","writable":false,"enumerable":false,"configurable":true}"#),
                ("P.next.length + P.next.name", "0next"),
                ("P.hasOwnProperty('constructor')", "false"),
                ("Reflect.ownKeys(pi.entries()).length", "0"),
                ("pi.values().__proto__ === P && new PairIter([])[Symbol.iterator]().__proto__ === P", "true"),
                ("P.next.call({})", "TypeError:Illegal invocation"),
                ("P.next.call(new ValueIter([]).values())", "TypeError:Illegal invocation"),
                ("P.next.call(new PairIter(['z']).keys()).value", "z"),
                ("JSON.stringify(Object.keys(pi.keys().next()))", r#"["done","value"]"#),
                ("JSON.stringify(new PairIter([]).keys().next())", r#"{"done":true}"#),
                ("PairIter.prototype.entries.call({})", "TypeError:Illegal invocation"),
                // Живой итератор (§3.7.10.2): индекс в текущем списке пар.
                ("(() => { const it = pi.keys(); const r = [it.next().value]; pi.add('c'); pi.removeFirst(); r.push(it.next().value, it.next().done); pi.add('d'); r.push(it.next().value); return r.join(); })()", "a,c,true,d"),
                // forEach: (значение, ключ, объект), thisArg, ошибки, видит добавленное.
                ("(() => { const p = new PairIter(['x', 'y']); const r = []; p.forEach(function (v, k, o) { r.push(k + '=' + v, o === p, this.t); if (r.length < 4) p.add('w'); }, {t: 7}); return r.join(); })()", "x=0,true,7,y=10,true,7,w=20,true,7"),
                ("pi.forEach(1)", "TypeError:Failed to execute 'forEach' on 'PairIter': parameter 1 is not of type 'Function'."),
                ("pi.forEach()", "TypeError:Failed to execute 'forEach' on 'PairIter': 1 argument required, but only 0 present."),
                ("(() => { try { new PairIter(['q']).forEach(() => { throw 5; }); } catch (e) { return e; } })()", "5"),
                ("PairIter.prototype.forEach.length", "1"),
                // `iterable<V>` без индексного геттера: ключ — индекс.
                ("JSON.stringify([...new ValueIter(['m', 'n']).entries()])", r#"[[0,"m"],[1,"n"]]"#),
                ("JSON.stringify([...new ValueIter(['m'])])", r#"["m"]"#),
                ("(() => { const r = []; new ValueIter(['m']).forEach((v, k) => r.push(k, v)); return r.join(); })()", "0,m"),
                // Заглушки: объект-итератор есть, пар нет; `forEach` — заглушка.
                ("Object.getPrototypeOf(new StubIter().entries())[Symbol.toStringTag]", "StubIter Iterator"),
                ("JSON.stringify(new StubIter().values().next())", r#"{"done":true}"#),
                ("new StubIter().forEach(() => { throw 1; })", "undefined"),
                ("new StubIter().forEach(1)", "TypeError:Failed to execute 'forEach' on 'StubIter': parameter 1 is not of type 'Function'."),
                ("new StubIter().forEach()", "TypeError:Failed to execute 'forEach' on 'StubIter': 1 argument required, but only 0 present."),
                ("Object.getPrototypeOf(Object.getPrototypeOf(new StubSet().keys())) === Object.getPrototypeOf(new Set().values())", "true"),
                ("Object.getPrototypeOf(new StubSet().keys())[Symbol.toStringTag]", "StubSet Iterator"),
                ("Reflect.ownKeys(Object.getPrototypeOf(new StubAsync().values())).map(String).join()", "next,return,Symbol(Symbol.toStringTag)"),
                ("Object.getPrototypeOf(new StubAsync()[Symbol.asyncIterator]())[Symbol.toStringTag]", "StubAsync AsyncIterator"),
                ("Object.getPrototypeOf(Object.getPrototypeOf(new StubAsync().values())) === Object.getPrototypeOf(Object.getPrototypeOf((async function* () {}).prototype))", "true"),
                ("new StubAsync().values().next() instanceof Promise", "true"),
            ],
        );
        assert_eq!(
            settle(s, "Object.getPrototypeOf(new StubAsync().values()).next.call({})"),
            "TypeError:Failed to execute 'next' on 'AsyncIterator_StubAsync': Illegal invocation"
        );
    });
}

/// Реализованная асинхронная итерация (WebIDL §3.7.10): форма как у Chrome,
/// шаги через «ongoing promise», конец, отклонение, `return`, аргументы.
#[test]
fn async_iterators() {
    with_page(|s| {
        ev(s, "globalThis.av = new AsyncValueIter(['a', 'b']); globalThis.AP = Object.getPrototypeOf(av.values()); 0");
        check_all(
            s,
            &[
                ("Reflect.ownKeys(AsyncValueIter.prototype).map(String).join()", "takeLog,values,constructor,Symbol(Symbol.toStringTag),Symbol(Symbol.asyncIterator)"),
                ("Reflect.ownKeys(AsyncPairIter.prototype).map(String).join()", "entries,keys,values,constructor,Symbol(Symbol.toStringTag),Symbol(Symbol.asyncIterator)"),
                ("AsyncValueIter.prototype[Symbol.asyncIterator] === AsyncValueIter.prototype.values", "true"),
                ("AsyncPairIter.prototype[Symbol.asyncIterator] === AsyncPairIter.prototype.entries", "true"),
                ("[AsyncValueIter.prototype.values.length, AsyncPairIter.prototype.entries.length, AsyncPairIter.prototype.keys.length].join()", "0,1,1"),
                ("AsyncValueIter.prototype.values.name + AsyncPairIter.prototype.keys.name", "valueskeys"),
                ("JSON.stringify(Object.getOwnPropertyDescriptor(AsyncValueIter.prototype, Symbol.asyncIterator))", r#"{"writable":true,"enumerable":false,"configurable":true}"#),
                ("JSON.stringify(Object.getOwnPropertyDescriptor(AsyncValueIter.prototype, 'values'))", r#"{"writable":true,"enumerable":true,"configurable":true}"#),
                ("Reflect.ownKeys(AP).map(String).join()", "next,return,Symbol(Symbol.toStringTag)"),
                ("Reflect.ownKeys(Object.getPrototypeOf(new AsyncPairIter([]).keys(0))).map(String).join()", "next,Symbol(Symbol.toStringTag)"),
                ("AP[Symbol.toStringTag] + ',' + Object.prototype.toString.call(av.values())", "AsyncValueIter AsyncIterator,[object AsyncValueIter AsyncIterator]"),
                ("Object.getPrototypeOf(AP) === Object.getPrototypeOf(Object.getPrototypeOf((async function* () {}).prototype))", "true"),
                // `return.length` — 0, как `return(optional any value)` Blink (Chrome 157,
                // `./x chrome`: `Object.getPrototypeOf(new ReadableStream().values()).return.length`
                // — 0); WPT `streams/readable-streams/async-iterator.any.js` ждёт 1 по WebIDL —
                // цель — Chrome, не WPT.
                ("[AP.next.length, AP.return.length, AP.next.name, AP.return.name].join()", "0,0,next,return"),
                ("'constructor' in AP && AP.constructor === Object", "true"),
                ("av.values() !== av.values() && av.values().__proto__ === AP", "true"),
                ("AsyncValueIter.prototype.values.call({})", "TypeError:Illegal invocation"),
                ("av.values(1)", "TypeError:Failed to execute 'values' on 'AsyncValueIter': The provided value is not of type 'AsyncIterOptions'."),
                ("new AsyncPairIter([]).entries()", "TypeError:Failed to execute 'entries' on 'AsyncPairIter': 1 argument required, but only 0 present."),
                ("AP.next.call(av.values()) instanceof Promise", "true"),
            ],
        );
        let cases: &[(&str, &str)] = &[
            // `for await` по значениям; аргумент-словарь.
            ("(async () => { const r = []; for await (const v of new AsyncValueIter(['a', 'b'])) r.push(v); return r.join(); })()", "ok:a,b"),
            ("(async () => { const r = []; for await (const v of new AsyncValueIter(['a', 'b']).values({reverse: true})) r.push(v); return r.join(); })()", "ok:b,a"),
            // Пары: вид итератора и обязательный аргумент.
            ("(async () => { const r = []; for await (const e of new AsyncPairIter(['a', 'b', 'c']).entries(1)) r.push(e); return JSON.stringify(r); })()", r#"ok:[["b",10],["c",20]]"#),
            ("(async () => { const r = []; for await (const k of new AsyncPairIter(['a', 'b']).keys('0')) r.push(k); return r.join(); })()", "ok:a,b"),
            ("(async () => { const r = []; for await (const v of new AsyncPairIter(['a', 'b']).values(0)) r.push(v); return r.join(); })()", "ok:0,10"),
            // `for await` вызывает `entries` без аргументов: обязательный не передан.
            ("(async () => { for await (const e of new AsyncPairIter(['a'])) return e; })()", "TypeError:Failed to execute 'entries' on 'AsyncPairIter': 1 argument required, but only 0 present."),
            // «Ongoing promise»: следующий шаг реализации — после исхода предыдущего.
            ("(() => { const x = new AsyncValueIter(['a', 'b']); const it = x.values(); const p = [it.next(), it.next(), it.next(), it.next()]; const l = x.takeLog(); return Promise.all(p).then(r => l + '|' + JSON.stringify(r) + '|' + x.takeLog()); })()",
             r#"ok:next:0;|[{"done":false,"value":"a"},{"done":false,"value":"b"},{"done":true},{"done":true}]|next:1;next:2;"#),
            // Отклонение реализации заканчивает итерацию.
            ("(() => { const x = new AsyncValueIter(['a', 'boom', 'c']); const it = x.values(); return it.next().then(() => it.next()).then(() => 'нет', e => 'rej:' + e).then(r => it.next().then(n => r + JSON.stringify(n) + x.takeLog())); })()",
             r#"ok:rej:boom{"done":true}next:0;next:1;"#),
            // `return`: итог `{done: true, value}`, затем конец без реализации.
            ("(() => { const x = new AsyncValueIter(['a']); const it = x.values(); return it.return(5).then(r => it.next().then(n => it.return(6).then(q => JSON.stringify([r, n, q]) + x.takeLog()))); })()",
             r#"ok:[{"done":true,"value":5},{"done":true},{"done":true,"value":6}]return:5;"#),
            // `return` после `next` — в очереди «ongoing promise».
            ("(() => { const x = new AsyncValueIter(['a', 'b']); const it = x.values(); const p = [it.next(), it.return(7), it.next()]; return Promise.all(p).then(r => JSON.stringify(r) + x.takeLog()); })()",
             r#"ok:[{"done":false,"value":"a"},{"done":true,"value":7},{"done":true}]next:0;return:7;"#),
            // Отклонённый промис `return` реализации — отклонение `return`.
            ("(() => { const it = new AsyncValueIter(['a']).values(); return it.return('fail').then(() => 'нет', e => 'rej:' + e).then(r => it.next().then(n => r + JSON.stringify(n))); })()", r#"ok:rej:fail{"done":true}"#),
            // Проверка получателя — отклонённый промис с именем класса Blink.
            ("AP.next.call({})", "TypeError:Failed to execute 'next' on 'AsyncIterator_AsyncValueIter': Illegal invocation"),
            ("AP.return.call(new AsyncPairIter([]).keys(0))", "TypeError:Failed to execute 'return' on 'AsyncIterator_AsyncValueIter': Illegal invocation"),
            ("Object.getPrototypeOf(new AsyncPairIter([]).keys(0)).next.call(av.values())", "TypeError:Failed to execute 'next' on 'AsyncIterator_AsyncPairIter': Illegal invocation"),
            // Ошибка реализации — отклонение без префикса, итерация закончена.
            ("(() => { const x = new AsyncValueIter(['err', 'b']); const it = x.values(); return it.next().then(() => 'нет', e => e.constructor.name + ':' + e.message).then(r => it.next().then(n => r + JSON.stringify(n) + x.takeLog())); })()",
             r#"ok:TypeError:err{"done":true}next:0;"#),
            ("(() => { const x = new AsyncValueIter(['a']); const it = x.values(); return it.return('err').then(() => 'нет', e => e.constructor.name + ':' + e.message).then(r => it.next().then(n => r + JSON.stringify(n) + x.takeLog())); })()",
             r#"ok:TypeError:err{"done":true}return:err;"#),
            // Реакции — `PerformPromiseThen` (v8::Promise::Then), не `then` страницы:
            // `constructor`/`@@species` промиса не читаются, броска нет (как Chrome).
            ("(() => { let n = 0; const x = new AsyncValueIter(['a', 'b']); const it = x.values(); const p = it.next(); p.constructor = {get [Symbol.species]() { n++; throw new RangeError('species'); }}; let q; try { q = it.next(); } catch (e) { return 'sync:' + e; } delete p.constructor; return Promise.all([n, q instanceof Promise, q, it.next(), p]).then(r => JSON.stringify(r) + x.takeLog()); })()",
             r#"ok:[0,true,{"done":false,"value":"b"},{"done":true},{"done":false,"value":"a"}]next:0;next:1;next:2;"#),
            ("(() => { let n = 0; const x = new AsyncValueIter(['a', 'b']); const it = x.values(); const p = it.next(); p.constructor = {get [Symbol.species]() { n++; throw new RangeError('species'); }}; let q; try { q = it.return(5); } catch (e) { return 'sync:' + e; } delete p.constructor; return Promise.all([n, q instanceof Promise, q, it.next(), p]).then(r => JSON.stringify(r) + x.takeLog()); })()",
             r#"ok:[0,true,{"done":true,"value":5},{"done":true},{"done":false,"value":"a"}]next:0;return:5;"#),
            ("(() => { let n = 0; const x = new AsyncValueIter(['a']); const it = x.values(); const d = Object.getOwnPropertyDescriptor(Promise.prototype, 'constructor'); Object.defineProperty(Promise.prototype, 'constructor', {configurable: true, get() { n++; throw new RangeError('species'); }}); let q; try { q = it.return(5); } catch (e) { q = 'sync:' + e; } finally { Object.defineProperty(Promise.prototype, 'constructor', d); } return Promise.all([n, q instanceof Promise, q, it.next()]).then(r => JSON.stringify(r) + x.takeLog()); })()",
             r#"ok:[0,true,{"done":true,"value":5},{"done":true}]return:5;"#),
        ];
        for (expr, want) in cases {
            assert_eq!(settle(s, expr), *want, "{expr}");
        }
        // Сборка мусора при ожидающем промисе: итератор жив, пока шаг не исполнен;
        // после — собирается.
        ev(
            s,
            "globalThis.gate = new Promise(r => globalThis.open = r); \
             globalThis.pw = (() => { const it = new AsyncValueIter(['wait']).values({gate}); globalThis.wref = new WeakRef(it); return it.next(); })(); 0",
        );
        s.perform_microtask_checkpoint();
        untra_js::testing::collect_garbage(js_glue::cx(s));
        check(s, &[("wref.deref() instanceof Object", "true")]);
        ev(s, "open({done: false, value: 'w'}); 0");
        assert_eq!(settle(s, "pw.then(r => JSON.stringify(r))"), r#"ok:{"done":false,"value":"w"}"#);
        ev(s, "pw = gate = open = null; 0");
        s.perform_microtask_checkpoint();
        untra_js::testing::collect_garbage(js_glue::cx(s));
        check(s, &[("wref.deref() === undefined", "true")]);
    });
}

/// Итератор одного контекста, `next` другого: шаг и исход как обычно.
#[test]
fn async_iterator_other_context() {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = js_glue::runtime_pin(rs);
        let gt = crate::glue::install::<T>(hs, crate::shape::Platform::host(), crate::GlobalKind::Window).expect("установка");
        let (a, b) = (js_glue::new_context(hs, Some(gt)), js_glue::new_context(hs, Some(gt)));
        for ctx in [a, b] {
            let s = &mut v8::ContextScope::new(hs, ctx);
            let global = ctx.global(s);
            crate::glue::expose(s, global, crate::shape::ContextInfo { secure: true });
            let win = obj(js_glue::cx(s), "Window");
            js_glue::bind_global(s, ctx, win);
        }
        let it = {
            let s = &mut v8::ContextScope::new(hs, a);
            ev(s, "globalThis.it = new AsyncValueIter(['a']).values(); 0");
            let k = v8::String::new(s, "it").unwrap();
            a.global(s).get(s, k.into()).unwrap()
        };
        {
            let s = &mut v8::ContextScope::new(hs, b);
            let k = v8::String::new(s, "it").unwrap();
            b.global(s).set(s, k.into(), it).unwrap();
            check(s, &[("Object.getPrototypeOf(it) !== Object.getPrototypeOf(new AsyncValueIter([]).values())", "true")]);
            let next = "Object.getPrototypeOf(new AsyncValueIter([]).values()).next.call(it).then(r => JSON.stringify(r))";
            assert_eq!(settle(s, next), r#"ok:{"done":false,"value":"a"}"#);
        }
        let s = &mut v8::ContextScope::new(hs, a);
        assert_eq!(settle(s, "it.next().then(r => JSON.stringify(r))"), r#"ok:{"done":true}"#);
    });
}

#[test]
fn buffers() {
    with_page(|s| {
        ev(s, "globalThis.sab = new WebAssembly.Memory({initial: 1, maximum: 1, shared: true}).buffer; 0");
        check(
            s,
            &[
                ("t.view(new Uint8Array([1, 2, 3]))", "Uint8:3:[1, 2, 3]"),
                ("t.view(new Uint8Array(new Uint8Array([9, 8, 7, 6]).buffer, 1, 2))", "Uint8:2:[8, 7]"),
                ("t.view(new Int16Array([-1]))", "Int16:2:[255, 255]"),
                ("t.view(new DataView(new ArrayBuffer(2)))", "DataView:2:[0, 0]"),
                ("t.view(new Float64Array(1))", "Float64:8:[0, 0, 0, 0, 0, 0, 0, 0]"),
                ("t.view(new BigUint64Array(1))", "BigUint64:8:[0, 0, 0, 0, 0, 0, 0, 0]"),
                ("t.view(new Float16Array(1))", "Float16:2:[0, 0]"),
                ("t.view(new Uint8ClampedArray(1))", "Uint8Clamped:1:[0]"),
                // Отсоединённый буфер — длина 0 без ошибки.
                (
                    "(() => { const b = new ArrayBuffer(4); const a = new Uint8Array(b); b.transfer(); return t.view(a); })()",
                    "Uint8:0:[]",
                ),
                (
                    "t.view(new ArrayBuffer(4))",
                    "TypeError:Failed to execute 'view' on 'ConvTest': parameter 1 is not of type 'ArrayBufferView'.",
                ),
                (
                    "t.view([1])",
                    "TypeError:Failed to execute 'view' on 'ConvTest': parameter 1 is not of type 'ArrayBufferView'.",
                ),
                (
                    "t.view(null)",
                    "TypeError:Failed to execute 'view' on 'ConvTest': parameter 1 is not of type 'ArrayBufferView'.",
                ),
                (
                    "t.view(new Uint8Array(sab, 0, 4))",
                    "TypeError:Failed to execute 'view' on 'ConvTest': The provided ArrayBufferView value must not be shared.",
                ),
                (
                    "t.view(new Uint8Array(new ArrayBuffer(4, {maxByteLength: 8})))",
                    "TypeError:Failed to execute 'view' on 'ConvTest': The provided ArrayBufferView value must not be resizable.",
                ),
                ("t.sharedOk(new Uint8Array(sab, 0, 4))", "Uint8:4:true"),
                ("t.bytesOf(new Uint8Array([5]).buffer)", "ArrayBuffer:1:[5]"),
                ("t.bytesOf(new Int8Array([-2]))", "Int8:1:[254]"),
                (
                    "t.bytesOf(1)",
                    "TypeError:Failed to execute 'bytesOf' on 'ConvTest': The provided value is not of type '(ArrayBuffer or ArrayBufferView)'.",
                ),
                (
                    "t.bytesOf(sab)",
                    "TypeError:Failed to execute 'bytesOf' on 'ConvTest': Failed to convert value to 'ArrayBuffer'.",
                ),
                ("t.u8(new Uint8Array(2))", "Uint8:2:[0, 0]"),
                (
                    "t.u8(new Int8Array(2))",
                    "TypeError:Failed to execute 'u8' on 'ConvTest': parameter 1 is not of type 'Uint8Array'.",
                ),
                (
                    "(() => { const a = new Uint16Array(2); return (t.fillBytes(a) === a) + ':' + new Uint8Array(a.buffer).join(); })()",
                    "true:1,2,3,4",
                ),
                // Малый массив в куче V8: запись видна через тот же объект.
                (
                    "(() => { const a = new Uint8Array(3); t.fillBytes(a); return a.join(); })()",
                    "1,2,3",
                ),
                (
                    "(() => { const a = new Uint8Array(new ArrayBuffer(8), 2, 3); t.fillBytes(a); return new Uint8Array(a.buffer).join(); })()",
                    "0,0,1,2,3,0,0,0",
                ),
            ],
        );
    });
}

#[test]
fn pending_promises() {
    with_page(|s| {
        assert_eq!(settle(s, "t.settleLater(5)"), "ok:5");
        assert_eq!(out(s, "t.settleLater(1) instanceof Promise"), "true");
        assert_eq!(settle(s, "t.settleLater(-1)"), "RangeError:Failed to execute 'settleLater' on 'ConvTest': negative");
        assert_eq!(settle(s, "t.settleLater()"), "TypeError:Failed to execute 'settleLater' on 'ConvTest': 1 argument required, but only 0 present.");
        assert_eq!(settle(s, "ConvTest.prototype.settleLater.call({}, 1)"), "TypeError:Failed to execute 'settleLater' on 'ConvTest': Illegal invocation");
        // Атрибут `Promise<T>` с `pending`: тот же ожидающий промис, исполняет реализация;
        // чужой получатель — отклонённый промис, не исключение (Chrome 157:
        // `ReadableStreamDefaultReader.closed`).
        ev(s, "globalThis.c = new ConvTest(); globalThis.cs = 'pending'; c.closed.then(v => cs = 'ok:' + v); 0");
        s.perform_microtask_checkpoint();
        assert_eq!(out(s, "[c.closed === c.closed, c.closed instanceof Promise, cs].join()"), "true,true,pending");
        ev(s, "c.settleClosed(4)");
        s.perform_microtask_checkpoint();
        assert_eq!(ev(s, "cs"), "ok:4");
        assert_eq!(settle(s, "c.closed"), "ok:4");
        assert_eq!(settle(s, "(globalThis.d = new ConvTest(), d.closed.catch(e => 'rej:' + e))"), "pending");
        ev(s, "d.settleClosed(-2)");
        assert_eq!(settle(s, "d.closed.catch(e => 'rej:' + e)"), "ok:rej:-2");
        let get = "Object.getOwnPropertyDescriptor(ConvTest.prototype, 'closed').get";
        assert_eq!(out(s, &format!("{get}.call({{}}) instanceof Promise")), "true");
        assert_eq!(settle(s, &format!("{get}.call({{}})")), "TypeError:Failed to read the 'closed' property from 'ConvTest': Illegal invocation");
        assert_eq!(out(s, &format!("[{get}.length, {get}.name].join()")), "0,get closed");
    });
}

/// Генератор: `stringifier` (атрибут и безымянный), объединения с `sequence`/`record`
/// и `record` (WebIDL §3.2.23–§3.2.24; порядок наблюдаемых шагов и тексты — как
/// Chrome 157), значения по умолчанию объединений, имена Rust (ключевые слова,
/// токены клея), `[PassAsSpan]` и `[AllowShared]` в текстах буферов, создание
/// типизированного массива (`JsBuffer::new`).
#[test]
fn generator_extras() {
    with_page(|s| {
        ev(s, "globalThis.sab = new WebAssembly.Memory({initial: 1, maximum: 1, shared: true}).buffer; globalThis.g = new GenTest(); 0");
        let e = |m: &str, msg: &str| format!("TypeError:Failed to execute '{m}' on 'GenTest': {msg}");
        let log = |inner: &str| format!("(() => {{ const log = []; const r = g.init({inner}); return r + '|' + log.join(); }})()");
        let proxy_rec = log("new Proxy({a: 1, b: 2}, {ownKeys(t) { log.push('keys'); return Reflect.ownKeys(t); }, getOwnPropertyDescriptor(t, k) { log.push('gopd ' + String(k)); return Reflect.getOwnPropertyDescriptor(t, k); }, get(t, k) { log.push('get ' + String(k)); return t[k]; }})");
        let proxy_seq = log("new Proxy([['a', '1']], {get(t, k) { log.push('get ' + String(k)); return t[k]; }})");
        let cases: Vec<(String, String)> = vec![
            // stringifier: атрибут — его значение, безымянный — метод трейта.
            ("String(g)".into(), "v0".into()),
            ("(g.value = 'x', `${g}` + g.toString())".into(), "xx".into()),
            ("GenTest.prototype.toString.length + GenTest.prototype.toString.name".into(), "0toString".into()),
            ("GenTest.prototype.toString.call({})".into(), "TypeError:Illegal invocation".into()),
            ("String(new GenAnon()) + '|' + [new GenAnon()].join()".into(), "анон|анон".into()),
            // Объединение «последовательность, запись, строка» (`URLSearchParams`).
            ("g.init()".into(), "str:\"\"".into()),
            ("g.init([['a', '1'], ['b', '2']])".into(), "seq:[[\"a\", \"1\"], [\"b\", \"2\"]]".into()),
            ("g.init(new Set([new Set(['x', 'y'])]))".into(), "seq:[[\"x\", \"y\"]]".into()),
            ("g.init(Object.assign([['a', '1']], {[Symbol.iterator]() { throw 1; }}))".into(), "seq:[[\"a\", \"1\"]]".into()),
            ("g.init({a: '1', b: 2})".into(), "rec:a=\"1\",b=\"2\"".into()),
            ("g.init('q') + g.init(5) + g.init(null)".into(), "str:\"q\"str:\"5\"str:\"null\"".into()),
            ("g.init(function () {})".into(), "rec:".into()),
            ("g.init({[Symbol.iterator]: null, a: 1})".into(), e("init", "Cannot convert a Symbol value to a string")),
            ("g.init({[Symbol()]: 1})".into(), e("init", "Cannot convert a Symbol value to a string")),
            ("g.init({'\\uD800': '1', '\\uFFFD': '2'})".into(), "rec:\u{FFFD}=\"2\"".into()),
            (
                "(() => { const o = {}; Object.defineProperty(o, 'h', {value: '1', enumerable: false}); o.v = 2; o[1] = 3; return g.init(o); })()".into(),
                "rec:1=\"3\",v=\"2\"".into(),
            ),
            ("g.init({get a() { throw new RangeError('boom'); }})".into(), "RangeError:boom".into()),
            ("g.init({[Symbol.iterator]: 5})".into(), e("init", "@@iterator must be a callable.")),
            ("g.init([1])".into(), e("init", "The provided value cannot be converted to a sequence.")),
            ("g.init([{}])".into(), e("init", "The object must have a callable @@iterator property.")),
            (proxy_rec, "rec:a=\"1\",b=\"2\"|get Symbol(Symbol.iterator),keys,gopd a,get a,gopd b,get b".into()),
            (proxy_seq, "seq:[[\"a\", \"1\"]]|get Symbol(Symbol.iterator),get length,get 0,get length".into()),
            // `HeadersInit`: без строки — ошибка с записью объединения как у Blink.
            ("g.headers([['a', 'b']])".into(), "seq:[[\"a\", \"b\"]]".into()),
            (
                "g.headers(5)".into(),
                e("headers", "The provided value is not of type '(record<ByteString, ByteString> or sequence<sequence<ByteString>>)'."),
            ),
            ("g.headers({'a\\u0100': '1'})".into(), e("headers", "String contains non ISO-8859-1 code point.")),
            // `record<K, V>` аргументом и исходом.
            ("g.rec({b: 1, a: '2'})".into(), "b=1,a=2".into()),
            ("g.rec(5)".into(), e("rec", "Only objects can be converted to record<K,V> types")),
            ("JSON.stringify(g.recOut())".into(), "{\"1\":3,\"b\":1,\"a\":2}".into()),
            ("Object.getPrototypeOf(g.recOut()) === Object.prototype".into(), "true".into()),
            ("g.seqOrLong([1, 2]) + g.seqOrLong(3) + g.seqOrLong({})".into(), "seq:[1, 2]long:3long:0".into()),
            // Значения по умолчанию объединений.
            ("g.boolOrDictFalse() + g.boolOrDictFalse({zeta: 2})".into(), "bool:falsedict:zeta=2 alpha=None ranged=3".into()),
            ("g.numOrStr() + g.strOrNum() + g.numOrStr('z')".into(), "long:7str:sstr:z".into()),
            ("g.dictOrNull() + '|' + g.dictOrNull(null)".into(), "dict:zeta=1 alpha=None ranged=3|dict:zeta=1 alpha=None ranged=3".into()),
            // Имена Rust: ключевые слова и токены клея.
            ("g.kw('a', 'b', 3)".into(), "a:b:3:false".into()),
            ("(g.data = 'd', g.data + '|' + g.getData())".into(), "d|getData:d".into()),
            // Буферы: `[PassAsSpan]` и `[AllowShared]` (тексты Chrome 157).
            ("g.span() + '|' + g.span(new Uint8Array([1]))".into(), "none|Uint8:1:[1]".into()),
            ("g.span(5)".into(), e("span", "parameter 1 is not of type 'ArrayBuffer'.")),
            ("g.span(sab)".into(), e("span", "parameter 1 is not of type 'ArrayBuffer'.")),
            ("g.span(new Uint8Array(sab, 0, 1))".into(), e("span", "The provided ArrayBufferView value must not be shared.")),
            ("g.span(new ArrayBuffer(2, {maxByteLength: 4}))".into(), e("span", "The provided ArrayBuffer value must not be resizable")),
            ("g.span(new Uint8Array(new ArrayBuffer(2, {maxByteLength: 4})))".into(), e("span", "The provided ArrayBuffer value must not be resizable")),
            (
                "g.sharedSource(5)".into(),
                e("sharedSource", "The provided value is not of type '([AllowShared] ArrayBuffer or [AllowShared] ArrayBufferView)'."),
            ),
            ("g.sharedSource(sab)".into(), "ArrayBuffer:65536:true".into()),
            (
                "g.sharedSource(new ArrayBuffer(2, {maxByteLength: 4}))".into(),
                e("sharedSource", "The provided [AllowShared] ArrayBuffer value must not be resizable."),
            ),
            // Новый типизированный массив.
            (
                "(b => b.constructor.name + b.join() + ':' + b.buffer.byteLength + ':' + (Object.getPrototypeOf(b) === Uint8Array.prototype))(g.bytes('é'))".into(),
                "Uint8Array195,169:2:true".into(),
            ),
            ("g.bytes('').length + ':' + (g.bytes('a') !== g.bytes('a'))".into(), "0:true".into()),
            ("g.doubles(1.5).join() + ':' + g.doubles(1).constructor.name".into(), "1.5,-1.5:Float64Array".into()),
        ];
        for (expr, want) in &cases {
            assert_eq!(out(s, expr), *want, "{expr}");
        }
    });
}

impl GenPartMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, label: String) -> Fallible<Gc<'s, Self>> {
        assert!(label != "panic-new", "паника конструктора");
        let p = coll(cx, "GenPart", vec![label], Vec::new());
        // Окно объекта — окно текущего контекста (как документ узла).
        let home = untra_js::current_global(cx).and_then(|w| w.downcast::<Obj>());
        p.home.set(cx, home);
        Ok(p)
    }
    fn label<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        let label = gen_field(this, cx, 0);
        assert!(label != "panic-get", "паника геттера");
        label
    }
}

/// Член `GenPartInit` словами: вид и содержимое.
fn part_text<'s>(cx: &mut Scope<'s, '_>, p: ArrayBufferOrArrayBufferViewOrGenPartOrString<'s, T>) -> String {
    match p {
        ArrayBufferOrArrayBufferViewOrGenPartOrString::ArrayBuffer(b) => format!("ab:{}", buf_text(cx, b)),
        ArrayBufferOrArrayBufferViewOrGenPartOrString::ArrayBufferView(b) => format!("view:{}", buf_text(cx, b)),
        ArrayBufferOrArrayBufferViewOrGenPartOrString::GenPart(g) => format!("part:{}", gen_field(g, cx, 0)),
        ArrayBufferOrArrayBufferViewOrGenPartOrString::String(s) => format!("str:{s}"),
    }
}

/// Запись `GenOver` номер `i`: имя и значение (строка или часть из `parts`).
fn gen_entry<'s>(this: Gc<'s, Obj>, cx: &mut Scope<'s, '_>, i: usize) -> Option<(String, GenPartOrString<'s, T>)> {
    let e = this.items.with(cx, |v| v.get(i).cloned())?;
    let (name, value) = e.split_once('\t').expect("запись");
    let v = match value.strip_prefix('#') {
        Some(k) => GenPartOrString::GenPart(this.parts.get(cx, k.parse().expect("номер")).expect("часть")),
        None => GenPartOrString::String(value.to_string()),
    };
    Some((name.to_string(), v))
}

impl GenOverMethods<T> for Obj {
    fn is_a<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: JsValue<'s>, iface: String) -> bool {
        crate::conv::downcast_interface::<Obj>(cx, value, &iface).is_some()
    }
    fn constructor<'s>(cx: &mut Scope<'s, '_>, parts: Option<Vec<ArrayBufferOrArrayBufferViewOrGenPartOrString<'s, T>>>) -> Fallible<Gc<'s, Self>> {
        let o = obj(cx, "GenOver");
        let text = match parts {
            Some(v) => v.into_iter().map(|p| part_text(cx, p)).collect::<Vec<_>>().join(","),
            None => "none".into(),
        };
        o.log.set(cx, text);
        Ok(o)
    }
    fn held<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Self> {
        this.child.get(cx).unwrap_or(this)
    }
    fn set_held<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Gc<'s, Self>) {
        this.child.set(cx, Some(value));
    }
    fn take_part<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, p: Gc<'s, Self>) -> String {
        format!("part:{}", gen_field(p, cx, 0))
    }
    fn holder<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, h: GenHolder<'s, T>) -> String {
        h.part.map_or("none".into(), |p| format!("part:{}", gen_field(p, cx, 0)))
    }
    fn parts<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, parts: Vec<ArrayBufferOrArrayBufferViewOrGenPartOrString<'s, T>>) -> String {
        let _ = this;
        parts.into_iter().map(|p| part_text(cx, p)).collect::<Vec<_>>().join(",")
    }
    fn part<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, p: ArrayBufferOrArrayBufferViewOrGenPartOrString<'s, T>) -> String {
        part_text(cx, p)
    }
    fn view_or_part<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, p: DataViewOrGenPartOrUint8Array<'s, T>) -> String {
        match p {
            DataViewOrGenPartOrUint8Array::DataView(b) => format!("dv:{}", buf_text(cx, b)),
            DataViewOrGenPartOrUint8Array::GenPart(g) => format!("part:{}", gen_field(g, cx, 0)),
            DataViewOrGenPartOrUint8Array::Uint8Array(b) => format!("u8:{}", buf_text(cx, b)),
        }
    }
    fn add<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String, value: String) {
        this.items.with(cx, |v| v.push(format!("{name}\t{value}")));
    }
    fn add_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String, part: Gc<'s, Self>, label: Option<String>) {
        let k = this.parts.len(cx);
        this.parts.push(cx, part);
        this.items.with(cx, |v| v.push(format!("{name}\t#{k}")));
        this.log.with(cx, |l| l.push_str(&format!("label={label:?};")));
    }
    fn kind<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, p: Gc<'s, Self>) -> String {
        format!("part:{}", gen_field(p, cx, 0))
    }
    fn kind_2<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, b: JsBuffer<'s>) -> String {
        format!("ab:{}", buf_text(cx, b))
    }
    fn kind_3<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, a: JsBuffer<'s>) -> String {
        format!("u8:{}", buf_text(cx, a))
    }
    fn kind_4<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, _f: JsFunction<'s>) -> String {
        "fn".into()
    }
    fn kind_5<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, d: ConvBase) -> String {
        format!("dict:{}", base_text(&d))
    }
    fn kind_6<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, b: bool) -> String {
        format!("bool:{b}")
    }
    fn kind_7<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, d: f64) -> String {
        format!("num:{d}")
    }
    fn kind_8<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, s: String) -> String {
        format!("str:{s}")
    }
    fn src<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, p: Gc<'s, Self>) -> String {
        format!("part:{}", gen_field(p, cx, 0))
    }
    fn src_2<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, f: untra_js::JsObject<'s>) -> String {
        let v: JsValue<'s> = f.into();
        format!("foreign:{}", v.to_string_lossy(cx))
    }
    fn shape<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, a: i32) -> String {
        format!("1:{a}")
    }
    fn shape_2<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, a: i32, b: i32, c: i32) -> String {
        format!("2:{a},{b},{c}")
    }
    fn strict<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, p: Gc<'s, Self>) -> String {
        format!("part:{}", gen_field(p, cx, 0))
    }
    fn strict_2<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, b: JsBuffer<'s>) -> String {
        format!("ab:{}", buf_text(cx, b))
    }
    fn opt<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, s: String) -> String {
        format!("1:{s}")
    }
    fn opt_2<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, p: Gc<'s, Self>, n: i32) -> String {
        format!("2:{}:{n}", gen_field(p, cx, 0))
    }
    fn post<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, _m: JsValue<'s>, transfer: Vec<JsObject<'s>>) -> String {
        format!("seq:{}", transfer.len())
    }
    fn post_2<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, _m: JsValue<'s>, options: ConvBase) -> String {
        format!("dict:{}", base_text(&options))
    }
    fn post_back<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, _m: JsValue<'s>, options: ConvBase) -> String {
        format!("dict:{}", base_text(&options))
    }
    fn post_back_2<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, _m: JsValue<'s>, transfer: Vec<JsObject<'s>>) -> String {
        format!("seq:{}", transfer.len())
    }
    fn seq_or<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, p: Gc<'s, Self>) -> String {
        format!("part:{}", gen_field(p, cx, 0))
    }
    fn seq_or_2<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, s: SequenceLongOrString) -> String {
        match s {
            SequenceLongOrString::SequenceLong(v) => format!("seq:{v:?}"),
            SequenceLongOrString::String(s) => format!("str:{s}"),
        }
    }
    fn fn_or_seq<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, _f: JsFunction<'s>) -> String {
        "fn".into()
    }
    fn fn_or_seq_2<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, s: Vec<i32>) -> String {
        format!("seq:{s:?}")
    }
    fn go_to<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, options: ConvBase) -> Fallible<String> {
        Ok(format!("dict:{}", base_text(&options)))
    }
    fn go_to_2<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, x: f64, y: f64) -> Fallible<String> {
        if x < 0.0 {
            return Err(Error::Range("negative".into()));
        }
        Ok(format!("xy:{x},{y}"))
    }
    fn go_to_pending<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, options: ConvBase) -> Fallible<untra_js::JsPromise<'s>> {
        let v = JsValue::number(cx, f64::from(options.zeta));
        settled(cx, v, true)
    }
    fn go_to_pending_2<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64, y: f64) -> Fallible<untra_js::JsPromise<'s>> {
        if x < 0.0 {
            return Err(Error::Range("negative".into()));
        }
        let v = JsValue::number(cx, x + y);
        settled(cx, v, true)
    }
    fn first<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Option<GenPartOrString<'s, T>> {
        let n = this.items.with(cx, |v| v.len());
        (0..n).filter_map(|i| gen_entry(this, cx, i)).find(|(k, _)| *k == name).map(|(_, v)| v)
    }
    fn all<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<GenPartOrString<'s, T>> {
        let n = this.items.with(cx, |v| v.len());
        (0..n).filter_map(|i| gen_entry(this, cx, i)).map(|(_, v)| v).collect()
    }
    fn iter_pair<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<(String, GenPartOrString<'s, T>)> {
        gen_entry(this, cx, index as usize)
    }
    #[allow(clippy::too_many_arguments)]
    fn edges<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, a: i64, b: i64, c: u64, d: i32, e: u32, f: i16, g: u16, h: i8, i: u8, j: i32) -> String {
        format!("{a},{b},{c},{d},{e},{f},{g},{h},{i},{j}")
    }
}

/// Перегрузки с `Promise<T>` (как `Element.scrollTo` Chrome 157): `length` — по самой
/// короткой; выбор перегрузки, затем получатель (без `Signature`), затем аргументы; любая
/// ошибка — отклонённый промис, вызов не бросает; `pending` — промис реализации.
#[test]
fn overloaded_promise_generator() {
    with_page(|s| {
        ev(s, "globalThis.o = new GenOver(); 0");
        let e = |m: &str, msg: &str| format!("TypeError:Failed to execute '{m}' on 'GenOver': {msg}");
        check(s, &[("GenOver.prototype.goTo.length + ',' + GenOver.prototype.goToPending.length", "0,0")]);
        for call in [
            "GenOver.prototype.goTo.call({}, 1, 2)",
            "GenOver.prototype.goTo.call(1)",
            "o.goTo(1)",
            "o.goTo(-1, 0)",
            "GenOver.prototype.goToPending.call({})",
            "o.goToPending(-1, 0)",
        ] {
            let r = out(s, &format!("(() => {{ try {{ return String(({call}) instanceof Promise); }} catch (e) {{ return 'threw'; }} }})()"));
            assert_eq!(r, "true", "{call}");
        }
        let cases: Vec<(&str, String)> = vec![
            ("o.goTo()", "ok:dict:zeta=1 alpha=None ranged=3".into()),
            ("o.goTo(undefined)", "ok:dict:zeta=1 alpha=None ranged=3".into()),
            ("o.goTo({zeta: 4})", "ok:dict:zeta=4 alpha=None ranged=3".into()),
            ("o.goTo(1, 2)", "ok:xy:1,2".into()),
            // «argcount» — не больше «maxarg» (§3.6).
            ("o.goTo(1, 2, 3)", "ok:xy:1,2".into()),
            ("o.goTo(NaN, Infinity)", "ok:xy:NaN,inf".into()),
            ("o.goTo(1)", e("goTo", "The provided value is not of type 'ConvBase'.")),
            ("o.goTo(-1, 0)", "RangeError:negative".into()),
            ("o.goTo({valueOf() { throw new SyntaxError('boom'); }}, 1)", "SyntaxError:boom".into()),
            ("GenOver.prototype.goTo.call({}, 1, 2)", e("goTo", "Illegal invocation")),
            // Получатель — после выбора перегрузки, до преобразования аргументов (Blink).
            ("GenOver.prototype.goTo.call({}, 1)", e("goTo", "Illegal invocation")),
            ("o.goToPending()", "ok:1".into()),
            ("o.goToPending({zeta: 7})", "ok:7".into()),
            ("o.goToPending(2, 3)", "ok:5".into()),
            ("o.goToPending(-1, 0)", "RangeError:Failed to execute 'goToPending' on 'GenOver': negative".into()),
            ("GenOver.prototype.goToPending.call({})", e("goToPending", "Illegal invocation")),
        ];
        for (expr, want) in cases {
            assert_eq!(settle(s, expr), want, "{expr}");
        }
    });
}

/// Генератор для File API и форм: объединение с буфером и интерфейсом (тексты Chrome 157
/// по `new Blob([…])`), в последовательности; объединение-исход и пара итератора;
/// разрешение перегрузок WebIDL §3.6 (число аргументов, вид значения, тексты Chrome 157:
/// `Overload resolution failed.`); целые значения по умолчанию на границах типов.
#[test]
fn file_api_generator() {
    with_page(|s| {
        ev(s, "globalThis.sab = new WebAssembly.Memory({initial: 1, maximum: 1, shared: true}).buffer; globalThis.o = new GenOver(); globalThis.p = new GenPart('p1'); 0");
        let e = |m: &str, msg: &str| format!("TypeError:Failed to execute '{m}' on 'GenOver': {msg}");
        let cases: Vec<(String, String)> = vec![
            // Объединение с буфером и интерфейсом: порядок §3.2.24 — объект платформы,
            // `ArrayBuffer`, представление, затем строка.
            ("o.part(p)".into(), "part:p1".into()),
            ("o.part(new Uint8Array([1, 2]).buffer)".into(), "ab:ArrayBuffer:2:[1, 2]".into()),
            ("o.part(new Uint16Array([1]))".into(), "view:Uint16:2:[1, 0]".into()),
            ("o.part(new DataView(new ArrayBuffer(1)))".into(), "view:DataView:1:[0]".into()),
            ("o.part({}) + '|' + o.part(5) + '|' + o.part(null)".into(), "str:[object Object]|str:5|str:null".into()),
            // Объект платформы другого интерфейса с тем же типом Rust — не член-интерфейс.
            ("o.part(o)".into(), "str:[object GenOver]".into()),
            ("o.parts([o])".into(), "str:[object GenOver]".into()),
            ("o.kind(o)".into(), "dict:zeta=1 alpha=None ranged=3".into()),
            ("o.takePart(p) + '|' + o.holder({part: p}) + '|' + o.holder()".into(), "part:p1|part:p1|none".into()),
            ("o.takePart(o)".into(), e("takePart", "parameter 1 is not of type 'GenPart'.")),
            ("o.holder({part: o})".into(), e("holder", "Failed to read the 'part' property from 'GenHolder': Failed to convert value to 'GenPart'.")),
            ("(o.held = p, o.held === p)".into(), "true".into()),
            ("o.held = o".into(), "TypeError:Failed to set the 'held' property on 'GenOver': Failed to convert value to 'GenPart'.".into()),
            ("o.held = null".into(), "TypeError:Failed to set the 'held' property on 'GenOver': Failed to convert value to 'GenPart'.".into()),
            ("o.part(sab)".into(), e("part", "Failed to convert value to 'ArrayBuffer'.")),
            ("o.part(new Uint8Array(sab, 0, 1))".into(), e("part", "The provided ArrayBufferView value must not be shared.")),
            ("o.part(new ArrayBuffer(1, {maxByteLength: 2}))".into(), e("part", "The provided ArrayBuffer value must not be resizable.")),
            ("o.part(new Uint8Array(new ArrayBuffer(1, {maxByteLength: 2})))".into(), e("part", "The provided ArrayBufferView value must not be resizable.")),
            ("o.part(Symbol())".into(), e("part", "Cannot convert a Symbol value to a string")),
            // Типизированный массив и `DataView` членами: другие представления — строка.
            ("o.viewOrPart(new Uint8Array([3])) + '|' + o.viewOrPart(new DataView(new ArrayBuffer(1))) + '|' + o.viewOrPart(p)".into(), "u8:Uint8:1:[3]|dv:DataView:1:[0]|part:p1".into()),
            ("o.viewOrPart(new Int8Array(1))".into(), e("viewOrPart", "The provided value is not of type '(DataView or GenPart or Uint8Array)'.")),
            // В последовательности (с `Gc` внутри; сборка посреди вызова).
            ("o.parts(['a', p, new Uint8Array([7]), new ArrayBuffer(1), new GenPart('p2')])".into(), "str:a,part:p1,view:Uint8:1:[7],ab:ArrayBuffer:1:[0],part:p2".into()),
            ("o.parts('ab')".into(), e("parts", "The provided value cannot be converted to a sequence.")),
            ("o.parts([sab])".into(), e("parts", "Failed to convert value to 'ArrayBuffer'.")),
            ("(new GenOver([p, 'x', new Uint8Array(1)]), new GenOver(), new GenOver(undefined), 'ok')".into(), "ok".into()),
            // Перегрузки: число аргументов, затем вид различающего значения.
            ("(o.add('a', '1'), o.add('b', p), o.add('c', p, 'L'), o.add('d', {}), JSON.stringify([...o].map(([k, v]) => k + '=' + (typeof v === 'string' ? v : v.label))))".into(), r#"["a=1","b=p1","c=p1","d=[object Object]"]"#.into()),
            ("o.add('x', 'y', 'z')".into(), e("add", "parameter 2 is not of type 'GenPart'.")),
            ("o.add('x')".into(), e("add", "2 arguments required, but only 1 present.")),
            ("GenOver.prototype.add.length + ',' + GenOver.prototype.kind.length + ',' + GenOver.prototype.shape.length + ',' + GenOver.prototype.opt.length".into(), "2,0,1,0".into()),
            ("GenOver.prototype.add.call({}, 'a', 'b')".into(), "TypeError:Illegal invocation".into()),
            ("[o.kind(p), o.kind(new ArrayBuffer(1)), o.kind(new Uint8Array(1)), o.kind(() => 1), o.kind(null), o.kind(undefined), o.kind({zeta: 4}), o.kind(true), o.kind(2.5), o.kind('s'), o.kind(new Int8Array(1)), o.kind(1n)].join('|')".into(),
                "part:p1|ab:ArrayBuffer:1:[0]|u8:Uint8:1:[0]|fn|dict:zeta=1 alpha=None ranged=3|dict:zeta=1 alpha=None ranged=3|dict:zeta=4 alpha=None ranged=3|bool:true|num:2.5|str:s|dict:zeta=1 alpha=None ranged=3|str:1".into()),
            ("o.kind(Symbol())".into(), e("kind", "Cannot convert a Symbol value to a string")),
            ("o.kind()".into(), "dict:zeta=1 alpha=None ranged=3".into()),
            ("[o.shape(1), o.shape(1, 2, 3), o.shape(1, 2, undefined), o.shape(1, 2, 3, 4)].join('|')".into(), "1:1|2:1,2,3|2:1,2,9|2:1,2,3".into()),
            ("o.shape(1, 2)".into(), "2:1,2,9".into()),
            ("o.strict(p) + '|' + o.strict(new ArrayBuffer(2))".into(), "part:p1|ab:ArrayBuffer:2:[0, 0]".into()),
            ("o.src(p) + '|' + o.src(new ConvForeign())".into(), "part:p1|foreign:[object ConvForeign]".into()),
            ("o.src({})".into(), e("src", "Overload resolution failed.")),
            ("o.src(Object.create(ConvForeign.prototype))".into(), e("src", "Overload resolution failed.")),
            ("o.strict(5)".into(), e("strict", "Overload resolution failed.")),
            ("o.strict(new Uint8Array(1))".into(), e("strict", "Overload resolution failed.")),
            ("[o.opt(), o.opt(undefined), o.opt('q'), o.opt(p), o.opt(p, '3')].join('|')".into(), "1:d|1:d|1:q|1:[object GenPart]|2:p1:3".into()),
            ("o.opt('q', 1)".into(), e("opt", "parameter 1 is not of type 'GenPart'.")),
            // Последовательность против словаря (§3.6 шаг 12.9, диспетчер Blink): объект с
            // `@@iterator` — последовательность, в обоих порядках объявления.
            ("GenOver.prototype.post.length + ',' + GenOver.prototype.postBack.length".into(), "1,1".into()),
            ("[o.post(1), o.post(1, undefined), o.post(1, null), o.post(1, []), o.post(1, [{}, o]), o.post(1, new Set([{}])), o.post(1, {*[Symbol.iterator]() { yield {}; yield p; }}), o.post(1, {zeta: 4}), o.post(1, {[Symbol.iterator]: null, zeta: 5})].join('|')".into(),
                "dict:zeta=1 alpha=None ranged=3|dict:zeta=1 alpha=None ranged=3|dict:zeta=1 alpha=None ranged=3|seq:0|seq:2|seq:1|seq:2|dict:zeta=4 alpha=None ranged=3|dict:zeta=5 alpha=None ranged=3".into()),
            ("[o.postBack(1), o.postBack(1, undefined), o.postBack(1, null), o.postBack(1, []), o.postBack(1, [{}, o]), o.postBack(1, new Set([{}])), o.postBack(1, {*[Symbol.iterator]() { yield {}; yield p; }}), o.postBack(1, {zeta: 4}), o.postBack(1, {[Symbol.iterator]: null, zeta: 5})].join('|')".into(),
                "dict:zeta=1 alpha=None ranged=3|dict:zeta=1 alpha=None ranged=3|dict:zeta=1 alpha=None ranged=3|seq:0|seq:2|seq:1|seq:2|dict:zeta=4 alpha=None ranged=3|dict:zeta=5 alpha=None ranged=3".into()),
            ("o.post(1, 5)".into(), e("post", "Overload resolution failed.")),
            ("o.postBack(1, 'ab')".into(), e("postBack", "Overload resolution failed.")),
            ("o.post(1, {get [Symbol.iterator]() { throw new RangeError('boom'); }})".into(), "RangeError:boom".into()),
            ("o.postBack(1, {get [Symbol.iterator]() { throw new RangeError('boom'); }})".into(), "RangeError:boom".into()),
            ("o.post(1, {[Symbol.iterator]: 1})".into(), e("post", "@@iterator must be a function")),
            ("o.postBack(1, {[Symbol.iterator]: 1})".into(), e("postBack", "@@iterator must be a function")),
            // `@@iterator` читается выбором и преобразованием (как Blink), у массива — только преобразованием.
            ("(() => { let n = 0; const it = {get [Symbol.iterator]() { n++; return [][Symbol.iterator].bind([{}]); }}; return o.post(1, it) + ':' + n; })()".into(), "seq:1:2".into()),
            ("(() => { let n = 0; const a = [{}]; Object.defineProperty(a, Symbol.iterator, {get() { n++; return Array.prototype[Symbol.iterator]; }}); return o.postBack(1, a) + ':' + n; })()".into(), "seq:1:0".into()),
            // Последовательность в объединении — выбор по умолчанию: проверка `@@iterator` остаётся.
            ("[o.seqOr(p), o.seqOr([1, 2]), o.seqOr('ab'), o.seqOr({}), o.seqOr(7)].join('|')".into(), "part:p1|seq:[1, 2]|str:ab|str:[object Object]|str:7".into()),
            ("o.seqOr({[Symbol.iterator]: 1})".into(), e("seqOr", "@@iterator must be a function")),
            ("(() => { let n = 0; const it = {get [Symbol.iterator]() { n++; return [][Symbol.iterator].bind([3]); }}; return o.seqOr(it) + ':' + n; })()".into(), "seq:[3]:2".into()),
            // Функция-колбэк раньше последовательности (шаг 12.8): `@@iterator` функции не читается.
            ("(() => { let n = 0; const f = () => 1; Object.defineProperty(f, Symbol.iterator, {get() { n++; return [][Symbol.iterator].bind([1]); }}); return o.fnOrSeq(f) + ':' + n; })()".into(), "fn:0".into()),
            ("[o.fnOrSeq([1, 2]), o.fnOrSeq(new Set([3]))].join('|')".into(), "seq:[1, 2]|seq:[3]".into()),
            ("o.fnOrSeq({})".into(), e("fnOrSeq", "Overload resolution failed.")),
            // Порядок: получатель, число аргументов, выбор перегрузки, аргументы слева направо.
            ("(() => { const log = []; o.add({toString() { log.push('name'); return 'n'; }}, {toString() { log.push('value'); return 'v'; }}); return log.join(); })()".into(), "name,value".into()),
            // Объединение-исход и пара итератора: тот же объект платформы.
            ("o.first('b') === p && o.first('a') === '1' && o.first('z') === null".into(), "true".into()),
            ("o.all().map(v => typeof v === 'string' ? v : v.label).join()".into(), "1,p1,p1,[object Object],v".into()),
            ("o.all()[1] === p && [...o.values()][2] === p".into(), "true".into()),
            // Целые по умолчанию на границах типов (шестнадцатеричные, восьмеричные, отрицательные).
            ("o.edges()".into(), "9223372036854775807,-9223372036854775808,18446744073709551615,-2147483648,4294967295,-32768,65535,-128,255,-16".into()),
        ];
        let bad: Vec<String> = cases
            .iter()
            .filter_map(|(expr, want)| {
                let got = out(s, expr);
                (got != *want).then(|| format!("{expr}\n  получено: {got}\n  ожидалось: {want}"))
            })
            .collect();
        assert!(bad.is_empty(), "расхождения:\n{}", bad.join("\n"));
    });
}

/// `record<K, V>` линеен по числу ключей (поиск совпавшего ключа — по хешу): 10^5
/// ключей — без квадратичного разбора; совпавший после `USVString` ключ заменяет
/// значение на прежнем месте.
#[test]
fn record_many_keys() {
    with_page(|s| {
        ev(s, "globalThis.g = new GenTest(); globalThis.big = {}; for (let i = 0; i < 100000; i++) big['k' + i] = i; big['\\uD800'] = 1; big['\\uFFFD'] = 2; 0");
        let t = std::time::Instant::now();
        let r = out(s, "(r => r.startsWith('k0=0,k1=1,') && r.endsWith(',k99999=99999,\\uFFFD=2') && r.split(',').length)(g.rec(big))");
        assert!(t.elapsed() < std::time::Duration::from_secs(10), "record: {:?}", t.elapsed());
        assert_eq!(r, "100001");
    });
}

/// Макет хука: атрибуты в порядке добавления; URL — относительно
/// `https://base.test/dir/`, `http://[` — ошибка разбора.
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
        if url.starts_with("http://[") {
            None
        } else if url.contains("://") {
            Some(url.to_string())
        } else {
            Some(format!("https://base.test/dir/{}", url.replace(' ', "%20")))
        }
    }
    fn element_attribute<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<AnyGc<'s>> {
        Self::element_array_attribute(this, cx, name).and_then(|l| l.first().copied())
    }
    fn set_element_attribute<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<AnyGc<'s>>) {
        Self::set_element_array_attribute(this, cx, name, value.map(|v| vec![v]));
    }
    /// Явный список, иначе атрибут: `self` — сам объект, прочие слова пропускаются.
    fn element_array_attribute<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<Vec<AnyGc<'s>>> {
        let list = if name == "peer" { &this.peer } else { &this.peers };
        if this.explicit.with(cx, |e| e.contains(&name)) {
            return Some((0..list.len(cx)).filter_map(|i| list.get(cx, i)).map(Into::into).collect());
        }
        let v = Self::content_attribute(this, cx, name)?;
        Some(v.split_ascii_whitespace().filter(|t| *t == "self").map(|_| this.into()).collect())
    }
    fn set_element_array_attribute<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        name: &'static str,
        value: Option<Vec<AnyGc<'s>>>,
    ) {
        let list = if name == "peer" { &this.peer } else { &this.peers };
        while !list.is_empty(cx) {
            list.remove(cx, 0);
        }
        this.explicit.with(cx, |e| e.retain(|n| *n != name));
        let Some(v) = value else {
            Self::remove_content_attribute(this, cx, name);
            return;
        };
        Self::set_content_attribute(this, cx, name, String::new());
        for a in v {
            list.push(cx, a.downcast::<Obj>().expect("Obj"));
        }
        this.explicit.with(cx, |e| e.push(name));
    }
}

impl ElementMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        Ok(obj(cx, "Element"))
    }
    fn content<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        <Self as ReflTestMethods<T>>::content(this, cx)
    }
    fn put<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String, value: Option<String>) {
        <Self as ReflTestMethods<T>>::put(this, cx, name, value);
    }
}

impl ReflTestMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        Ok(obj(cx, "ReflTest"))
    }
    fn content<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.attrs.with(cx, |a| a.iter().map(|(k, v)| format!("{k}={v};")).collect())
    }
    fn put<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String, value: Option<String>) {
        this.attrs.with(cx, |a| {
            a.retain(|(k, _)| *k != name);
            if let Some(v) = value {
                a.push((name, v));
            }
        });
    }
    fn manual<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> String {
        "dom".into()
    }
    fn set_manual<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        this.log.with(cx, |l| l.push_str(&format!("manual={value};")));
    }
}

impl ReflChildMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        Ok(obj(cx, "ReflChild"))
    }
}

impl ReflOffMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        Ok(obj(cx, "ReflOff"))
    }
}

/// Отражённые атрибуты (HTML «reflect», ADR 026): чтение и запись каждого вида,
/// перечисляемые значения, недопустимые числа, удаление через `null`; форма —
/// обычные аксессоры прототипа. Ожидания сверены с Chrome 157 (`./x chrome`:
/// `img.crossOrigin`, `img.loading`, `script.referrerPolicy`, `inputMode`,
/// `popover`, `li.value`, `source.width`, `inert`, `img.longDesc`, `body.text`).
#[test]
fn reflected_attributes() {
    with_page(|s| {
        ev(s, "globalThis.r = new ReflTest(); 0");
        // Каждый случай — с чистого набора атрибутов.
        let cases: &[(&str, &str)] = &[
            // DOMString: нет — `""`, запись — `ToString`; имя — `[Reflect=x]` (`_` — `-`) или в нижнем регистре.
            ("r.str", ""),
            ("(r.str = 5, r.content() + r.str)", "str=5;5"),
            ("(r.put('str', 'x'), r.str)", "x"),
            ("(r.className = 'a b', r.content())", "class=a b;"),
            ("(r.httpEquiv = 'refresh', r.content())", "http-equiv=refresh;"),
            ("(r.bgColor = null, r.content())", "bgcolor=;"),
            ("(r.usv = '\\uD800x', r.content())", "usv=\u{FFFD}x;"),
            ("r.bytes = '\\u0100'", "TypeError:Failed to set the 'bytes' property on 'ReflTest': String contains non ISO-8859-1 code point."),
            ("r.str = Symbol()", "TypeError:Failed to set the 'str' property on 'ReflTest': Cannot convert a Symbol value to a string"),
            // DOMString?: нет — `null`, `null`/`undefined` — удалить.
            ("r.maybe", "null"),
            ("(r.maybe = '', JSON.stringify(r.maybe))", "\"\""),
            ("(r.put('maybe', 'q'), r.maybe = null, r.content() + typeof r.maybe)", "object"),
            ("(r.put('maybe', 'q'), r.maybe = undefined, r.content())", ""),
            // [URL]: нет — `""`, иначе разбор относительно документа; ошибка — как есть.
            ("r.src", ""),
            ("(r.put('src', 'a b'), r.src)", "https://base.test/dir/a%20b"),
            ("(r.put('longdesc', 'http://[x'), r.longDesc)", "http://[x"),
            ("(r.put('src', ''), r.src)", "https://base.test/dir/"),
            ("(r.src = 'q', r.content())", "src=q;"),
            // boolean: наличие; `true` — `""`, `false` — удалить.
            ("r.flag", "false"),
            ("(r.put('flag', 'false'), r.flag)", "true"),
            ("(r.flag = 1, r.content())", "flag=;"),
            ("(r.put('flag', ''), r.flag = 0, r.content() + r.flag)", "false"),
            // long: правила разбора целых HTML, вне диапазона и ошибка — 0.
            ("r.num", "0"),
            ("(r.put('num', '  12abc'), r.num)", "12"),
            ("(r.put('num', '\\t\\n -5'), r.num)", "-5"),
            ("(r.put('num', '+7'), r.num)", "7"),
            ("(r.put('num', 'x'), r.num)", "0"),
            ("(r.put('num', '99999999999'), r.num)", "0"),
            ("(r.put('num', '-2147483648'), r.num)", "-2147483648"),
            ("(r.put('num', '0x10'), r.num)", "0"),
            ("(r.put('num', '1e3'), r.num)", "1"),
            ("(r.num = 2147483648, r.content() + r.num)", "num=-2147483648;-2147483648"),
            ("(r.num = 1.9, r.content())", "num=1;"),
            ("(r.num = NaN, r.content())", "num=0;"),
            ("r.strict = 2147483648", "TypeError:Failed to set the 'strict' property on 'ReflTest': Value is outside the 'long' value range."),
            // unsigned long: неотрицательные целые, до 2147483647; запись вне — 0.
            ("r.count", "0"),
            ("(r.put('count', '-3'), r.count)", "0"),
            ("(r.put('count', ' 5'), r.count)", "5"),
            ("(r.put('count', '2147483647'), r.count)", "2147483647"),
            ("(r.put('count', '2147483648'), r.count)", "0"),
            ("(r.count = -1, r.content() + r.count)", "count=0;0"),
            ("(r.count = 2147483648, r.content())", "count=0;"),
            ("(r.count = 2147483647, r.content())", "count=2147483647;"),
            // double: разбор чисел с плавающей точкой HTML; запись — `Number::toString`.
            ("(r.put('ratio', ' 2.5e1x'), r.ratio)", "25"),
            ("(r.put('ratio', '.5'), r.ratio)", "0.5"),
            ("(r.put('ratio', 'x'), r.ratio)", "0"),
            ("(r.put('ratio', '1e400'), r.ratio)", "0"),
            ("(r.ratio = 0.1, r.content())", "ratio=0.1;"),
            ("(r.ratio = 1e21, r.content())", "ratio=1e+21;"),
            ("r.ratio = Infinity", "TypeError:Failed to set the 'ratio' property on 'ReflTest': The provided double value is non-finite."),
            // [ReflectOnly]: без учёта регистра ASCII, каноническая запись; значения по умолчанию.
            ("r.loading", "auto"),
            ("(r.put('loading', 'LAZY'), r.loading)", "lazy"),
            ("(r.put('loading', ''), r.loading)", "auto"),
            ("(r.loading = 'Eager', r.content() + r.loading)", "loading=Eager;eager"),
            ("JSON.stringify(r.enterKeyHint)", "\"\""),
            ("(r.put('enterkeyhint', 'DONE'), r.enterKeyHint)", "done"),
            ("(r.put('enterkeyhint', 'x'), JSON.stringify(r.enterKeyHint))", "\"\""),
            ("(r.put('enterkeyhint', 'do\\u0130e'), JSON.stringify(r.enterKeyHint))", "\"\""),
            ("r.crossOrigin", "null"),
            ("(r.put('crossorigin', ''), r.crossOrigin)", "anonymous"),
            ("(r.put('crossorigin', 'USE-Credentials'), r.crossOrigin)", "use-credentials"),
            ("(r.put('crossorigin', 'zz'), r.crossOrigin)", "anonymous"),
            ("(r.crossOrigin = 'BAR', r.content() + r.crossOrigin)", "crossorigin=BAR;anonymous"),
            ("(r.put('crossorigin', 'x'), r.crossOrigin = null, r.content())", ""),
            ("r.popover", "null"),
            ("(r.put('popover', ''), r.popover)", "auto"),
            ("(r.put('popover', 'x'), r.popover)", "manual"),
            ("(r.put('popover', 'HINT'), r.popover)", "hint"),
            ("JSON.stringify(r.referrerPolicy)", "\"\""),
            ("(r.put('referrerpolicy', 'No-Referrer'), r.referrerPolicy)", "no-referrer"),
            ("(r.put('referrerpolicy', 'x'), JSON.stringify(r.referrerPolicy))", "\"\""),
            ("(r.put('referrerpolicy', 'x'), r.referrerPolicy = null, r.content() + JSON.stringify(r.referrerPolicy))", "\"\""),
            // DOMString? без значений по умолчанию: нет состояния — `null` (HTML).
            ("(r.put('bare', 'A'), r.bare)", "a"),
            ("(r.put('bare', 'c'), r.bare)", "null"),
            ("(r.put('bare', ''), r.bare)", "null"),
            // Только для чтения; присваивание игнорируется (нестрогий режим).
            ("(r.put('fixed', 'v'), r.fixed = 'w', r.fixed + r.content())", "vfixed=v;"),
            // `members` — реализация `dom`; тип вне правил — заглушка.
            ("(r.put('manual', 'v'), r.manual)", "dom"),
            ("(r.peerElement = r, String(r.peerElement) + r.content())", "undefined"),
            // `reflect_as` (атрибуты, которые Blink отражает руками). `ol.start`: по умолчанию 1.
            ("r.start", "1"),
            ("(r.put('start', 'x'), r.start)", "1"),
            ("(r.put('start', '-3'), r.start)", "-3"),
            ("(r.start = -7, r.content())", "start=-7;"),
            // `maxLength`/`minLength`: «limited to only non-negative numbers», по умолчанию −1.
            ("r.maxLength", "-1"),
            ("(r.put('maxlength', '-2'), r.maxLength)", "-1"),
            ("(r.put('maxlength', ' 4x'), r.maxLength)", "4"),
            ("(r.maxLength = 0, r.content())", "maxlength=0;"),
            ("thrown(() => r.maxLength = -1)", "IndexSizeError:Failed to set the 'maxLength' property on 'ReflTest': The value provided (-1) is not positive or 0."),
            (
                "thrown(() => (r.put('minlength', '5'), r.maxLength = 3))",
                "IndexSizeError:Failed to set the 'maxLength' property on 'ReflTest': The maxLength provided (3) is less than the minimum bound (5).",
            ),
            (
                "thrown(() => (r.put('maxlength', '5'), r.minLength = 6))",
                "IndexSizeError:Failed to set the 'minLength' property on 'ReflTest': The minLength provided (6) is greater than the maximum bound (5).",
            ),
            ("(r.put('maxlength', '-5'), r.minLength = 6, r.content())", "maxlength=-5;minlength=6;"),
            ("(r.put('minlength', '5'), r.maxLength = 5, r.content())", "minlength=5;maxlength=5;"),
            // `input.size`: «limited to only positive numbers», 0 бросает; по умолчанию 20.
            ("r.size", "20"),
            ("(r.put('size', '0'), r.size)", "20"),
            ("(r.put('size', '3'), r.size)", "3"),
            ("thrown(() => r.size = 0)", "IndexSizeError:Failed to set the 'size' property on 'ReflTest': The value provided is 0, which is an invalid size."),
            ("(r.size = 2147483648, r.content())", "size=20;"),
            // `textarea.cols`: «with fallback» — 0 записывает значение по умолчанию.
            ("(r.put('cols', '0'), r.cols)", "20"),
            ("(r.cols = 0, r.content())", "cols=20;"),
            ("(r.cols = 2147483647, r.content() + r.cols)", "cols=2147483647;2147483647"),
            // `col.span`: «clamped to the range» 1..=1000.
            ("r.span", "1"),
            ("(r.put('span', '0'), r.span)", "1"),
            ("(r.put('span', '1001'), r.span)", "1000"),
            ("(r.put('span', '99999999999999999999'), r.span)", "1000"),
            ("(r.put('span', '-1'), r.span)", "1"),
            ("(r.span = 0, r.content() + r.span)", "span=0;1"),
            ("(r.span = 4294967295, r.content())", "span=1;"),
            // `canvas.width`: по умолчанию 300, 0 допустим.
            ("r.width", "300"),
            ("(r.put('width', '0'), r.width)", "0"),
            ("(r.width = -1, r.content())", "width=300;"),
            // `progress.max`: «limited to only positive numbers», не больше 0 — без записи.
            ("r.max", "1"),
            ("(r.put('max', '-1'), r.max)", "1"),
            ("(r.put('max', '2.5'), r.max)", "2.5"),
            ("(r.put('max', '7'), r.max = 0, r.content())", "max=7;"),
            ("(r.max = 0.5, r.content())", "max=0.5;"),
            ("r.max = NaN", "TypeError:Failed to set the 'max' property on 'ReflTest': The provided double value is non-finite."),
            // Перечисляемые: `formMethod`, `preload`.
            ("JSON.stringify(r.formMethod)", "\"\""),
            ("(r.put('formmethod', ''), r.formMethod)", "get"),
            ("(r.put('formmethod', 'POST'), r.formMethod)", "post"),
            ("(r.formMethod = 'x', r.content() + r.formMethod)", "formmethod=x;get"),
            ("r.preload", "metadata"),
            ("(r.put('preload', ''), r.preload)", "auto"),
            ("(r.put('preload', 'NONE'), r.preload)", "none"),
            ("(r.put('preload', 'x'), r.preload)", "metadata"),
            // Строка и URL.
            ("(r.srcdoc = '<p>', r.content() + r.srcdoc)", "srcdoc=<p>;<p>"),
            ("(r.put('data', 'a b'), r.data)", "https://base.test/dir/a%20b"),
            // Без правила — заглушка.
            ("(r.plain = 'x', String(r.plain) + r.content())", "undefined"),
        ];
        // Имя ошибки — `e.name`: у среды теста нет `DOMException`.
        ev(s, "globalThis.thrown = f => { try { f(); return 'нет' } catch (e) { return e.name + ':' + e.message } }; 0");
        for (expr, want) in cases {
            ev(s, "for (const k of r.content().split(';')) if (k) r.put(k.split('=')[0], null); 0");
            assert_eq!(out(s, expr), *want, "{expr}");
        }
        check(
            s,
            &[
                // Потомок: свои и унаследованные отражённые атрибуты.
                ("(c = new ReflChild(), c.own = 'o', c.str = 's', c.content() + c.own + c.str)", "own=o;str=s;os"),
                // Без `reflect = true` — заглушка.
                ("(f = new ReflOff(), f.str = 'x', String(f.str))", "undefined"),
                // Форма: аксессоры прототипа, имена и `length` как у обычного атрибута.
                (
                    "(d => [d.get.name, d.set.name, d.get.length, d.set.length, d.enumerable, d.configurable].join())(Object.getOwnPropertyDescriptor(ReflTest.prototype, 'crossOrigin'))",
                    "get crossOrigin,set crossOrigin,0,1,true,true",
                ),
                ("Object.getOwnPropertyDescriptor(ReflTest.prototype, 'fixed').set", "undefined"),
                ("Object.hasOwn(r, 'str') || Object.hasOwn(ReflChild.prototype, 'str')", "false"),
                // Получатель, затем значение: не элемент — без проверки числа аргументов
                // (у Blink она только на общем пути `[CEReactions, Reflect]` элемента).
                ("Object.getOwnPropertyDescriptor(ReflTest.prototype, 'str').get.call({})", "TypeError:Illegal invocation"),
                ("Object.getOwnPropertyDescriptor(ReflTest.prototype, 'str').set.call(new ReflOff(), 1)", "TypeError:Illegal invocation"),
                ("(Object.getOwnPropertyDescriptor(ReflTest.prototype, 'str').set.call(r), r.str)", "undefined"),
                (
                    "Object.getOwnPropertyDescriptor(ReflTest.prototype, 'num').set.call(r, {valueOf() { throw new RangeError('v') }})",
                    "RangeError:v",
                ),
            ],
        );
    });
}

/// Отражённые элементы (HTML «reflect» `Element?`, `FrozenArray<Element>?`): значения —
/// хук `ContentAttributes`; `null`/`undefined` — удалить; не элемент — ошибка
/// преобразования (тексты Chrome 157: `button.popoverTargetElement = 1`,
/// `div.ariaControlsElements = 1`, `= [1]`); массив — замороженный, тот же объект,
/// пока содержимое не сменилось (Blink `Element::GetElementArrayAttribute`).
#[test]
fn reflected_elements() {
    with_page(|s| {
        ev(s, "globalThis.thrown = f => { try { f(); return 'нет' } catch (e) { return e.name + ':' + e.message } }; 0");
        ev(s, "globalThis.a = new Element(); globalThis.b = new Element(); 0");
        check(
            s,
            &[
                ("String(a.peerElement) + String(a.peersElements)", "nullnull"),
                ("(a.peerElement = b, (a.peerElement === b) + a.content())", "truepeer=;"),
                ("(a.peerElement = null, String(a.peerElement) + a.content())", "null"),
                ("(a.peerElement = a, a.peerElement = undefined, String(a.peerElement) + a.content())", "null"),
                ("(a.put('peer', 'self'), a.peerElement === a)", "true"),
                ("(a.put('peer', null), 0)", "0"),
                (
                    "thrown(() => a.peerElement = 1)",
                    "TypeError:Failed to set the 'peerElement' property on 'Element': Failed to convert value to 'Element'.",
                ),
                (
                    "thrown(() => a.peerElement = new ReflTest())",
                    "TypeError:Failed to set the 'peerElement' property on 'Element': Failed to convert value to 'Element'.",
                ),
                (
                    "thrown(() => Object.getOwnPropertyDescriptor(Element.prototype, 'peerElement').set.call(a))",
                    "TypeError:Failed to set the 'peerElement' property on 'Element': 1 argument required, but only 0 present.",
                ),
                // Массив: атрибут `peers` (правило `content`), замороженный, тот же объект.
                ("(a.peersElements = [b, a], a.content())", "peers=;"),
                ("(x = a.peersElements, [Object.isFrozen(x), Array.isArray(x), x.length, x[0] === b, x[1] === a].join())", "true,true,2,true,true"),
                ("a.peersElements === x", "true"),
                ("(a.peersElements = [b, a], a.peersElements === x)", "true"),
                ("(a.peersElements = [a], y = a.peersElements, y !== x && y.length === 1 && y[0] === a)", "true"),
                ("(a.peersElements = null, String(a.peersElements) + a.content())", "null"),
                // Кэш снят чтением `null`: новый массив того же содержимого.
                ("(a.peersElements = [a], a.peersElements !== y)", "true"),
                ("(a.peersElements = null, a.put('peers', 'self x self'), a.peersElements.length)", "2"),
                (
                    "thrown(() => a.peersElements = 1)",
                    "TypeError:Failed to set the 'peersElements' property on 'Element': The provided value cannot be converted to a sequence.",
                ),
                (
                    "thrown(() => a.peersElements = [a, 1])",
                    "TypeError:Failed to set the 'peersElements' property on 'Element': Failed to convert value to 'Element'.",
                ),
                (
                    "(d => [d.get.name, d.set.name, d.get.length, d.set.length].join())(Object.getOwnPropertyDescriptor(Element.prototype, 'peersElements'))",
                    "get peersElements,set peersElements,0,1",
                ),
                // `ReflTest?` — не `Element?`: заглушка.
                ("(r = new ReflTest(), r.peerElement = r, String(r.peerElement))", "undefined"),
            ],
        );
    });
}

thread_local! {
    /// `OpsNoArgs.arm(fail)`: операции `[RaisesException]` бросают.
    static OPS_FAIL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Число вызовов статических операций `OpsNoArgs` (исход `count()`).
    static OPS_CALLS: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

fn ops_call() -> Fallible<()> {
    OPS_CALLS.with(|c| c.set(c.get() + 1));
    if OPS_FAIL.with(|f| f.get()) { Err(Error::Range("armed".into())) } else { Ok(()) }
}

fn ops_promise<'s>(cx: &mut Scope<'s, '_>, v: i32) -> untra_js::JsPromise<'s> {
    let p = untra_js::JsPromise::new(cx).expect("промис");
    let n = JsValue::number(cx, f64::from(v));
    p.resolve(cx, n).expect("исполнен");
    p
}

impl OpsNoArgsMethods<T> for Obj {
    fn make<'s>(cx: &mut Scope<'s, '_>) -> Gc<'s, Self> {
        let _ = ops_call();
        obj(cx, "OpsNoArgs")
    }
    fn make_or_throw<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        ops_call()?;
        Ok(obj(cx, "OpsNoArgs"))
    }
    fn count<'s>(_: &mut Scope<'s, '_>) -> i32 {
        OPS_CALLS.with(|c| c.get())
    }
    fn kinds<'s>(_: &mut Scope<'s, '_>) -> Vec<String> {
        ATTR_HITS.with(|c| c.set(c.get() + 1));
        vec!["a".into(), "b".into()]
    }
    fn attr_hits<'s>(_: &mut Scope<'s, '_>) -> i32 {
        ATTR_HITS.with(|c| c.get())
    }
    fn from_state<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        ops_call()?;
        Ok(obj(cx, "OpsNoArgs"))
    }
    fn poke<'s>(_: &mut Scope<'s, '_>) {
        let _ = ops_call();
    }
    fn poke_or_throw<'s>(_: &mut Scope<'s, '_>) -> Fallible<()> {
        ops_call()
    }
    fn later<'s>(_: &mut Scope<'s, '_>) -> Fallible<i32> {
        ops_call().map(|()| 7)
    }
    fn later_or_throw<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        ops_call()?;
        Ok(obj(cx, "OpsNoArgs"))
    }
    fn later_nothing<'s>(_: &mut Scope<'s, '_>) -> Fallible<()> {
        ops_call()
    }
    fn later_pending<'s>(cx: &mut Scope<'s, '_>) -> Fallible<untra_js::JsPromise<'s>> {
        ops_call()?;
        Ok(ops_promise(cx, 8))
    }
    fn arm<'s>(_: &mut Scope<'s, '_>, fail: bool) {
        OPS_FAIL.with(|f| f.set(fail));
    }
    fn self_<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> Gc<'s, Self> {
        this
    }
    fn self_or_throw<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        ops_call().map(|()| this)
    }
    fn hits<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        this.log.with(cx, |l| {
            l.push('x');
            l.len() as i32
        })
    }
    fn touch<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> Fallible<()> {
        ops_call()
    }
    fn self_later<'s>(this: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        Ok(this)
    }
    fn touch_later<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> Fallible<()> {
        ops_call()
    }
}

thread_local! {
    static ATTR_HITS: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

/// Статический атрибут: геттер без проверки получателя, `[SaveSameObject]` — одно значение на
/// объект, у которого вызван геттер (как `PerformanceObserver.supportedEntryTypes`), без него —
/// вызов реализации при каждом чтении; сеттера нет.
#[test]
fn static_attributes() {
    with_page(|s| {
        check(
            s,
            &[
                ("OpsNoArgs.kinds.join()", "a,b"),
                ("OpsNoArgs.kinds === OpsNoArgs.kinds && Object.isFrozen(OpsNoArgs.kinds)", "true"),
                ("OpsNoArgs.attrHits", "1"),
                ("(d = Object.getOwnPropertyDescriptor(OpsNoArgs, 'kinds'), [d.enumerable, d.configurable, typeof d.set, d.get.name].join())",
                 "true,true,undefined,get kinds"),
                ("(r = {}, d.get.call(r) === d.get.call(r) && d.get.call(r) !== OpsNoArgs.kinds)", "true"),
                ("OpsNoArgs.attrHits", "2"),
                ("'kinds' in OpsNoArgs.prototype", "false"),
            ],
        );
    });
}

/// Операции без аргументов (статические и обычные) с `[CallWith]`,
/// `[RaisesException]`, исходом-интерфейсом и промисом: клей без
/// неиспользованных переменных (`./x lint`, `-D warnings`), поведение — как у
/// операций с аргументами.
#[test]
fn ops_without_arguments() {
    with_page(|s| {
        check(
            s,
            &[
                ("OpsNoArgs.arm(false)", "undefined"),
                ("(o = OpsNoArgs.make(), Object.getPrototypeOf(o) === OpsNoArgs.prototype)", "true"),
                ("OpsNoArgs.makeOrThrow() instanceof OpsNoArgs", "true"),
                ("OpsNoArgs.fromState() instanceof OpsNoArgs", "true"),
                ("OpsNoArgs.poke()", "undefined"),
                ("OpsNoArgs.pokeOrThrow()", "undefined"),
                ("OpsNoArgs.count()", "5"),
                // Лишние аргументы не мешают; получатель статической не важен.
                ("OpsNoArgs.count.call(null, 1, 2)", "5"),
                ("[OpsNoArgs.make.length, OpsNoArgs.later.length, OpsNoArgs.arm.length].join()", "0,0,1"),
                ("OpsNoArgs.arm()", "TypeError:Failed to execute 'arm' on 'OpsNoArgs': 1 argument required, but only 0 present."),
                ("o.self() === o", "true"),
                ("o.selfOrThrow() === o", "true"),
                ("[o.hits(), o.hits()].join()", "1,2"),
                ("o.touch()", "undefined"),
                ("OpsNoArgs.prototype.self.call({})", "TypeError:Illegal invocation"),
                ("OpsNoArgs.arm(true)", "undefined"),
                ("OpsNoArgs.makeOrThrow()", "RangeError:Failed to execute 'makeOrThrow' on 'OpsNoArgs': armed"),
                ("OpsNoArgs.fromState()", "RangeError:Failed to execute 'fromState' on 'OpsNoArgs': armed"),
                ("OpsNoArgs.pokeOrThrow()", "RangeError:Failed to execute 'pokeOrThrow' on 'OpsNoArgs': armed"),
                ("OpsNoArgs.make() instanceof OpsNoArgs", "true"),
                ("o.selfOrThrow()", "RangeError:Failed to execute 'selfOrThrow' on 'OpsNoArgs': armed"),
                ("o.touch()", "RangeError:Failed to execute 'touch' on 'OpsNoArgs': armed"),
            ],
        );
        ev(s, "OpsNoArgs.arm(false); 0");
        assert_eq!(settle(s, "OpsNoArgs.later()"), "ok:7");
        assert_eq!(settle(s, "OpsNoArgs.laterOrThrow().then(x => x instanceof OpsNoArgs)"), "ok:true");
        assert_eq!(settle(s, "OpsNoArgs.laterNothing()"), "ok:undefined");
        assert_eq!(settle(s, "OpsNoArgs.laterPending()"), "ok:8");
        assert_eq!(settle(s, "o.selfLater().then(x => x === o)"), "ok:true");
        assert_eq!(settle(s, "o.touchLater()"), "ok:undefined");
        assert_eq!(ev(s, "OpsNoArgs.later() instanceof Promise"), "true");
        assert_eq!(
            settle(s, "OpsNoArgs.prototype.selfLater.call({})"),
            "TypeError:Failed to execute 'selfLater' on 'OpsNoArgs': Illegal invocation"
        );
        ev(s, "OpsNoArgs.arm(true); 0");
        // Ошибка реализации у промиса — отклонённый промис (без `[RaisesException]` — без префикса).
        assert_eq!(settle(s, "OpsNoArgs.later()"), "RangeError:armed");
        assert_eq!(
            settle(s, "OpsNoArgs.laterOrThrow()"),
            "RangeError:Failed to execute 'laterOrThrow' on 'OpsNoArgs': armed"
        );
        assert_eq!(settle(s, "OpsNoArgs.laterPending()"), "RangeError:armed");
        assert_eq!(
            settle(s, "o.touchLater()"),
            "RangeError:Failed to execute 'touchLater' on 'OpsNoArgs': armed"
        );
        ev(s, "OpsNoArgs.arm(false); 0");
    });
}

impl SameNameMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        Ok(obj(cx, "SameName"))
    }
    fn static_pick<'s>(_: &mut Scope<'s, '_>, a: i32) -> String {
        format!("s{a}")
    }
    fn pick<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> Fallible<String> {
        Ok("r".into())
    }
    fn pick_2<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, b: bool) -> String {
        format!("r{b}")
    }
    fn only<'s>(_: &mut Scope<'s, '_>) -> String {
        "only".into()
    }
    fn solo<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> String {
        "solo".into()
    }
}

fn parts_text<'s>(cx: &mut Scope<'s, '_>, parts: Vec<untra_js::AnyGc<'s>>) -> String {
    parts
        .into_iter()
        .map(|p| p.downcast::<Obj>().map_or_else(|| "?".to_string(), |g| gen_field(g, cx, 0)))
        .collect::<Vec<_>>()
        .join("+")
}

impl SeqIfaceMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        Ok(obj(cx, "SeqIface"))
    }
    fn take<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, init: SeqIfaceInit<'s>) -> String {
        format!("{}|{}|{}", parts_text(cx, init.parts), init.foreigners.len(), init.one.is_some())
    }
    fn take_parts<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, parts: Vec<untra_js::AnyGc<'s>>) -> String {
        parts_text(cx, parts)
    }
    /// Метка `!alien` — объект чужого типа Rust (ошибка реализации, `alien_element`).
    fn split<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, labels: String) -> Vec<untra_js::AnyGc<'s>> {
        labels
            .split(',')
            .map(|l| match l {
                "!alien" => Gc::new(cx, Alien { wrapper: WrapperSlot::new() }).into(),
                l => coll(cx, "GenPart", vec![l.to_string()], Vec::new()).into(),
            })
            .collect()
    }
    fn split_later<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, labels: String) -> Fallible<Vec<untra_js::AnyGc<'s>>> {
        Ok(Self::split(this, cx, labels))
    }
    fn maybe_split<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, labels: String) -> Option<Vec<untra_js::AnyGc<'s>>> {
        (!labels.is_empty()).then(|| Self::split(this, cx, labels))
    }
}

/// Исход `sequence<I>`/`FrozenArray<I>` (`I` — интерфейс среза): новый массив обёрток.
#[test]
fn interface_sequence_result() {
    with_page(|s| {
        ev(s, "globalThis.q = new SeqIface(); 0");
        check(
            s,
            &[
                ("(r => [Array.isArray(r), r.length, r.every(x => x instanceof GenPart), r.map(x => x.label).join('+')].join())(q.split('a,b'))", "true,2,true,a+b"),
                ("(r => r[0] === r[1])(q.split('a,a'))", "false"),
                ("(r => [Object.isFrozen(r), r.length, r[0].label].join())(q.maybeSplit('z'))", "true,1,z"),
                ("q.maybeSplit('')", "null"),
            ],
        );
        assert_eq!(settle(s, "q.splitLater('x,y,z').then(r => r.map(x => x.label + (x instanceof GenPart)).join())"), "ok:xtrue,ytrue,ztrue");
    });
}

/// Объект не того типа Rust в `Vec<AnyGc>` исхода — ошибка реализации: странице
/// нейтральный `Error` без имени типа (в отладочной сборке — через `debug_assert`).
#[derive(Trace)]
struct Alien {
    wrapper: WrapperSlot,
}

impl Wrappable for Alien {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "GenPart"
    }
}

#[test]
fn alien_element() {
    with_page(|s| {
        ev(s, "globalThis.q = new SeqIface(); 0");
        assert_eq!(out(s, "q.split('a,!alien')"), "Error:Internal error.");
        // Ошибка не ломает следующий вызов.
        check(s, &[("q.split('b')[0].label", "b")]);
    });
}

/// Последовательность объектов интерфейса среза (`AnyGc`, тип и интерфейс проверены)
/// и интерфейс вне среза в словаре (объект, проверенный по шаблону): значения, тексты
/// ошибок (Chrome 157: `new InputEvent('x', {targetRanges: [1]})` —
/// `Failed to read the 'targetRanges' property from 'InputEventInit': Failed to convert value to 'StaticRange'.`).
#[test]
fn dictionary_interface_members() {
    with_page(|s| {
        ev(s, "globalThis.q = new SeqIface(); globalThis.a = new GenPart('a'); globalThis.b = new GenPart('b'); globalThis.f = new ForeignThing(); 0");
        check(
            s,
            &[
                ("q.take()", "|0|false"),
                ("q.take({parts: [a, b, a], foreigners: [f, f], one: f})", "a+b+a|2|true"),
                ("q.take({one: null, foreigners: new Set([f])})", "|1|false"),
                ("q.takeParts([b])", "b"),
                ("q.take({parts: [a, 1]})", "TypeError:Failed to execute 'take' on 'SeqIface': Failed to read the 'parts' property from 'SeqIfaceInit': Failed to convert value to 'GenPart'."),
                ("q.take({parts: [q]})", "TypeError:Failed to execute 'take' on 'SeqIface': Failed to read the 'parts' property from 'SeqIfaceInit': Failed to convert value to 'GenPart'."),
                ("q.take({foreigners: [{}]})", "TypeError:Failed to execute 'take' on 'SeqIface': Failed to read the 'foreigners' property from 'SeqIfaceInit': Failed to convert value to 'ForeignThing'."),
                ("q.take({one: a})", "TypeError:Failed to execute 'take' on 'SeqIface': Failed to read the 'one' property from 'SeqIfaceInit': Failed to convert value to 'ForeignThing'."),
                ("q.take({parts: 1})", "TypeError:Failed to execute 'take' on 'SeqIface': Failed to read the 'parts' property from 'SeqIfaceInit': The provided value cannot be converted to a sequence."),
                ("q.takeParts([a, 2])", "TypeError:Failed to execute 'takeParts' on 'SeqIface': Failed to convert value to 'GenPart'."),
            ],
        );
    });
}

impl CtorOverMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, w: u32, h: u32, tag: String) -> Fallible<Gc<'s, Self>> {
        let o = obj(cx, "CtorOver");
        o.log.set(cx, format!("size {w}x{h} {tag:?}"));
        Ok(o)
    }
    fn constructor_2<'s>(cx: &mut Scope<'s, '_>, data: Vec<i32>, w: u32, h: Option<u32>) -> Fallible<Gc<'s, Self>> {
        if w == 0 {
            return Err(untra_js::Error::Range("zero width".into()));
        }
        let o = obj(cx, "CtorOver");
        o.log.set(cx, format!("data {data:?} {w} {h:?}"));
        Ok(o)
    }
    fn made<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.log.with(cx, |l| l.clone())
    }
}

/// Перегрузки конструктора (`overloads = ["constructor"]`): методы `constructor`,
/// `constructor_2` по порядку IDL; выбор — по числу аргументов и виду различающего.
#[test]
fn constructor_overloads() {
    with_page(|s| {
        let e = |msg: &str| format!("TypeError:Failed to construct 'CtorOver': {msg}");
        let (few, call) = (
            e("2 arguments required, but only 1 present."),
            e("Please use the 'new' operator, this DOM object constructor cannot be called as a function."),
        );
        check(
            s,
            &[
                ("new CtorOver(2, 3).made", "size 2x3 \"\""),
                ("new CtorOver(2, 3, 'x').made", "size 2x3 \"x\""),
                ("new CtorOver([1, 2], 3).made", "data [1, 2] 3 None"),
                ("new CtorOver([1], 3, 4).made", "data [1] 3 Some(4)"),
                ("new CtorOver('5', 6).made", "size 5x6 \"\""),
                ("CtorOver.length", "2"),
                ("new CtorOver([1], 0)", "RangeError:Failed to construct 'CtorOver': zero width"),
                ("new CtorOver(1)", few.as_str()),
                ("CtorOver(1, 2)", call.as_str()),
            ],
        );
    });
}

impl CtorDictMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, channels: u32, length: u32, rate: f32) -> Fallible<Gc<'s, Self>> {
        let o = obj(cx, "CtorDict");
        o.log.set(cx, format!("num {channels} {length} {rate}"));
        Ok(o)
    }
    fn constructor_2<'s>(cx: &mut Scope<'s, '_>, options: ConvBase) -> Fallible<Gc<'s, Self>> {
        let o = obj(cx, "CtorDict");
        o.log.set(cx, format!("dict {}", base_text(&options)));
        Ok(o)
    }
    fn made<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.log.with(cx, |l| l.clone())
    }
}

/// Конструктор со словарной и числовой перегрузками (`OfflineAudioContext`): число
/// обязательных аргументов — наименьшее по перегрузкам (1), по числу аргументов —
/// своя форма, ошибка словаря — из преобразования.
#[test]
fn constructor_dict_and_numeric() {
    with_page(|s| {
        let e = |msg: &str| format!("TypeError:Failed to construct 'CtorDict': {msg}");
        let (none, two) = (e("1 argument required, but only 0 present."), e("Overload resolution failed."));
        let bad = e("The provided value is not of type 'ConvBase'.");
        check(
            s,
            &[
                ("new CtorDict(2, 3, 4).made", "num 2 3 4"),
                ("new CtorDict({}).made.startsWith('dict')", "true"),
                ("new CtorDict(undefined).made.startsWith('dict')", "true"),
                ("new CtorDict(null).made.startsWith('dict')", "true"),
                ("CtorDict.length", "1"),
                ("new CtorDict()", none.as_str()),
                ("new CtorDict(2, 3)", two.as_str()),
                ("new CtorDict(5)", bad.as_str()),
            ],
        );
    });
}

fn hint_text(h: &ConvKindOrUnsignedLong) -> String {
    match h {
        ConvKindOrUnsignedLong::ConvKind(k) => format!("kind:{}", k.as_str()),
        ConvKindOrUnsignedLong::UnsignedLong(n) => format!("num:{n}"),
    }
}

impl UnionEnumMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, channels: u32, length: u32, rate: f32) -> Fallible<Gc<'s, Self>> {
        let o = obj(cx, "UnionEnum");
        o.log.set(cx, format!("num {channels} {length} {rate}"));
        Ok(o)
    }
    fn constructor_2<'s>(cx: &mut Scope<'s, '_>, options: UnionEnumInit) -> Fallible<Gc<'s, Self>> {
        let o = obj(cx, "UnionEnum");
        o.log.set(cx, format!("dict {}", hint_text(&options.render_size_hint)));
        Ok(o)
    }
    fn made<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.log.with(cx, |l| l.clone())
    }
    fn hint<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, v: ConvKindOrUnsignedLong) -> String {
        hint_text(&v)
    }
    fn hint_nullable<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, v: Option<ConvKindOrUnsignedLong>) -> String {
        v.as_ref().map_or("null".into(), hint_text)
    }
    fn pick<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, number: bool) -> ConvKindOrUnsignedLong {
        if number { ConvKindOrUnsignedLong::UnsignedLong(7) } else { ConvKindOrUnsignedLong::ConvKind(ConvKind::BetaGamma) }
    }
}

/// Перечисление как член объединения `(unsigned long or ConvKind)` (WebIDL §3.2.24,
/// `V8UnionAudioContextRenderSizeCategoryOrUnsignedLong` Blink): число — числовой
/// член, остальное — `ToString` и проверка значения перечисления (текст ошибки —
/// как у перечисления в аргументе); поле словаря, аргумент, `null`, исход, конструктор.
#[test]
fn union_with_enum_member() {
    with_page(|s| {
        let bad = |x: &str| {
            format!("TypeError:Failed to execute 'hint' on 'UnionEnum': The provided value '{x}' is not a valid enum value of type ConvKind.")
        };
        let field = |x: &str| {
            format!("TypeError:Failed to construct 'UnionEnum': Failed to read the 'renderSizeHint' property from 'UnionEnumInit': The provided value '{x}' is not a valid enum value of type ConvKind.")
        };
        let nbad = "TypeError:Failed to execute 'hintNullable' on 'UnionEnum': The provided value 'x' is not a valid enum value of type ConvKind.";
        let ctor_few = "TypeError:Failed to construct 'UnionEnum': 1 argument required, but only 0 present.";
        ev(s, "globalThis.u = new UnionEnum({}); globalThis.o = { toString() { return 'beta-gamma'; } }; globalThis.n = { valueOf() { return 5; }, toString() { return 'alpha'; } }; 0");
        check_all(
            s,
            &[
                ("new UnionEnum(2, 3, 4).made", "num 2 3 4"),
                ("new UnionEnum({}).made", "dict kind:alpha"),
                ("new UnionEnum(undefined).made", "dict kind:alpha"),
                ("new UnionEnum(null).made", "dict kind:alpha"),
                ("new UnionEnum({renderSizeHint: undefined}).made", "dict kind:alpha"),
                ("new UnionEnum({renderSizeHint: 128}).made", "dict num:128"),
                ("new UnionEnum({renderSizeHint: -1}).made", "dict num:4294967295"),
                ("new UnionEnum({renderSizeHint: 1.9}).made", "dict num:1"),
                ("new UnionEnum({renderSizeHint: 'beta-gamma'}).made", "dict kind:beta-gamma"),
                ("new UnionEnum({renderSizeHint: ''}).made", "dict kind:"),
                ("new UnionEnum({renderSizeHint: o}).made", "dict kind:beta-gamma"),
                ("new UnionEnum({renderSizeHint: 'x'})", field("x").as_str()),
                ("new UnionEnum({renderSizeHint: null})", field("null").as_str()),
                ("new UnionEnum({renderSizeHint: true})", field("true").as_str()),
                ("new UnionEnum({renderSizeHint: 'Alpha'})", field("Alpha").as_str()),
                ("new UnionEnum()", ctor_few),
                ("UnionEnum.length", "1"),
                ("u.hint(5)", "num:5"),
                ("u.hint('alpha')", "kind:alpha"),
                ("u.hint('')", "kind:"),
                ("u.hint(o)", "kind:beta-gamma"),
                ("u.hint(n)", "kind:alpha"),
                ("u.hint('x')", bad("x").as_str()),
                ("u.hint(undefined)", bad("undefined").as_str()),
                ("u.hint(null)", bad("null").as_str()),
                ("u.hint(true)", bad("true").as_str()),
                ("u.hint({})", bad("[object Object]").as_str()),
                ("u.hint()", "TypeError:Failed to execute 'hint' on 'UnionEnum': 1 argument required, but only 0 present."),
                ("u.hintNullable(null)", "null"),
                ("u.hintNullable(undefined)", "null"),
                ("u.hintNullable(3)", "num:3"),
                ("u.hintNullable('beta-gamma')", "kind:beta-gamma"),
                ("u.hintNullable('x')", nbad),
                ("u.pick(true)", "7"),
                ("u.pick(false)", "beta-gamma"),
            ],
        );
    });
}

/// Статическая и обычная операция с одним именем: `static x` и `x` в members — свои
/// методы и слоты (статическая — на объекте интерфейса, обычная — на прототипе),
/// перегрузки и `[CallWith]`; без `static x` — вид первого определения, другая — заглушка.
#[test]
fn static_and_regular_same_name() {
    with_page(|s| {
        ev(s, "globalThis.sn = new SameName(); 0");
        check(
            s,
            &[
                ("SameName.pick(5)", "s5"),
                ("SameName.pick('7', 1)", "s7"),
                ("sn.pick()", "r"),
                ("sn.pick(true)", "rtrue"),
                ("[SameName.pick.length, SameName.prototype.pick.length].join()", "1,0"),
                ("SameName.pick === SameName.prototype.pick", "false"),
                ("SameName.only()", "only"),
                ("sn.solo()", "solo"),
                ("SameName.solo(1)", "undefined"),
                ("SameName.solo()", "TypeError:Failed to execute 'solo' on 'SameName': 1 argument required, but only 0 present."),
                ("SameName.prototype.pick.call({})", "TypeError:Illegal invocation"),
                ("SameName.pick()", "TypeError:Failed to execute 'pick' on 'SameName': 1 argument required, but only 0 present."),
            ],
        );
    });
}

/// `any` как объект платформы интерфейса (`downcast_interface`, ADR 027): тип Rust
/// и интерфейс с наследованием IDL; обычный объект с прототипом интерфейса,
/// прокси, примитив, объект другого интерфейса того же типа Rust — нет;
/// неизвестное имя интерфейса — паника (странице — внутренняя ошибка).
#[test]
fn any_as_platform_object() {
    with_page(|s| {
        ev(s, "globalThis.o = new GenOver(); globalThis.p = new GenPart('p'); 0");
        check(
            s,
            &[
                ("o.isA(p, 'GenPart')", "true"),
                ("o.isA(o, 'GenOver')", "true"),
                // Тот же тип Rust (`Obj`), другой интерфейс.
                ("o.isA(o, 'GenPart')", "false"),
                ("o.isA(p, 'GenOver')", "false"),
                // Потомок — да, предок — нет.
                ("o.isA(new ReflChild(), 'ReflTest')", "true"),
                ("o.isA(new ReflTest(), 'ReflChild')", "false"),
                // Не объект платформы: прототип интерфейса, наследник, прокси, примитивы.
                ("o.isA(Object.setPrototypeOf({}, GenPart.prototype), 'GenPart')", "false"),
                ("o.isA(Object.create(p), 'GenPart')", "false"),
                ("o.isA(new Proxy(p, {}), 'GenPart')", "false"),
                ("o.isA(undefined, 'GenPart') || o.isA(null, 'GenPart') || o.isA('p', 'GenPart') || o.isA(1, 'GenPart')", "false"),
                // Без ловушек: проверка не исполняет код страницы.
                (
                    "(n => (o.isA(new Proxy(p, {getPrototypeOf() { n++ }, get() { n++ }, has() { n++ }}), 'GenPart'), n))(0)",
                    "0",
                ),
            ],
        );
        assert_eq!(out(s, "o.isA(p, 'NoSuchInterface')"), "Error:Internal error.");
    });
}

/// Причина отказа на неизвестное имя в [`any_as_platform_object`] — в stderr.
#[test]
fn unknown_interface_name_goes_to_stderr() {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "any_as_platform_object", "--nocapture"])
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(err.contains("untra internal error: downcast_interface: нет интерфейса IDL \"NoSuchInterface\""), "{err}");
}

/// `object` вне аргумента: элемент последовательности (аргумента и члена словаря,
/// вложенной), член словаря, значение записи, сеттер — `Failed to convert value to
/// 'object'.`; аргумент — `parameter N is not of type 'object'.` (Chrome 157:
/// `permissions.query(1)`, `port.postMessage(1, [1])`, `structuredClone(1, {transfer: [1]})`,
/// `PaymentMethodData.data = 1`).
#[test]
fn object_conversion_texts() {
    with_page(|s| {
        ev(s, "globalThis.g = new GenTest(); globalThis.o = {}; 0");
        let e = |msg: &str| format!("TypeError:Failed to execute 'objects' on 'GenTest': {msg}");
        let m = |member: &str| e(&format!("Failed to read the '{member}' property from 'GenObjects': Failed to convert value to 'object'."));
        check(
            s,
            &[
                ("g.objects([o, o], {one: o, many: [o], nested: [[o], [o, o]], byName: {a: o}})", "2 true 1 3 1"),
                ("g.objects([])", "0 false 0 0 0"),
                ("g.objects([o, 1])", &e("Failed to convert value to 'object'.")),
                ("g.objects([null])", &e("Failed to convert value to 'object'.")),
                ("g.objects(1)", &e("The provided value cannot be converted to a sequence.")),
                ("g.objects([], {one: 1})", &m("one")),
                ("g.objects([], {many: [o, 'x']})", &m("many")),
                ("g.objects([], {nested: [[o], [2]]})", &m("nested")),
                ("g.objects([], {byName: {a: o, b: 3}})", &m("byName")),
                ("(g.obj = o, g.obj === o)", "true"),
                ("(() => { 'use strict'; g.obj = 1 })()", "TypeError:Failed to set the 'obj' property on 'GenTest': Failed to convert value to 'object'."),
            ],
        );
    });
}

/// Две страницы в одном изоляте: главная (`s`) и вложенная (`inner` — её глобальный
/// объект в главной), как кадр (ADR 036): тот же шаблон глобального объекта.
fn with_frame(f: impl FnOnce(&mut PinScope<'_, '_>, v8::Local<'_, v8::Context>)) {
    with_frames(true, f);
}

/// То же; `same_origin == false` — у вложенной страницы свой маркер безопасности
/// (кадр другого происхождения: `page` не передаёт ему маркер родителя).
fn with_frames(same_origin: bool, f: impl FnOnce(&mut PinScope<'_, '_>, v8::Local<'_, v8::Context>)) {
    untra_js::init(untra_js::InitOptions::default());
    let mut rt = untra_js::Runtime::new();
    rt.scope(|rs| {
        let hs = js_glue::runtime_pin(rs);
        let gt = crate::glue::install::<T>(hs, crate::shape::Platform::host(), crate::GlobalKind::Window).expect("установка");
        let ctx = js_glue::new_context(hs, Some(gt));
        let inner = js_glue::new_context(hs, Some(gt));
        for c in [inner, ctx] {
            let s = &mut v8::ContextScope::new(hs, c);
            let global = c.global(s);
            crate::glue::expose(s, global, crate::shape::ContextInfo { secure: true });
            let win = obj(js_glue::cx(s), "Window");
            win.origin.set(js_glue::cx(s), if c == inner && !same_origin { "b" } else { "a" });
            js_glue::bind_global(s, c, win);
        }
        let s = &mut v8::ContextScope::new(hs, ctx);
        // Одно происхождение (как кадр того же сайта, ADR 036): общий маркер безопасности.
        if same_origin {
            let token = ctx.get_security_token(s);
            inner.set_security_token(token);
        }
        let ig = inner.global(s);
        let k = v8::String::new(s, "inner").unwrap();
        ctx.global(s).set(s, k.into(), ig.into()).unwrap();
        f(s, inner);
    });
}

/// Исход нестатического члена — в realm получателя, а не в текущем (ADR 039; Blink
/// `V8SetReturnValue(info, value, receiver)`, `ScriptState::ForRelevantRealm`). Текущий
/// realm колбэка — realm функции, поэтому функции главной страницы вызываются на
/// объектах `inner` (`.call`) и наоборот. Проверены: новая обёртка, массив, промис и его
/// значение, итератор и его результаты, пустой экземпляр заглушки; готовая обёртка
/// realm не меняет; статический член — текущий realm.
#[test]
fn result_in_receiver_realm() {
    with_frame(|s, inner| {
        {
            let s = &mut v8::ContextScope::new(s, inner);
            ev(s, "globalThis.q = new SeqIface(); globalThis.pi = new PairIter(['a']); globalThis.h = new ObjHolder(); globalThis.av = new AsyncValueIter(['v']); 0");
        }
        ev(
            s,
            "globalThis.mq = new SeqIface(); globalThis.I = inner; \
             globalThis.own = (C, m) => Object.getOwnPropertyDescriptor(C.prototype, m); 0",
        );
        check(
            s,
            &[
                // Новые обёртки и массив — realm получателя, не текущий.
                ("(r => [r instanceof I.Array, r instanceof Array, r[0] instanceof I.GenPart, r[0] instanceof GenPart].join())(SeqIface.prototype.split.call(I.q, 'a'))", "true,false,true,false"),
                ("(r => r instanceof I.Array && Object.isFrozen(r) && r[0] instanceof I.GenPart)(SeqIface.prototype.maybeSplit.call(I.q, 'z'))", "true"),
                // Обратный случай: функция из inner, получатель главной страницы.
                ("(r => [r instanceof Array, r[0] instanceof GenPart].join())(I.SeqIface.prototype.split.call(mq, 'a'))", "true,true"),
                // Готовая обёртка realm не меняет.
                ("(g => { const p = new GenPart('m'); g.held = p; return own(GenOver, 'held').get.call(g) === p && p instanceof GenPart; })(new I.GenOver())", "true"),
                // Итератор, результат `next` и пара — realm цели.
                ("(it => [Object.getPrototypeOf(it) === Object.getPrototypeOf(I.pi.keys()), it.next() instanceof I.Object].join())(PairIter.prototype.entries.call(I.pi))", "true,true"),
                ("(it => (r => [r instanceof I.Object, r.value instanceof I.Array].join())(Object.getPrototypeOf(new PairIter([]).entries()).next.call(it)))(I.pi.entries())", "true,true"),
                // Пустой экземпляр заглушки и промис заглушки — realm получателя.
                ("(t => [t instanceof I.ObjTarget, t instanceof ObjTarget].join())(own(ObjHolder, 'target').get.call(I.h))", "true,false"),
                ("own(ObjHolder, 'later').get.call(I.h) instanceof I.Promise", "true"),
                // Статический атрибут-заглушка — текущий realm (получатель не важен).
                ("Object.getOwnPropertyDescriptor(ObjHolder, 'shared').get.call(I.ObjHolder) instanceof ObjTarget", "true"),
                // Асинхронный итератор и промис `next` — realm получателя.
                ("(it => [Object.getPrototypeOf(it) === Object.getPrototypeOf(I.av.values()), Object.getPrototypeOf(new AsyncValueIter([]).values()).next.call(it) instanceof I.Promise].join())(AsyncValueIter.prototype.values.call(I.av))", "true,true"),
            ],
        );
        assert_eq!(
            settle(s, "(p => p.then(r => [p instanceof I.Promise, r instanceof I.Array, r[0] instanceof I.GenPart].join()))(SeqIface.prototype.splitLater.call(I.q, 'x'))"),
            "ok:true,true,true"
        );
    });
}

/// Окно страницы (`Obj` за глобальным объектом текущего контекста).
fn window<'s>(s: &mut PinScope<'s, '_>) -> Gc<'s, Obj> {
    let g = s.get_current_context().global(s);
    js_glue::unwrap_any(s, g).and_then(|a| a.downcast::<Obj>()).expect("окно")
}

/// Именованные свойства окна — объект именованных свойств (WebIDL §3.7.4,
/// `WindowProperties` — прототип `Window.prototype`, перехватчик на шаблоне
/// прототипа, как в Blink): имя видно через цепочку прототипов глобального, не
/// перечисляется, свойства глобального и его прототипов затеняют его; дескриптор
/// `writable: true` (присваивание создаёт свойство глобального). Индексы окна
/// (`window[0]`) — `0..length` на самом глобальном.
#[test]
fn window_named_and_indexed() {
    with_page(|s| {
        let w = window(s);
        let cx = js_glue::cx(s);
        w.names.set(cx, ["foo", "wrep", "Object", "7", "shadow"].map(String::from).to_vec());
        w.items.set(cx, vec!["a".into(), "b".into()]);
        ev(s, "globalThis.WP = Object.getPrototypeOf(Window.prototype); globalThis.G = globalThis; 0");
        check(
            s,
            &[
                ("foo === G && G.foo === G && G['foo'] === G", "true"),
                ("'foo' in G", "true"),
                ("[Object.hasOwn(G, 'foo'), Object.hasOwn(Window.prototype, 'foo'), Object.hasOwn(WP, 'foo')].join()", "false,false,true"),
                ("(d => [d.writable, d.enumerable, d.configurable, d.value === G].join())(Object.getOwnPropertyDescriptor(WP, 'foo'))", "true,false,true,true"),
                ("Object.keys(G).includes('foo')", "false"),
                ("(() => { for (const k in G) if (k === 'foo') return 'seen'; return 'none'; })()", "none"),
                ("typeof missing", "undefined"),
                ("G.missing", "undefined"),
                ("'missing' in G", "false"),
                // Свойства глобального и его прототипов затеняют имена (NON_MASKING).
                ("[typeof Object, Object === G, wrep === G].join()", "function,false,false"),
                // Ключ-индекс за `length` — имя объекта именованных свойств.
                ("G[7] === G && G['7'] === G", "true"),
                // Присваивание глобальному — его собственное свойство.
                ("(shadow = 5, [shadow, Object.hasOwn(G, 'shadow')].join())", "5,true"),
                ("(G.foo = 1, [foo, Object.hasOwn(G, 'foo'), WP.foo === G].join())", "1,true,true"),
                // Как Blink `WindowProperties`: перечислителя нет, запись, определение и
                // удаление на самом объекте — отказ.
                ("Object.getOwnPropertyNames(WP).length", "0"),
                ("(WP.zz = 1, WP.wrep = 1, [Object.hasOwn(WP, 'zz'), WP.wrep === G].join())", "false,true"),
                ("(() => { 'use strict'; WP.zz = 1; })()", "TypeError:Named property setter is not supported."),
                ("[delete WP.wrep, delete WP.zz, WP.wrep === G].join()", "false,false,true"),
                ("(() => { 'use strict'; delete WP.wrep; })()", "TypeError:Named property deleter is not supported."),
                // Индексы окна: `0..length`, данные только для чтения, перечислимые.
                ("length", "2"),
                ("G[0] === G && G[1] === G && G['1'] === G", "true"),
                ("G[2] === undefined", "true"),
                ("[0 in G, 1 in G].join()", "true,true"),
                ("(d => [d.writable, d.enumerable, d.configurable, d.value === G].join())(Object.getOwnPropertyDescriptor(G, 0))", "false,true,true,true"),
                ("Object.keys(G).slice(0, 2).join()", "0,1"),
                ("(G[0] = 1, G[0] === G)", "true"),
                ("(() => { 'use strict'; G[1] = 1; })()", "TypeError:Failed to set an indexed property [1] on 'Window': Indexed property setter is not supported."),
            ],
        );
        // Без кадров и имён — ничего.
        let w = window(s);
        let cx = js_glue::cx(s);
        w.names.set(cx, Vec::new());
        w.items.set(cx, Vec::new());
        check(s, &[("[typeof G[7], 'foo' in WP, G[0], 0 in G, G.length].join()", "undefined,false,,false,0")]);
    });
}

/// Кадр окна (`frames[0]`, `window[0]`) — окно вложенной страницы, именованное
/// свойство — значение реализации (здесь то же окно).
#[test]
fn window_frames() {
    with_frame(|s, inner| {
        let iw = {
            let s = &mut v8::ContextScope::new(s, inner);
            window(s)
        };
        let w = window(s);
        let cx = js_glue::cx(s);
        w.child.set(cx, Some(iw));
        w.items.set(cx, vec!["frame".into()]);
        w.names.set(cx, vec!["kid".into()]);
        check(s, &[("[globalThis[0] === inner, kid === inner, globalThis[0] !== globalThis].join()", "true,true,true")]);
    });
}

/// `[CheckSecurity=ReturnValue]` (Blink `BindingSecurity::ShouldAllowAccessTo`): объект
/// исхода до обёртки проверяет хук `DomTypes::allow_access` по окну самого объекта
/// (`home`) против окна вызывающего: другое происхождение и отсоединённый объект —
/// `null`, и обёртка при отказе не создаётся. Цель — объект `inner`, созданный в Rust без
/// обёртки: новая обёртка создаётся в realm получателя (главной страницы), так что
/// проверка по контексту создания обёртки его бы пропустила. Атрибут без проверки
/// отдаёт объект как есть.
#[test]
fn check_security_return_value() {
    for same in [true, false] {
        with_frames(same, |s, inner| {
            let iw = {
                let s = &mut v8::ContextScope::new(s, inner);
                window(s)
            };
            ev(s, "globalThis.st = new SecTest(); globalThis.mine = new GenPart('m'); 0");
            let st = {
                let g = s.get_current_context().global(s);
                let k = v8::String::new(s, "st").unwrap();
                let o = g.get(s, k.into()).unwrap().to_object(s).unwrap();
                js_glue::unwrap_any(s, o).and_then(|a| a.downcast::<Obj>()).expect("SecTest")
            };
            let cx = js_glue::cx(s);
            let part = obj(cx, "GenPart");
            part.home.set(cx, Some(iw));
            st.child.set(cx, Some(part));
            let shown = if same { "[object GenPart],[object GenPart]" } else { "null,null" };
            check(s, &[("[st.secured, st.securedOp()].map(String).join()", shown)]);
            // Отказ — до обёртки: её у объекта всё ещё нет.
            let (_, created) = js_glue::try_to_js_created(s, part).unwrap();
            assert_eq!(created, !same);
            let shown = if same { "true,true,true" } else { "true,false,false" };
            check(
                s,
                &[
                    // Готовая обёртка в realm вызывающего доступа не даёт.
                    ("(p => [p instanceof GenPart, st.secured === p, st.securedOp() === p].join())(st.target)", shown),
                    ("(st.target = mine, [st.secured === mine, st.securedOp() === mine].join())", "true,true"),
                    ("(st.target = null, [st.secured, st.securedOp()].join())", ","),
                ],
            );
            // Отсоединённый объект (окна нет) — `null` и тому же происхождению.
            let cx = js_glue::cx(s);
            part.home.set(cx, None);
            st.child.set(cx, Some(part));
            check(s, &[("[st.secured, st.securedOp(), st.target === null].join()", ",,false")]);
        });
    }
}

/// Строка исхода длиннее `v8::String::kMaxLength` (2^29 − 24 на 64 бит) — `RangeError:
/// Invalid string length`, как у V8, а не паника.
#[test]
fn string_result_over_max_length() {
    with_page(|s| {
        let long = "a".repeat((1 << 29) - 23);
        let Err(e) = crate::conv::str_to_js(s, &long) else { panic!("строка длиннее предела V8") };
        assert!(matches!(&e, untra_js::Error::Range(m) if m == "Invalid string length"), "{e:?}");
        assert!(crate::conv::str_to_js(s, "ok").is_ok());
    });
}

impl UndefUnionMethods<T> for Obj {
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        Ok(obj(cx, "UndefUnion"))
    }
    /// Пустая метка — ничего не найдено.
    fn find<'s>(_: Gc<'s, Self>, cx: &mut Scope<'s, '_>, label: String) -> GenPartOrUndefined<'s, T> {
        if label.is_empty() {
            return GenPartOrUndefined::Undefined(());
        }
        GenPartOrUndefined::GenPart(coll(cx, "GenPart", vec![label], Vec::new()))
    }
    fn find_or_throw<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        label: String,
    ) -> Fallible<GenPartOrUndefined<'s, T>> {
        if label == "bad" {
            return Err(Error::Type("bad label".into()));
        }
        Ok(Self::find(this, cx, label))
    }
    fn limits<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>, r: Vec<(String, UndefinedOrUnsignedLongLong)>) -> String {
        let text = |v: &UndefinedOrUnsignedLongLong| match v {
            UndefinedOrUnsignedLongLong::Undefined(()) => "undefined".to_string(),
            UndefinedOrUnsignedLongLong::UnsignedLongLong(n) => n.to_string(),
        };
        r.iter().map(|(k, v)| format!("{k}={}", text(v))).collect::<Vec<_>>().join(",")
    }
    fn thing_later<'s>(_: Gc<'s, Self>, _: &mut Scope<'s, '_>) -> Fallible<untra_js::JsPromise<'s>> {
        Err(Error::Type("no thing".into()))
    }
}

/// `undefined` как член объединения в исходе (`V8UnionCSSStyleValueOrUndefined` Blink):
/// `undefined`, а не `null`, или обёртка объекта; ошибка метода — исключение.
#[test]
fn union_with_undefined_member() {
    with_page(|s| {
        ev(s, "globalThis.u = new UndefUnion(); 0");
        check_all(
            s,
            &[
                ("u.find('') === undefined", "true"),
                ("(p => [p instanceof GenPart, p.label].join())(u.find('a'))", "true,a"),
                ("u.findOrThrow('') === undefined", "true"),
                ("(p => [p instanceof GenPart, p.label].join())(u.findOrThrow('b'))", "true,b"),
                ("u.findOrThrow('bad')", "TypeError:Failed to execute 'findOrThrow' on 'UndefUnion': bad label"),
                ("u.limits({a: undefined, b: 7, c: '8', d: null})", "a=undefined,b=7,c=8,d=0"),
                (
                    "u.limits({a: -1})",
                    "TypeError:Failed to execute 'limits' on 'UndefUnion': Value is outside the 'unsigned long long' value range.",
                ),
            ],
        );
        // Без `[RaisesException]` имя метода клей не дописывает, как у `requestDevice`.
        assert_eq!(settle(s, "u.thingLater()"), "TypeError:no thing");
    });
}
