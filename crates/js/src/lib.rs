//! untra-js: интерфейс уровня 3 (ADR 014 п. 4, проход 3) — `untra-dom` и
//! всё выше зависят только от этого крейта.
//!
//! Реэкспорт корня `untra-js-core` без `glue` и `v8`: этих имён в графе
//! прямых зависимостей уровня 3 нет, поэтому назвать их нельзя — граница
//! держится Cargo и компилятором, а не текстом исходников. Ни один тип
//! отсюда не отдаёт тип `v8` публичным методом, трейтом или `Deref`.
//! Безопасный код уровня 3 не получает неопределённого поведения; где это не
//! выражено типами — детерминированная паника.

#![forbid(unsafe_code)]

pub use untra_js_core::{
    AnyGc, Args, Attachment, BufferKind, Caught, Error, Fallible, Gc, GcCell, HeapInfo,
    HeapPrecision, InitOptions, JsBuffer, JsFunction, JsObject, JsPromise, JsValue, Member,
    MemberVec, NativeFn, Root, Runtime, RuntimeScope, Scope, ScriptPromise, Serialized,
    SourceOrigin, StackFrame, TimeZoneGroup, Trace, TracedPromise, TracedRef, Transferable, ValueKind, Visitor,
    WeakMember, WorldId, Wrappable, WrapperSlot, attach_to_clone, clone_attachment,
    compile_function, creation_global, creation_world, current_context_detached, current_global,
    current_script_frame, current_world, event_loop, heap_info, incumbent_global, init, nested,
    register_transferable, set_intl_defaults, testing, to_js, to_js_in, with_context_of,
    with_main_world_of,
};

#[doc(hidden)]
pub use untra_js_core::__private;
