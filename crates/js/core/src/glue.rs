//! Уровень 2 — клей (ADR 014 п. 4): генератор и сгенерированный код
//! `untra-bindings`, `untra-glue`, `untra-page`. Только здесь и в [`crate::v8`] встречаются
//! типы крейта `v8`; `untra-dom` и всё выше этот модуль назвать не может:
//! `untra-js-core` нет в его зависимостях, фасад `untra-js` его не реэкспортирует.
//!
//! Опасное из `v8` закрыто: контекст — [`new_context`] (без `ContextOptions`
//! с сырым указателем на очередь микрозадач), колбэки — только
//! [`function_template`], [`function`], их варианты `*_with_data` и
//! [`lazy_data_property`] (тело всегда внутри `guard`), аксессор на готовом
//! объекте — [`define_accessor`] (без `PropertyDescriptor`, чьи хендлы
//! переживают область; разобранный дескриптор ловушки — [`define_property_bag`]), хендл вне области — [`GlobalRef`] (не `Send`,
//! сверяет `Runtime`).
//! `v8::PinScope` разыменовывается в `Isolate`: корректность клея держится
//! на обзоре и запрещённых вызовах в `./x lint`.

use crate::callback::{data_trampoline, lazy_trampoline, trampoline};
use crate::snapshot::{function_ptr, lazy_no, set_lazy_dispatch};
use crate::runtime::RtRef;
use crate::{Caught, Error, JsBuffer, JsFunction, JsObject, JsPromise, JsValue, RuntimeScope, Scope};
use std::marker::PhantomData;
use v8::{Local, MapFnTo, PinScope};

pub use crate::callback::{Callback, DataCallback, LazyCallback};
pub use crate::collection::{Collection, Intercept};
pub use crate::context::context_mark;
pub use crate::cross_origin::{
    Access, Accessor, AllowFn, CrossIndexed, CrossOrigin, DeniedFn, set_accept_any_receiver, set_access_hooks, set_cross_origin,
};
pub use crate::runtime::{STRESS_GC_FLAGS, init_with_flags};

/// Снимок контекста (ADR 007): построение, таблица внешних ссылок, запуск.
pub mod snapshot {
    pub use crate::snapshot::{
        ExternalRefs, SnapshotError, build, context_from_snapshot, context_from_snapshot_reusing,
        runtime_from_snapshot,
    };
}
pub use crate::wrap::{
    ExceptionHook, InterfaceProvider, bind_global, interface_template, register_interface,
    HostCodec, set_exception_hook, set_host_codec, set_interface_provider, to_js_local as to_js, try_to_js, try_to_js_created, try_to_js_in, try_to_js_in_created, try_to_js_value, unbind_global,
    unwrap_any, wrap_this,
};

pub use crate::console::{MemoryInfoHook, set_memory_info_hook};
pub use crate::console_sink::{ConsoleEntry, ConsoleSink, StackFrame, error_frames, set_console_full_stack, set_console_sink, set_console_stack};
pub use crate::wasm::{WasmStream, WasmStreamingHook, set_wasm_streaming_hook};
pub use crate::world::{WorldId, context_world, new_world};

/// Контрольная точка микрозадач (HTML «perform a microtask checkpoint») и
/// уведомление об отклонённых промисах — после того, как клей сам исполнил JS
/// (скрипт, `Function::call`) и стек JS опустел. Внутри колбэка из JS —
/// ничего. Политика микрозадач V8 явная: без этого вызова микрозадачи ждут
/// следующей контрольной точки ядра.
pub fn microtask_checkpoint(scope: &mut PinScope<'_, '_>) {
    crate::event_loop::checkpoint(scope);
}

/// Контекст снят с документа (HTML «destroy a document»: кадр удалён): его
/// задачи, таймеры и ожидания доставок снимаются, новые не ставятся. Задачи
/// других контекстов не трогаются.
pub fn detach_context(scope: &mut PinScope<'_, '_>, ctx: Local<'_, v8::Context>) {
    crate::event_loop::detach_context(scope, ctx);
}

/// Тело кадра (HTML «update the rendering», ADR 042 п. 1): `hook` исполняется
/// задачей кадра (очередь цикла, не `TaskSource`) в контексте `ctx` (главное окно) со временем тика, под
/// сторожем, с контрольной точкой в конце. Действует последний вызов; снятый
/// (`detach_context`) или собранный контекст — тела нет, заказ кадра ждёт нового.
pub fn set_frame_hook(scope: &mut PinScope<'_, '_, ()>, ctx: Local<'_, v8::Context>, hook: crate::event_loop::FrameHook) {
    crate::event_loop::set_frame_hook(scope, ctx, hook);
}

/// Период сетки кадров (тики `k · period` от нуля часов цикла, без фазы); задаёт
/// вызывающий (из профиля). `None` — кадров нет, заказы ждут. Нулевой — паника.
pub fn set_frame_period(scope: &mut PinScope<'_, '_, ()>, period: Option<std::time::Duration>) {
    crate::event_loop::set_frame_period(scope, period);
}

/// Вход в JS сверху мимо цикла событий (скрипт страницы, `evaluate`) под
/// сторожем (`event_loop::set_watchdog`): `f` исполняется, второе значение —
/// прерван ли вход сторожем (тогда его микрозадачи отброшены, а изолят снова
/// исполняет JS). Обработчик ошибок не зовётся: о прерывании сообщает клей.
/// Вложенный вход (из задачи или другого `watched`) — без своего срока.
pub fn watched<'s, 'i, R>(
    scope: &mut PinScope<'s, 'i>,
    f: impl FnOnce(&mut PinScope<'s, 'i>) -> R,
) -> (R, bool) {
    let watch = crate::event_loop::arm_watchdog(scope);
    let r = f(scope);
    let fired = watch.is_some_and(|w| w.finish(scope));
    (r, fired)
}

/// Значение исключения для ошибки, не бросая его (причина отклонения промиса):
/// тот же построитель, что у ошибки, брошенной колбэком (`DOMException` — с
/// `name`). `Error::Thrown` — `None`.
pub fn exception_value<'s>(
    scope: &mut PinScope<'s, '_>,
    e: Error,
) -> Option<Local<'s, v8::Value>> {
    crate::callback::exception_value(scope, e)
}

/// Область уровня 3 для вызова `dom` из клея.
pub fn cx<'a, 's, 'i>(scope: &'a mut PinScope<'s, 'i>) -> &'a mut Scope<'s, 'i> {
    Scope::from_pin(scope)
}

/// Область `v8` из области уровня 3.
pub fn pin<'a, 's, 'i>(cx: &'a mut Scope<'s, 'i>) -> &'a mut PinScope<'s, 'i> {
    cx.pin()
}

/// Область `v8` без контекста из [`crate::Runtime::scope`].
pub fn runtime_pin<'a, 's, 'i>(rs: &'a mut RuntimeScope<'s, 'i>) -> &'a mut PinScope<'s, 'i, ()> {
    rs.pin()
}

pub fn js_value(v: Local<'_, v8::Value>) -> JsValue<'_> {
    JsValue(v)
}

pub fn js_object(o: Local<'_, v8::Object>) -> JsObject<'_> {
    JsObject(o)
}

pub fn js_function(f: Local<'_, v8::Function>) -> JsFunction<'_> {
    JsFunction(f)
}

// Размеры и цель прокси для описаний (V8 `ValueMirror`) — без исполнения JS и без самих типов
// `Map`/`Set`/`Proxy`/буферов: клей ими объектов страницы в обход привязок не создаёт.

/// Число записей `Map` (`Map::Size`); не `Map` — `None`.
pub fn map_size(o: Local<'_, v8::Object>) -> Option<usize> {
    Local::<v8::Map>::try_from(o).ok().map(|m| m.size())
}

/// Число элементов `Set` (`Set::Size`); не `Set` — `None`.
pub fn set_size(o: Local<'_, v8::Object>) -> Option<usize> {
    Local::<v8::Set>::try_from(o).ok().map(|s| s.size())
}

/// Цель `Proxy` (`Proxy::GetTarget`; у отозванного — `null`); не `Proxy` — `None`.
pub fn proxy_target<'s>(scope: &mut PinScope<'s, '_>, o: Local<'s, v8::Object>) -> Option<Local<'s, v8::Value>> {
    Local::<v8::Proxy>::try_from(o).ok().map(|p| p.get_target(scope))
}

/// Число элементов типизированного массива (`TypedArray::Length`); иное — `None`.
pub fn typed_array_length(o: Local<'_, v8::Object>) -> Option<usize> {
    Local::<v8::TypedArray>::try_from(o).ok().map(|t| t.length())
}

/// Длина в байтах `ArrayBuffer`, `SharedArrayBuffer` или представления (`ByteLength`); иное — `None`.
pub fn byte_length(o: Local<'_, v8::Object>) -> Option<usize> {
    if let Ok(b) = Local::<v8::ArrayBuffer>::try_from(o) {
        return Some(b.byte_length());
    }
    if let Ok(b) = Local::<v8::SharedArrayBuffer>::try_from(o) {
        return Some(b.byte_length());
    }
    Local::<v8::ArrayBufferView>::try_from(o).ok().map(|b| b.byte_length())
}

/// Исключение, пойманное клеем (`TryCatch`): значение и сообщение V8 места
/// броска — для [`crate::event_loop::report_caught`].
pub fn caught<'s>(
    exception: Local<'s, v8::Value>,
    message: Option<Local<'s, v8::Message>>,
) -> Caught<'s> {
    Caught {
        value: exception,
        message,
    }
}

/// Промис [`JsPromise`] (объект промиса).
pub fn promise_local<'s>(scope: &mut PinScope<'s, '_>, p: JsPromise<'s>) -> Local<'s, v8::Value> {
    p.0.get_promise(scope).into()
}

pub fn buffer_local(b: JsBuffer<'_>) -> Local<'_, v8::Object> {
    b.0
}

pub fn value_local(v: JsValue<'_>) -> Local<'_, v8::Value> {
    v.0
}

pub fn object_local(o: JsObject<'_>) -> Local<'_, v8::Object> {
    o.0
}

pub fn function_local(f: JsFunction<'_>) -> Local<'_, v8::Function> {
    f.0
}

/// Шаблон функции с телом `f` (внутри `guard`).
pub fn function_template<'s, F: Callback>(
    scope: &mut PinScope<'s, '_, ()>,
    f: F,
    length: i32,
    signature: Option<Local<'s, v8::Signature>>,
) -> Local<'s, v8::FunctionTemplate> {
    let _ = f;
    let cb = function_ptr::<F>(scope, false, trampoline::<F>.map_fn_to());
    let mut b = v8::FunctionTemplate::builder_raw(cb).length(length);
    if let Some(sig) = signature {
        b = b.signature(sig);
    }
    b.build(scope)
}

/// Функция с телом `f` (внутри `guard`) в текущем контексте.
pub fn function<'s, F: Callback>(
    scope: &mut PinScope<'s, '_>,
    f: F,
    length: i32,
) -> Option<Local<'s, v8::Function>> {
    let _ = f;
    let cb = function_ptr::<F>(scope, false, trampoline::<F>.map_fn_to());
    v8::Function::builder_raw(cb)
        .length(length)
        .build(scope)
}

/// Шаблон функции с телом `f` (внутри `guard`), которое получает `data`.
/// Число лежит в `data` шаблона: странице не видно, подменить нельзя.
pub fn function_template_with_data<'s, F: DataCallback>(
    scope: &mut PinScope<'s, '_, ()>,
    f: F,
    data: u32,
    length: i32,
    signature: Option<Local<'s, v8::Signature>>,
) -> Local<'s, v8::FunctionTemplate> {
    let _ = f;
    let cb = function_ptr::<F>(scope, true, data_trampoline::<F>.map_fn_to());
    let d = v8::Integer::new_from_unsigned(scope, data);
    let mut b = v8::FunctionTemplate::builder_raw(cb)
        .data(d.into())
        .length(length);
    if let Some(sig) = signature {
        b = b.signature(sig);
    }
    b.build(scope)
}

pub use crate::cached::{CACHED_WINDOW_PROXY, CacheKey, cached_accessor_key, set_cached_value};

/// Номер скрипта сообщения V8 (`GetScriptOrigin().ScriptId()`), как его берёт
/// `InjectedScript::createExceptionDetails`; 0 — скрипта у сообщения нет.
pub fn message_script_id(scope: &mut PinScope<'_, '_>, message: Local<'_, v8::Message>) -> i32 {
    crate::wrap::message_script_id(scope, message)
}

/// Метка HTML `document.all`: экземпляры шаблона —
/// \[\[IsHTMLDDA\]\] (`ObjectTemplate::MarkAsUndetectable`, как
/// `V8HTMLAllCollection` Blink): `typeof` — `"undefined"`, `== null` и `!x` —
/// истина, `=== undefined` — ложь; свойства читаются как обычно. V8 требует у
/// такого шаблона обработчик вызова (иначе `CHECK` при создании экземпляра), он
/// ставится здесь же: `call` — `legacycaller` (`SetCallAsFunctionHandler`).
/// До первого экземпляра шаблона.
/// Тело `call` — внутри `guard`, как у [`function_template`].
pub fn mark_as_undetectable<F: Callback>(scope: &mut PinScope<'_, '_, ()>, template: Local<'_, v8::ObjectTemplate>, call: F) {
    let _ = call;
    let cb = function_ptr::<F>(scope, false, trampoline::<F>.map_fn_to());
    crate::wrap::object_template_mark_as_undetectable(template, cb);
}

/// Как [`function_template_with_data`], но геттер `[CachedAccessor]` (V8
/// `FunctionTemplate::NewWithCache`): V8 может читать значение прямо из
/// приватного свойства `key` получателя, минуя вызов. Только для свойств
/// глобального объекта: под каждым ключом изолята ядро пишет значение по
/// умолчанию на каждый новый глобальный объект (без него V8 завершил бы процесс
/// `CHECK`), `WindowProxy` — глобальный прокси; прочее значение клей обязан
/// держать равным ответу тела ([`set_cached_value`] при создании и каждой смене,
/// Blink `LocalWindowProxy::UpdateDocumentProperty`).
pub fn function_template_with_cache<'s, F: DataCallback>(
    scope: &mut PinScope<'s, '_, ()>,
    f: F,
    data: u32,
    length: i32,
    signature: Option<Local<'s, v8::Signature>>,
    key: CacheKey<'s>,
) -> Local<'s, v8::FunctionTemplate> {
    let _ = f;
    let cb = function_ptr::<F>(scope, true, data_trampoline::<F>.map_fn_to());
    let d: Local<v8::Value> = v8::Integer::new_from_unsigned(scope, data).into();
    crate::wrap::function_template_new_with_cache(scope, cb, key.key, d, signature, length)
}

/// Функция с телом `f` (внутри `guard`), которое получает `data`, в текущем
/// контексте.
pub fn function_with_data<'s, F: DataCallback>(
    scope: &mut PinScope<'s, '_>,
    f: F,
    data: u32,
    length: i32,
) -> Option<Local<'s, v8::Function>> {
    let _ = f;
    let cb = function_ptr::<F>(scope, true, data_trampoline::<F>.map_fn_to());
    let d = v8::Integer::new_from_unsigned(scope, data);
    v8::Function::builder_raw(cb)
        .data(d.into())
        .length(length)
        .build(scope)
}

/// Функция с телом `f` (внутри `guard`) в текущем контексте, у которой `data` —
/// значение кучи V8: тело читает его как `args.data()`. Замыкание клея над
/// объектами JS (реакции промисов, как `ScriptFunction` Blink); странице `data`
/// не видно.
pub fn function_with_value<'s, F: Callback>(
    scope: &mut PinScope<'s, '_>,
    f: F,
    data: Local<'s, v8::Value>,
    length: i32,
) -> Option<Local<'s, v8::Function>> {
    let _ = f;
    let cb = function_ptr::<F>(scope, false, trampoline::<F>.map_fn_to());
    v8::Function::builder_raw(cb)
        .data(data)
        .length(length)
        .build(scope)
}

/// Ленивое свойство данных `name` с атрибутами `attr` на `obj`: при первом
/// чтении тело `f(scope, name, data)` (внутри `guard`) даёт значение, и V8
/// заменяет свойство обычным свойством данных с теми же атрибутами. До
/// чтения дескриптор — тоже свойство данных. Ошибка или паника тела —
/// исключение в месте чтения; свойство остаётся ленивым.
pub fn lazy_data_property<'s, F: LazyCallback>(
    scope: &mut PinScope<'s, '_>,
    obj: Local<'s, v8::Object>,
    name: Local<'s, v8::Name>,
    f: F,
    data: u32,
    attr: v8::PropertyAttribute,
) -> Option<bool> {
    let _ = f;
    if let Some(no) = lazy_no::<F>(scope) {
        // Построение снимка: общий геттер из таблицы, номер тела — в `data`.
        return set_lazy_dispatch(scope, obj, name, no, data, attr);
    }
    let d = v8::Integer::new_from_unsigned(scope, data);
    obj.set_lazy_data_property_with_data(
        scope,
        name,
        lazy_trampoline::<F>,
        d.into(),
        attr,
        ::v8::SideEffectType::HasSideEffect,
        ::v8::SideEffectType::HasSideEffect,
    )
}

/// То же, что [`lazy_data_property`], на шаблоне `t` (`Template::SetLazyDataProperty`,
/// как Blink ставит объекты интерфейсов на шаблон экземпляра глобального интерфейса):
/// свойство получает каждый объект шаблона, V8 ставит такие свойства раньше
/// остальных свойств шаблона и в обратном порядке вызовов. Тело исполняется в
/// контексте создания держателя.
pub fn template_lazy_data_property<'s, F: LazyCallback>(
    scope: &mut PinScope<'s, '_, ()>,
    t: Local<'s, v8::ObjectTemplate>,
    name: Local<'s, v8::Name>,
    f: F,
    data: u32,
    attr: v8::PropertyAttribute,
) {
    let _ = f;
    let (getter, d): (v8::AccessorNameGetterCallback, Local<v8::Value>) = match lazy_no::<F>(scope) {
        // Построение снимка: общий геттер из таблицы, номер тела — в `data`.
        Some(no) => (crate::snapshot::dispatch_ptr(), crate::callback::lazy_data(scope, no, data).into()),
        None => (lazy_trampoline::<F>.map_fn_to(), v8::Integer::new_from_unsigned(scope, data).into()),
    };
    crate::wrap::template_set_lazy_data_property(t.into(), name, getter, d, attr);
}

/// Ставит собственные ключи `keys` глобального объекта текущего контекста в
/// порядке `keys`, раздавая им их же номера перечисления (ADR 118): прочие ключи,
/// значения, атрибуты и тождество свойств не меняются, JS не исполняется, ленивые
/// свойства не читаются. Только до первого скрипта контекста. Паника: ключ не
/// собственный или повторён, раскладка V8 не та (сверка при `./x bump`).
pub fn renumber_global_keys<'s>(scope: &mut PinScope<'s, '_>, keys: &[Local<'s, v8::Name>]) {
    if keys.is_empty() {
        return;
    }
    let ctx = scope.get_current_context();
    let r = crate::wrap::global_renumber_keys(ctx, keys);
    assert_eq!(r, 0, "перенумерация ключей глобального объекта ({r})");
}

/// Перехватчики коллекции (WebIDL §3.9, «legacy platform object») на шаблоне
/// экземпляра: индексные (`C::INDEXED`) и именованные (`C::NAMED`) свойства с
/// телом `C` (методы — по правилам `guard`), `data` — число тела (странице не
/// видно). Семантика — в модуле ядра `collection` и SPEC `untra-js-core`.
/// Сырые перехватчики V8 клею закрыты (`./x lint`). Исход — индексные свойства
/// коллекции для доступа другого происхождения (`set_cross_origin`; без индексов —
/// `None`).
#[track_caller]
pub fn collection<'s, C: Collection>(
    scope: &mut PinScope<'s, '_, ()>,
    inst: Local<'s, v8::ObjectTemplate>,
    data: u32,
) -> Option<CrossIndexed> {
    crate::collection::install::<C>(scope, inst, data);
    CrossIndexed::of::<C>(data)
}

/// Новый замороженный массив (WebIDL «create a frozen array»: `CreateArrayFromList`,
/// затем `SetIntegrityLevel(frozen)`). Массив новый — код страницы не исполняется.
pub fn frozen_array<'s>(
    scope: &mut PinScope<'s, '_>,
    items: &[Local<'s, v8::Value>],
) -> Option<Local<'s, v8::Array>> {
    let a = v8::Array::new_with_elements(scope, items);
    a.set_integrity_level(scope, ::v8::IntegrityLevel::Frozen)?;
    Some(a)
}

/// `Object.freeze(obj)` (ECMAScript `SetIntegrityLevel(O, frozen)`): `None` —
/// исключение (ловушка прокси), `Some(false)` — не заморожен.
pub fn freeze<'s>(scope: &mut PinScope<'s, '_>, obj: Local<'s, v8::Object>) -> Option<bool> {
    obj.set_integrity_level(scope, ::v8::IntegrityLevel::Frozen)
}

/// Значение, запомненное на объекте под ключом `key` ([`set_cached`]); нет —
/// `None`. Ключ — закрытый символ V8 (`Private::ForApi`, как `V8PrivateProperty`
/// Blink): странице не виден, прокси и перехватчики его не видят.
pub fn cached<'s>(
    scope: &mut PinScope<'s, '_>,
    obj: Local<'s, v8::Object>,
    key: &'static str,
) -> Option<Local<'s, v8::Value>> {
    let k = private_key(scope, key)?;
    if !obj.has_private(scope, k)? {
        return None;
    }
    obj.get_private(scope, k)
}

/// Запоминает `value` на объекте под ключом `key` (см. [`cached`]); ссылка — в
/// куче V8 (свойство объекта), живёт, пока жив объект. `false` — не запомнено.
pub fn set_cached<'s>(
    scope: &mut PinScope<'s, '_>,
    obj: Local<'s, v8::Object>,
    key: &'static str,
    value: Local<'s, v8::Value>,
) -> bool {
    let Some(k) = private_key(scope, key) else {
        return false;
    };
    obj.set_private(scope, k, value).unwrap_or(false)
}

fn private_key<'s>(scope: &mut PinScope<'s, '_>, key: &'static str) -> Option<Local<'s, ::v8::Private>> {
    let name = v8::String::new(scope, key)?;
    Some(::v8::Private::for_api(scope, Some(name)))
}

/// Значение встроенного объекта текущего контекста (`Array.prototype.values`
/// и др.) — исходное, даже если страница уже переписала свойство, через
/// которое оно обычно достижимо. Шаблоны берут его сами:
/// `Template::set_intrinsic_data_property`. Вызывающий кэширует результат.
pub fn intrinsic<'s>(
    scope: &mut PinScope<'s, '_>,
    which: v8::Intrinsic,
) -> Option<Local<'s, v8::Value>> {
    let t = v8::ObjectTemplate::new(scope);
    let k = v8::String::empty(scope);
    t.set_intrinsic_data_property(k.into(), which, v8::PropertyAttribute::NONE);
    let o = t.new_instance(scope)?;
    o.get(scope, k.into())
}

/// Свойство-аксессор `key` на готовом объекте: геттер и сеттер (`None` —
/// `undefined`), `attr` — только `DONT_ENUM`/`DONT_DELETE` (`READ_ONLY` у
/// аксессора не бывает — паника). Результат — как у `[[DefineOwnProperty]]`.
#[track_caller]
pub fn define_accessor<'s>(
    scope: &mut PinScope<'s, '_>,
    obj: Local<'s, v8::Object>,
    key: Local<'s, v8::Name>,
    getter: Option<Local<'s, v8::Function>>,
    setter: Option<Local<'s, v8::Function>>,
    attr: v8::PropertyAttribute,
) -> Option<bool> {
    assert!(!attr.is_read_only(), "READ_ONLY у аксессора");
    let u: Local<v8::Value> = v8::undefined(scope).into();
    let mut d = ::v8::PropertyDescriptor::new_from_get_set(
        getter.map_or(u, Into::into),
        setter.map_or(u, Into::into),
    );
    d.set_enumerable(!attr.is_dont_enum());
    d.set_configurable(!attr.is_dont_delete());
    obj.define_property(scope, key, &d)
}

/// Прокси `new Proxy(target, handler)` — встроенный `v8::Proxy::New`, без обращения к
/// глобальному `Proxy` страницы (его подмена не влияет). Только для объекта
/// наблюдаемого массива привязок (WebIDL `ObservableArray<T>`, Blink
/// `ObservableArrayExoticObject::Wrap`): иные объекты страницы прокси не бывают.
/// Исключение — `None` (брошено).
pub fn proxy<'s>(
    scope: &mut PinScope<'s, '_>,
    target: Local<'s, v8::Object>,
    handler: Local<'s, v8::Object>,
) -> Option<Local<'s, v8::Object>> {
    ::v8::Proxy::new(scope, target, handler).map(Into::into)
}

/// Поля дескриптора из объекта страницы (Blink `V8PropertyDescriptorBag`, разбор —
/// `ToPropertyDescriptor` у вызывающего); `None` — поле не задано.
#[derive(Clone, Copy, Default)]
pub struct DescriptorBag<'s> {
    pub enumerable: Option<bool>,
    pub configurable: Option<bool>,
    pub value: Option<Local<'s, v8::Value>>,
    pub writable: Option<bool>,
    pub get: Option<Local<'s, v8::Value>>,
    pub set: Option<Local<'s, v8::Value>>,
}

/// `obj.[[DefineOwnProperty]](key, desc)` по разобранному дескриптору — как ловушка
/// `defineProperty` Blink (`observable_array_exotic_object_handler.h`) для ключей вне
/// индексов и `length`: задан `get` или `set` — аксессор из обоих (незаданный —
/// `undefined`), иначе свойство данных с `value` (`undefined`) и `writable` (`false`);
/// `enumerable` и `configurable` — только заданные. Только для ловушки наблюдаемого
/// массива привязок; `PropertyDescriptor` (хендлы без области) клею не открыт.
/// Исключение — `None` (брошено).
pub fn define_property_bag<'s>(
    scope: &mut PinScope<'s, '_>,
    obj: Local<'s, v8::Object>,
    key: Local<'s, v8::Name>,
    bag: &DescriptorBag<'s>,
) -> Option<bool> {
    let u: Local<v8::Value> = v8::undefined(scope).into();
    let mut d = if bag.get.is_some() || bag.set.is_some() {
        ::v8::PropertyDescriptor::new_from_get_set(bag.get.unwrap_or(u), bag.set.unwrap_or(u))
    } else {
        ::v8::PropertyDescriptor::new_from_value_writable(bag.value.unwrap_or(u), bag.writable.unwrap_or(false))
    };
    if let Some(c) = bag.configurable {
        d.set_configurable(c);
    }
    if let Some(e) = bag.enumerable {
        d.set_enumerable(e);
    }
    obj.define_property(scope, key, &d)
}

/// Собственные строковые ключи `obj`, включая неперечислимые, без символов, индексы —
/// строками: то же, что `Object.getOwnPropertyNames`, без исполнения JS. Прокси —
/// `None` до обращения к V8: его ловушка `ownKeys` — код страницы.
pub fn own_property_names<'s>(
    scope: &mut PinScope<'s, '_>,
    obj: Local<'s, v8::Object>,
) -> Option<Local<'s, v8::Array>> {
    if obj.is_proxy() {
        return None;
    }
    obj.get_own_property_names(
        scope,
        ::v8::GetPropertyNamesArgs {
            mode: ::v8::KeyCollectionMode::OwnOnly,
            property_filter: ::v8::PropertyFilter::ALL_PROPERTIES
                | ::v8::PropertyFilter::SKIP_SYMBOLS,
            index_filter: ::v8::IndexFilter::IncludeIndices,
            key_conversion: ::v8::KeyConversionMode::ConvertToString,
        },
    )
}

/// Собственные ключи-символы `obj`, включая неперечислимые: то же, что
/// `Object.getOwnPropertySymbols`, без исполнения JS. Прокси — `None` (см.
/// [`own_property_names`]).
pub fn own_property_symbols<'s>(
    scope: &mut PinScope<'s, '_>,
    obj: Local<'s, v8::Object>,
) -> Option<Local<'s, v8::Array>> {
    if obj.is_proxy() {
        return None;
    }
    obj.get_own_property_names(
        scope,
        ::v8::GetPropertyNamesArgs {
            mode: ::v8::KeyCollectionMode::OwnOnly,
            property_filter: ::v8::PropertyFilter::ALL_PROPERTIES
                | ::v8::PropertyFilter::SKIP_STRINGS,
            index_filter: ::v8::IndexFilter::SkipIndices,
            key_conversion: ::v8::KeyConversionMode::KeepNumbers,
        },
    )
}

/// `obj.[[OwnPropertyKeys]]()` (ECMAScript §10.1.11): все собственные ключи — строки
/// (индексы — строками) и символы, включая неперечислимые, в порядке спецификации.
/// У прокси исполняется ловушка `ownKeys` (код страницы); исключение — `None`
/// (брошено). Для преобразований WebIDL (`record<K, V>`, §3.2.23), где исполнение
/// JS — часть алгоритма.
pub fn own_keys<'s>(
    scope: &mut PinScope<'s, '_>,
    obj: Local<'s, v8::Object>,
) -> Option<Local<'s, v8::Array>> {
    obj.get_own_property_names(
        scope,
        ::v8::GetPropertyNamesArgs {
            mode: ::v8::KeyCollectionMode::OwnOnly,
            property_filter: ::v8::PropertyFilter::ALL_PROPERTIES,
            index_filter: ::v8::IndexFilter::IncludeIndices,
            key_conversion: ::v8::KeyConversionMode::ConvertToString,
        },
    )
}

/// `obj.[[GetOwnProperty]](key)` перечислимо: нет свойства — `false`. У прокси
/// исполняется ловушка `getOwnPropertyDescriptor`; исключение — `None` (брошено).
/// Ключ — строка или символ (иное — `None` без исполнения JS).
pub fn own_enumerable<'s>(
    scope: &mut PinScope<'s, '_>,
    obj: Local<'s, v8::Object>,
    key: Local<'s, v8::Value>,
) -> Option<bool> {
    let key: Local<v8::Name> = key.try_into().ok()?;
    let desc = obj.get_own_property_descriptor(scope, key)?;
    let Ok(desc) = Local::<v8::Object>::try_from(desc) else {
        return Some(false);
    };
    // Объект дескриптора создаёт V8 (`FromPropertyDescriptor`): собственное свойство
    // данных `enumerable` есть всегда — чтение кода страницы не исполняет.
    let k = v8::String::new(scope, "enumerable")?;
    Some(desc.get(scope, k.into())?.boolean_value(scope))
}

/// Новый контекст главного мира; `global_template` — шаблон глобального объекта.
pub fn new_context<'s>(
    scope: &mut PinScope<'s, '_, ()>,
    global_template: Option<Local<'s, v8::ObjectTemplate>>,
) -> Local<'s, v8::Context> {
    new_context_in_world(scope, global_template, WorldId::MAIN)
}

/// Новый контекст мира `world` (ADR 060; Blink `LocalWindowProxy::CreateContext`
/// для `DOMWrapperWorld` изолированного мира): свои встроенные и глобальный
/// объект, тот же DOM; обёртки объектов кучи в нём — обёртки этого мира (у
/// одного объекта в разных мирах — разные JS-объекты, свойства одной обёртки
/// другим мирам не видны). Мир не из этого изолята — паника.
#[track_caller]
pub fn new_context_in_world<'s>(
    scope: &mut PinScope<'s, '_, ()>,
    global_template: Option<Local<'s, v8::ObjectTemplate>>,
    world: WorldId,
) -> Local<'s, v8::Context> {
    let ctx = v8::Context::new(
        scope,
        v8::ContextOptions {
            global_template,
            ..Default::default()
        },
    );
    crate::world::assign(scope, ctx, world);
    crate::cached::init_global(scope, ctx);
    crate::console::install(scope, ctx);
    ctx
}

/// Отсоединяет глобальный прокси `ctx` от его глобального объекта (V8
/// `Context::DetachGlobal`; Blink `LocalWindowProxy::DisposeContext` с
/// `kGlobalObjectIsDetached` перед навигацией кадра). Функции и объекты `ctx`
/// остаются в нём: имена без квалификации ищутся на прежнем глобальном объекте,
/// `this` нестрогой функции и `globalThis` — прокси. Повторный вызов — ничего.
pub fn detach_global<'s>(scope: &mut PinScope<'s, '_, ()>, ctx: Local<'s, v8::Context>) {
    crate::context::detach_global(scope, ctx);
}

/// Новый контекст на глобальном прокси `old` (V8 `Context::New` с
/// `global_object`; Blink `LocalWindowProxy::CreateContext` с прежним
/// `global_proxy_`): тождество прокси сохраняется, глобальный объект и всё за ним —
/// новые, как у [`new_context`]. Прокси, ещё ведущий к `old`, сначала
/// отсоединяется ([`detach_global`]). Паника: прокси уже у другого контекста (не у
/// `old` и не отсоединён) или число внутренних полей прокси — не
/// `global_template` (без шаблона — 0; V8 требует того же размера прокси).
/// Новый контекст — в мире `old` (у каждого мира кадра свой прокси, Blink
/// `WindowProxyManager`).
#[track_caller]
pub fn new_context_reusing<'s>(
    scope: &mut PinScope<'s, '_, ()>,
    global_template: Option<Local<'s, v8::ObjectTemplate>>,
    old: Local<'s, v8::Context>,
) -> Local<'s, v8::Context> {
    let fields = global_template.map_or(0, |t| t.internal_field_count());
    let world = crate::world::context_world(scope, old);
    let global = crate::context::reusable_global(scope, old, fields);
    let ctx = v8::Context::new(
        scope,
        v8::ContextOptions {
            global_template,
            global_object: Some(global.into()),
            ..Default::default()
        },
    );
    crate::world::assign(scope, ctx, world);
    crate::cached::init_global(scope, ctx);
    crate::console::install(scope, ctx);
    ctx
}

/// Хендл V8 вне области (`v8::Global`), привязанный к своему `Runtime`:
/// не `Send` (уничтожается на потоке изолята), считается корнем `Runtime`
/// (изолят с живыми хендлами не освобождается), `get` после смерти
/// `Runtime` — паника.
pub struct GlobalRef<T> {
    g: v8::Global<T>,
    rt: RtRef,
    _thread: PhantomData<*const ()>,
}

impl<T> GlobalRef<T> {
    pub fn new<'s>(scope: &PinScope<'s, '_, ()>, l: Local<'s, T>) -> Self {
        GlobalRef {
            g: v8::Global::new(scope, l),
            rt: RtRef::current(),
            _thread: PhantomData,
        }
    }

    #[track_caller]
    pub fn get<'s>(&self, scope: &PinScope<'s, '_, ()>) -> Local<'s, T> {
        // Живой `Runtime` на потоке один, и область может быть только его.
        self.rt.assert_alive("GlobalRef");
        Local::new(scope, &self.g)
    }
}

/// ES-модули (HTML «module script», Blink `Modulator`): карта модулей realm,
/// загрузка графа через загрузчик клея, оценка, `import.meta`, `import()`, карты
/// импорта.
pub mod module {
    pub use crate::module::{
        FetchOptions, GraphDone, ModuleFetch, ModuleLoader, ModuleScript, ModuleSource, ModuleType, fetch_graph,
        host_options, inline_graph, register_import_map, set_loader,
    };
}
