//! Перехватчики коллекций (WebIDL §3.9 «legacy platform objects»): индексные и
//! именованные свойства экземпляров шаблона интерфейса. Сырые колбэки V8
//! (`PropertyCallbackArguments`, `ReturnValue`, `Intercepted`,
//! `PropertyDescriptor`) строит только ядро; тело клея — методы
//! [`Collection`] — исполняется по правилам `guard`: вложенная область, стек
//! корней усекается, паника — исключение `Error`, `Err` — исключение.
//!
//! Семантика (без сеттеров и удалителей; именованные — ниже):
//! - индексы `0..length` — свойства данных `{writable: false, enumerable: true,
//!   configurable: true}`; за границей — обычный поиск (`undefined`);
//! - присваивание индексу и `defineProperty` с индексом — отказ (§3.9.2, §3.9.3:
//!   у объекта без индексного сеттера любой индекс не определяется): в строгом
//!   режиме и у `Object.defineProperty` — `TypeError` с текстом Blink, иначе тихо, исход
//!   `true` (как у Blink); `delete` поддержанного индекса — `false` (в строгом режиме —
//!   `TypeError` Blink), иного — `true`;
//!   индексного запроса атрибутов нет (как у Blink): атрибуты по геттеру V8 —
//!   `DONT_ENUM`, поэтому `propertyIsEnumerable(индекс)` — `false`, а [[Set]] с
//!   иным получателем (наследник, `Reflect.set` с чужим получателем) определяет
//!   свойство на получателе;
//! - имена — `{writable: false, enumerable: !LegacyUnenumerableNamedProperties,
//!   configurable: true}`; без `[LegacyOverrideBuiltIns]` не затеняют собственные
//!   свойства и свойства прототипа (`NON_MASKING` V8 — «named property visibility»);
//!   присваивание, `defineProperty` и `delete` поддержанного имени — такой же отказ, иное
//!   имя — обычный объект;
//! - ключи (`Object.keys`, `getOwnPropertyNames`, `for…in`): индексы, затем
//!   собственные свойства и имена — порядок сборщика ключей V8 (как в Chrome);
//! - `getOwnPropertyDescriptor` — колбэк дескриптора, как у Blink: без
//!   `[LegacyOverrideBuiltIns]` имя, найденное в цепочке прототипов, не описывается
//!   (у V8 собственный поиск `NON_MASKING` прототипы не смотрит).
//!
//! Индексный сеттер ([`Collection::INDEXED_SETTER`]): индексы `writable: true`;
//! [[Set]] с получателем — самим объектом — вызывает сеттер для любого индекса,
//! в том числе за `length` (§3.9.2); `defineProperty` дескриптором доступа —
//! отказ, иным — сеттер со значением (`undefined` без `[[Value]]`, как Blink;
//! §3.9.3); `delete` — как без сеттера
//! (индексных удалителей в WebIDL нет, §3.9.4).
//!
//! Именованный сеттер ([`Collection::NAMED_SETTER`]): имена `writable: true`;
//! [[Set]] с получателем — самим объектом — вызывает сеттер для любой строки
//! (символ — обычный `[[Set]]`: перехватчик только строковый), иначе обычный
//! `[[Set]]` (§3.9.2); `defineProperty` дескриптором доступа — отказ, иным —
//! сеттер со значением (`undefined` без `[[Value]]`). Ответ сеттера
//! [`Intercept::DidNotIntercept`] (Blink `NamedPropertySetterResult::kDidNotIntercept`)
//! — перехвата нет: обычные `[[Set]]` и `[[DefineOwnProperty]]`; без
//! `[LegacyOverrideBuiltIns]` имя собственного свойства — обычный объект
//! (§3.9.3). Именованный удалитель ([`Collection::NAMED_DELETER`]): `delete`
//! поддержанного имени вызывает его, исход — его ответ (§3.9.4).
//! У коллекции только с именами ключ-индекс (`m[0]`, `m["0"]`) — тоже имя:
//! индексный перехватчик передаёт его именованным телам строкой, как Blink.
//!
//! Объект именованных свойств ([`Collection::NAMED_PROPERTIES_OBJECT`], WebIDL
//! §3.7.4, `WindowProperties` Blink): только именованный геттер — без запроса
//! атрибутов и перечислителя (`getOwnPropertyNames` пуст), поэтому найденное имя
//! описано `{writable: true, enumerable: false, configurable: true}` и запись в
//! объект с ним в цепочке прототипов (`foo = 1` на глобальном) — свойство самого
//! получателя; `defineProperty` и присваивание самому объекту — отказ, `delete`
//! (кроме собственного свойства) — `false`; в строгом режиме и у
//! `Object.defineProperty` — `TypeError` Blink («Named property setter is not
//! supported.», «Named property deleter is not supported.»). Индексных свойств
//! нет, но ключ-индекс (`p[0]`, `'0' in p`) — имя: индексный перехватчик без
//! запроса и перечислителя передаёт его именованным телам строкой, как
//! `WindowProperties` Blink (именованный — `ONLY_INTERCEPT_STRINGS`).
//!
//! `[NotEnumerable]` у именованного геттера ([`Collection::NAMED_NOT_ENUMERABLE`],
//! Blink `bind_gen/interface.py`: `StyleSheetList`, `HTMLFormElement`,
//! `HTMLEmbedElement`, `HTMLObjectElement`): именованный перехватчик без запроса
//! атрибутов и перечислителя — имена не перечисляются (`Object.keys`,
//! `getOwnPropertyNames`, `for…in`), атрибуты имени V8 берёт из геттера
//! (`DONT_ENUM`, не `READ_ONLY`: `propertyIsEnumerable` — `false`, [[Set]] с иным
//! получателем определяет свойство на нём), дескриптор — `enumerable: false`; без
//! именованного удалителя `delete` имени не перехватывается (обычное удаление:
//! `true`, имя остаётся), как у Blink («нет простого способа узнать видимость»).

use crate::callback::{Fallible, data_u32, protect, throw};
use crate::Error;
use std::cell::Cell;
use v8::{
    Intercepted, Local, MapFnTo, Name, Object, PinScope, PropertyCallbackArguments,
    PropertyDescriptor, ReturnValue, Value,
};

/// Исход именованного сеттера (Blink `NamedPropertySetterResult`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intercept {
    /// Перехвачено (успешно или нет): V8 обычную запись не выполняет.
    Intercepted,
    /// Не перехвачено: обычная запись (`[[Set]]`, `[[DefineOwnProperty]]`).
    DidNotIntercept,
}

/// Тело коллекции клея: ответы на запросы перехватчиков объекта `holder`
/// (обёртка, на которой стоит перехватчик). `data` — число, заданное при
/// установке ([`crate::glue::collection`]); странице не видно. Объект без
/// данных Rust (пустой экземпляр) — длина 0 и нет имён.
pub trait Collection: 'static {
    /// Имя интерфейса (приставка текста отказа, сообщения ядра о неверной установке).
    const INTERFACE: &'static str;
    /// Индексные свойства (индексный геттер в IDL).
    const INDEXED: bool;
    /// Именованные свойства (именованный геттер в IDL).
    const NAMED: bool;
    /// Имена перечислимы (нет `[LegacyUnenumerableNamedProperties]`).
    const NAMED_ENUMERABLE: bool = true;
    /// `[NotEnumerable]` у именованного геттера (семантика — в описании модуля):
    /// только с [`Self::NAMED`], не у объекта именованных свойств; имена не
    /// перечисляются и при [`Self::NAMED_ENUMERABLE`].
    const NAMED_NOT_ENUMERABLE: bool = false;
    /// `[LegacyOverrideBuiltIns]`: имена затеняют собственные свойства и свойства
    /// прототипа.
    const OVERRIDE_BUILTINS: bool = false;
    /// Индексный сеттер в IDL ([`Self::indexed_set`]); только при [`Self::INDEXED`].
    const INDEXED_SETTER: bool = false;
    /// Именованный сеттер в IDL ([`Self::named_set`]).
    const NAMED_SETTER: bool = false;
    /// Именованный удалитель в IDL ([`Self::named_delete`]).
    const NAMED_DELETER: bool = false;
    /// Объект именованных свойств (WebIDL §3.7.4, `WindowProperties` Blink; семантика —
    /// в описании модуля): только с [`Self::NAMED`], без [`Self::INDEXED`], сеттеров,
    /// удалителя и `[LegacyOverrideBuiltIns]`; из тел нужны [`Self::named`]
    /// (ключ-индекс — строкой; [`Self::names`] не зовётся).
    const NAMED_PROPERTIES_OBJECT: bool = false;

    /// Число элементов: поддержанные индексы — `0..n`.
    fn length<'s>(scope: &mut PinScope<'s, '_>, holder: Local<'s, Object>, data: u32) -> Fallible<u32> {
        let _ = (scope, holder, data);
        Ok(0)
    }

    /// Элемент `index` (`index < length` проверено ядром); `None` — `null` страницы.
    fn item<'s>(
        scope: &mut PinScope<'s, '_>,
        holder: Local<'s, Object>,
        index: u32,
        data: u32,
    ) -> Fallible<Option<Local<'s, Value>>> {
        let _ = (scope, holder, index, data);
        Ok(None)
    }

    /// Поддержанные имена в порядке спецификации интерфейса.
    fn names<'s>(scope: &mut PinScope<'s, '_>, holder: Local<'s, Object>, data: u32) -> Fallible<Vec<String>> {
        let _ = (scope, holder, data);
        Ok(Vec::new())
    }

    /// Поддержано ли имя `name` (WebIDL «is a supported property name»; Blink —
    /// `NamedPropertyQuery` через проверку имени, а не перечень). По умолчанию —
    /// поиск в [`Collection::names`] (O(n) с копией имён на каждый запрос: перехватчики
    /// `query`/`definer`/`deleter` зовутся на каждый ключ `Object.keys`, `for…in`,
    /// `in`); интерфейс с быстрой проверкой (хранилище) переопределяет — набор имён
    /// обязан совпадать с `names`.
    fn has_name<'s>(scope: &mut PinScope<'s, '_>, holder: Local<'s, Object>, name: &str, data: u32) -> Fallible<bool> {
        Ok(Self::names(scope, holder, data)?.iter().any(|n| n == name))
    }

    /// Элемент с именем `name`; `None` — имя не поддержано.
    fn named<'s>(
        scope: &mut PinScope<'s, '_>,
        holder: Local<'s, Object>,
        name: &str,
        data: u32,
    ) -> Fallible<Option<Local<'s, Value>>> {
        let _ = (scope, holder, name, data);
        Ok(None)
    }

    /// Индексный сеттер: `index` (любой, не только `< length`) получает `value`
    /// (при [`Self::INDEXED_SETTER`]).
    fn indexed_set<'s>(
        scope: &mut PinScope<'s, '_>,
        holder: Local<'s, Object>,
        index: u32,
        value: Local<'s, Value>,
        data: u32,
    ) -> Fallible<()> {
        let _ = (scope, holder, index, value, data);
        Ok(())
    }

    /// Именованный сеттер: `name` получает `value` (при [`Self::NAMED_SETTER`]);
    /// [`Intercept::DidNotIntercept`] — запись обычная (сеттер ничего не сделал).
    fn named_set<'s>(
        scope: &mut PinScope<'s, '_>,
        holder: Local<'s, Object>,
        name: &str,
        value: Local<'s, Value>,
        data: u32,
    ) -> Fallible<Intercept> {
        let _ = (scope, holder, name, value, data);
        Ok(Intercept::Intercepted)
    }

    /// Именованный удалитель поддержанного `name` (при [`Self::NAMED_DELETER`]);
    /// `false` — удалить не удалось (исход `delete`).
    fn named_delete<'s>(scope: &mut PinScope<'s, '_>, holder: Local<'s, Object>, name: &str, data: u32) -> Fallible<bool> {
        let _ = (scope, holder, name, data);
        Ok(true)
    }
}

/// Атрибуты свойства для запроса V8 (`PropertyAttribute`): 1 — `READ_ONLY`,
/// 2 — `DONT_ENUM`.
const READ_ONLY: i32 = 1;
const DONT_ENUM: i32 = 2;

/// Тело перехватчика по правилам `guard`: `Ok(true)` — перехвачено, `Ok(false)` —
/// нет (без побочных эффектов); ошибка и паника — исключение, перехвачено.
macro_rules! intercept {
    ($scope:ident, |$s:ident| $body:block) => {{
        let hit = Cell::new(Intercepted::kYes);
        protect($scope, |scope| {
            v8::scope!(let $s, scope);
            #[allow(clippy::redundant_closure_call)]
            let r: Fallible<bool> = (|| -> Fallible<bool> { $body })();
            match r {
                Ok(true) => {}
                Ok(false) => hit.set(Intercepted::kNo),
                Err(e) => throw($s, e),
            }
        });
        hit.get()
    }};
}

/// Каким перехватчиком V8 пришёл ключ: от этого — приставка текста отказа (у коллекции
/// только с именами ключ-индекс именованным телам передаёт индексный перехватчик).
#[derive(Clone, Copy)]
enum At<'a> {
    Index(u32),
    Name(&'a str),
}

/// Отказ записи и определения (§3.9.2, §3.9.3), как у Blink (`bind_gen/interface.py`): в
/// строгом режиме и у `Object.defineProperty` — `TypeError` с текстом `why` и приставкой
/// `ExceptionContext` Blink, иначе перехвачено с исходом V8 по умолчанию (`true`, ничего
/// не сделано).
fn refuse<C: Collection>(
    s: &mut PinScope<'_, '_>,
    args: &PropertyCallbackArguments<'_>,
    at: At<'_>,
    why: &str,
) -> Fallible<bool> {
    if !should_throw(s, args) {
        return Ok(true);
    }
    let i = C::INTERFACE;
    Err(Error::Type(match at {
        At::Index(n) => format!("Failed to set an indexed property [{n}] on '{i}': {why}"),
        At::Name(n) => format!("Failed to set a named property '{n}' on '{i}': {why}"),
    }))
}

/// Отказ удаления (§3.9.4), как у Blink: исход `false`, в строгом режиме — `TypeError`.
fn refuse_delete<C: Collection>(
    s: &mut PinScope<'_, '_>,
    args: &PropertyCallbackArguments<'_>,
    rv: &mut ReturnValue<'_, v8::Boolean>,
    at: At<'_>,
    why: &str,
) -> Fallible<bool> {
    rv.set_bool(false);
    if !should_throw(s, args) {
        return Ok(true);
    }
    let i = C::INTERFACE;
    Err(Error::Type(match at {
        At::Index(n) => format!("Failed to delete an indexed property [{n}] from '{i}': {why}"),
        At::Name(n) => format!("Failed to delete a named property '{n}' from '{i}': {why}"),
    }))
}

const NO_NAMED_SETTER: &str = "Named property setter is not supported.";
const NO_NAMED_DELETER: &str = "Named property deleter is not supported.";
const NO_ACCESSORS: &str = "Accessor properties are not allowed.";

// `v8::internal::ShouldThrowOnError(Isolate*)` — экспорт V8 (`include/v8-internal.h`):
// им `PropertyCallbackInfo<T>::ShouldThrowOnError` решает режим «по коду вызова».
// Через прослойку `v8_api.cc` (ADR 057).
unsafe extern "C" {
    fn untra_should_throw_on_error(isolate: *mut std::ffi::c_void) -> bool;
}

/// Сдвиг тега Smi в слоте `Address`: 31-битные Smi сжатия указателей (`SmiTagging<4>`:
/// `kSmiTagSize` 1, `kSmiShiftSize` 0). Сжатие включено всегда: манифест крейта требует
/// у `v8` признак `v8_enable_pointer_compression` (признаки только складываются,
/// выключить его сборкой нельзя), а оно есть лишь на 64-битных целях — проверка ниже.
const SMI_SHIFT: u32 = 1;
const _: () = assert!(
    size_of::<usize>() == 8,
    "сжатие указателей V8 (31-битные Smi, SMI_SHIFT) — только на 64-битных целях"
);

/// `PropertyCallbackInfo<T>::ShouldThrowOnError()` перехватчика записи, определения
/// или удаления (`include/v8-function-callback.h`): строгий режим, `Object.defineProperty`
/// — `true`, `Reflect.*` — `false`. Метод крейта `v8` отвечает `false` всегда (его
/// привязка читает `PropertyCallbackInfo<Value>`, у которого режима нет), поэтому
/// слоты читаются так же, как в заголовке: `args_[kShouldThrowOnErrorIndex]` — сразу
/// за `args_[kHolderIndex]`, на который указывает хендл `holder()`, `args_[kIsolateIndex]`
/// — на три слота раньше. Раскладка сверяется по изоляту в слоте; иное — паника
/// (исключение `Error` у вызывающего), а не догадка.
fn should_throw(scope: &mut PinScope<'_, '_>, args: &PropertyCallbackArguments<'_>) -> bool {
    // Значения слота — Smi `kDontThrow`/`kThrowOnError`/`kInferShouldThrowMode` (0/1/2).
    const DONT_THROW: usize = 0;
    const THROW: usize = 1 << SMI_SHIFT;
    const INFER: usize = 2 << SMI_SHIFT;
    let holder = args.holder();
    // Адрес слота — значение самого хендла, а не ссылки на `Object` (тип нулевого
    // размера: указатель из неё не покрывает соседние слоты).
    // SAFETY: `Local` — `#[repr(C)]` из `NonNull<T>` и `PhantomData` (крейт `v8`
    // 152.2.0, `src/handle.rs`): первое поле по смещению 0, размер — указатель.
    let slot: *const usize = unsafe { std::ptr::read((&raw const holder).cast::<*const usize>()) };
    // SAFETY: `holder()` — `Local::FromSlot(&args_[kHolderIndex])` (`HolderV2`): указатель
    // пришёл из V8 и указывает в массив `args_`; у перехватчика записи он полный
    // (`kFullArgsLength`): слоты `kIsolateIndex` (= `kHolderIndex - 3`) и
    // `kShouldThrowOnErrorIndex` (= `kHolderIndex + 1`) в нём.
    let (isolate, mode) = unsafe { (*slot.sub(3), *slot.add(1)) };
    // SAFETY: `UnsafeRawIsolatePtr` — `repr(transparent)` над указателем изолята.
    let own: *mut std::ffi::c_void = unsafe { std::mem::transmute(scope.as_raw_isolate_ptr()) };
    assert!(isolate == own as usize, "раскладка PropertyCallbackInfo не та: изолят не в своём слоте");
    match mode {
        DONT_THROW => false,
        THROW => true,
        // SAFETY: изолят текущий (сверен выше); функция только читает его кадры.
        INFER => unsafe { untra_should_throw_on_error(own) },
        m => panic!("раскладка PropertyCallbackInfo не та: режим {m:#x}"),
    }
}

/// Отказ объекта именованных свойств (Blink `WindowProperties`): в строгом режиме —
/// `TypeError` с текстом Blink, иначе перехвачено с исходом V8 по умолчанию
/// (`true`, ничего не сделано), как у Blink. `delete` — исход `false`.
fn npo_refuse(
    s: &mut PinScope<'_, '_>,
    args: &PropertyCallbackArguments<'_>,
    rv: &mut ReturnValue<'_, v8::Boolean>,
    deleter: bool,
) -> Fallible<bool> {
    if deleter {
        rv.set_bool(false);
    }
    if should_throw(s, args) {
        return Err(Error::Type(if deleter { NO_NAMED_DELETER } else { NO_NAMED_SETTER }.into()));
    }
    Ok(true)
}

fn key_string<'s>(scope: &mut PinScope<'s, '_>, key: Local<'s, Name>) -> String {
    key.to_rust_string_lossy(scope)
}

fn has_name<'s, C: Collection>(scope: &mut PinScope<'s, '_>, holder: Local<'s, Object>, name: &str, data: u32) -> Fallible<bool> {
    C::has_name(scope, holder, name, data)
}

fn indexed_getter<'s, C: Collection>(
    scope: &mut PinScope<'s, '_>,
    index: u32,
    args: PropertyCallbackArguments<'s>,
    mut rv: ReturnValue<'_, Value>,
) -> Intercepted {
    intercept!(scope, |s| {
        let (h, d) = (args.holder(), data_u32(args.data())?);
        if !C::INDEXED {
            return get_name::<C>(s, h, &index.to_string(), d, &mut rv);
        }
        if index >= C::length(s, h, d)? {
            return Ok(false);
        }
        match C::item(s, h, index, d)? {
            Some(v) => rv.set(v),
            None => rv.set_null(),
        }
        Ok(true)
    })
}

/// §3.9.2 [[Set]]: с индексным сеттером — сеттер (V8 зовёт перехватчик записи
/// только у получателя — самого объекта; иной получатель — обычный `[[Set]]`).
/// Без него `OrdinarySetWithOwnDescriptor` закончится `[[DefineOwnProperty]]`,
/// который индекс не определяет: отказ для любого индекса. Коллекция только с
/// именами — ключ как имя.
fn indexed_setter<'s, C: Collection>(
    scope: &mut PinScope<'s, '_>,
    index: u32,
    value: Local<'s, Value>,
    args: PropertyCallbackArguments<'s>,
    mut rv: ReturnValue<'_, v8::Boolean>,
) -> Intercepted {
    intercept!(scope, |s| {
        if C::INDEXED_SETTER {
            C::indexed_set(s, args.holder(), index, value, data_u32(args.data())?)?;
            rv.set_bool(true);
            return Ok(true);
        }
        if C::INDEXED {
            return refuse::<C>(s, &args, At::Index(index), "Indexed property setter is not supported.");
        }
        set_name::<C>(s, At::Index(index), &index.to_string(), value, &args, &mut rv)
    })
}

/// §3.9.3 [[DefineOwnProperty]]: дескриптор доступа или нет индексного сеттера —
/// отказ ([`refuse`]); иначе сеттер со значением дескриптора (`undefined` без `[[Value]]`, в
/// том числе у общего дескриптора — как Blink: отказ только при `get`/`set`).
fn indexed_definer<'s, C: Collection>(
    scope: &mut PinScope<'s, '_>,
    index: u32,
    desc: &PropertyDescriptor,
    args: PropertyCallbackArguments<'s>,
    mut rv: ReturnValue<'_, v8::Boolean>,
) -> Intercepted {
    intercept!(scope, |s| {
        if C::INDEXED {
            if desc.has_get() || desc.has_set() {
                return refuse::<C>(s, &args, At::Index(index), NO_ACCESSORS);
            }
            if !C::INDEXED_SETTER {
                return refuse::<C>(s, &args, At::Index(index), "Index property setter is not supported.");
            }
            let value = if desc.has_value() { desc.value() } else { v8::undefined(s).into() };
            // Значение дескриптора живёт не дольше колбэка: свой хэндл в области `s`.
            let value = Local::new(s, value);
            C::indexed_set(s, args.holder(), index, value, data_u32(args.data())?)?;
            rv.set_bool(true);
            return Ok(true);
        }
        define_name::<C>(s, At::Index(index), &index.to_string(), desc, &args, &mut rv)
    })
}

/// §3.9.4 [[Delete]]: поддержанный индекс — `false`, иной — `true`.
fn indexed_deleter<'s, C: Collection>(
    scope: &mut PinScope<'s, '_>,
    index: u32,
    args: PropertyCallbackArguments<'s>,
    mut rv: ReturnValue<'_, v8::Boolean>,
) -> Intercepted {
    intercept!(scope, |s| {
        let (h, d) = (args.holder(), data_u32(args.data())?);
        if !C::INDEXED {
            return delete_name::<C>(s, At::Index(index), &index.to_string(), &args, &mut rv);
        }
        if index >= C::length(s, h, d)? {
            rv.set_bool(true);
            return Ok(true);
        }
        refuse_delete::<C>(s, &args, &mut rv, At::Index(index), "Index property deleter is not supported.")
    })
}

/// §3.9.6 [[OwnPropertyKeys]]: поддержанные индексы по возрастанию.
fn indexed_enumerator<'s, C: Collection>(
    scope: &mut PinScope<'s, '_>,
    args: PropertyCallbackArguments<'s>,
    mut rv: ReturnValue<'_, v8::Array>,
) {
    protect(scope, |scope| {
        v8::scope!(let s, scope);
        let r = (|| -> Fallible<()> {
            let (h, d) = (args.holder(), data_u32(args.data())?);
            let n = C::length(s, h, d)?;
            let items: Vec<Local<Value>> = (0..n)
                .map(|i| v8::Integer::new_from_unsigned(s, i).into())
                .collect();
            rv.set(v8::Array::new_with_elements(s, &items));
            Ok(())
        })();
        if let Err(e) = r {
            throw(s, e);
        }
    });
}

fn named_getter<'s, C: Collection>(
    scope: &mut PinScope<'s, '_>,
    key: Local<'s, Name>,
    args: PropertyCallbackArguments<'s>,
    mut rv: ReturnValue<'_, Value>,
) -> Intercepted {
    intercept!(scope, |s| {
        let name = key_string(s, key);
        get_name::<C>(s, args.holder(), &name, data_u32(args.data())?, &mut rv)
    })
}

fn get_name<'s, C: Collection>(
    s: &mut PinScope<'s, '_>,
    h: Local<'s, Object>,
    name: &str,
    d: u32,
    rv: &mut ReturnValue<'_, Value>,
) -> Fallible<bool> {
    match C::named(s, h, name, d)? {
        Some(v) => {
            rv.set(v);
            Ok(true)
        }
        None => Ok(false),
    }
}

fn named_query<'s, C: Collection>(
    scope: &mut PinScope<'s, '_>,
    key: Local<'s, Name>,
    args: PropertyCallbackArguments<'s>,
    mut rv: ReturnValue<'_, v8::Integer>,
) -> Intercepted {
    intercept!(scope, |s| {
        let name = key_string(s, key);
        query_name::<C>(s, args.holder(), &name, data_u32(args.data())?, &mut rv)
    })
}

/// Атрибуты имени: `writable` — только при именованном сеттере (§3.9.1).
fn query_name<'s, C: Collection>(
    s: &mut PinScope<'s, '_>,
    h: Local<'s, Object>,
    name: &str,
    d: u32,
    rv: &mut ReturnValue<'_, v8::Integer>,
) -> Fallible<bool> {
    if !has_name::<C>(s, h, name, d)? {
        return Ok(false);
    }
    let ro = if C::NAMED_SETTER { 0 } else { READ_ONLY };
    rv.set_int32(if C::NAMED_ENUMERABLE { ro } else { ro | DONT_ENUM });
    Ok(true)
}

/// §3.9.2 [[Set]]: получатель — сам объект с перехватчиком — именованный
/// сеттер для любой строки ([`Intercept::DidNotIntercept`] — обычный `[[Set]]`). Иной получатель (`Object.create(m)`, `Reflect.set`
/// с чужим получателем) — обычный `[[Set]]`: перехватчик записи V8 зовёт только
/// у получателя (`HolderIsReceiverOrHiddenPrototype`), прочим — запрос атрибутов. Без
/// именованного сеттера (Blink `NamedPropertySetterCallback`): поддержанное имя — отказ,
/// иное — обычный `[[Set]]`; при `[LegacyOverrideBuiltIns]` имя из цепочки прототипов
/// (`form.action = …` при поле `action`) — обычный `[[Set]]`, имена не спрашиваются.
fn named_setter<'s, C: Collection>(
    scope: &mut PinScope<'s, '_>,
    key: Local<'s, Name>,
    value: Local<'s, Value>,
    args: PropertyCallbackArguments<'s>,
    mut rv: ReturnValue<'_, v8::Boolean>,
) -> Intercepted {
    intercept!(scope, |s| {
        let name = key_string(s, key);
        set_name::<C>(s, At::Name(&name), &name, value, &args, &mut rv)
    })
}

fn set_name<'s, C: Collection>(
    s: &mut PinScope<'s, '_>,
    at: At<'_>,
    name: &str,
    value: Local<'s, Value>,
    args: &PropertyCallbackArguments<'s>,
    rv: &mut ReturnValue<'_, v8::Boolean>,
) -> Fallible<bool> {
    if C::NAMED_PROPERTIES_OBJECT {
        return npo_refuse(s, args, rv, false);
    }
    let (h, d) = (args.holder(), data_u32(args.data())?);
    if !C::NAMED_SETTER {
        if C::OVERRIDE_BUILTINS {
            let key = v8::String::new(s, name).ok_or_else(|| Error::Range("Invalid string length".into()))?;
            if in_prototype_chain(s, h, key.into()) {
                return Ok(false);
            }
        }
        if !has_name::<C>(s, h, name, d)? {
            return Ok(false);
        }
        return refuse::<C>(s, args, at, NO_NAMED_SETTER);
    }
    if C::named_set(s, h, name, value, d)? == Intercept::DidNotIntercept {
        return Ok(false);
    }
    rv.set_bool(true);
    Ok(true)
}

/// §3.9.3 [[DefineOwnProperty]]. Без именованного сеттера: поддержанное имя —
/// отказ ([`refuse`]), новое — обычное свойство объекта. С сеттером: дескриптор доступа —
/// отказ, иначе сеттер со значением дескриптора (`undefined` без `[[Value]]`, как
/// Blink; [`Intercept::DidNotIntercept`] — обычное определение). Собственное свойство здесь не проверяется (Blink тоже): имя-строку без
/// `[LegacyOverrideBuiltIns]` при собственном свойстве перехватчик не получает —
/// собственный поиск V8 с `NON_MASKING` находит свойство раньше; ключ-индекс у
/// коллекции только с именами приходит через индексный перехватчик без
/// `NON_MASKING` ([`indexed_definer`]), и определитель зовётся и при собственном
/// элементе.
fn named_definer<'s, C: Collection>(
    scope: &mut PinScope<'s, '_>,
    key: Local<'s, Name>,
    desc: &PropertyDescriptor,
    args: PropertyCallbackArguments<'s>,
    mut rv: ReturnValue<'_, v8::Boolean>,
) -> Intercepted {
    intercept!(scope, |s| {
        let name = key_string(s, key);
        define_name::<C>(s, At::Name(&name), &name, desc, &args, &mut rv)
    })
}

fn define_name<'s, C: Collection>(
    s: &mut PinScope<'s, '_>,
    at: At<'_>,
    name: &str,
    desc: &PropertyDescriptor,
    args: &PropertyCallbackArguments<'s>,
    rv: &mut ReturnValue<'_, v8::Boolean>,
) -> Fallible<bool> {
    if C::NAMED_PROPERTIES_OBJECT {
        return npo_refuse(s, args, rv, false);
    }
    let (h, d) = (args.holder(), data_u32(args.data())?);
    if !C::NAMED_SETTER {
        if !has_name::<C>(s, h, name, d)? {
            return Ok(false);
        }
        return refuse::<C>(s, args, at, NO_NAMED_SETTER);
    }
    if desc.has_get() || desc.has_set() {
        return refuse::<C>(s, args, at, NO_ACCESSORS);
    }
    let value = if desc.has_value() { desc.value() } else { v8::undefined(s).into() };
    // Значение дескриптора живёт не дольше колбэка: свой хэндл в области `s`.
    let value = Local::new(s, value);
    if C::named_set(s, h, name, value, d)? == Intercept::DidNotIntercept {
        return Ok(false);
    }
    rv.set_bool(true);
    Ok(true)
}

/// §3.9.4 [[Delete]]: видимое имя без именованного удалителя — `false`, с
/// удалителем — его исход; `[NotEnumerable]` без удалителя — не перехватывается.
fn named_deleter<'s, C: Collection>(
    scope: &mut PinScope<'s, '_>,
    key: Local<'s, Name>,
    args: PropertyCallbackArguments<'s>,
    mut rv: ReturnValue<'_, v8::Boolean>,
) -> Intercepted {
    intercept!(scope, |s| {
        let name = key_string(s, key);
        delete_name::<C>(s, At::Name(&name), &name, &args, &mut rv)
    })
}

fn delete_name<'s, C: Collection>(
    s: &mut PinScope<'s, '_>,
    at: At<'_>,
    name: &str,
    args: &PropertyCallbackArguments<'s>,
    rv: &mut ReturnValue<'_, v8::Boolean>,
) -> Fallible<bool> {
    if C::NAMED_PROPERTIES_OBJECT {
        return npo_refuse(s, args, rv, true);
    }
    // Blink: без удалителя у `[NotEnumerable]` — не перехватывать (обычное удаление).
    if C::NAMED_NOT_ENUMERABLE && !C::NAMED_DELETER {
        return Ok(false);
    }
    let (h, d) = (args.holder(), data_u32(args.data())?);
    if !has_name::<C>(s, h, name, d)? {
        return Ok(false);
    }
    if !C::NAMED_DELETER {
        return refuse_delete::<C>(s, args, rv, at, NO_NAMED_DELETER);
    }
    let ok = C::named_delete(s, h, name, d)?;
    rv.set_bool(ok);
    Ok(true)
}

/// Дескриптор `{value, writable, enumerable, configurable: true}` — объект, как
/// `CreatePropertyDescriptorObject` Blink (`Object::New` и `CreateDataProperty`);
/// V8 разбирает его в `ToPropertyDescriptor`. `None` — исполнение прервано.
fn descriptor<'s>(
    s: &mut PinScope<'s, '_>,
    value: Local<'s, Value>,
    writable: bool,
    enumerable: bool,
) -> Fallible<Option<Local<'s, Object>>> {
    let o = Object::new(s);
    let fields = [
        ("value", value),
        ("writable", v8::Boolean::new(s, writable).into()),
        ("enumerable", v8::Boolean::new(s, enumerable).into()),
        ("configurable", v8::Boolean::new(s, true).into()),
    ];
    for (k, v) in fields {
        let k = v8::String::new(s, k).ok_or_else(|| Error::Range("Invalid string length".into()))?;
        if o.create_data_property(s, k.into(), v).is_none() {
            return Ok(None);
        }
    }
    Ok(Some(o))
}

/// Имя `key` найдено в цепочке прототипов `holder` без перехватчиков — Blink
/// `GetRealNamedPropertyAttributesInPrototypeChain(P).IsJust()` (V8 `api.cc`: поиск
/// `PROTOTYPE_CHAIN_SKIP_INTERCEPTOR` от прототипа; у крейта `v8` вызова нет, тот же
/// поиск — `GetRealNamedPropertyAttributes` у прототипа).
fn in_prototype_chain<'s>(s: &mut PinScope<'s, '_>, holder: Local<'s, Object>, key: Local<'s, Name>) -> bool {
    let Some(proto) = holder.get_prototype(s) else {
        return false;
    };
    let Ok(proto) = Local::<Object>::try_from(proto) else {
        return false;
    };
    proto.get_real_named_property_attributes(s, key).is_some()
}

/// [[GetOwnProperty]] имени (Blink `NamedPropertyDescriptorCallback`: WebIDL
/// LegacyPlatformObjectGetOwnProperty, у объекта именованных свойств — §3.7.4.1). Без
/// `[LegacyOverrideBuiltIns]` имя из цепочки прототипов не перехватывается («named
/// property visibility»): `NON_MASKING` V8 при собственном поиске прототипы не
/// смотрит. Дескриптор: `writable` — при именованном сеттере и у объекта именованных
/// свойств, `enumerable` — без `[LegacyUnenumerableNamedProperties]`, `[NotEnumerable]`
/// и у иного объекта, чем объект именованных свойств.
fn named_descriptor<'s, C: Collection>(
    scope: &mut PinScope<'s, '_>,
    key: Local<'s, Name>,
    args: PropertyCallbackArguments<'s>,
    mut rv: ReturnValue<'_, Value>,
) -> Intercepted {
    intercept!(scope, |s| {
        let name = key_string(s, key);
        descriptor_name::<C>(s, key, &name, &args, &mut rv)
    })
}

fn descriptor_name<'s, C: Collection>(
    s: &mut PinScope<'s, '_>,
    key: Local<'s, Name>,
    name: &str,
    args: &PropertyCallbackArguments<'s>,
    rv: &mut ReturnValue<'_, Value>,
) -> Fallible<bool> {
    let (h, d) = (args.holder(), data_u32(args.data())?);
    if !C::OVERRIDE_BUILTINS && in_prototype_chain(s, h, key) {
        return Ok(false);
    }
    let Some(v) = C::named(s, h, name, d)? else {
        return Ok(false);
    };
    let writable = C::NAMED_SETTER || C::NAMED_PROPERTIES_OBJECT;
    let enumerable = C::NAMED_ENUMERABLE && !C::NAMED_NOT_ENUMERABLE && !C::NAMED_PROPERTIES_OBJECT;
    if let Some(desc) = descriptor(s, v, writable, enumerable)? {
        rv.set(desc.into());
    }
    Ok(true)
}

/// [[GetOwnProperty]] индекса (Blink `IndexedPropertyDescriptorCallback`): поддержанный
/// индекс — `{writable: при индексном сеттере, enumerable: true, configurable: true}`;
/// коллекция только с именами — ключ строкой именованному ([`named_descriptor`]).
fn indexed_descriptor<'s, C: Collection>(
    scope: &mut PinScope<'s, '_>,
    index: u32,
    args: PropertyCallbackArguments<'s>,
    mut rv: ReturnValue<'_, Value>,
) -> Intercepted {
    intercept!(scope, |s| {
        if !C::INDEXED {
            let name = index.to_string();
            let key = v8::String::new(s, &name).ok_or_else(|| Error::Range("Invalid string length".into()))?;
            return descriptor_name::<C>(s, key.into(), &name, &args, &mut rv);
        }
        let (h, d) = (args.holder(), data_u32(args.data())?);
        if index >= C::length(s, h, d)? {
            return Ok(false);
        }
        let v = C::item(s, h, index, d)?.unwrap_or_else(|| v8::null(s).into());
        if let Some(desc) = descriptor(s, v, C::INDEXED_SETTER, true)? {
            rv.set(desc.into());
        }
        Ok(true)
    })
}

/// Поддержанные имена (видимость и перечислимость V8 проверяет сам: `NON_MASKING`
/// и запрос атрибутов).
fn named_enumerator<'s, C: Collection>(
    scope: &mut PinScope<'s, '_>,
    args: PropertyCallbackArguments<'s>,
    mut rv: ReturnValue<'_, v8::Array>,
) {
    protect(scope, |scope| {
        v8::scope!(let s, scope);
        let r = (|| -> Fallible<()> {
            let (h, d) = (args.holder(), data_u32(args.data())?);
            let names = C::names(s, h, d)?;
            let mut items: Vec<Local<Value>> = Vec::with_capacity(names.len());
            for n in &names {
                let v = v8::String::new(s, n).ok_or_else(|| Error::Range("Invalid string length".into()))?;
                items.push(v.into());
            }
            rv.set(v8::Array::new_with_elements(s, &items));
            Ok(())
        })();
        if let Err(e) = r {
            throw(s, e);
        }
    });
}

/// Сырые колбэки V8 тела `C` (тринадцать: индексные без запроса, как у Blink, и
/// именованные).
#[derive(Clone, Copy)]
pub(crate) struct Raw {
    pub ig: v8::IndexedPropertyGetterCallback,
    pub is: v8::IndexedPropertySetterCallback,
    pub idf: v8::IndexedPropertyDefinerCallback,
    pub id: v8::IndexedPropertyDeleterCallback,
    pub ie: v8::IndexedPropertyEnumeratorCallback,
    pub ids: v8::IndexedPropertyDescriptorCallback,
    pub ng: v8::NamedPropertyGetterCallback,
    pub ns: v8::NamedPropertySetterCallback,
    pub nq: v8::NamedPropertyQueryCallback,
    pub ndf: v8::NamedPropertyDefinerCallback,
    pub nd: v8::NamedPropertyDeleterCallback,
    pub ne: v8::NamedPropertyEnumeratorCallback,
    pub nds: v8::NamedPropertyDescriptorCallback,
}

impl Raw {
    /// Своя мономорфизация (без снимка) и запись таблицы внешних ссылок.
    pub(crate) fn of<C: Collection>() -> Raw {
        Raw {
            ig: indexed_getter::<C>.map_fn_to(),
            is: indexed_setter::<C>.map_fn_to(),
            idf: indexed_definer::<C>.map_fn_to(),
            id: indexed_deleter::<C>.map_fn_to(),
            ie: indexed_enumerator::<C>.map_fn_to(),
            ids: indexed_descriptor::<C>.map_fn_to(),
            ng: named_getter::<C>.map_fn_to(),
            ns: named_setter::<C>.map_fn_to(),
            nq: named_query::<C>.map_fn_to(),
            ndf: named_definer::<C>.map_fn_to(),
            nd: named_deleter::<C>.map_fn_to(),
            ne: named_enumerator::<C>.map_fn_to(),
            nds: named_descriptor::<C>.map_fn_to(),
        }
    }

    /// Записи таблицы внешних ссылок V8 в постоянном порядке (колбэк дескриптора —
    /// того же типа, что геттер).
    pub(crate) fn refs(&self) -> [v8::ExternalReference; 13] {
        [
            v8::ExternalReference { indexed_getter: self.ig },
            v8::ExternalReference { indexed_setter: self.is },
            v8::ExternalReference { indexed_definer: self.idf },
            v8::ExternalReference { indexed_deleter: self.id },
            v8::ExternalReference { enumerator: self.ie },
            v8::ExternalReference { indexed_getter: self.ids },
            v8::ExternalReference { named_getter: self.ng },
            v8::ExternalReference { named_setter: self.ns },
            v8::ExternalReference { named_query: self.nq },
            v8::ExternalReference { named_definer: self.ndf },
            v8::ExternalReference { named_deleter: self.nd },
            v8::ExternalReference { enumerator: self.ne },
            v8::ExternalReference { named_getter: self.nds },
        ]
    }
}

/// Ставит перехватчики коллекции `C` на шаблон экземпляра `inst`.
#[track_caller]
pub(crate) fn install<'s, C: Collection>(
    scope: &mut PinScope<'s, '_, ()>,
    inst: Local<'s, v8::ObjectTemplate>,
    data: u32,
) {
    assert!(C::INDEXED || C::NAMED, "{}: коллекция без индексов и имён", C::INTERFACE);
    assert!(C::INDEXED || !C::INDEXED_SETTER, "{}: индексный сеттер без индексного геттера", C::INTERFACE);
    assert!(
        !C::NAMED_PROPERTIES_OBJECT
            || (C::NAMED && !C::INDEXED && !C::NAMED_SETTER && !C::NAMED_DELETER && !C::OVERRIDE_BUILTINS),
        "{}: объект именованных свойств — только именованный геттер",
        C::INTERFACE
    );
    assert!(
        !C::NAMED_NOT_ENUMERABLE || (C::NAMED && !C::NAMED_PROPERTIES_OBJECT),
        "{}: [NotEnumerable] — только у именованного геттера коллекции",
        C::INTERFACE
    );
    let raw = crate::snapshot::collection_ptrs::<C>(scope).unwrap_or_else(Raw::of::<C>);
    let d: Local<Value> = v8::Integer::new_from_unsigned(scope, data).into();
    // Флаги — как у Blink (`interface.py`, установка перехватчиков): именованный —
    // `kOnlyInterceptStrings`, без `[LegacyOverrideBuiltIns]` — `kNonMasking`, и
    // `kHasNoSideEffect` (геттер без `[Affects=Everything]`: таких именованных в IDL
    // Chrome нет); индексный — `kHasNoSideEffect` при индексном геттере.
    let named_flags = if C::OVERRIDE_BUILTINS {
        v8::PropertyHandlerFlags::ONLY_INTERCEPT_STRINGS | v8::PropertyHandlerFlags::HAS_NO_SIDE_EFFECT
    } else {
        v8::PropertyHandlerFlags::ONLY_INTERCEPT_STRINGS
            | v8::PropertyHandlerFlags::NON_MASKING
            | v8::PropertyHandlerFlags::HAS_NO_SIDE_EFFECT
    };
    if C::NAMED_PROPERTIES_OBJECT {
        // Как `WindowProperties` Blink (`NotEnumerable`: запроса и перечислителя нет;
        // индексный — без запроса и перечислителя, флаг `kNone`: индексного геттера нет).
        let nc = v8::NamedPropertyHandlerConfiguration::new()
            .getter_raw(raw.ng)
            .setter_raw(raw.ns)
            .deleter_raw(raw.nd)
            .definer_raw(raw.ndf)
            .descriptor_raw(raw.nds)
            .data(d)
            .flags(named_flags);
        inst.set_named_property_handler(nc);
        let ic = v8::IndexedPropertyHandlerConfiguration::new()
            .getter_raw(raw.ig)
            .setter_raw(raw.is)
            .deleter_raw(raw.id)
            .definer_raw(raw.idf)
            .descriptor_raw(raw.ids)
            .data(d);
        inst.set_indexed_property_handler(ic);
        return;
    }
    // Индексный — без запроса, как у Blink (`nullptr, // query`): атрибуты V8 берёт
    // из геттера (`DONT_ENUM`, не `READ_ONLY`), поэтому `propertyIsEnumerable(0)` —
    // `false`, а [[Set]] наследника коллекции определяет свойство на получателе.
    // Коллекция только с именами: индексный перехватчик без перечислителя
    // передаёт ключ именованным телам (индексы V8 именованному не отдаёт).
    let mut ic = v8::IndexedPropertyHandlerConfiguration::new()
        .getter_raw(raw.ig)
        .setter_raw(raw.is)
        .deleter_raw(raw.id)
        .definer_raw(raw.idf)
        .descriptor_raw(raw.ids)
        .data(d);
    if C::INDEXED {
        ic = ic.enumerator_raw(raw.ie).flags(v8::PropertyHandlerFlags::HAS_NO_SIDE_EFFECT);
    }
    inst.set_indexed_property_handler(ic);
    if C::NAMED {
        let mut nc = v8::NamedPropertyHandlerConfiguration::new()
            .getter_raw(raw.ng)
            .setter_raw(raw.ns)
            .deleter_raw(raw.nd)
            .definer_raw(raw.ndf)
            .descriptor_raw(raw.nds)
            .data(d)
            .flags(named_flags);
        // `[NotEnumerable]`: запроса и перечислителя нет, как у Blink.
        if !C::NAMED_NOT_ENUMERABLE {
            nc = nc.query_raw(raw.nq).enumerator_raw(raw.ne);
        }
        inst.set_named_property_handler(nc);
    }
}
