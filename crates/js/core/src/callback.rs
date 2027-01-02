//! Граница колбэков V8: паника не уходит в C++, ошибки становятся исключениями.

use crate::roots;
use std::panic::{AssertUnwindSafe, catch_unwind};
use v8::{
    FunctionCallbackArguments, Local, Name, PinScope, PropertyCallbackArguments, ReturnValue, Value,
};

/// Ошибка, бросаемая в JS.
#[derive(Debug)]
pub enum Error {
    Type(String),
    Range(String),
    Error(String),
    /// Исключение `DOMException` (WebIDL §3.14.3; объект — построитель клея,
    /// `glue::set_exception_hook`, без него — `Error` с полем `name`).
    Dom {
        name: &'static str,
        message: String,
    },
    /// Значение JS, бросаемое как есть ([`Error::value`]: `throwIfAborted`).
    Value(ThrownValue),
    /// Исключение уже брошено в V8.
    Thrown,
}

pub type Fallible<T> = Result<T, Error>;

/// Значение JS в ошибке: хендл вне области (`GlobalRef`: не `Send`, корень
/// своего `Runtime`, чтение после его смерти — паника).
pub struct ThrownValue(crate::glue::GlobalRef<v8::Value>);

impl std::fmt::Debug for ThrownValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ThrownValue")
    }
}

/// Сообщение внутренней ошибки для страницы: без имени движка и подробностей.
pub(crate) const INTERNAL_MESSAGE: &str = "Internal error.";

/// Подробности внутренней ошибки — в stderr процесса. Не паникует (в отличие от
/// `eprintln!`): зовётся на границе с C++ вне `catch_unwind`.
pub(crate) fn log_internal(details: std::fmt::Arguments<'_>) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "untra internal error: {details}");
}

impl Error {
    /// Внутренняя ошибка движка: странице — `Error` с нейтральным текстом, `details`
    /// и место вызова — в stderr.
    #[cold]
    #[track_caller]
    pub fn internal(details: &str) -> Error {
        log_internal(format_args!("{details} ({})", std::panic::Location::caller()));
        Error::Error(INTERNAL_MESSAGE.into())
    }

    /// Ошибка, которая бросает значение `v` как есть (WebIDL «throw `v`»).
    pub fn value<'s>(cx: &mut crate::Scope<'s, '_>, v: crate::JsValue<'s>) -> Error {
        let s = cx.pin();
        Error::Value(ThrownValue(crate::glue::GlobalRef::new(s, v.0)))
    }

    /// Ошибка `WebAssembly.CompileError` текущего контекста с сообщением `message` (Blink
    /// `V8ThrowException::CreateWasmCompileError`): объект строит V8, как у Blink.
    pub fn wasm_compile(cx: &mut crate::Scope<'_, '_>, message: &str) -> Error {
        let s = cx.pin();
        let v = crate::wasm::compile_error(s, message);
        Error::Value(ThrownValue(crate::glue::GlobalRef::new(s, v)))
    }

    /// Значение исключения без броска (то же, что бросил бы колбэк: `Dom` —
    /// объект `DOMException` со стеком места создания); `Thrown` — `None`.
    /// Исключение построителя `DOMException` (его бросил бы колбэк вместо
    /// `DOMException`) — это значение, снятое с изолята; прерывание исполнения
    /// остаётся брошенным — `None`.
    pub fn into_value<'s>(self, cx: &mut crate::Scope<'s, '_>) -> Option<crate::JsValue<'s>> {
        let s = cx.pin();
        v8::tc_scope!(let tc, s);
        if let Some(v) = exception_value(tc, self) {
            return Some(crate::JsValue(v));
        }
        if tc.has_terminated() {
            tc.rethrow();
            return None;
        }
        tc.exception().map(crate::JsValue)
    }
}

/// Тело колбэка клея (ADR 014 п. 4): функция или замыкание без захвата
/// (тип без данных), которое получает область и аргументы вызова и
/// возвращает значение (`None` — `undefined`) или ошибку. Регистрируется
/// только через [`crate::glue::function_template`] и [`crate::glue::function`]:
/// тело всегда исполняется внутри [`guard`].
pub trait Callback:
    Copy
    + 'static
    + for<'s, 'i> Fn(
        &mut PinScope<'s, 'i>,
        FunctionCallbackArguments<'s>,
    ) -> Fallible<Option<Local<'s, Value>>>
{
}

impl<F> Callback for F where
    F: Copy
        + 'static
        + for<'s, 'i> Fn(
            &mut PinScope<'s, 'i>,
            FunctionCallbackArguments<'s>,
        ) -> Fallible<Option<Local<'s, Value>>>
{
}

/// Тело колбэка с данными: как [`Callback`], и ещё число, заданное при
/// создании функции ([`crate::glue::function_template_with_data`],
/// [`crate::glue::function_with_data`]). Число хранится в `data` функции V8:
/// странице оно не видно и подменить его она не может. Один колбэк на много
/// функций — одна мономорфизация.
pub trait DataCallback:
    Copy
    + 'static
    + for<'s, 'i> Fn(
        &mut PinScope<'s, 'i>,
        FunctionCallbackArguments<'s>,
        u32,
    ) -> Fallible<Option<Local<'s, Value>>>
{
}

impl<F> DataCallback for F where
    F: Copy
        + 'static
        + for<'s, 'i> Fn(
            &mut PinScope<'s, 'i>,
            FunctionCallbackArguments<'s>,
            u32,
        ) -> Fallible<Option<Local<'s, Value>>>
{
}

/// Тело ленивого свойства данных ([`crate::glue::lazy_data_property`]):
/// получает область, имя свойства и число, заданное при установке, и
/// возвращает значение свойства (`None` — `undefined`) или ошибку.
pub trait LazyCallback:
    Copy
    + 'static
    + for<'s, 'i> Fn(
        &mut PinScope<'s, 'i>,
        Local<'s, Name>,
        u32,
    ) -> Fallible<Option<Local<'s, Value>>>
{
}

impl<F> LazyCallback for F where
    F: Copy
        + 'static
        + for<'s, 'i> Fn(
            &mut PinScope<'s, 'i>,
            Local<'s, Name>,
            u32,
        ) -> Fallible<Option<Local<'s, Value>>>
{
}

/// Тело ленивого свойства как указатель: таблица снимка
/// ([`crate::snapshot::ExternalRefs`]).
pub(crate) type LazyFn = for<'s, 'i> fn(
    &mut PinScope<'s, 'i>,
    Local<'s, Name>,
    u32,
) -> Fallible<Option<Local<'s, Value>>>;

/// Тело `F` за указателем [`LazyFn`]. Указатель берёт только
/// `ExternalRefs::lazy`, получив значение `F`.
pub(crate) fn call_lazy<'s, 'i, F: LazyCallback>(
    scope: &mut PinScope<'s, 'i>,
    key: Local<'s, Name>,
    data: u32,
) -> Fallible<Option<Local<'s, Value>>> {
    // SAFETY: `call_lazy::<F>` создаётся только в `ExternalRefs::lazy`, которой
    // значение `F` передали.
    let f: F = unsafe { conjure() };
    f(scope, key, data)
}

/// Единственное значение типа без данных `F`.
///
/// # Safety
/// Значение `F` должно было существовать: зовётся только из сырых колбэков,
/// которые создаёт `glue`, получив значение `F`.
pub(crate) unsafe fn conjure<F: Copy + 'static>() -> F {
    const {
        assert!(
            size_of::<F>() == 0,
            "колбэк — функция или замыкание без захвата"
        );
    }
    // SAFETY: `F` — тип без данных (проверено выше) и `Copy` (без `Drop`):
    // у него ровно одно значение, и оно существует (контракт функции). Так же
    // крейт `v8` получает колбэки (`UnitType`).
    unsafe { std::mem::zeroed() }
}

/// Сырой колбэк V8 для тела `F`. Достижим только через регистрацию в
/// `glue`, где значение `F` уже было передано.
pub(crate) fn trampoline<'s, F: Callback>(
    scope: &mut PinScope<'s, '_>,
    args: FunctionCallbackArguments<'s>,
    mut rv: ReturnValue<'s, Value>,
) {
    // SAFETY: `trampoline::<F>` создаётся только в `glue`, которому значение
    // `F` передали.
    let f: F = unsafe { conjure() };
    guard(scope, args, &mut rv, f);
}

/// Сырой колбэк V8 для тела с данными `F`; число — из `data` функции.
pub(crate) fn data_trampoline<'s, F: DataCallback>(
    scope: &mut PinScope<'s, '_>,
    args: FunctionCallbackArguments<'s>,
    mut rv: ReturnValue<'s, Value>,
) {
    // SAFETY: как у `trampoline`.
    let f: F = unsafe { conjure() };
    guard(scope, args, &mut rv, move |s, a| {
        let id = data_u32(a.data())?;
        f(s, a, id)
    });
}

/// Сырой геттер ленивого свойства данных для тела `F`; число — из `data`
/// свойства.
pub(crate) fn lazy_trampoline<'s, F: LazyCallback>(
    scope: &mut PinScope<'s, '_>,
    key: Local<'s, Name>,
    args: PropertyCallbackArguments<'s>,
    mut rv: ReturnValue<'_, Value>,
) {
    // SAFETY: `lazy_trampoline::<F>` создаётся только в `glue`, которому
    // значение `F` передали.
    let f: F = unsafe { conjure() };
    protect(scope, |scope| {
        v8::scope!(let hs, scope);
        let inner = &mut v8::ContextScope::new(hs, holder_context(hs, &args));
        let r = data_u32(args.data()).and_then(|id| f(inner, key, id));
        finish(inner, &mut rv, r);
    });
}

/// Общий сырой геттер ленивых свойств из снимка: в `data` — номер тела в
/// таблице внешних ссылок изолята и число клея ([`lazy_data`]).
pub(crate) fn lazy_dispatch<'s>(
    scope: &mut PinScope<'s, '_>,
    key: Local<'s, Name>,
    args: PropertyCallbackArguments<'s>,
    mut rv: ReturnValue<'_, Value>,
) {
    protect(scope, |scope| {
        v8::scope!(let hs, scope);
        let inner = &mut v8::ContextScope::new(hs, holder_context(hs, &args));
        let r = split_lazy_data(args.data()).and_then(|(no, id)| {
            let f = crate::snapshot::lazy_fn(inner, no)?;
            f(inner, key, id)
        });
        finish(inner, &mut rv, r);
    });
}

/// Контекст ленивого свойства — контекст создания держателя, а не вызывающего (как в
/// Blink): объект интерфейса на глобальном объекте кадра принадлежит realm кадра, даже
/// если свойство впервые прочёл код родителя (ADR 036 п. 6).
fn holder_context<'s>(
    scope: &PinScope<'s, '_>,
    args: &PropertyCallbackArguments<'_>,
) -> Local<'s, v8::Context> {
    args.holder()
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context())
}

const SHIFT: f64 = 4_294_967_296.0;

/// `data` общего геттера: номер тела и число клея в одном `Number` (точно
/// до 2^53, номеров меньше 2^21).
pub(crate) fn lazy_data<'s>(
    scope: &PinScope<'s, '_, ()>,
    no: u32,
    data: u32,
) -> Local<'s, v8::Number> {
    assert!(no < 1 << 21, "ленивых тел в таблице больше 2^21");
    v8::Number::new(scope, f64::from(no) * SHIFT + f64::from(data))
}

fn split_lazy_data(d: Local<'_, Value>) -> Fallible<(u32, u32)> {
    let bad = || Error::internal("lazy property data");
    let v = Local::<v8::Number>::try_from(d).map_err(|_| bad())?.value();
    if !(0.0..9_007_199_254_740_992.0).contains(&v) || v.fract() != 0.0 {
        return Err(bad());
    }
    let n = v as u64;
    Ok(((n >> 32) as u32, n as u32))
}

/// Число из `data` колбэка; `data` ставит только `glue`.
pub(crate) fn data_u32(d: Local<'_, Value>) -> Fallible<u32> {
    Local::<v8::Uint32>::try_from(d)
        .map(|n| n.value())
        .map_err(|_| Error::internal("callback data"))
}

/// Выполняет тело колбэка: результат — в `rv`, ошибка — исключение, паника —
/// исключение `Error` вместо аварии процесса. Ссылки `Gc`, полученные в `f`,
/// на выходе освобождаются из стека корней: `f` обобщена по времени жизни
/// области (аргументы колбэка она получает с тем же временем жизни), поэтому
/// вынести их наружу нельзя. Своей `HandleScope` нет: хендлы тела живут в
/// области, которую V8 открывает на время вызова API-функции (как у Blink;
/// `CallbackScope` крейта `v8` для `FunctionCallbackInfo` тоже её не открывает).
#[inline]
pub(crate) fn guard<'s, F>(
    scope: &mut PinScope<'s, '_>,
    args: FunctionCallbackArguments<'s>,
    rv: &mut ReturnValue<'_, Value>,
    f: F,
) where
    F: for<'g, 'j> FnOnce(
        &mut PinScope<'g, 'j>,
        FunctionCallbackArguments<'g>,
    ) -> Fallible<Option<Local<'g, Value>>>,
{
    protect(scope, |scope| {
        let r = f(scope, args);
        finish(scope, rv, r);
    });
}

/// Результат тела: значение — в `rv`, ошибка — исключение.
#[inline]
fn finish<'s>(
    scope: &mut PinScope<'s, '_>,
    rv: &mut ReturnValue<'_, Value>,
    r: Fallible<Option<Local<'s, Value>>>,
) {
    match r {
        Ok(Some(v)) => rv.set(v),
        Ok(None) => rv.set_undefined(),
        Err(e) => throw_cold(scope, e),
    }
}

#[cold]
#[inline(never)]
fn throw_cold(scope: &mut PinScope<'_, '_>, e: Error) {
    throw(scope, e);
}

/// Общая часть `guard`: `run` создаёт вложенную область и исполняет тело;
/// стек корней усекается на выходе, паника становится исключением `Error`.
#[inline]
pub(crate) fn protect<'s, 'i>(scope: &mut PinScope<'s, 'i>, run: impl FnOnce(&mut PinScope<'s, 'i>)) {
    // Колбэк из JS: стек JS не пуст, вложенные вызовы контрольной точки не ставят.
    let _js = crate::event_loop::InJs::enter();
    let mark = roots::height();
    let result = catch_unwind(AssertUnwindSafe(|| run(scope)));
    roots::truncate(mark);
    if let Err(panic) = result {
        panicked(scope, panic);
    }
}

/// Паника тела на границе: исключение `Error` (или последний рубеж — `undefined`).
#[cold]
#[inline(never)]
fn panicked(scope: &mut PinScope<'_, '_>, panic: Box<dyn std::any::Any + Send>) {
    let e = panic_error(&*panic);
    let thrown = catch_unwind(AssertUnwindSafe(|| throw(scope, e)));
    if thrown.is_err() && !scope.is_execution_terminating() {
        // Последний рубеж: исключение без выделения строк.
        let u = v8::undefined(scope);
        scope.throw_exception(u.into());
    }
}

/// Ошибка `Error` из паники, пойманной на границе (`guard` и поставщик шаблонов):
/// странице — нейтральный текст, текст паники — в stderr (место паники там же пишет
/// обработчик паники Rust).
pub(crate) fn panic_error(panic: &(dyn std::any::Any + Send)) -> Error {
    let msg = panic
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| panic.downcast_ref::<&str>().copied())
        .unwrap_or("panic");
    log_internal(format_args!("{msg}"));
    Error::Error(INTERNAL_MESSAGE.into())
}

/// Бросает исключение в текущем контексте. Не паникует: строку, которую V8
/// не может создать, заменяет пустой.
pub(crate) fn throw<'s>(scope: &mut PinScope<'s, '_>, e: Error) {
    // Прерывание сторожем: брошенное исключение заменило бы неперехватываемое
    // прерывание перехватываемым — JS выше по стеку продолжил бы работу.
    if scope.is_execution_terminating() {
        return;
    }
    if let Some(exc) = exception_value(scope, e) {
        scope.throw_exception(exc);
    }
}

/// Значение исключения для ошибки (`None` — `Error::Thrown`). Не паникует.
pub(crate) fn exception_value<'s>(
    scope: &mut PinScope<'s, '_>,
    e: Error,
) -> Option<Local<'s, Value>> {
    fn text<'s>(scope: &PinScope<'s, '_>, m: &str) -> Local<'s, v8::String> {
        v8::String::new(scope, m).unwrap_or_else(|| v8::String::empty(scope))
    }
    let exc = match e {
        Error::Type(m) => {
            let s = text(scope, &m);
            v8::Exception::type_error(scope, s)
        }
        Error::Range(m) => {
            let s = text(scope, &m);
            v8::Exception::range_error(scope, s)
        }
        Error::Error(m) => {
            let s = text(scope, &m);
            v8::Exception::error(scope, s)
        }
        Error::Dom { name, message } => {
            let hook = crate::wrap::registry(scope).exception;
            if let Some(f) = hook.filter(|_| !crate::wrap::registry(scope).in_exception) {
                return dom_exception(scope, f, name, message);
            }
            let s = text(scope, &message);
            let exc = v8::Exception::error(scope, s);
            if let Ok(obj) = Local::<v8::Object>::try_from(exc) {
                let k = text(scope, "name");
                let v = text(scope, name);
                obj.set(scope, k.into(), v.into());
            }
            exc
        }
        Error::Value(v) => v.0.get(scope),
        Error::Thrown => return None,
    };
    Some(exc)
}

/// `DOMException` построителем клея (WebIDL §3.14.3) и стек места создания, как
/// `V8ThrowDOMException::CreateOrEmpty` Blink (`Exception::CaptureStackTrace`:
/// собственный аксессор `stack`). Тело — по правилам `guard` (стек корней
/// усекается, паника — `Error`); повторный вход (ошибка внутри построителя) —
/// прежний построитель. Исключение построителя остаётся брошенным — `None`.
fn dom_exception<'s>(
    scope: &mut PinScope<'s, '_>,
    f: crate::wrap::ExceptionHook,
    name: &'static str,
    message: String,
) -> Option<Local<'s, Value>> {
    crate::wrap::registry(scope).in_exception = true;
    let mark = roots::height();
    let r = catch_unwind(AssertUnwindSafe(|| f(scope, name, message)));
    roots::truncate(mark);
    let v = match r.unwrap_or_else(|p| Err(panic_error(&*p))) {
        Ok(obj) => {
            let context = scope.get_current_context();
            v8::Exception::capture_stack_trace(context, obj);
            Some(obj.into())
        }
        Err(Error::Thrown) => None,
        Err(e) => exception_value(scope, e),
    };
    crate::wrap::registry(scope).in_exception = false;
    v
}
