//! Данные JS для уровня 3 без сырых указателей: буферы (`ArrayBuffer`,
//! представления) — копированием байт в обе стороны; структурное клонирование
//! (HTML «StructuredSerializeForStorage» / «StructuredDeserialize») —
//! `ValueSerializer`/`ValueDeserializer` V8, как у Blink.

use crate::event_loop::{InJs, checkpoint};
use crate::{Error, Fallible, JsObject, JsValue, Scope, roots};
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::LocalKey;
use v8::{Local, PinScope, ValueDeserializerHelper, ValueSerializerHelper};

/// Вид буфера: `ArrayBuffer` (в том числе `SharedArrayBuffer`), `DataView` или
/// типизированный массив (имя — как `DOMArrayBufferView::TypeName` Blink).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BufferKind {
    ArrayBuffer,
    DataView,
    Int8,
    Uint8,
    Uint8Clamped,
    Int16,
    Uint16,
    Int32,
    Uint32,
    Float16,
    Float32,
    Float64,
    BigInt64,
    BigUint64,
}

impl BufferKind {
    /// Имя вида (`Uint8`, `Float64`, `DataView`, `ArrayBuffer`).
    pub fn name(self) -> &'static str {
        match self {
            BufferKind::ArrayBuffer => "ArrayBuffer",
            BufferKind::DataView => "DataView",
            BufferKind::Int8 => "Int8",
            BufferKind::Uint8 => "Uint8",
            BufferKind::Uint8Clamped => "Uint8Clamped",
            BufferKind::Int16 => "Int16",
            BufferKind::Uint16 => "Uint16",
            BufferKind::Int32 => "Int32",
            BufferKind::Uint32 => "Uint32",
            BufferKind::Float16 => "Float16",
            BufferKind::Float32 => "Float32",
            BufferKind::Float64 => "Float64",
            BufferKind::BigInt64 => "BigInt64",
            BufferKind::BigUint64 => "BigUint64",
        }
    }

    /// Размер элемента в байтах (`ArrayBuffer`, `DataView` — 1).
    pub fn element_size(self) -> usize {
        match self {
            BufferKind::ArrayBuffer | BufferKind::DataView | BufferKind::Int8 | BufferKind::Uint8 | BufferKind::Uint8Clamped => 1,
            BufferKind::Int16 | BufferKind::Uint16 | BufferKind::Float16 => 2,
            BufferKind::Int32 | BufferKind::Uint32 | BufferKind::Float32 => 4,
            BufferKind::Float64 | BufferKind::BigInt64 | BufferKind::BigUint64 => 8,
        }
    }

    /// Типизированный массив (не `ArrayBuffer` и не `DataView`).
    pub fn is_typed_array(self) -> bool {
        !matches!(self, BufferKind::ArrayBuffer | BufferKind::DataView)
    }
}

/// Буфер JS: `ArrayBuffer`, `SharedArrayBuffer` или представление
/// (`ArrayBufferView`). Байты — только копией ([`JsBuffer::to_vec`],
/// [`JsBuffer::write`]); указателя на содержимое уровень 3 не получает.
#[derive(Clone, Copy)]
pub struct JsBuffer<'s>(pub(crate) Local<'s, v8::Object>);

impl<'s> JsValue<'s> {
    /// Буфер, если значение — `ArrayBuffer`, `SharedArrayBuffer` или
    /// `ArrayBufferView`.
    pub fn as_buffer(self) -> Option<JsBuffer<'s>> {
        let v = self.0;
        if v.is_array_buffer() || v.is_shared_array_buffer() || v.is_array_buffer_view() {
            v.try_into().ok().map(JsBuffer)
        } else {
            None
        }
    }
}

impl<'s> From<JsBuffer<'s>> for JsValue<'s> {
    fn from(b: JsBuffer<'s>) -> Self {
        JsValue(b.0.into())
    }
}

/// Хранилище и границы байт буфера.
struct Span {
    store: v8::SharedRef<v8::BackingStore>,
    offset: usize,
    len: usize,
}

impl<'s> JsBuffer<'s> {
    /// Новый буфер вида `kind` в текущем контексте над новым `ArrayBuffer` из байт
    /// `bytes` (хранилище забирает вектор, без копии): `ArrayBuffer` — он сам,
    /// представление — от начала на всю длину. Длина не кратна размеру элемента —
    /// `None`.
    pub fn new(cx: &mut Scope<'s, '_>, kind: BufferKind, bytes: Vec<u8>) -> Option<JsBuffer<'s>> {
        let len = bytes.len();
        if !len.is_multiple_of(kind.element_size()) {
            return None;
        }
        let store = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
        let scope = cx.pin();
        let ab = v8::ArrayBuffer::with_backing_store(scope, &store);
        if kind == BufferKind::ArrayBuffer {
            return Some(JsBuffer(ab.into()));
        }
        make_view(scope, kind, ab, 0, len / kind.element_size()).map(JsBuffer)
    }

    /// Новое представление вида `kind` текущего контекста над `buffer`
    /// (ECMAScript `Construct(%TypedArray%/%DataView%, « buffer, byteOffset, length »)`;
    /// представление «тем же конструктором, что у исходного» — `new_view(cx,
    /// src.kind(), …)`, как `view_constructor` Blink): `length` — в элементах
    /// (`DataView` — в байтах). `None`: `buffer` — не `ArrayBuffer` (представление,
    /// `SharedArrayBuffer`), отсоединён, `kind` — `ArrayBuffer`, смещение не кратно
    /// элементу, `byte_offset + length * element_size` за длиной буфера (как
    /// `RangeError` конструктора). Код страницы не исполняется.
    pub fn new_view(
        cx: &mut Scope<'s, '_>,
        kind: BufferKind,
        buffer: JsBuffer<'s>,
        byte_offset: usize,
        length: usize,
    ) -> Option<JsBuffer<'s>> {
        let v: Local<v8::Value> = buffer.0.into();
        let ab = Local::<v8::ArrayBuffer>::try_from(v).ok()?;
        let size = kind.element_size();
        let end = length.checked_mul(size).and_then(|n| n.checked_add(byte_offset))?;
        if kind == BufferKind::ArrayBuffer || ab.was_detached() || !byte_offset.is_multiple_of(size) || end > ab.byte_length() {
            return None;
        }
        make_view(cx.pin(), kind, ab, byte_offset, length).map(JsBuffer)
    }

    /// `ArrayBuffer` за буфером (\[\[ViewedArrayBuffer\]\] представления;
    /// `ArrayBuffer`/`SharedArrayBuffer` — он сам). Малый массив в куче V8
    /// сначала выносится в хранилище (`ArrayBufferView::Buffer`). `None` —
    /// представление над `SharedArrayBuffer` (`v8` 152.2.0 отдаёт только
    /// `ArrayBuffer`) или исполнение прервано.
    pub fn buffer(self, cx: &mut Scope<'s, '_>) -> Option<JsBuffer<'s>> {
        let v: Local<v8::Value> = self.0.into();
        if v.is_array_buffer() || v.is_shared_array_buffer() {
            return Some(self);
        }
        let view = Local::<v8::ArrayBufferView>::try_from(v).ok()?;
        view.buffer(cx.pin()).map(|ab| JsBuffer(ab.into()))
    }

    /// Смещение в байтах от начала `ArrayBuffer` (\[\[ByteOffset\]\]; `ArrayBuffer` и
    /// отсоединённое представление — 0).
    pub fn byte_offset(self) -> usize {
        let v: Local<v8::Value> = self.0.into();
        Local::<v8::ArrayBufferView>::try_from(v).map_or(0, |view| view.byte_offset())
    }

    /// Буфер отсоединён (ECMAScript `IsDetachedBuffer`; у представления — его
    /// `ArrayBuffer`). `SharedArrayBuffer` — никогда.
    pub fn is_detached(self, cx: &mut Scope<'s, '_>) -> bool {
        let v: Local<v8::Value> = self.0.into();
        if let Ok(ab) = Local::<v8::ArrayBuffer>::try_from(v) {
            return ab.was_detached();
        }
        let Ok(view) = Local::<v8::ArrayBufferView>::try_from(v) else {
            return false;
        };
        if !view.has_buffer() && view.byte_length() != 0 {
            // Массив в куче V8 отсоединён быть не может.
            return false;
        }
        view.buffer(cx.pin()).is_some_and(|ab| ab.was_detached())
    }

    /// ECMAScript `DetachArrayBuffer(buffer)`: `ArrayBuffer` отсоединяется вместе
    /// со всеми представлениями. Ошибки — `TypeError`: не `ArrayBuffer`
    /// (представление, `SharedArrayBuffer`), не отсоединяемый (память
    /// WebAssembly), не совпал \[\[ArrayBufferDetachKey\]\] (исключение V8).
    /// Уже отсоединённый — `Ok`.
    pub fn detach(self, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        let ab = self.detachable()?;
        let caught = {
            let s = cx.pin();
            v8::tc_scope!(let tc, s);
            match ab.detach(None) {
                Some(_) => None,
                None => Some(tc.exception()),
            }
        };
        match caught {
            None => Ok(()),
            Some(Some(e)) => Err(Error::value(cx, JsValue(e))),
            Some(None) => Err(Error::Thrown),
        }
    }

    /// Streams `TransferArrayBuffer(buffer)` (как Blink
    /// `ReadableByteStreamController::TransferArrayBuffer`): хранилище уходит в
    /// новый `ArrayBuffer` текущего контекста, `buffer` отсоединяется. Не
    /// `ArrayBuffer`, отсоединён, не отсоединяемый — `TypeError` (`Could not
    /// transfer ArrayBuffer`); ключ отсоединения — как у [`JsBuffer::detach`].
    /// Результат — буфер фиксированной длины, как «new ArrayBuffer» шага
    /// Streams: у растяжимого `buffer` (`resizable`) байты текущей длины
    /// копируются в новое хранилище (хранилище растяжимого V8 оставило бы
    /// растяжимым и результат).
    pub fn transfer(self, cx: &mut Scope<'s, '_>) -> Fallible<JsBuffer<'s>> {
        let ab = self.detachable()?;
        if ab.was_detached() {
            return Err(Error::Type("Could not transfer ArrayBuffer".into()));
        }
        let mut store = ab.get_backing_store();
        if store.is_resizable_by_user_javascript() {
            let bytes: Vec<u8> = store[..ab.byte_length()].iter().map(std::cell::Cell::get).collect();
            store = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
        }
        self.detach(cx)?;
        let ab = v8::ArrayBuffer::with_backing_store(cx.pin(), &store);
        Ok(JsBuffer(ab.into()))
    }

    fn detachable(self) -> Fallible<Local<'s, v8::ArrayBuffer>> {
        let v: Local<v8::Value> = self.0.into();
        let bad = || Error::Type("Could not transfer ArrayBuffer".into());
        let ab = Local::<v8::ArrayBuffer>::try_from(v).map_err(|_| bad())?;
        if !ab.is_detachable() {
            return Err(bad());
        }
        Ok(ab)
    }

    pub fn kind(self) -> BufferKind {
        let v = self.0;
        if v.is_array_buffer() || v.is_shared_array_buffer() {
            BufferKind::ArrayBuffer
        } else if v.is_data_view() {
            BufferKind::DataView
        } else if v.is_int8_array() {
            BufferKind::Int8
        } else if v.is_uint8_array() {
            BufferKind::Uint8
        } else if v.is_uint8_clamped_array() {
            BufferKind::Uint8Clamped
        } else if v.is_int16_array() {
            BufferKind::Int16
        } else if v.is_uint16_array() {
            BufferKind::Uint16
        } else if v.is_int32_array() {
            BufferKind::Int32
        } else if v.is_uint32_array() {
            BufferKind::Uint32
        } else if v.is_float16_array() {
            BufferKind::Float16
        } else if v.is_float32_array() {
            BufferKind::Float32
        } else if v.is_float64_array() {
            BufferKind::Float64
        } else if v.is_big_int64_array() {
            BufferKind::BigInt64
        } else {
            BufferKind::BigUint64
        }
    }

    /// Хранилище — `SharedArrayBuffer`.
    pub fn is_shared(self, cx: &mut Scope<'s, '_>) -> bool {
        self.store(cx).is_some_and(|s| s.is_shared())
    }

    /// Хранилище меняет размер (`ArrayBuffer` с `maxByteLength`, растущий
    /// `SharedArrayBuffer`).
    pub fn is_resizable(self, cx: &mut Scope<'s, '_>) -> bool {
        self.store(cx).is_some_and(|s| s.is_resizable_by_user_javascript())
    }

    /// Длина в байтах (отсоединённый — 0).
    pub fn byte_length(self, cx: &mut Scope<'s, '_>) -> usize {
        self.span(cx).map_or(0, |s| s.len)
    }

    fn store(self, cx: &mut Scope<'s, '_>) -> Option<v8::SharedRef<v8::BackingStore>> {
        let v: Local<v8::Value> = self.0.into();
        if let Ok(ab) = Local::<v8::ArrayBuffer>::try_from(v) {
            return Some(ab.get_backing_store());
        }
        if let Ok(sab) = Local::<v8::SharedArrayBuffer>::try_from(v) {
            return Some(sab.get_backing_store());
        }
        let view = Local::<v8::ArrayBufferView>::try_from(v).ok()?;
        // `buffer` выносит содержимое малого массива из кучи V8 в хранилище.
        let ab = view.buffer(cx.pin())?;
        Some(ab.get_backing_store())
    }

    fn span(self, cx: &mut Scope<'s, '_>) -> Option<Span> {
        let v: Local<v8::Value> = self.0.into();
        let (offset, len) = if let Ok(view) = Local::<v8::ArrayBufferView>::try_from(v) {
            (view.byte_offset(), view.byte_length())
        } else if let Ok(ab) = Local::<v8::ArrayBuffer>::try_from(v) {
            if ab.was_detached() {
                return None;
            }
            (0, ab.byte_length())
        } else if let Ok(sab) = Local::<v8::SharedArrayBuffer>::try_from(v) {
            (0, sab.byte_length())
        } else {
            return None;
        };
        let store = self.store(cx)?;
        // Отсоединённое хранилище пусто; длина представления за его пределами
        // (сжатый буфер) — пусто, как `IsOutOfBounds` V8.
        let end = offset.checked_add(len)?;
        if len == 0 || end > store.byte_length() {
            return None;
        }
        Some(Span { store, offset, len })
    }

    /// Копия байт. Общую память (`SharedArrayBuffer`) другой поток может менять во
    /// время копии: каждый байт — отдельное атомарное чтение (Blink `AtomicReadMemcpy`).
    pub fn to_vec(self, cx: &mut Scope<'s, '_>) -> Vec<u8> {
        let Some(s) = self.span(cx) else { return Vec::new() };
        let Some(base) = s.store.data() else { return Vec::new() };
        if s.store.is_shared() {
            let base = base.as_ptr().cast::<u8>();
            return (s.offset..s.offset + s.len)
                .map(|i| {
                    // SAFETY: `offset + len <= byte_length` хранилища (проверено в `span`),
                    // общее хранилище не сжимается и живо, пока жив `s.store`; у `AtomicU8`
                    // выравнивание 1; Rust трогает эту память только атомарно, ссылок `&[u8]` на неё нет.
                    let byte = unsafe { AtomicU8::from_ptr(base.add(i)) };
                    byte.load(Ordering::Relaxed)
                })
                .collect();
        }
        let mut out = vec![0u8; s.len];
        // SAFETY: `offset + len <= byte_length` хранилища (проверено в `span`);
        // хранилище живо, пока жив `s.store`; память не общая между потоками,
        // а JS во время копии не исполняется (область занята этим вызовом).
        unsafe {
            std::ptr::copy_nonoverlapping(
                base.as_ptr().cast::<u8>().add(s.offset),
                out.as_mut_ptr(),
                s.len,
            );
        }
        out
    }

    /// Пишет `src` с начала буфера (не больше его длины); возврат — записано
    /// байт. `SharedArrayBuffer` — паника: запись не атомарная, с другим потоком была бы гонка.
    pub fn write(self, cx: &mut Scope<'s, '_>, src: &[u8]) -> usize {
        let Some(s) = self.span(cx) else { return 0 };
        assert!(!s.store.is_shared(), "JsBuffer::write: SharedArrayBuffer");
        let Some(base) = s.store.data() else { return 0 };
        let n = src.len().min(s.len);
        // SAFETY: как в `to_vec`; `n <= len`.
        unsafe {
            std::ptr::copy_nonoverlapping(
                src.as_ptr(),
                base.as_ptr().cast::<u8>().add(s.offset),
                n,
            );
        }
        n
    }
}

/// Представление вида `kind` (не `ArrayBuffer`) над `ab`; границы проверены
/// вызывающим. `length` — в элементах.
fn make_view<'s>(
    scope: &mut PinScope<'s, '_>,
    kind: BufferKind,
    ab: Local<'s, v8::ArrayBuffer>,
    off: usize,
    n: usize,
) -> Option<Local<'s, v8::Object>> {
    Some(match kind {
        BufferKind::ArrayBuffer => return None,
        BufferKind::DataView => v8::DataView::new(scope, ab, off, n).into(),
        BufferKind::Int8 => v8::Int8Array::new(scope, ab, off, n)?.into(),
        BufferKind::Uint8 => v8::Uint8Array::new(scope, ab, off, n)?.into(),
        BufferKind::Uint8Clamped => v8::Uint8ClampedArray::new(scope, ab, off, n)?.into(),
        BufferKind::Int16 => v8::Int16Array::new(scope, ab, off, n)?.into(),
        BufferKind::Uint16 => v8::Uint16Array::new(scope, ab, off, n)?.into(),
        BufferKind::Int32 => v8::Int32Array::new(scope, ab, off, n)?.into(),
        BufferKind::Uint32 => v8::Uint32Array::new(scope, ab, off, n)?.into(),
        BufferKind::Float16 => {
            let a = v8::Float16Array::new(scope, ab, off, n)?;
            // SAFETY: `Float16Array` — объект JS (`IsFloat16Array` ⇒ `IsObject`);
            // `v8` 152.2.0 не даёт приведения `From`, только `TryFrom` в обратную
            // сторону и `Deref` к `TypedArray`.
            unsafe { Local::<v8::Object>::cast_unchecked(a) }
        }
        BufferKind::Float32 => v8::Float32Array::new(scope, ab, off, n)?.into(),
        BufferKind::Float64 => v8::Float64Array::new(scope, ab, off, n)?.into(),
        BufferKind::BigInt64 => v8::BigInt64Array::new(scope, ab, off, n)?.into(),
        BufferKind::BigUint64 => v8::BigUint64Array::new(scope, ab, off, n)?.into(),
    })
}

// ---------- структурное клонирование ----------

/// Результат HTML «StructuredSerialize» / «StructuredSerializeForStorage» /
/// «StructuredSerializeWithTransfer»: байты формата V8 (`ValueSerializer`), без
/// ссылок на кучу; модули WebAssembly (только не для хранения) — скомпилированные
/// модули V8 (общие для изолятов процесса, как у Blink); хранилища перенесённых
/// `ArrayBuffer`; вложения ([`attach_to_clone`]); `Send`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Serialized {
    bytes: Vec<u8>,
    modules: WasmModules,
    buffers: TransferredBuffers,
    attachments: Attachments,
}

/// Внутренний объект клона вне его байтов (Blink `SerializedScriptValue::blob_data_handles_`): в
/// байтах — номер, действительный только в своём клоне; живёт, пока жив клон.
pub type Attachment = Arc<dyn Any + Send + Sync>;

#[derive(Clone, Default)]
struct Attachments(Arc<Vec<Attachment>>);

impl PartialEq for Attachments {
    fn eq(&self, o: &Self) -> bool {
        Arc::ptr_eq(&self.0, &o.0) || (self.0.is_empty() && o.0.is_empty())
    }
}

impl Eq for Attachments {}

impl std::fmt::Debug for Attachments {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Attachments({})", self.0.len())
    }
}

/// Вложения записываемого клона.
type Writing = Rc<RefCell<Vec<Attachment>>>;

thread_local! {
    /// Клон, чей платформенный объект записывается сейчас; `None` — не запись или запись для хранения.
    static WRITING: RefCell<Option<Writing>> = const { RefCell::new(None) };
    /// Вложения клона, чей платформенный объект читается сейчас.
    static READING: RefCell<Attachments> = RefCell::default();
    /// Отказ шагов сериализации записываемого объекта ([`Serialized::refuse_object`]).
    static REFUSAL: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Значение ячейки на время шагов одного объекта; прежнее возвращается при выходе, в том числе при панике.
struct Within<T: 'static>(&'static LocalKey<RefCell<T>>, Option<T>);

impl<T: 'static> Within<T> {
    fn new(key: &'static LocalKey<RefCell<T>>, v: T) -> Within<T> {
        Within(key, Some(key.replace(v)))
    }
}

impl<T: 'static> Drop for Within<T> {
    fn drop(&mut self) {
        if let Some(old) = self.1.take() {
            self.0.replace(old);
        }
    }
}

/// Для шагов сериализации: приложить объект к клону, в данные писать номер. `None` — клон для
/// хранения (HTML «forStorage»): он переживает процесс, в данные идёт само содержимое.
pub fn attach_to_clone(a: Attachment) -> Option<u32> {
    let list = WRITING.with_borrow(Clone::clone)?;
    let mut list = list.borrow_mut();
    let id = u32::try_from(list.len()).ok()?;
    list.push(a);
    Some(id)
}

/// Для шагов десериализации: вложение читаемого клона по номеру из [`attach_to_clone`].
pub fn clone_attachment(id: u32) -> Option<Attachment> {
    READING.with_borrow(|a| a.0.get(id as usize).cloned())
}

/// Скомпилированные модули WebAssembly клона (номер — `transfer id` V8).
#[derive(Clone, Default)]
struct WasmModules(Arc<Vec<v8::CompiledWasmModule>>);

impl PartialEq for WasmModules {
    fn eq(&self, o: &Self) -> bool {
        Arc::ptr_eq(&self.0, &o.0) || (self.0.is_empty() && o.0.is_empty())
    }
}

impl Eq for WasmModules {}

impl std::fmt::Debug for WasmModules {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "WasmModules({})", self.0.len())
    }
}

/// Хранилище отсоединённого при переносе `ArrayBuffer`.
struct Store(v8::SharedRef<v8::BackingStore>);

// SAFETY: `BackingStore` не `Sync` потому, что его байты читают и пишут объекты
// `ArrayBuffer` изолята. Здесь хранилище взято у отсоединённого `ArrayBuffer`
// (`Serialized::serialize_transfer`): ни один объект JS на него больше не
// ссылается, байты никто не трогает. Через потоки оно только перемещается (под
// `Mutex`, без чтения байт) и отдаётся одному новому `ArrayBuffer` в потоке
// десериализации (`TransferredBuffers::take`, один раз); счётчик ссылок
// `shared_ptr` атомарный.
unsafe impl Send for Store {}

/// Хранилища `ArrayBuffer` из списка переноса (номер — `transfer id` V8): их
/// забирает первая десериализация (как распаковка `SerializedScriptValue` Blink),
/// следующие дают `null`.
#[derive(Clone, Default)]
struct TransferredBuffers(Option<Arc<Mutex<Vec<Option<Store>>>>>);

impl TransferredBuffers {
    fn take(&self) -> Vec<Option<Store>> {
        match &self.0 {
            Some(m) => m.lock().unwrap_or_else(PoisonError::into_inner).iter_mut().map(Option::take).collect(),
            None => Vec::new(),
        }
    }
}

impl PartialEq for TransferredBuffers {
    fn eq(&self, o: &Self) -> bool {
        match (&self.0, &o.0) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl Eq for TransferredBuffers {}

impl std::fmt::Debug for TransferredBuffers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let n = self.0.as_ref().map_or(0, |m| m.lock().unwrap_or_else(PoisonError::into_inner).len());
        write!(f, "TransferredBuffers({n})")
    }
}

/// Первое `uint32` платформенного объекта в потоке `ValueSerializer`: данные
/// шагов сериализации клея (длина и байты) или номер перенесённого объекта.
const HOST_SERIALIZED: u32 = 0;
const HOST_TRANSFERRED: u32 = 1;

/// `DataCloneError` с текстом.
fn clone_error(message: String) -> Error {
    Error::Dom { name: "DataCloneError", message }
}

/// Делегат сериализатора: `DataCloneError` записывается, а не бросается
/// значением страницы. Колбэки не паникуют (их зовёт C++): шаги переносимых
/// типов идут под `catch_unwind`.
struct SerDelegate<'s> {
    /// HTML «forStorage».
    for_storage: bool,
    modules: Rc<RefCell<Vec<v8::CompiledWasmModule>>>,
    attachments: Writing,
    /// Платформенные объекты списка переноса по порядку (номер — место здесь).
    hosts: Vec<Local<'s, v8::Object>>,
    /// В значении встретилась общая память (не для хранения): отказ — после
    /// переноса буферов, как Blink `Serialize`.
    shared: Rc<Cell<bool>>,
}

impl v8::ValueSerializerImpl for SerDelegate<'_> {
    fn throw_data_clone_error<'s>(&self, scope: &mut PinScope<'s, '_>, message: Local<'s, v8::String>) {
        let text = message.to_rust_string_lossy(scope);
        CLONE_ERROR.with(|c| *c.borrow_mut() = Some(clone_error(text)));
        // V8 ждёт брошенного исключения; его ловит `TryCatch` в `serialize`.
        scope.throw_exception(message.into());
    }

    fn has_custom_host_object(&self, _isolate: &v8::Isolate) -> bool {
        true
    }

    /// Платформенный объект (обёртка) — «host object».
    fn is_host_object<'s>(&self, _scope: &mut PinScope<'s, '_>, object: Local<'s, v8::Object>) -> Option<bool> {
        Some(object.is_api_wrapper())
    }

    /// Платформенный объект: из списка переноса — проверка его типа
    /// (`Transferable::transfer_check`) и номер; переносимого типа вне списка —
    /// «A I could not be cloned because it was not transferred.»; иначе шаги
    /// сериализации клея (`glue::set_host_codec`, `[Serializable]`) — длина и
    /// байты; не сериализуем — Blink «I object could not be cloned.», обёртка
    /// API без объекта платформы — «An object could not be cloned.».
    fn write_host_object<'s>(
        &self,
        scope: &mut PinScope<'s, '_>,
        object: Local<'s, v8::Object>,
        value_serializer: &dyn ValueSerializerHelper,
    ) -> Option<bool> {
        let mark = roots::height();
        let listed = self.hosts.iter().position(|h| h.strict_equals(object.into()));
        let g = crate::wrap::unwrap_any(scope, object);
        let typed = match g {
            Some(g) => crate::wrap::transfer_steps(scope, g).map(|st| (g, st)),
            None => None,
        };
        let steps = match (typed, listed) {
            (Some((g, st)), Some(_)) => user_steps(scope, |cx| (st.check)(cx, g)),
            (Some((g, st)), None) => user_steps(scope, |_| Err((st.not_transferred)(g))),
            (None, _) => Ok(()),
        };
        roots::truncate(mark);
        if let Err(e) = steps {
            return refuse_with(scope, e);
        }
        if let Some(index) = listed.and_then(|i| u32::try_from(i).ok()) {
            value_serializer.write_uint32(HOST_TRANSFERRED);
            value_serializer.write_uint32(index);
            return Some(true);
        }
        let codec = crate::wrap::registry(scope).host;
        let (data, refusal) = {
            let _list = Within::new(&WRITING, (!self.for_storage).then(|| self.attachments.clone()));
            let _refusal = Within::new(&REFUSAL, None);
            let data = codec.and_then(|c| (c.write)(scope, object));
            (data, REFUSAL.take())
        };
        if let Some(text) = refusal {
            return refuse(scope, &text);
        }
        if let Some(data) = data
            && let Ok(len) = u32::try_from(data.len())
        {
            value_serializer.write_uint32(HOST_SERIALIZED);
            value_serializer.write_uint32(len);
            value_serializer.write_raw_bytes(&data);
            return Some(true);
        }
        if g.is_none() {
            // Обёртка API без объекта платформы (задача `console.createTask`):
            // Blink `WriteHostObject` — не `V8DOMWrapper::IsWrapper`.
            return refuse(scope, "An object could not be cloned.");
        }
        let name = object.get_constructor_name().to_rust_string_lossy(scope);
        refuse(scope, &format!("{name} object could not be cloned."))
    }

    /// Общая память (`SharedArrayBuffer`, общая память WebAssembly) не
    /// сериализуется: для хранения — отказ сразу (Blink `GetSharedArrayBufferId`),
    /// иначе — только отметка: без межсайтовой изоляции, которой у страницы нет,
    /// `serialize_with` откажет после записи значения и переноса буферов (Blink
    /// `Serialize`, после `FinalizeTransfer`; тексты Chrome 157). Номер в данных
    /// не используется: такой клон не выдаётся. Заглушка крейта `v8` здесь не
    /// вызывается.
    fn get_shared_array_buffer_id<'s>(
        &self,
        scope: &mut PinScope<'s, '_>,
        _shared_array_buffer: Local<'s, v8::SharedArrayBuffer>,
    ) -> Option<u32> {
        if self.for_storage {
            return refuse(scope, "A SharedArrayBuffer can not be serialized for storage.");
        }
        self.shared.set(true);
        Some(0)
    }

    /// Модуль WebAssembly: для хранения — отказ (текст Chrome 157), иначе —
    /// скомпилированный модуль в клоне (номер — `transfer id`).
    fn get_wasm_module_transfer_id(
        &self,
        scope: &mut PinScope<'_, '_>,
        module: Local<v8::WasmModuleObject>,
    ) -> Option<u32> {
        if self.for_storage {
            return refuse(scope, "A WebAssembly.Module can not be serialized for storage.");
        }
        let mut m = self.modules.borrow_mut();
        let id = u32::try_from(m.len()).ok()?;
        m.push(module.get_compiled_module());
        Some(id)
    }
}

/// Шаги переносимого типа (код вызывающего) из делегата сериализатора: во
/// вложенной области, стек корней усекается, паника — `Error` (как `guard`).
fn user_steps<'s, 'i>(
    scope: &mut PinScope<'s, 'i>,
    f: impl for<'g, 'j> FnOnce(&mut Scope<'g, 'j>) -> Result<(), String>,
) -> Fallible<()> {
    let mark = roots::height();
    let r = catch_unwind(AssertUnwindSafe(|| {
        v8::scope!(let inner, scope);
        f(Scope::from_pin(inner))
    }));
    roots::truncate(mark);
    match r {
        Ok(r) => r.map_err(clone_error),
        Err(panic) => Err(crate::callback::panic_error(&*panic)),
    }
}

/// `DataCloneError` делегата: текст — в `CLONE_ERROR`, V8 — брошенное значение
/// (его ловит `TryCatch` в `serialize`).
fn refuse<T>(scope: &mut PinScope<'_, '_>, text: &str) -> Option<T> {
    refuse_with(scope, clone_error(text.to_string()))
}

/// Ошибка делегата: в `CLONE_ERROR`, V8 — брошенное значение.
fn refuse_with<T>(scope: &mut PinScope<'_, '_>, e: Error) -> Option<T> {
    CLONE_ERROR.with(|c| *c.borrow_mut() = Some(e));
    let msg = v8::String::new(scope, "DataCloneError").unwrap_or_else(|| v8::String::empty(scope));
    scope.throw_exception(msg.into());
    None
}

/// Делегат десериализатора: байты — только из `serialize`; платформенный объект —
/// шаги десериализации клея или перенесённый объект по номеру, модуль
/// WebAssembly — из модулей клона, общей памяти нет; иное — отказ (`deserialize`
/// даёт `null`), без заглушек крейта `v8`.
struct DeDelegate<'s> {
    modules: WasmModules,
    attachments: Attachments,
    /// Объекты, подставляемые вместо перенесённых (по номеру).
    received: Vec<Local<'s, v8::Object>>,
}

fn refuse_read(scope: &mut PinScope<'_, '_>) {
    let msg = v8::String::new(scope, "DataCloneError").unwrap_or_else(|| v8::String::empty(scope));
    scope.throw_exception(msg.into());
}

impl v8::ValueDeserializerImpl for DeDelegate<'_> {
    fn read_host_object<'s>(
        &self,
        scope: &mut PinScope<'s, '_>,
        value_deserializer: &dyn ValueDeserializerHelper,
    ) -> Option<Local<'s, v8::Object>> {
        let mut tag = 0u32;
        let o = if !value_deserializer.read_uint32(&mut tag) {
            None
        } else if tag == HOST_TRANSFERRED {
            let mut index = 0u32;
            value_deserializer
                .read_uint32(&mut index)
                .then(|| self.received.get(index as usize))
                .flatten()
                .map(|r| Local::new(scope, *r))
        } else if tag == HOST_SERIALIZED {
            let codec = crate::wrap::registry(scope).host;
            let mut len = 0u32;
            let data = (codec.is_some() && value_deserializer.read_uint32(&mut len))
                .then(|| value_deserializer.read_raw_bytes(len as usize).map(<[u8]>::to_vec))
                .flatten();
            match (codec, data) {
                (Some(c), Some(d)) => {
                    let _list = Within::new(&READING, self.attachments.clone());
                    (c.read)(scope, &d)
                }
                _ => None,
            }
        } else {
            None
        };
        if o.is_none() {
            refuse_read(scope);
        }
        o
    }

    fn get_shared_array_buffer_from_id<'s>(
        &self,
        scope: &mut PinScope<'s, '_>,
        _transfer_id: u32,
    ) -> Option<Local<'s, v8::SharedArrayBuffer>> {
        refuse_read(scope);
        None
    }

    fn get_wasm_module_from_id<'s>(
        &self,
        scope: &mut PinScope<'s, '_>,
        clone_id: u32,
    ) -> Option<Local<'s, v8::WasmModuleObject>> {
        let m = self
            .modules
            .0
            .get(clone_id as usize)
            .and_then(|m| v8::WasmModuleObject::from_compiled_module(scope, m));
        if m.is_none() {
            refuse_read(scope);
        }
        m
    }
}

/// Список переноса, разобранный как Blink `ExtractTransferables`: `ArrayBuffer`
/// и платформенные объекты переносимых типов по порядку.
struct Transfer<'s> {
    buffers: Vec<Local<'s, v8::ArrayBuffer>>,
    hosts: Vec<Local<'s, v8::Object>>,
}

/// Blink `SerializedScriptValue::ExtractTransferables`: повтор — «I at index N is
/// a duplicate of an earlier I.», иное (общая память, обычный объект, платформенный
/// объект без [`crate::Transferable`]) — «Value at index N does not have a
/// transferable type.». Код страницы не исполняется.
fn extract<'s>(cx: &mut Scope<'s, '_>, transfer: &[JsObject<'s>]) -> Fallible<Transfer<'s>> {
    let mut t = Transfer { buffers: Vec::new(), hosts: Vec::new() };
    let mark = roots::height();
    let r = (|| {
        for (i, o) in transfer.iter().enumerate() {
            let v: Local<v8::Value> = o.0.into();
            if let Ok(ab) = Local::<v8::ArrayBuffer>::try_from(v) {
                if t.buffers.iter().any(|b| b.strict_equals(v)) {
                    let text = format!("ArrayBuffer at index {i} is a duplicate of an earlier ArrayBuffer.");
                    return Err(clone_error(text));
                }
                t.buffers.push(ab);
                continue;
            }
            let s = cx.pin();
            let g = crate::wrap::unwrap_any(s, o.0);
            let typed = match g {
                Some(g) => crate::wrap::transfer_steps(s, g).map(|st| (g, st)),
                None => None,
            };
            let Some((g, st)) = typed else {
                return Err(clone_error(format!("Value at index {i} does not have a transferable type.")));
            };
            if t.hosts.iter().any(|h| h.strict_equals(v)) {
                return Err(clone_error((st.duplicate)(g, i)));
            }
            t.hosts.push(o.0);
        }
        Ok(())
    })();
    roots::truncate(mark);
    r.map(|()| t)
}

/// Blink `SerializedScriptValue::TransferArrayBufferContents`: сначала проверка,
/// что ни один не отсоединён («ArrayBuffer at index N is already detached.»,
/// `DataCloneError`), затем по порядку хранилище забирается, буфер отсоединяется;
/// не отсоединяемый (память WebAssembly) — `TypeError` «ArrayBuffer at index N is
/// not detachable and could not be transferred.», не совпал
/// \[\[ArrayBufferDetachKey\]\] — исключение V8. `N` — номер среди `ArrayBuffer`
/// списка.
fn transfer_buffers<'s>(cx: &mut Scope<'s, '_>, buffers: &[Local<'s, v8::ArrayBuffer>]) -> Fallible<Vec<Option<Store>>> {
    if let Some(i) = buffers.iter().position(|ab| ab.was_detached()) {
        return Err(clone_error(format!("ArrayBuffer at index {i} is already detached.")));
    }
    let mut stores = Vec::with_capacity(buffers.len());
    for (i, ab) in buffers.iter().enumerate() {
        if !ab.is_detachable() {
            return Err(Error::Type(format!("ArrayBuffer at index {i} is not detachable and could not be transferred.")));
        }
        let store = ab.get_backing_store();
        let object: Local<v8::Object> = (*ab).into();
        JsBuffer(object).detach(cx)?;
        stores.push(Some(Store(store)));
    }
    Ok(stores)
}

impl Serialized {
    /// HTML «StructuredSerializeInternal(value, forStorage)»: `for_storage` —
    /// «StructuredSerializeForStorage» (`history.pushState`), иначе
    /// «StructuredSerialize» (`performance.mark` `detail`). `DataCloneError`
    /// (функция, символ, платформенный объект без `[Serializable]`, общая память,
    /// модуль WebAssembly для хранения) — `Error::Dom` с текстом V8 или Blink;
    /// исключение кода страницы (геттер) — снова брошено, `Error::Thrown`.
    pub fn serialize(cx: &mut Scope<'_, '_>, value: JsValue<'_>, for_storage: bool) -> Fallible<Serialized> {
        Self::serialize_with(cx, value, for_storage, &[])
    }

    /// Для шагов сериализации платформенного объекта: объект не клонируется, `text` —
    /// сообщение `DataCloneError` (Blink `V8ScriptValueSerializer::WriteDOMObject`). Запись
    /// значения прерывается на этом объекте, байты шагов отбрасываются, буферы списка переноса
    /// целы. Действует на один объект: на внешнюю запись вложенная не влияет.
    pub fn refuse_object(text: &str) {
        REFUSAL.replace(Some(text.to_string()));
    }

    /// [`Serialized::serialize`] без исключения (Blink `SerializedScriptValue::
    /// SerializeAndSwallowExceptions`): не клонируется или бросил геттер страницы — `None`,
    /// исключение снято. Прерывание исполнения остаётся в силе.
    pub fn serialize_swallow(cx: &mut Scope<'_, '_>, value: JsValue<'_>) -> Option<Serialized> {
        let s = cx.pin();
        v8::tc_scope!(let tc, s);
        let r = Self::serialize(Scope::from_pin(tc), value, false).ok();
        if tc.has_terminated() {
            tc.rethrow();
        }
        r
    }

    /// HTML «StructuredSerializeWithTransfer» (`structuredClone`, `postMessage`;
    /// Blink `V8ScriptValueSerializer` с `Transferables`): объекты `transfer` не
    /// клонируются, а пишутся номером — `ArrayBuffer` (`TransferArrayBuffer` V8) и
    /// платформенные объекты типов, отмеченных [`crate::register_transferable`]
    /// (номер — место среди платформенных объектов списка, по порядку). Ошибки
    /// разбора списка — до записи значения (Blink `ExtractTransferables`), проверки
    /// переносимых объектов — при записи, после записи `ArrayBuffer` списка
    /// отсоединяются (их хранилища уходят в клон). Шаги переноса платформенных
    /// объектов (порты потоков) выполняет вызывающий после `Ok`.
    pub fn serialize_transfer<'s>(
        cx: &mut Scope<'s, '_>,
        value: JsValue<'s>,
        transfer: &[JsObject<'s>],
    ) -> Fallible<Serialized> {
        Self::serialize_with(cx, value, false, transfer)
    }

    fn serialize_with<'s>(
        cx: &mut Scope<'s, '_>,
        value: JsValue<'_>,
        for_storage: bool,
        transfer: &[JsObject<'s>],
    ) -> Fallible<Serialized> {
        let Transfer { buffers, hosts } = extract(cx, transfer)?;
        let shared = Rc::new(Cell::new(false));
        let r = {
            let _js = InJs::enter();
            let s = cx.pin();
            CLONE_ERROR.with(|c| c.borrow_mut().take());
            let modules = Rc::new(RefCell::new(Vec::new()));
            let attachments = Writing::default();
            v8::tc_scope!(let tc, s);
            let delegate = SerDelegate {
                for_storage,
                modules: modules.clone(),
                attachments: attachments.clone(),
                hosts,
                shared: shared.clone(),
            };
            let ser = v8::ValueSerializer::new(tc, Box::new(delegate));
            for (id, ab) in (0u32..).zip(&buffers) {
                ser.transfer_array_buffer(id, *ab);
            }
            ser.write_header();
            let ctx = tc.get_current_context();
            let ok = ser.write_value(ctx, value.0).unwrap_or(false);
            if ok {
                let bytes = ser.release();
                drop(ser);
                let modules = Rc::try_unwrap(modules).map(RefCell::into_inner).unwrap_or_default();
                Ok((bytes, modules, attachments.take()))
            } else {
                match CLONE_ERROR.with(|c| c.borrow_mut().take()) {
                    Some(e) => Err(e),
                    None if tc.has_caught() => {
                        tc.rethrow();
                        Err(Error::Thrown)
                    }
                    // Прерывание без исключения.
                    None => Err(Error::Thrown),
                }
            }
        };
        let r = r.and_then(|(bytes, modules, attachments)| {
            let buffers = if buffers.is_empty() {
                TransferredBuffers::default()
            } else {
                TransferredBuffers(Some(Arc::new(Mutex::new(transfer_buffers(cx, &buffers)?))))
            };
            if shared.get() {
                return Err(clone_error("SharedArrayBuffer transfer requires self.crossOriginIsolated.".into()));
            }
            Ok(Serialized {
                bytes,
                modules: WasmModules(Arc::new(modules)),
                buffers,
                attachments: Attachments(Arc::new(attachments)),
            })
        });
        checkpoint(cx.pin());
        r
    }

    /// Байты клона для хранения на диске (IndexedDB, Blink `SerializedScriptValue::GetWireData`):
    /// `None`, если клон держит модули WebAssembly или перенесённые буферы — их у клона
    /// `serialize(.., true)` нет. Вложений нет тоже только у него: у прочих клонов байты хранить
    /// нельзя — номер без вложения при чтении даёт `null`.
    pub fn to_bytes(&self) -> Option<&[u8]> {
        (self.modules.0.is_empty() && self.buffers.0.is_none()).then_some(&self.bytes[..])
    }

    /// Клон из байт [`Serialized::to_bytes`] (Blink `SerializedScriptValue::Create(wire data)`):
    /// чужие байты не проверяются — отказ V8 при чтении даёт `null`, как у `deserialize`.
    pub fn from_bytes(bytes: Vec<u8>) -> Serialized {
        Serialized { bytes, modules: WasmModules::default(), buffers: TransferredBuffers(None), attachments: Attachments::default() }
    }

    /// HTML «StructuredDeserialize» в текущем контексте. Данные — только из
    /// [`Serialized::serialize`]; отказ V8 (нехватка памяти, прерывание) — `null`.
    pub fn deserialize<'s>(&self, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        self.deserialize_transfer(cx, &[])
    }

    /// HTML «StructuredDeserializeWithTransfer» в текущем контексте: перенесённый
    /// `ArrayBuffer` — новый объект над его хранилищем (забирает первая
    /// десериализация клона), перенесённый платформенный объект — `received[N]`
    /// (`N` — номер из [`Serialized::serialize_transfer`]; объект создаёт
    /// вызывающий на принимающей стороне, как Blink `ReadableStream::Deserialize`).
    /// Номера нет в `received`, хранилище уже забрано, отказ V8 — `null`.
    pub fn deserialize_transfer<'s>(&self, cx: &mut Scope<'s, '_>, received: &[JsObject<'s>]) -> JsValue<'s> {
        let s = cx.pin();
        let ctx = s.get_current_context();
        let v = {
            v8::tc_scope!(let tc, s);
            let received = received.iter().map(|o| o.0).collect();
            let delegate = DeDelegate { modules: self.modules.clone(), attachments: self.attachments.clone(), received };
            let de = v8::ValueDeserializer::new(tc, Box::new(delegate), &self.bytes);
            match de.read_header(ctx) {
                Some(true) => {
                    // Хранилища забираются только при прочитанном заголовке.
                    for (id, store) in (0u32..).zip(self.buffers.take()) {
                        if let Some(Store(store)) = store {
                            let ab = v8::ArrayBuffer::with_backing_store(tc, &store);
                            de.transfer_array_buffer(id, ab);
                        }
                    }
                    de.read_value(ctx)
                }
                _ => None,
            }
        };
        match v {
            Some(v) => JsValue(v),
            None => JsValue(v8::null(s).into()),
        }
    }
}

thread_local! {
    /// Ошибка (`DataCloneError`, паника шагов переноса), записанная делегатом
    /// сериализатора потока.
    static CLONE_ERROR: RefCell<Option<Error>> = const { RefCell::new(None) };
}
