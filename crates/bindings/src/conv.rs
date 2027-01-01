//! Преобразования WebIDL ↔ V8 (WebIDL §3.2) и тексты ошибок в формате Chrome.
//! Набор полный по поддержанным типам, а какие из них нужны, решает манифест
//! (`implemented.toml`): в данной сборке часть функций может не вызываться.
#![allow(dead_code)]

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

use untra_js::{AnyGc, Error, Fallible, Gc, JsFunction, JsObject, Trace, Wrappable};
use untra_js_core::glue;
use untra_js_core::v8::{self, Local, PinScope as Scope, Value};

/// Вид члена в префиксе сообщения об ошибке (Blink `ExceptionContext`).
#[derive(Clone, Copy)]
enum CtxKind {
    /// Без префикса (Blink `ExceptionState` без контекста: ловушки и сеттер `ObservableArray<T>`).
    Bare,
    Op,
    Set,
    Get,
    Construct,
    GetNamed,
    GetIndexed,
    SetNamed,
    SetIndexed,
    DeleteNamed,
    DeleteIndexed,
}

/// Контекст сообщения об ошибке: части префикса Chrome без кучи — строка
/// собирается только при создании ошибки (на каждом вызове члена — ни одного
/// выделения памяти).
#[derive(Clone, Copy)]
pub struct Ctx<'a> {
    kind: CtxKind,
    iface: &'a str,
    member: &'a str,
    index: u32,
    /// Внешний контекст члена словаря ([`Ctx::member`]).
    outer: Option<&'a Ctx<'a>>,
}

impl<'a> Ctx<'a> {
    fn new(kind: CtxKind, iface: &'a str, member: &'a str) -> Self {
        Ctx { kind, iface, member, index: 0, outer: None }
    }
    pub fn op(iface: &'a str, member: &'a str) -> Self {
        Self::new(CtxKind::Op, iface, member)
    }
    pub fn set(iface: &'a str, member: &'a str) -> Self {
        Self::new(CtxKind::Set, iface, member)
    }
    pub fn get(iface: &'a str, member: &'a str) -> Self {
        Self::new(CtxKind::Get, iface, member)
    }
    /// Контекст без префикса: текст ошибки — только сообщение.
    pub fn bare() -> Self {
        Self::new(CtxKind::Bare, "", "")
    }
    pub fn construct(iface: &'a str) -> Self {
        Self::new(CtxKind::Construct, iface, "")
    }
    /// Именованный геттер коллекции (Blink `ExceptionContext::kNamedPropertyGetter`).
    pub fn get_named(iface: &'a str, name: &'a str) -> Self {
        Self::new(CtxKind::GetNamed, iface, name)
    }
    /// Индексный геттер коллекции (`kIndexedPropertyGetter`).
    pub fn get_indexed(iface: &'a str, index: u32) -> Self {
        Ctx { index, ..Self::new(CtxKind::GetIndexed, iface, "") }
    }
    /// Именованный сеттер коллекции (Blink `ExceptionContext::kNamedPropertySetter`).
    pub fn set_named(iface: &'a str, name: &'a str) -> Self {
        Self::new(CtxKind::SetNamed, iface, name)
    }
    /// Индексный сеттер коллекции (`kIndexedPropertySetter`).
    pub fn set_indexed(iface: &'a str, index: u32) -> Self {
        Ctx { index, ..Self::new(CtxKind::SetIndexed, iface, "") }
    }
    /// Именованный удалитель коллекции (`kNamedPropertyDeleter`).
    pub fn delete_named(iface: &'a str, name: &'a str) -> Self {
        Self::new(CtxKind::DeleteNamed, iface, name)
    }
    /// Префикс Chrome (`Failed to execute 'm' on 'I'` …), с внешними контекстами.
    fn prefix(&self) -> String {
        use std::fmt::Write;
        let mut out = String::new();
        if let Some(o) = self.outer
            && !matches!(o.kind, CtxKind::Bare)
        {
            out = o.prefix();
            out.push_str(": ");
        }
        let (i, m, n) = (self.iface, self.member, self.index);
        // Blink `OptionalNameProperty`: пустое имя (символ без описания) — без кавычек.
        let named = |what: &str, prep: &str| match m {
            "" => format!("Failed to {what} a named property {prep} '{i}'"),
            _ => format!("Failed to {what} a named property '{m}' {prep} '{i}'"),
        };
        let _ = match self.kind {
            CtxKind::Bare => Ok(()),
            CtxKind::Op => write!(out, "Failed to execute '{m}' on '{i}'"),
            CtxKind::Set => write!(out, "Failed to set the '{m}' property on '{i}'"),
            CtxKind::Get => write!(out, "Failed to read the '{m}' property from '{i}'"),
            CtxKind::Construct => write!(out, "Failed to construct '{i}'"),
            CtxKind::GetNamed => out.write_str(&named("read", "from")),
            CtxKind::GetIndexed => write!(out, "Failed to read an indexed property [{n}] from '{i}'"),
            CtxKind::SetNamed => out.write_str(&named("set", "on")),
            CtxKind::SetIndexed => write!(out, "Failed to set an indexed property [{n}] on '{i}'"),
            CtxKind::DeleteNamed => out.write_str(&named("delete", "from")),
            CtxKind::DeleteIndexed => write!(out, "Failed to delete an indexed property [{n}] from '{i}'"),
        };
        out
    }
    /// Текст ошибки: префикс и сообщение (у [`Ctx::bare`] — только сообщение).
    fn text(&self, msg: &str) -> String {
        match self.kind {
            CtxKind::Bare => msg.to_owned(),
            _ => format!("{}: {msg}", self.prefix()),
        }
    }
    pub fn type_error(&self, msg: &str) -> Error {
        Error::Type(self.text(msg))
    }
    pub fn range_error(&self, msg: &str) -> Error {
        Error::Range(self.text(msg))
    }
    /// Добавляет к ошибке реализации префикс в формате Chrome.
    pub fn wrap(&self, e: Error) -> Error {
        if matches!(self.kind, CtxKind::Bare) {
            return e;
        }
        let prefix = || self.prefix();
        match e {
            Error::Type(m) => Error::Type(format!("{}: {m}", prefix())),
            Error::Range(m) => Error::Range(format!("{}: {m}", prefix())),
            Error::Error(m) => Error::Error(format!("{}: {m}", prefix())),
            Error::Dom { name, message } => Error::Dom {
                name,
                message: format!("{}: {message}", prefix()),
            },
            // Значение JS бросается как есть (без префикса).
            Error::Value(v) => Error::Value(v),
            Error::Thrown => Error::Thrown,
        }
    }
    /// Член словаря `member` словаря `dict` (WebIDL §3.2.17): префикс Chrome
    /// `…: Failed to read the 'm' property from 'D'`.
    pub fn member<'b>(&'b self, member: &'b str, dict: &'b str) -> Ctx<'b> {
        Ctx { outer: Some(self), ..Ctx::get(dict, member) }
    }
    pub fn not_new(&self) -> Error {
        self.type_error("Please use the 'new' operator, this DOM object constructor cannot be called as a function.")
    }
}

/// Текст `SecurityError` доступа другого происхождения `message` с префиксом места
/// отказа `at` у интерфейса `iface` (Blink `ExceptionMessages::AddContextToMessage`
/// перехватчика; без перехватчика — без префикса).
pub(crate) fn access_context(iface: &str, at: glue::Access<'_>, message: String) -> String {
    let ctx = match at {
        glue::Access::Unknown => return message,
        glue::Access::NamedGet(n) => Ctx::get_named(iface, n),
        glue::Access::NamedSet(n) => Ctx::set_named(iface, n),
        glue::Access::NamedDelete(n) => Ctx::delete_named(iface, n),
        glue::Access::IndexedGet(i) => Ctx::get_indexed(iface, i),
        glue::Access::IndexedSet(i) => Ctx::set_indexed(iface, i),
        glue::Access::IndexedDelete(i) => Ctx { index: i, ..Ctx::new(CtxKind::DeleteIndexed, iface, "") },
    };
    format!("{}: {message}", ctx.prefix())
}

pub fn param(index: usize) -> String {
    if index == 0 {
        "The provided value".into()
    } else {
        format!("parameter {index}")
    }
}

pub fn require_args(ctx: &Ctx, given: i32, required: usize) -> Fallible<()> {
    let given = usize::try_from(given).unwrap_or(0);
    if given < required {
        let s = if required == 1 { "" } else { "s" };
        return Err(ctx.type_error(&format!(
            "{required} argument{s} required, but only {given} present."
        )));
    }
    Ok(())
}

pub fn illegal_invocation() -> Error {
    Error::Type("Illegal invocation".into())
}

/// Значение исключения для ошибки (причина отклонения промиса), не бросая его:
/// построитель ядра, общий с брошенными ошибками (`DOMException` — с `name`).
pub fn error_value<'s>(scope: &mut Scope<'s, '_>, e: Error) -> Local<'s, Value> {
    glue::exception_value(scope, e).unwrap_or_else(|| v8::undefined(scope).into())
}

/// Объект за `this`.
pub fn this<'s>(
    scope: &mut Scope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Fallible<AnyGc<'s>> {
    glue::unwrap_any(scope, args.this()).ok_or_else(illegal_invocation)
}

/// Член с `[CEReactions]` (Blink `CEReactionsScope`): `body` — в своей области реакций `D`.
/// Реакции исполняет выход из области, под тем же `TryCatch`, что и тело: исключение, брошенное
/// телом в V8, они не задевают, и оно бросается снова — с сообщением места броска. Прерывание
/// исполнения и паника тела проходят дальше, реакции под ними отбрасываются
/// (`DomTypes::ce_abort`).
pub fn ce_scope<'s, D: crate::DomTypes, R>(
    scope: &mut Scope<'s, '_>,
    body: impl FnOnce(&mut Scope<'s, '_>) -> Fallible<R>,
) -> Fallible<R> {
    v8::tc_scope!(let tc, scope);
    D::ce_push(glue::cx(tc));
    let r = catch_unwind(AssertUnwindSafe(|| body(tc)));
    if r.is_err() || tc.has_terminated() {
        D::ce_abort(glue::cx(tc));
    } else {
        D::ce_pop(glue::cx(tc));
    }
    let r = r.unwrap_or_else(|p| resume_unwind(p));
    if tc.has_caught() {
        tc.rethrow();
        return Err(Error::Thrown);
    }
    r
}

pub fn name<'s>(scope: &v8::PinScope<'s, '_, ()>, s: &str) -> Local<'s, v8::String> {
    v8::String::new_from_utf8(scope, s.as_bytes(), v8::NewStringType::Internalized).expect("строка")
}

/// `DOMString`/`USVString` (WebIDL §3.2.10): `ToString`. Символ — `TypeError` с
/// префиксом члена (текст V8, как у Chrome 157: `new Event(Symbol())`).
pub fn string<'s>(scope: &mut Scope<'s, '_>, v: Local<'s, Value>, ctx: &Ctx) -> Fallible<String> {
    Ok(to_string(scope, v, ctx)?.to_rust_string_lossy(scope))
}

fn to_string<'s>(scope: &mut Scope<'s, '_>, v: Local<'s, Value>, ctx: &Ctx) -> Fallible<Local<'s, v8::String>> {
    if v.is_symbol() {
        return Err(ctx.type_error("Cannot convert a Symbol value to a string"));
    }
    v.to_string(scope).ok_or(Error::Thrown)
}

/// Номер «аргумента» элемента последовательности объектов интерфейса: ошибка —
/// текст Blink `Failed to convert value to 'I'.` (Chrome 157, `AbortSignal.any([1])`).
pub const ELEMENT: usize = usize::MAX;

/// Наибольший буфер вектора Blink в байтах: `partition_alloc::MaxAllocationSize()`
/// (`Vector::MaxCapacity()` = он / размер элемента; Oilpan берёт тот же предел).
/// Значение — `MaxDirectMapped()` = 2 ГиБ − суперстраница 2 МиБ, по памяти:
/// исходников PartitionAlloc в выборке нет (в Blink: ≤ `SK_MaxS32`, `image_data.cc`).
pub const MAX_ALLOCATION: usize = (1 << 31) - (1 << 21);

/// Ошибка значения не того интерфейса: аргумент — `parameter N is not of type 'I'.`,
/// значение сеттера (номер 0), член словаря и элемент — `Failed to convert value to
/// 'I'.` (Chrome 157: `document.body = text`, `TreeWalker.currentNode = null`).
fn not_interface(ctx: &Ctx, index: usize, iface: &str) -> Error {
    if index == ELEMENT || index == 0 {
        ctx.type_error(&format!("Failed to convert value to '{iface}'."))
    } else {
        ctx.type_error(&format!("{} is not of type '{iface}'.", param(index)))
    }
}

/// Объект платформы интерфейса `iface`: тип Rust `T` (`D::I`) и интерфейс объекта
/// (`Wrappable::interface_name`) — `iface` или его потомок. Тип Rust общий у многих
/// интерфейсов (все узлы — один тип): без второй проверки `setAttributeNode(div)`
/// принял бы элемент за `Attr` (Blink: `V8T::HasInstance` по типу обёртки).
pub fn as_interface<'s, T: Trace + Wrappable + 'static>(a: AnyGc<'s>, iface: u32) -> Option<Gc<'s, T>> {
    a.downcast::<T>().filter(|g| crate::shape::inherits(g.interface_name(), iface))
}

/// Уровень 3: значение (`any`) как объект платформы интерфейса `iface` или его
/// потомка по IDL (`File` — `Blob`), как `V8T::HasInstance` Blink:
/// [`untra_js::JsValue::downcast`] (обёртка с объектом реализации типа `T`;
/// обычный объект с прототипом интерфейса, прокси, пустой экземпляр — нет), и
/// интерфейс объекта (`Wrappable::interface_name`) — `iface` или потомок (тип
/// Rust общий у многих интерфейсов). Код страницы не исполняется. Имя не
/// интерфейса IDL — паника (опечатка, а не «не подходит»).
pub fn downcast_interface<'s, T: Wrappable>(
    cx: &mut untra_js::Scope<'s, '_>,
    value: untra_js::JsValue<'s>,
    iface: &str,
) -> Option<Gc<'s, T>> {
    let no = crate::shape::iface_no(iface).unwrap_or_else(|| panic!("downcast_interface: нет интерфейса IDL {iface:?}"));
    value.downcast::<T>(cx).filter(|g| crate::shape::inherits(g.interface_name(), no))
}

pub fn interface<'s, T: Trace + Wrappable + 'static>(
    scope: &mut Scope<'s, '_>,
    v: Local<'s, Value>,
    ctx: &Ctx,
    index: usize,
    iface: u32,
) -> Fallible<Gc<'s, T>> {
    let err = || not_interface(ctx, index, crate::IFACES[iface as usize].name());
    let obj: Local<v8::Object> = v.try_into().map_err(|_| err())?;
    glue::unwrap_any(scope, obj)
        .and_then(|a| as_interface::<T>(a, iface))
        .ok_or_else(err)
}

/// Интерфейс с `polymorphic = true` (реализуют несколько типов Rust): объект
/// одного из типов реализации (`check` — по типам интерфейса и его потомков).
pub fn interface_any<'s>(
    scope: &mut Scope<'s, '_>,
    v: Local<'s, Value>,
    ctx: &Ctx,
    index: usize,
    iface: &str,
    check: impl Fn(AnyGc<'s>) -> bool,
) -> Fallible<AnyGc<'s>> {
    let err = || not_interface(ctx, index, iface);
    let obj: Local<v8::Object> = v.try_into().map_err(|_| err())?;
    glue::unwrap_any(scope, obj).filter(|a| check(*a)).ok_or_else(err)
}

/// Член словаря с типом интерфейса вне среза: объект, который реализует
/// интерфейс (проверка шаблоном, `shape::implements`); текст Blink для
/// значения без номера аргумента.
pub fn foreign<'s>(
    scope: &mut Scope<'s, '_>,
    v: Local<'s, Value>,
    ctx: &Ctx,
    iface: &str,
) -> Fallible<JsObject<'s>> {
    let err = || ctx.type_error(&format!("Failed to convert value to '{iface}'."));
    let obj: Local<v8::Object> = v.try_into().map_err(|_| err())?;
    if crate::shape::implements(scope, iface, obj)? {
        Ok(glue::js_object(obj))
    } else {
        Err(err())
    }
}

/// Аргумент-интерфейс вне среза (перегрузка из `overloads`): объект его заглушки формы
/// (шаблон интерфейса, как `V8T::HasInstance`), иначе текст Blink для аргумента
/// (`parameter N is not of type 'I'.`).
pub fn foreign_arg<'s>(scope: &mut Scope<'s, '_>, v: Local<'s, Value>, ctx: &Ctx, index: usize, iface: &str) -> Fallible<JsObject<'s>> {
    let err = || not_interface(ctx, index, iface);
    let obj: Local<v8::Object> = v.try_into().map_err(|_| err())?;
    if crate::shape::implements(scope, iface, obj)? { Ok(glue::js_object(obj)) } else { Err(err()) }
}

/// Выбор перегрузки: значение — объект интерфейса `iface` вне среза (заглушки формы). Код
/// страницы не исполняется; прерванное исполнение — «нет» (прерывание всплывёт дальше).
pub fn is_foreign<'s>(scope: &mut Scope<'s, '_>, v: Local<'s, Value>, iface: &str) -> bool {
    let Ok(obj) = Local::<v8::Object>::try_from(v) else { return false };
    crate::shape::implements(scope, iface, obj).unwrap_or(false)
}

/// Значение словаря (WebIDL §3.2.17 шаг 1): `undefined`/`null` — `None`
/// (все члены по умолчанию), объект — `Some`, иное — `TypeError` Chrome. У
/// словаря с членом `required` (`required`, с предками) `undefined`/`null` — тоже
/// `TypeError` не того типа, как Blink (`dictionary.py`: `has_required_member`).
pub fn dict_object<'s>(
    v: Local<'s, Value>,
    ctx: &Ctx,
    dict: &str,
    required: bool,
) -> Fallible<Option<Local<'s, v8::Object>>> {
    if v.is_null_or_undefined() && !required {
        return Ok(None);
    }
    v.try_into()
        .map(Some)
        .map_err(|_| ctx.type_error(&format!("The provided value is not of type '{dict}'.")))
}

/// `Get(obj, key)` члена словаря; словаря нет — `undefined`. Исключение
/// геттера уже брошено.
pub fn member<'s>(
    scope: &mut Scope<'s, '_>,
    obj: Option<Local<'s, v8::Object>>,
    key: &str,
) -> Fallible<Local<'s, Value>> {
    match obj {
        None => Ok(v8::undefined(scope).into()),
        Some(o) => {
            let k = name(scope, key);
            o.get(scope, k.into()).ok_or(Error::Thrown)
        }
    }
}

/// `Promise<T>` из значения (член словаря): промис — он сам (как
/// `ToResolvedPromise` Blink), иное — новый исполненный этим значением.
pub fn promise_arg<'s>(scope: &mut Scope<'s, '_>, v: Local<'s, Value>) -> Fallible<JsObject<'s>> {
    if let Ok(p) = Local::<v8::Promise>::try_from(v) {
        return Ok(glue::js_object(p.into()));
    }
    let resolver = v8::PromiseResolver::new(scope).ok_or(Error::Thrown)?;
    resolver.resolve(scope, v).ok_or(Error::Thrown)?;
    Ok(glue::js_object(resolver.get_promise(scope).into()))
}

/// Колбэк-интерфейс (например, `EventListener`): любой объект; иначе — текст
/// Chrome 157 `parameter N is not of type 'Object'.`.
pub fn callback<'s>(
    _scope: &mut Scope<'s, '_>,
    v: Local<'s, Value>,
    ctx: &Ctx,
    index: usize,
    _iface: &str,
) -> Fallible<JsObject<'s>> {
    v.try_into()
        .map(glue::js_object)
        .map_err(|_| ctx.type_error(&format!("{} is not of type 'Object'.", param(index))))
}

/// Строка исхода в JS; длиннее `v8::String::kMaxLength` — `RangeError: Invalid
/// string length` (текст V8, как при `'a'.repeat(2 ** 29)`).
pub fn str_to_js<'s>(scope: &mut Scope<'s, '_>, s: &str) -> Fallible<Local<'s, Value>> {
    v8::String::new(scope, s)
        .map(Into::into)
        .ok_or_else(|| Error::Range("Invalid string length".into()))
}

/// Обёртка возвращаемого объекта без получателя (статические члены, фабрики,
/// десериализация, значения внутри [`in_realm`]): новая — в текущем контексте,
/// готовая — как есть. Доводку цепочки интерфейса (`shape::ensure`) в контексте
/// новой обёртки делает поставщик шаблонов (`shape::provide`, вызывается ядром
/// перед созданием обёртки, раз на контекст и интерфейс), поэтому у готовой
/// обёртки ни контекста создания, ни доводки не спрашиваем.
pub fn wrap_to_js<'s, T: untra_js::Wrappable>(
    scope: &mut Scope<'s, '_>,
    g: Gc<'s, T>,
) -> Fallible<Local<'s, Value>> {
    glue::try_to_js_value(scope, g, None)
}

/// Обёртка возвращаемого объекта члена с получателем `recv`: новая — в контексте
/// создания получателя (ADR 039; Blink `V8SetReturnValue(info, value, receiver)`),
/// готовая — как есть (доводка — как у [`wrap_to_js`]).
pub fn wrap_to_js_in<'s, T: untra_js::Wrappable>(
    scope: &mut Scope<'s, '_>,
    g: Gc<'s, T>,
    recv: Local<'s, v8::Object>,
) -> Fallible<Local<'s, Value>> {
    glue::try_to_js_value(scope, g, Some(recv))
}

/// `[CheckSecurity=ReturnValue]` (Blink `BindingSecurity::ShouldAllowAccessTo`
/// для исхода): объект реализации `r` до обёртки — хуку `allow` (`DomTypes::allow_access`)
/// с окном вызывающего (глобальный объект текущего контекста — realm функции члена,
/// как `CurrentDOMWindow` Blink); отказ — `None` (`null`), обёртка не создаётся.
/// Обёртка и её контекст создания не участвуют: новая создаётся в realm получателя
/// и о происхождении самого объекта ничего не говорит.
pub fn checked<'s, 'i, T: Trace + 'static>(
    scope: &mut Scope<'s, 'i>,
    r: Option<Gc<'s, T>>,
    allow: impl FnOnce(&mut untra_js::Scope<'s, 'i>, Option<AnyGc<'s>>, AnyGc<'s>) -> bool,
) -> Option<Gc<'s, T>> {
    let t = r?;
    let cx = glue::cx(scope);
    let accessing = untra_js::current_global(cx);
    allow(cx, accessing, t.into()).then_some(t)
}

/// Объект за глобальным объектом realm объекта `o` (объект именованных свойств
/// глобального, WebIDL §3.7.4: его свойства — от `Window` своего realm, как
/// `SetNativeInfo` Blink у `window_properties`).
pub fn global_of<'s>(scope: &mut Scope<'s, '_>, o: Local<'s, v8::Object>) -> Option<AnyGc<'s>> {
    let c = o.get_creation_context(scope)?;
    let g = c.global(scope);
    glue::unwrap_any(scope, g)
}

/// `body` в контексте создания `recv` (без него или в том же — в текущем): realm
/// возвращаемого значения члена — realm получателя (ADR 039; Blink берёт
/// `ScriptState::ForRelevantRealm` для всего `ToV8` исхода нестатического члена),
/// поэтому массивы, словари и промисы исхода строятся там же.
pub fn in_realm<'s, R>(
    scope: &mut Scope<'s, '_>,
    recv: Local<'s, v8::Object>,
    body: impl FnOnce(&mut Scope<'s, '_>) -> R,
) -> R {
    match recv.get_creation_context(scope) {
        Some(c) if c != scope.get_current_context() => {
            let cs = &mut v8::ContextScope::new(scope, c);
            body(cs)
        }
        _ => body(scope),
    }
}


/// Режим целого (WebIDL §3.2.4): `[EnforceRange]`, `[Clamp]` или обычный.
pub const INT: u8 = 0;
pub const ENFORCE_RANGE: u8 = 1;
pub const CLAMP: u8 = 2;

/// Целый тип IDL.
pub trait Int: Copy {
    /// Имя типа в IDL (тексты ошибок Chrome).
    const NAME: &'static str;
    const BITS: u32;
    const SIGNED: bool;
    fn from_i128(v: i128) -> Self;
    fn to_f64(self) -> f64;
}

macro_rules! int_type {
    ($t:ty, $name:literal, $signed:literal) => {
        impl Int for $t {
            const NAME: &'static str = $name;
            const BITS: u32 = <$t>::BITS;
            const SIGNED: bool = $signed;
            fn from_i128(v: i128) -> Self {
                <$t>::try_from(v).expect("значение в диапазоне типа")
            }
            #[allow(clippy::cast_precision_loss)]
            fn to_f64(self) -> f64 {
                self as f64
            }
        }
    };
}
int_type!(i8, "byte", true);
int_type!(u8, "octet", false);
int_type!(i16, "short", true);
int_type!(u16, "unsigned short", false);
int_type!(i32, "long", true);
int_type!(u32, "unsigned long", false);
int_type!(i64, "long long", true);
int_type!(u64, "unsigned long long", false);

/// `ToNumber(V)`. Примитивы `Symbol`/`BigInt` — `TypeError` V8 с префиксом
/// члена (как `to_string` у символа); исключение `valueOf` уже брошено.
fn number(scope: &mut Scope<'_, '_>, v: Local<Value>, ctx: &Ctx) -> Fallible<f64> {
    if v.is_symbol() {
        return Err(ctx.type_error("Cannot convert a Symbol value to a number"));
    }
    if v.is_big_int() {
        return Err(ctx.type_error("Cannot convert a BigInt value to a number"));
    }
    v.number_value(scope).ok_or(Error::Thrown)
}

/// ConvertToInt (WebIDL §3.2.4.9) над числом; ошибка — текст Chrome.
fn convert_int<T: Int>(x: f64, mode: u8) -> Result<i128, String> {
    let (lo, hi) = if T::BITS == 64 {
        let m = 2f64.powi(53) - 1.0;
        (if T::SIGNED { -m } else { 0.0 }, m)
    } else if T::SIGNED {
        let h = 2f64.powi(T::BITS as i32 - 1);
        (-h, h - 1.0)
    } else {
        (0.0, 2f64.powi(T::BITS as i32) - 1.0)
    };
    match mode {
        ENFORCE_RANGE => {
            // Тексты Chrome 157 (`./x chrome`).
            if x.is_nan() {
                return Err(format!("Value is not of type '{}'.", T::NAME));
            }
            if x.is_infinite() {
                return Err(format!("Value is infinite and not of type '{}'.", T::NAME));
            }
            let t = x.trunc();
            if t < lo || t > hi {
                return Err(format!("Value is outside the '{}' value range.", T::NAME));
            }
            Ok(t as i128)
        }
        CLAMP => {
            if x.is_nan() {
                return Ok(0);
            }
            Ok(x.clamp(lo, hi).round_ties_even() as i128)
        }
        _ => {
            if !x.is_finite() {
                return Ok(0);
            }
            let t = x.trunc();
            // От 2^116 шаг double не меньше 2^64: остаток — ноль; меньшее — точно в i128.
            if t.abs() >= 2f64.powi(116) {
                return Ok(0);
            }
            let u = (t as i128).rem_euclid(1i128 << T::BITS);
            Ok(if T::SIGNED && u >= 1i128 << (T::BITS - 1) {
                u - (1i128 << T::BITS)
            } else {
                u
            })
        }
    }
}

/// Целые типы IDL (`byte` … `unsigned long long`); `mode` — [`INT`],
/// [`ENFORCE_RANGE`] или [`CLAMP`].
pub fn int<T: Int>(scope: &mut Scope<'_, '_>, v: Local<Value>, ctx: &Ctx, mode: u8) -> Fallible<T> {
    let x = number(scope, v, ctx)?;
    convert_int::<T>(x, mode)
        .map(T::from_i128)
        .map_err(|m| ctx.type_error(&m))
}

/// `double` (`restricted`) и `unrestricted double`.
pub fn double(scope: &mut Scope<'_, '_>, v: Local<Value>, ctx: &Ctx, restricted: bool) -> Fallible<f64> {
    let x = number(scope, v, ctx)?;
    if restricted && !x.is_finite() {
        return Err(ctx.type_error("The provided double value is non-finite."));
    }
    Ok(x)
}

/// `float` (`restricted`) и `unrestricted float`: ближайшее `f32`, вне его
/// диапазона — бесконечность (WebIDL §3.2.5).
#[allow(clippy::cast_possible_truncation)]
pub fn float(scope: &mut Scope<'_, '_>, v: Local<Value>, ctx: &Ctx, restricted: bool) -> Fallible<f32> {
    let x = number(scope, v, ctx)? as f32;
    if restricted && !x.is_finite() {
        return Err(ctx.type_error("The provided float value is non-finite."));
    }
    Ok(x)
}

pub fn num_to_js<'s>(scope: &mut Scope<'s, '_>, x: f64) -> Local<'s, Value> {
    v8::Number::new(scope, x).into()
}

/// `[LegacyNullToEmptyString] DOMString`.
pub fn string_null_empty<'s>(scope: &mut Scope<'s, '_>, v: Local<'s, Value>, ctx: &Ctx) -> Fallible<String> {
    if v.is_null() {
        return Ok(String::new());
    }
    string(scope, v, ctx)
}

/// `ByteString` (WebIDL §3.2.11): знаки больше U+00FF — ошибка.
pub fn byte_string<'s>(scope: &mut Scope<'s, '_>, v: Local<'s, Value>, ctx: &Ctx) -> Fallible<String> {
    let s = to_string(scope, v, ctx)?;
    if !s.contains_only_onebyte() {
        return Err(ctx.type_error("String contains non ISO-8859-1 code point."));
    }
    Ok(s.to_rust_string_lossy(scope))
}

/// `object`: любой объект JS. Ошибка — как у интерфейса (`NativeValueTraits<IDLObject>`
/// Blink): аргумент — `parameter N is not of type 'object'.`, значение сеттера (номер
/// 0), член словаря и элемент последовательности — `Failed to convert value to
/// 'object'.` (Chrome 157: `permissions.query(1)`; `structuredClone(1, {transfer: [1]})`,
/// `port.postMessage(1, [1])`, `PaymentMethodData.data = 1`).
pub fn object<'s>(v: Local<'s, Value>, ctx: &Ctx, index: usize) -> Fallible<JsObject<'s>> {
    v.try_into().map(glue::js_object).map_err(|_| not_interface(ctx, index, "object"))
}

/// Буферный тип (WebIDL §3.2.25–§3.2.27): `ArrayBuffer`, `ArrayBufferView`,
/// `DataView`, типизированный массив (`Uint8Array`…) или `BufferSource` (`ArrayBuffer`
/// или представление). Без `[AllowShared]` — не `SharedArrayBuffer`; без
/// `[AllowResizable]` — хранилище не меняет размер. Отсоединённый — можно.
pub fn buffer<'s>(
    scope: &mut Scope<'s, '_>,
    v: Local<'s, Value>,
    ctx: &Ctx,
    index: usize,
    idl: &str,
    allow_shared: bool,
    pass_as_span: bool,
) -> Fallible<untra_js::JsBuffer<'s>> {
    use untra_js::BufferKind as K;
    // Тексты Chrome 157 (`./x chrome`). Обычный путь: объединение `BufferSource` —
    // как объединение (`The provided value is not of type '(…)'`, с `[AllowShared]`
    // членов в записи); один тип — `parameter N is not of type 'T'`. `[PassAsSpan]`
    // (`TextDecoder.decode`): `BufferSource` и общий `ArrayBuffer` без `[AllowShared]` —
    // `parameter N is not of type 'ArrayBuffer'`.
    let source = idl.starts_with('(');
    let not_of = || {
        if pass_as_span && source {
            ctx.type_error(&format!("{} is not of type 'ArrayBuffer'.", param(index)))
        } else if source {
            ctx.type_error(&format!("The provided value is not of type '{idl}'."))
        } else {
            ctx.type_error(&format!("{} is not of type '{idl}'.", param(index)))
        }
    };
    let b = glue::js_value(v).as_buffer().ok_or_else(not_of)?;
    let kind = b.kind();
    if !source && !buffer_fits(kind, idl) {
        return Err(not_of());
    }
    // Имя в тексте (Blink `NativeValueTraits` буферов): у объединения — член, к
    // которому относится значение, у одного типа — он сам; `[AllowShared]` — перед ним.
    let member = if !source {
        idl
    } else if kind == K::ArrayBuffer {
        "ArrayBuffer"
    } else {
        "ArrayBufferView"
    };
    let what = if allow_shared { format!("[AllowShared] {member}") } else { member.to_string() };
    let cx = glue::cx(scope);
    if !allow_shared && b.is_shared(cx) {
        if kind == K::ArrayBuffer && pass_as_span {
            return Err(not_of());
        }
        if kind == K::ArrayBuffer && source {
            return Err(ctx.type_error("Failed to convert value to 'ArrayBuffer'."));
        }
        return Err(ctx.type_error(&format!("The provided {what} value must not be shared.")));
    }
    if b.is_resizable(cx) {
        // `[PassAsSpan]`: и у представления — `ArrayBuffer`, без точки (Chrome 157).
        if pass_as_span {
            return Err(ctx.type_error("The provided ArrayBuffer value must not be resizable"));
        }
        return Err(ctx.type_error(&format!("The provided {what} value must not be resizable.")));
    }
    Ok(b)
}

/// Буфер вида `member` (`ArrayBuffer`, `ArrayBufferView`, `DataView`, `Uint8Array`…):
/// `ArrayBuffer` — и `SharedArrayBuffer`, `ArrayBufferView` — любое представление.
fn buffer_fits(kind: untra_js::BufferKind, member: &str) -> bool {
    use untra_js::BufferKind as K;
    match member {
        "ArrayBuffer" => kind == K::ArrayBuffer,
        "ArrayBufferView" => kind != K::ArrayBuffer,
        "DataView" => kind == K::DataView,
        t => kind.is_typed_array() && t.strip_suffix("Array") == Some(kind.name()),
    }
}

/// Значение — буфер вида `member` (разрешение перегрузок WebIDL §3.6, шаги 4–6):
/// без побочных эффектов.
pub fn is_buffer(v: Local<'_, Value>, member: &str) -> bool {
    glue::js_value(v).as_buffer().is_some_and(|b| buffer_fits(b.kind(), member))
}

/// Член-буфер `member` объединения с другими типами (WebIDL §3.2.24, шаги 5–7):
/// `Ok(None)` — значение не этого вида (алгоритм идёт дальше). Тексты Chrome 157
/// (`new Blob([…])`): общий `ArrayBuffer` без `[AllowShared]` — `Failed to convert
/// value to 'ArrayBuffer'.`, общее представление — `The provided ArrayBufferView value
/// must not be shared.`, растущий — `The provided X value must not be resizable.`
pub fn union_buffer<'s>(
    scope: &mut Scope<'s, '_>,
    v: Local<'s, Value>,
    ctx: &Ctx,
    member: &str,
    allow_shared: bool,
) -> Fallible<Option<untra_js::JsBuffer<'s>>> {
    let Some(b) = glue::js_value(v).as_buffer().filter(|b| buffer_fits(b.kind(), member)) else {
        return Ok(None);
    };
    let what = if allow_shared { format!("[AllowShared] {member}") } else { member.to_string() };
    let cx = glue::cx(scope);
    if !allow_shared && b.is_shared(cx) {
        if b.kind() == untra_js::BufferKind::ArrayBuffer {
            return Err(ctx.type_error("Failed to convert value to 'ArrayBuffer'."));
        }
        return Err(ctx.type_error(&format!("The provided {what} value must not be shared.")));
    }
    if b.is_resizable(cx) {
        return Err(ctx.type_error(&format!("The provided {what} value must not be resizable.")));
    }
    Ok(Some(b))
}

/// Платформенный объект за значением (разрешение перегрузок WebIDL §3.6, шаг 3):
/// без побочных эффектов.
pub fn platform<'s>(scope: &mut Scope<'s, '_>, v: Local<'s, Value>) -> Option<AnyGc<'s>> {
    let o: Local<v8::Object> = v.try_into().ok()?;
    glue::unwrap_any(scope, o)
}

/// Функция-колбэк (WebIDL §3.2.20): вызываемый объект. Текст Chrome 157:
/// `parameter N is not of type 'Function'.` (значение сеттера — `The provided value`).
pub fn function<'s>(v: Local<'s, Value>, ctx: &Ctx, index: usize) -> Fallible<JsFunction<'s>> {
    v.try_into()
        .map(glue::js_function)
        .map_err(|_| ctx.type_error(&format!("{} is not of type 'Function'.", param(index))))
}

/// Аргумент — функция-колбэк с `[LegacyTreatNonObjectAsNull]`: любой объект
/// (WebIDL §3.2.20, как Blink), не объект — ошибка функции-колбэка.
pub fn callback_object<'s>(v: Local<'s, Value>, ctx: &Ctx, index: usize) -> Fallible<JsObject<'s>> {
    match handler(v) {
        Some(o) => Ok(o),
        None => function(v, ctx, index).map(JsObject::from),
    }
}

/// Значение атрибута с типом `F?`, где `F` — колбэк с
/// `[LegacyTreatNonObjectAsNull]` (обработчики событий): не объект — `null`,
/// любой объект принимается (WebIDL §3.2.20, §3.2.22).
pub fn handler<'s>(v: Local<'s, Value>) -> Option<JsObject<'s>> {
    v.try_into().ok().map(glue::js_object)
}

/// Перечисление (WebIDL §3.2.19): `ToString`, затем строка из набора значений.
pub fn enum_value<'s, T>(
    scope: &mut Scope<'s, '_>,
    v: Local<'s, Value>,
    ctx: &Ctx,
    name: &str,
    parse: fn(&str) -> Option<T>,
) -> Fallible<T> {
    let s = to_string(scope, v, ctx)?;
    match enum_parse(scope, s, parse) {
        Some(t) => Ok(t),
        None => {
            let s = s.to_rust_string_lossy(scope);
            Err(ctx.type_error(&format!("The provided value '{s}' is not a valid enum value of type {name}.")))
        }
    }
}

/// Значение перечисления или `None` — не из набора (сеттер атрибута: неверное
/// значение молча игнорируется); ошибка — только у `ToString`.
pub fn enum_try<'s, T>(
    scope: &mut Scope<'s, '_>,
    v: Local<'s, Value>,
    ctx: &Ctx,
    parse: fn(&str) -> Option<T>,
) -> Fallible<Option<T>> {
    let s = to_string(scope, v, ctx)?;
    Ok(enum_parse(scope, s, parse))
}

/// Разбор строки перечисления без строки в куче: значения IDL короткие —
/// стековый буфер (длиннее — `Cow::Owned`).
fn enum_parse<T>(scope: &mut Scope<'_, '_>, s: Local<v8::String>, parse: fn(&str) -> Option<T>) -> Option<T> {
    let mut buf = [std::mem::MaybeUninit::<u8>::uninit(); 64];
    parse(&s.to_rust_cow_lossy(scope, &mut buf))
}

/// `sequence<T>` и `FrozenArray<T>` (WebIDL §3.2.21): протокол итератора,
/// элементы — `each` по порядку. Массив (`IsArray`, не прокси) — как Blink
/// `NativeValueTraits<IDLSequence<T>>` (crbug.com/715122,
/// `CreateIDLSequenceFromV8ArraySlow`): `Get(i)` по индексам, пока `i < length`
/// (длина читается на каждом шаге), `@@iterator` не читается. Длина массива до
/// обхода больше `MAX_ALLOCATION / elem` (`elem` — размер элемента вектора Blink,
/// считает генератор) — сразу `RangeError` без чтения элементов, как
/// `CreateIDLSequenceFromV8ArraySlow` (`Vector::MaxCapacity()`).
pub fn sequence<'s, T>(
    scope: &mut Scope<'s, '_>,
    v: Local<'s, Value>,
    ctx: &Ctx,
    elem: usize,
    mut each: impl FnMut(&mut Scope<'s, '_>, Local<'s, Value>) -> Fallible<T>,
) -> Fallible<Vec<T>> {
    if let Ok(arr) = Local::<v8::Array>::try_from(v) {
        if arr.length() as usize > MAX_ALLOCATION / elem {
            return Err(ctx.range_error("Array length exceeds supported limit."));
        }
        let mut out = Vec::new();
        let mut i = 0;
        while i < arr.length() {
            let item = arr.get_index(scope, i).ok_or(Error::Thrown)?;
            out.push(each(scope, item)?);
            i += 1;
        }
        return Ok(out);
    }
    let obj: Local<v8::Object> = v
        .try_into()
        .map_err(|_| ctx.type_error("The provided value cannot be converted to a sequence."))?;
    // Тексты Chrome 157: метода нет — «must have a callable», не вызываемый — «must be».
    let method = iterator_method(scope, obj, ctx)?
        .ok_or_else(|| ctx.type_error("The object must have a callable @@iterator property."))?;
    sequence_with(scope, obj, method, ctx, each)
}

/// `GetMethod(obj, @@iterator)` (ECMAScript §7.3.10; WebIDL §3.2.24 шаг 9.1 у
/// объединения с последовательностью): `undefined`/`null` — `None`, не вызываемое —
/// `TypeError` Chrome 157 `@@iterator must be a callable.`.
pub fn iterator_method<'s>(
    scope: &mut Scope<'s, '_>,
    obj: Local<'s, v8::Object>,
    ctx: &Ctx,
) -> Fallible<Option<Local<'s, v8::Function>>> {
    let key = v8::Symbol::get_iterator(scope);
    let method = obj.get(scope, key.into()).ok_or(Error::Thrown)?;
    if method.is_null_or_undefined() {
        return Ok(None);
    }
    method
        .try_into()
        .map(Some)
        .map_err(|_| ctx.type_error("@@iterator must be a callable."))
}

/// Различающий аргумент перегрузки с последовательностью (WebIDL §3.6, шаг 12.9):
/// объект с `@@iterator`. Как диспетчер Blink (`IsArray() || IsEsIterableObject`):
/// массив — без чтения `@@iterator`; исключение геттера пробрасывается, не
/// вызываемый метод — `TypeError` Chrome 157 `@@iterator must be a function`.
/// Преобразование аргумента затем читает `@@iterator` заново (у не-массива), как Blink.
pub fn is_iterable<'s>(scope: &mut Scope<'s, '_>, v: Local<'s, Value>, ctx: &Ctx) -> Fallible<bool> {
    if v.is_array() {
        return Ok(true);
    }
    let Ok(obj) = Local::<v8::Object>::try_from(v) else {
        return Ok(false);
    };
    let key = v8::Symbol::get_iterator(scope);
    let method = obj.get(scope, key.into()).ok_or(Error::Thrown)?;
    if method.is_null_or_undefined() {
        return Ok(false);
    }
    if !method.is_function() {
        return Err(ctx.type_error("@@iterator must be a function"));
    }
    Ok(true)
}

/// WebIDL «create a sequence from an iterable» (§3.2.21) с уже полученным методом
/// `@@iterator` (он не читается второй раз: чтение наблюдаемо).
pub fn sequence_with<'s, T>(
    scope: &mut Scope<'s, '_>,
    obj: Local<'s, v8::Object>,
    method: Local<'s, v8::Function>,
    ctx: &Ctx,
    mut each: impl FnMut(&mut Scope<'s, '_>, Local<'s, Value>) -> Fallible<T>,
) -> Fallible<Vec<T>> {
    let iter = method.call(scope, obj.into(), &[]).ok_or(Error::Thrown)?;
    let iter: Local<v8::Object> = iter
        .try_into()
        .map_err(|_| ctx.type_error("Iterator object must be an object."))?;
    let k = name(scope, "next");
    let next = iter.get(scope, k.into()).ok_or(Error::Thrown)?;
    let next: Local<v8::Function> = next
        .try_into()
        .map_err(|_| ctx.type_error("Expected next() function on iterator."))?;
    let done_key = name(scope, "done");
    let value_key = name(scope, "value");
    let mut out = Vec::new();
    loop {
        let r = next.call(scope, iter.into(), &[]).ok_or(Error::Thrown)?;
        let r: Local<v8::Object> = r
            .try_into()
            .map_err(|_| ctx.type_error("Expected iterator.next() to return an Object."))?;
        let done = r.get(scope, done_key.into()).ok_or(Error::Thrown)?;
        if done.boolean_value(scope) {
            return Ok(out);
        }
        let item = r.get(scope, value_key.into()).ok_or(Error::Thrown)?;
        out.push(each(scope, item)?);
    }
}

/// `record<K, V>` (WebIDL §3.2.23): не объект — `TypeError` (текст Blink
/// `NativeValueTraits<IDLRecord>` по памяти, эталоном не подтверждён).
pub fn record<'s, K: Eq + std::hash::Hash + Clone, V>(
    scope: &mut Scope<'s, '_>,
    v: Local<'s, Value>,
    ctx: &Ctx,
    key: impl FnMut(&mut Scope<'s, '_>, Local<'s, Value>) -> Fallible<K>,
    value: impl FnMut(&mut Scope<'s, '_>, Local<'s, Value>) -> Fallible<V>,
) -> Fallible<Vec<(K, V)>> {
    let obj: Local<v8::Object> = v
        .try_into()
        .map_err(|_| ctx.type_error("Only objects can be converted to record<K,V> types"))?;
    record_object(scope, obj, key, value)
}

/// `record<K, V>` из объекта (WebIDL §3.2.23 шаги 2–5): ключи `[[OwnPropertyKeys]]`
/// (строки и символы, ловушка прокси исполняется), для каждого — `[[GetOwnProperty]]`;
/// перечислимый — ключ как `K` (символ — `TypeError`), `Get`, значение как `V`.
/// Совпавший после преобразования ключ (`USVString`: одиночные суррогаты) заменяет
/// значение на прежнем месте (как Chrome 157); поиск — по хешу, весь разбор линеен.
/// Исключения JS — наружу как есть.
pub fn record_object<'s, K: Eq + std::hash::Hash + Clone, V>(
    scope: &mut Scope<'s, '_>,
    obj: Local<'s, v8::Object>,
    mut key: impl FnMut(&mut Scope<'s, '_>, Local<'s, Value>) -> Fallible<K>,
    mut value: impl FnMut(&mut Scope<'s, '_>, Local<'s, Value>) -> Fallible<V>,
) -> Fallible<Vec<(K, V)>> {
    let keys = glue::own_keys(scope, obj).ok_or(Error::Thrown)?;
    let mut out: Vec<(K, V)> = Vec::new();
    let mut at: std::collections::HashMap<K, usize> = std::collections::HashMap::new();
    for i in 0..keys.length() {
        let k = keys.get_index(scope, i).ok_or(Error::Thrown)?;
        if !glue::own_enumerable(scope, obj, k).ok_or(Error::Thrown)? {
            continue;
        }
        let typed_key = key(scope, k)?;
        let v = obj.get(scope, k).ok_or(Error::Thrown)?;
        let typed_value = value(scope, v)?;
        match at.get(&typed_key) {
            Some(&j) => out[j].1 = typed_value,
            None => {
                at.insert(typed_key.clone(), out.len());
                out.push((typed_key, typed_value));
            }
        }
    }
    Ok(out)
}

/// `record<K, V>` → JS (WebIDL §3.2.23): новый обычный объект, `CreateDataProperty`
/// по порядку.
pub fn record_to_js<'s>(scope: &mut Scope<'s, '_>, pairs: &[(&str, Local<'s, Value>)]) -> Fallible<Local<'s, Value>> {
    let o = v8::Object::new(scope);
    for (k, v) in pairs {
        put(scope, o, k, *v)?;
    }
    Ok(o.into())
}

/// Массив JS из значений (`sequence<T>`).
pub fn array<'s>(scope: &mut Scope<'s, '_>, items: &[Local<'s, Value>]) -> Local<'s, Value> {
    v8::Array::new_with_elements(scope, items).into()
}

/// Замороженный массив JS из значений (`FrozenArray<T>`, WebIDL «create a frozen
/// array»).
pub fn frozen_array<'s>(scope: &mut Scope<'s, '_>, items: &[Local<'s, Value>]) -> Fallible<Local<'s, Value>> {
    glue::frozen_array(scope, items).map(Into::into).ok_or(Error::Thrown)
}

/// Значение атрибута `[SaveSameObject]`/`[CachedAttribute]`: запоминается на обёртке
/// `this` под ключом `I.member` (`glue::set_cached`) любым, в том числе `undefined`
/// (Blink `V8PrivateProperty::Symbol::Set` значения возврата); запомненное `undefined` —
/// «нет значения» ([`kept`]).
pub fn keep<'s>(
    scope: &mut Scope<'s, '_>,
    this: Local<'s, v8::Object>,
    key: &'static str,
    v: Local<'s, Value>,
) -> Local<'s, Value> {
    glue::set_cached(scope, this, key, v);
    v
}

/// Запомненное [`keep`] значение, кроме `undefined` (Blink `GetOrUndefined` и
/// `IsUndefined` перед ранним возвратом).
pub fn kept<'s>(scope: &mut Scope<'s, '_>, this: Local<'s, v8::Object>, key: &'static str) -> Option<Local<'s, Value>> {
    glue::cached(scope, this, key).filter(|v| !v.is_undefined())
}

/// Член словаря-исхода (WebIDL §3.2.17): `CreateDataProperty(o, key, v)`.
pub fn put<'s>(
    scope: &mut Scope<'s, '_>,
    o: Local<'s, v8::Object>,
    key: &str,
    v: Local<'s, Value>,
) -> Fallible<()> {
    let k = name(scope, key);
    o.create_data_property(scope, k.into(), v).ok_or(Error::Thrown)?;
    Ok(())
}

/// Операция `Promise<T>` с `pending` манифеста: тело возвращает промис реализации
/// (`untra_js::JsPromise`, исполнит его позже); ошибка — как у [`promise`]:
/// новый отклонённый промис.
pub fn promise_pending<'s>(
    scope: &mut Scope<'s, '_>,
    body: impl FnOnce(&mut Scope<'s, '_>) -> Fallible<Local<'s, Value>>,
) -> Fallible<Option<Local<'s, Value>>> {
    let outcome = {
        v8::tc_scope!(let tc, scope);
        match body(tc) {
            Ok(v) => Ok(v),
            Err(Error::Thrown) => match tc.exception() {
                Some(e) if tc.can_continue() => Err(e),
                _ => {
                    tc.rethrow();
                    return Err(Error::Thrown);
                }
            },
            Err(e) => Err(error_value(tc, e)),
        }
    };
    match outcome {
        Ok(p) => Ok(Some(p)),
        Err(e) => {
            let resolver = v8::PromiseResolver::new(scope).ok_or(Error::Thrown)?;
            resolver.reject(scope, e);
            Ok(Some(resolver.get_promise(scope).into()))
        }
    }
}

/// Член с типом `Promise<T>` (WebIDL §3.7.6, §3.7.7): исход `body` — значение
/// или ошибка, в том числе уже брошенное исключение, — становится
/// исполненным или отклонённым промисом; исключения из члена не выходят. Промис
/// нестатического члена — в realm получателя `recv` (ADR 039), статического — в
/// текущем.
pub fn promise<'s>(
    scope: &mut Scope<'s, '_>,
    recv: Option<Local<'s, v8::Object>>,
    body: impl FnOnce(&mut Scope<'s, '_>) -> Fallible<Local<'s, Value>>,
) -> Fallible<Option<Local<'s, Value>>> {
    let resolver = match recv {
        Some(o) => in_realm(scope, o, |s| v8::PromiseResolver::new(s)),
        None => v8::PromiseResolver::new(scope),
    }
    .ok_or(Error::Thrown)?;
    let outcome = {
        v8::tc_scope!(let tc, scope);
        match body(tc) {
            Ok(v) => Ok(v),
            Err(Error::Thrown) => match tc.exception() {
                Some(e) if tc.can_continue() => Err(e),
                _ => {
                    tc.rethrow();
                    return Err(Error::Thrown);
                }
            },
            Err(e) => Err(error_value(tc, e)),
        }
    };
    match outcome {
        Ok(v) => resolver.resolve(scope, v),
        Err(e) => resolver.reject(scope, e),
    };
    Ok(Some(resolver.get_promise(scope).into()))
}

// --- Операции ECMAScript для пользовательских элементов (`untra-dom`, HTML §4.13) ---

/// ECMAScript `IsConstructor(f)` (Blink `CallbackFunctionBase::IsConstructor`).
pub fn is_constructor(f: JsFunction<'_>) -> bool {
    glue::function_local(f).is_constructor()
}

/// ECMAScript `Construct(f)` без аргументов (Blink `V8CustomElementConstructor::Construct`):
/// исключение ловится и возвращается с местом броска.
pub fn construct<'s>(
    cx: &mut untra_js::Scope<'s, '_>,
    f: JsFunction<'s>,
) -> Result<untra_js::JsValue<'s>, untra_js::Caught<'s>> {
    let r = {
        let scope = glue::pin(cx);
        v8::tc_scope!(let tc, scope);
        match glue::function_local(f).new_instance(tc, &[]) {
            Some(o) => Ok(glue::js_value(o.into())),
            None => {
                let e = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
                let m = tc.message();
                Err(glue::caught(e, m))
            }
        }
    };
    // Как после `JsFunction::call_caught`: стек JS опустел — контрольная точка микрозадач.
    glue::microtask_checkpoint(glue::pin(cx));
    r
}

/// ECMAScript `ToBoolean(v)` (Blink `NativeValueTraits<IDLBoolean>`; не бросает).
pub fn to_boolean<'s>(cx: &mut untra_js::Scope<'s, '_>, v: untra_js::JsValue<'s>) -> bool {
    let scope = glue::pin(cx);
    glue::value_local(v).boolean_value(scope)
}

/// `sequence<DOMString>` значения `v` (Blink `NativeValueTraits<IDLSequence<IDLString>>`)
/// внутри операции `member` интерфейса `iface`. Текст ошибки — без префикса места: его
/// добавляет клей этой операции.
pub fn string_sequence<'s>(
    cx: &mut untra_js::Scope<'s, '_>,
    v: untra_js::JsValue<'s>,
    iface: &str,
    member: &str,
) -> Fallible<Vec<String>> {
    let scope = glue::pin(cx);
    let ctx = Ctx::op(iface, member);
    // Размер `String` Blink — один указатель.
    let r = sequence(scope, glue::value_local(v), &ctx, 8, |s, item| string(s, item, &ctx));
    let prefix = format!("{}: ", ctx.prefix());
    let cut = |m: String| match m.strip_prefix(&prefix) {
        Some(rest) => rest.to_owned(),
        None => m,
    };
    r.map_err(|e| match e {
        Error::Type(m) => Error::Type(cut(m)),
        Error::Range(m) => Error::Range(cut(m)),
        e => e,
    })
}

/// HTML «perform a microtask checkpoint», если стек JS пуст (разборщик перед конструктором
/// пользовательского элемента); внутри вызова из JS — ничего.
pub fn microtask_checkpoint(cx: &mut untra_js::Scope<'_, '_>) {
    glue::microtask_checkpoint(glue::pin(cx));
}
