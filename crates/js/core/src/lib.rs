//! untra-js-core: V8, куча cppgc и модель владения объектами (ADR 001, ADR 014).
//!
//! Единственный крейт Untra с `unsafe` для V8 и кучи cppgc. Три уровня доверия (ADR 014 п. 4)
//! держатся графом зависимостей Cargo:
//! - уровень 3 (`untra-dom` и выше) зависит только от фасада `untra-js`,
//!   который реэкспортирует корень этого крейта без [`glue`] и [`v8`]:
//!   области [`Scope`]/[`RuntimeScope`] без разыменования в изолят, [`Gc`],
//!   [`Member`], [`WeakMember`], [`MemberVec`], [`Root`], [`GcCell`],
//!   [`WrapperSlot`], [`TracedRef`], хендлы [`JsValue`]/[`JsObject`]/
//!   [`JsFunction`], `unsafe` трейт [`Trace`] (безопасно — `#[derive(Trace)]`),
//!   [`Wrappable`], [`init`] с типизированными параметрами, цикл событий
//!   [`event_loop`]. Безопасный код
//!   этого уровня не получает неопределённого поведения; где это не выражено
//!   типами — детерминированная паника;
//! - уровень 2 (клей: `untra-bindings`, `untra-page`) зависит от этого крейта
//!   и дополнительно видит [`glue`] и отобранную часть крейта `v8` ([`v8`]);
//!   держится на обзоре и запрещённых вызовах `./x lint`.

mod cached;
mod cage;
mod callback;
mod collection;
mod compile;
mod console;
mod console_sink;
mod context;
mod cross_origin;
mod data;
mod engine;
pub mod event_loop;
pub mod fpu;
mod gc;
pub mod glue;
mod heap_info;
mod import_map;
mod js;
mod module;
mod native;
mod roots;
mod runtime;
mod scope;
mod snapshot;
pub mod testing;
mod time_zone;
mod wasm;
mod watchdog;
mod workers;
mod world;
mod wrap;

pub use callback::{Error, Fallible};
pub use compile::{SourceOrigin, compile_function};
pub use console_sink::{StackFrame, current_script_frame};
pub use data::{Attachment, BufferKind, JsBuffer, Serialized, attach_to_clone, clone_attachment};
pub use gc::{
    AnyGc, Gc, GcCell, Member, MemberVec, Root, Trace, TracedPromise, TracedRef, Visitor, WeakMember,
    WrapperSlot,
};
pub use heap_info::{HeapInfo, HeapPrecision, heap_info};
pub use js::{Caught, JsFunction, JsObject, JsPromise, JsValue, ValueKind};
pub use native::{Args, NativeFn, ScriptPromise};
pub use roots::nested;
pub use runtime::{InitOptions, Runtime, init, set_intl_defaults};
pub use scope::{RuntimeScope, Scope};
pub use time_zone::TimeZoneGroup;
pub use untra_js_macros::Trace;
pub use wrap::{Transferable, Wrappable, register_transferable, creation_global, creation_world, current_context_detached, current_global, current_world, incumbent_global, to_js, to_js_in, with_context_of, with_main_world_of};
pub use world::WorldId;

/// Отобранная часть крейта `v8` для клея (уровень 2): значения, шаблоны,
/// области и макросы областей. Нет изолята и его создания (`Isolate`,
/// `OwnedIsolate`, `CreateParams`, `SnapshotCreator`, `Locker`), платформы,
/// `cppgc`, `TracedReference`, `Global`, `ContextOptions`, `ReturnValue`
/// (сырые колбэки) и `PropertyDescriptor` (хендлы без времени жизни области):
/// их заменяет [`glue`].
pub mod v8 {
    pub use ::v8::{
        Array, BigInt, Boolean, Context, ContextScope, Data, Exception, Function,
        FunctionCallbackArguments, FunctionTemplate, HandleScope, Integer, Intrinsic, Local, Message,
        Name, NewStringType, Number, Object, ObjectTemplate, PinScope, Primitive, Promise,
        PromiseResolver, PromiseState, PropertyAttribute, Script, ScriptOrigin, Signature, String, Symbol,
        Template, TryCatch, Value, null, scope, tc_scope, undefined,
    };
}

#[doc(hidden)]
pub mod __private {
    /// Поле с `#[no_trace]` обязано быть `Send`: все GC-ссылки не `Send`,
    /// значит в таком поле их нет.
    pub fn assert_no_gc<T: Send + ?Sized>() {}
}
