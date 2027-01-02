//! Нативные функции и промисы для уровня 3: функция с телом Rust, видимая
//! странице ([`JsFunction::native`], как `ScriptFunction` Blink), и реакции на
//! любой промис ([`ScriptPromise::then`], как `ScriptPromise::Then` Blink) —
//! без JS-прослоек и без `Promise.prototype.then` страницы.

use crate::callback::{conjure, guard};
use crate::event_loop::InJs;
use crate::{Fallible, JsFunction, JsObject, JsPromise, JsValue, Scope};
use v8::{FunctionCallbackArguments, Local, MapFnTo, PinScope, ReturnValue, Value};

/// Аргументы вызова нативной функции ([`NativeFn`]): получатель, аргументы и
/// данные функции (значение, заданное при создании; странице не видно).
pub struct Args<'s>(pub(crate) FunctionCallbackArguments<'s>);

impl<'s> Args<'s> {
    /// Получатель (`this`).
    pub fn this(&self) -> JsValue<'s> {
        JsValue(self.0.this().into())
    }

    /// Число переданных аргументов.
    pub fn len(&self) -> usize {
        usize::try_from(self.0.length()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Аргумент `i`; за концом — `undefined`.
    pub fn get(&self, i: usize) -> JsValue<'s> {
        let i = i32::try_from(i).unwrap_or(i32::MAX);
        JsValue(self.0.get(i))
    }

    /// Данные функции ([`JsFunction::native_with_data`], реакции
    /// [`ScriptPromise::then`]); без данных — `undefined`.
    pub fn data(&self) -> JsValue<'s> {
        JsValue(self.0.data())
    }
}

/// Тело нативной функции уровня 3: функция или замыкание без захвата (тип без
/// данных — `const`-проверка при создании), получает область и [`Args`] и
/// возвращает значение или ошибку. Исполняется по правилам `guard` клея:
/// вложенная область, стек корней усекается на выходе, `Err` — исключение,
/// паника — `Error` с нейтральным текстом (подробности — в stderr).
pub trait NativeFn:
    Copy + 'static + for<'s, 'i> Fn(&mut Scope<'s, 'i>, &Args<'s>) -> Fallible<JsValue<'s>>
{
}

impl<F> NativeFn for F where
    F: Copy + 'static + for<'s, 'i> Fn(&mut Scope<'s, 'i>, &Args<'s>) -> Fallible<JsValue<'s>>
{
}

/// Сырой колбэк V8 для тела `F`. Достижим только через [`function`] и
/// таблицу снимка, которым значение `F` передали.
pub(crate) fn native_trampoline<'s, F: NativeFn>(
    scope: &mut PinScope<'s, '_>,
    args: FunctionCallbackArguments<'s>,
    mut rv: ReturnValue<'s, Value>,
) {
    // SAFETY: `native_trampoline::<F>` создаётся только в `function` и в
    // `ExternalRefs::native`, получивших значение `F`.
    let f: F = unsafe { conjure() };
    guard(scope, args, &mut rv, move |s, a| {
        let r = f(Scope::from_pin(s), &Args(a))?;
        Ok(Some(r.0))
    });
}

/// Новая функция с телом `f` в текущем контексте (как `ScriptFunction` Blink:
/// `ConstructorBehavior::kThrow` — без `prototype`, `new` — `TypeError`); имя —
/// `SetName` (пустое — без имени). `None` — исполнение прервано.
fn function<'s, F: NativeFn>(
    cx: &mut Scope<'s, '_>,
    f: F,
    name: &str,
    length: u32,
    data: Option<JsValue<'s>>,
) -> Option<JsFunction<'s>> {
    let _ = f;
    let s = cx.pin();
    let cb = crate::snapshot::native_ptr::<F>(s, native_trampoline::<F>.map_fn_to());
    let mut b = v8::Function::builder_raw(cb)
        .length(i32::try_from(length).unwrap_or(i32::MAX))
        .constructor_behavior(v8::ConstructorBehavior::Throw);
    if let Some(d) = data {
        b = b.data(d.0);
    }
    let func = b.build(s)?;
    if !name.is_empty() {
        func.set_name(v8::String::new(s, name)?);
    }
    Some(JsFunction(func))
}

impl<'s> JsFunction<'s> {
    /// Новая встроенная функция текущего контекста с телом `f` (ECMAScript
    /// `CreateBuiltinFunction` + `SetFunctionName`/`SetFunctionLength`, как
    /// `ScriptFunction` Blink): `name`, `length`, без `prototype`, `new` —
    /// `TypeError`, `toString` — `function name() { [native code] }` (форма V8
    /// для функций API). `None` — исполнение прервано.
    pub fn native<F: NativeFn>(cx: &mut Scope<'s, '_>, f: F, name: &str, length: u32) -> Option<Self> {
        function(cx, f, name, length, None)
    }

    /// То же с данными `data` ([`Args::data`]): значение кучи V8, живёт, пока
    /// жива функция; странице не видно.
    pub fn native_with_data<F: NativeFn>(
        cx: &mut Scope<'s, '_>,
        f: F,
        name: &str,
        length: u32,
        data: JsValue<'s>,
    ) -> Option<Self> {
        function(cx, f, name, length, Some(data))
    }

    /// Одна функция на realm (как `GetCachedSizeFunction` Blink): ищется на
    /// глобальном прокси текущего контекста под закрытым символом V8 с именем
    /// `key` (странице не виден; пространство ключей — своё, `untra.fn:`);
    /// нет — создаётся [`JsFunction::native`] и запоминается. Один `key` — одно
    /// тело. `None` — исполнение прервано. Прокси контекста отсоединён или у
    /// другого контекста (`glue::detach_global`) — новая функция без кэша.
    pub fn realm_cached<F: NativeFn>(
        cx: &mut Scope<'s, '_>,
        key: &'static str,
        f: F,
        name: &str,
        length: u32,
    ) -> Option<Self> {
        let s = cx.pin();
        let ctx = s.get_current_context();
        if !crate::context::owns_global(s, ctx) {
            // Прокси отсоединён или у другого realm: кэш за ним — не этого realm.
            return function(cx, f, name, length, None);
        }
        let global = ctx.global(s);
        let k = v8::String::new(s, &format!("untra.fn:{key}"))?;
        let k = v8::Private::for_api(s, Some(k));
        if let Some(v) = global.get_private(s, k)
            && let Ok(func) = Local::<v8::Function>::try_from(v)
        {
            return Some(JsFunction(func));
        }
        let func = function(cx, f, name, length, None)?;
        let s = cx.pin();
        global.set_private(s, k, func.0.into())?;
        Some(func)
    }
}

/// Промис JS — любой, в том числе страницы (`v8::Promise`; как `ScriptPromise`
/// Blink): реакции Rust ([`ScriptPromise::then`]), пометка «обработан». Между
/// задачами — как значение в [`crate::TracedRef`]. Исполнить чужой промис через
/// него нельзя (это только [`JsPromise`]).
#[derive(Clone, Copy)]
pub struct ScriptPromise<'s>(pub(crate) Local<'s, v8::Promise>);

impl<'s> JsValue<'s> {
    /// Промис, если значение — промис (`IsPromise`: прокси над промисом — нет).
    /// Код страницы не исполняется.
    pub fn as_promise(self) -> Option<ScriptPromise<'s>> {
        self.0.try_into().ok().map(ScriptPromise)
    }
}

impl<'s> JsPromise<'s> {
    /// Промис этого резолвера.
    pub fn promise(self, cx: &mut Scope<'s, '_>) -> ScriptPromise<'s> {
        ScriptPromise(self.0.get_promise(cx.pin()))
    }
}

/// Тело «пропустить значение» для реакции без обработчика исполнения
/// (ECMAScript `PerformPromiseThen` с `onFulfilled = undefined`).
pub(crate) fn pass_through<'s>(_: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    Ok(a.get(0))
}

impl<'s> ScriptPromise<'s> {
    /// Промис значения `v` (WebIDL «a promise resolved with», как
    /// `ScriptPromise::FromV8Value` Blink): промис — он сам, иначе новый промис
    /// текущего контекста, исполненный `v` (у объекта с `then` геттер `then` —
    /// код страницы, его исключение отклоняет промис). `None` — исполнение
    /// прервано.
    pub fn resolved(cx: &mut Scope<'s, '_>, v: JsValue<'s>) -> Option<Self> {
        if let Some(p) = v.as_promise() {
            return Some(p);
        }
        let _js = InJs::enter();
        let s = cx.pin();
        v8::tc_scope!(let tc, s);
        let r = v8::PromiseResolver::new(tc)?;
        r.resolve(tc, v.0)?;
        Some(ScriptPromise(r.get_promise(tc)))
    }

    /// Новый промис текущего контекста, отклонённый причиной `reason` (WebIDL
    /// «a promise rejected with»). `None` — исполнение прервано.
    pub fn rejected(cx: &mut Scope<'s, '_>, reason: JsValue<'s>) -> Option<Self> {
        let s = cx.pin();
        let r = v8::PromiseResolver::new(s)?;
        r.reject(s, reason.0)?;
        Some(ScriptPromise(r.get_promise(s)))
    }

    /// Сам промис как объект.
    pub fn object(self) -> JsObject<'s> {
        JsObject(self.0.into())
    }

    /// \[\[PromiseIsHandled\]\] := true (WebIDL «mark as handled»): отклонение без
    /// обработчиков не сообщается.
    pub fn mark_handled(self) {
        self.0.mark_as_handled();
    }

    /// Реакции Rust на исход (WebIDL «react to», как `ScriptPromise::Then`
    /// Blink): `on_fulfilled`/`on_rejected` — нативные функции текущего
    /// контекста, значение исхода — [`Args::get`]`(0)`, `data` — [`Args::data`]
    /// (держится функцией реакции, странице не видно). Регистрация —
    /// `v8::Promise::Then`: встроенный `%Promise.prototype.then%`, подмена
    /// `Promise.prototype.then` страницей не действует; `SpeciesConstructor`
    /// (геттер `constructor` промиса) — как в Chrome. Итог — производный промис:
    /// значение реакции или отклонение её ошибкой. Исключение регистрации —
    /// `Err` (`undefined`, если исполнение прервано). Контрольной точки нет:
    /// реакции — микрозадачи, исполняются в ближайшей точке цикла.
    pub fn then<F: NativeFn, R: NativeFn>(
        self,
        cx: &mut Scope<'s, '_>,
        on_fulfilled: F,
        on_rejected: R,
        data: JsValue<'s>,
    ) -> Result<ScriptPromise<'s>, JsValue<'s>> {
        let f = function(cx, on_fulfilled, "", 1, Some(data));
        let r = function(cx, on_rejected, "", 1, Some(data));
        let (Some(f), Some(r)) = (f, r) else {
            return Err(JsValue::undefined(cx));
        };
        let _js = InJs::enter();
        let s = cx.pin();
        v8::tc_scope!(let tc, s);
        match self.0.then2(tc, f.0, r.0) {
            Some(p) => Ok(ScriptPromise(p)),
            None => Err(JsValue(tc.exception().unwrap_or_else(|| v8::undefined(tc).into()))),
        }
    }

    /// Только реакция на исполнение (WebIDL «upon fulfillment»): отклонение
    /// переходит в производный промис. Как [`ScriptPromise::then`].
    pub fn upon_fulfillment<F: NativeFn>(
        self,
        cx: &mut Scope<'s, '_>,
        on_fulfilled: F,
        data: JsValue<'s>,
    ) -> Result<ScriptPromise<'s>, JsValue<'s>> {
        let Some(f) = function(cx, on_fulfilled, "", 1, Some(data)) else {
            return Err(JsValue::undefined(cx));
        };
        let _js = InJs::enter();
        let s = cx.pin();
        v8::tc_scope!(let tc, s);
        match self.0.then(tc, f.0) {
            Some(p) => Ok(ScriptPromise(p)),
            None => Err(JsValue(tc.exception().unwrap_or_else(|| v8::undefined(tc).into()))),
        }
    }

    /// Только реакция на отклонение (WebIDL «upon rejection»): значение
    /// исполнения переходит в производный промис (без `Promise.prototype.catch`,
    /// который ищет `then` у промиса). Как [`ScriptPromise::then`].
    pub fn upon_rejection<R: NativeFn>(
        self,
        cx: &mut Scope<'s, '_>,
        on_rejected: R,
        data: JsValue<'s>,
    ) -> Result<ScriptPromise<'s>, JsValue<'s>> {
        self.then(cx, pass_through, on_rejected, data)
    }
}

impl<'s> From<ScriptPromise<'s>> for JsValue<'s> {
    fn from(p: ScriptPromise<'s>) -> Self {
        JsValue(p.0.into())
    }
}

impl PartialEq for ScriptPromise<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
