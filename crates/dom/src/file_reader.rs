//! `FileReader` (File API §6) как Blink `file_reader.cc` (Chrome 157): чтение `Blob`
//! задачами, события хода `ProgressEvent`, `readyState`, `result`, `error`, `abort()`.

use crate::events::{self, Target};
use crate::exception::DomException;
use crate::{Dom, Event};
use untra_bindings::{
    AddEventListenerOptionsOrBoolean, ArrayBufferOrString, BooleanOrEventListenerOptions, EventTargetMethods, FileReaderMethods,
};
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{
    BufferKind, Error, Fallible, Gc, GcCell, JsBuffer, JsObject, JsValue, Member, MemberVec, Root, Scope, Trace,
    TracedRef, Wrappable, WrapperSlot,
};
use untra_web::{Blob, BlobReadError};

const EMPTY: u16 = 0;
const LOADING: u16 = 1;
const DONE: u16 = 2;

/// Blink `FileReadType`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ReadType {
    ArrayBuffer,
    BinaryString,
    Text,
    DataUrl,
}

/// Blink `loading_state_`: `Pending` не бывает — очередь `ThrottlingController` (100
/// читателей на поток) не воспроизведена, чтение начинается сразу.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    None,
    Running,
    Aborted,
}

/// Загрузчик (Blink `FileReaderLoader`): байты `Blob` и ход чтения.
struct Loader {
    bytes: Vec<u8>,
    /// Размер `Blob` (`TotalBytes`).
    total: u64,
    /// Тип `Blob` на момент `readAs…` (`readAsDataURL`).
    blob_type: String,
    loaded: u64,
    finished: bool,
    /// Содержимое не прочиталось (Blink `FileReaderLoader::OnComplete` с ошибкой сети).
    failed: Option<BlobReadError>,
}

struct State {
    ready: u16,
    loading: Phase,
    read_type: ReadType,
    /// Метка `readAsText` (нет — UTF-8).
    encoding: Option<String>,
    loader: Option<Loader>,
    /// Строковый `result` (у `ArrayBuffer` — в `FileReader::buffer`).
    text: Option<String>,
    /// Номер текущего чтения: задачи чужого номера отброшены (Blink `loader_->Cancel()`).
    read: u64,
}

#[derive(Trace)]
pub struct FileReader {
    wrapper: WrapperSlot,
    pub(crate) listeners: Listeners,
    /// `result` вида `ArrayBuffer` (один объект на чтение).
    buffer: TracedRef,
    error: Member<DomException>,
    #[no_trace]
    state: GcCell<State>,
}

type Listeners = crate::events::Listeners;

impl Wrappable for FileReader {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "FileReader"
    }
}

impl FileReader {
    /// Blink `FileReader::FireEvent`: без загрузчика — `lengthComputable` ложно и нули,
    /// иначе — прочитано и размер `Blob` (размер известен с `loadstart`).
    fn fire<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, type_: &str) {
        let progress = this.state.with(cx, |s| s.loader.as_ref().map(|l| (l.loaded, l.total)));
        match progress {
            Some((loaded, total)) => events::fire_progress_as(cx, Target::Reader(this), type_, true, loaded, total),
            None => events::fire_progress_as(cx, Target::Reader(this), type_, false, 0, 0),
        }
    }

    fn current(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, read: u64) -> bool {
        this.state.with(cx, |s| s.read == read && s.loading == Phase::Running)
    }

    /// Blink `ReadInternal` и `ExecutePendingRead`.
    fn read<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        blob: Gc<'s, Blob>,
        read_type: ReadType,
        encoding: Option<String>,
    ) -> Fallible<()> {
        if this.state.with(cx, |s| s.ready == LOADING) {
            return Err(Error::Dom {
                name: "InvalidStateError",
                message: "The object is already busy reading Blobs.".into(),
            });
        }
        // Контекст читателя — realm его создания: уничтожен — `detached`; окно без кадра (кадр
        // снят с документа родителя) — `Document-detached`.
        let obj = untra_js::to_js(cx, this);
        if obj.creation_context_detached(cx) {
            return Err(Error::Dom {
                name: "AbortError",
                message: "Reading from a detached FileReader is not supported.".into(),
            });
        }
        if untra_js::creation_global(cx, obj)
            .and_then(|g| g.downcast::<crate::Window>())
            .is_some_and(|w| w.is_closed(cx))
        {
            return Err(Error::Dom {
                name: "AbortError",
                message: "Reading from a Document-detached FileReader is not supported.".into(),
            });
        }
        let (bytes, failed) = match blob.read() {
            Ok(b) => (b.into_owned(), None),
            Err(e) => (Vec::new(), Some(e)),
        };
        let loader = Loader {
            total: bytes.len() as u64,
            bytes,
            blob_type: blob.content_type().to_string(),
            loaded: 0,
            finished: false,
            failed,
        };
        let read = this.state.with(cx, |s| {
            s.ready = LOADING;
            s.loading = Phase::Running;
            s.read_type = read_type;
            s.encoding = encoding;
            s.loader = Some(loader);
            s.text = None;
            s.read += 1;
            s.read
        });
        this.error.set(cx, None);
        this.buffer.set(cx, None);
        // Загрузчик Blink: размер (`OnCalculatedSize` → `loadstart`), затем данные канала
        // (`OnDataPipeReadable`, `OnComplete` → `DidFinishLoading`) — отдельными задачами
        // `FileReading` (в общем FIFO цикла; своего источника у `untra-js` нет — `Networking`).
        let reader = Root::new(this);
        post_task(cx, TaskSource::Networking, move |cx| {
            let this = reader.get(cx);
            if !Self::current(this, cx, read) {
                return Ok(());
            }
            if let Some(e) = this.state.with(cx, |s| s.loader.as_ref().and_then(|l| l.failed)) {
                Self::fail(this, cx, e);
                return Ok(());
            }
            Self::fire(this, cx, "loadstart");
            if Self::current(this, cx, read) {
                let reader = Root::new(this);
                post_task(cx, TaskSource::Networking, move |cx| {
                    let this = reader.get(cx);
                    if Self::current(this, cx, read) {
                        Self::finish(this, cx);
                    }
                    Ok(())
                });
            }
            Ok(())
        });
        Ok(())
    }

    /// Blink `DidFail`: размер не посчитан (`OnCalculatedSize` не было) — без `loadstart`.
    fn fail<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, error: BlobReadError) {
        this.state.with(cx, |s| {
            s.loading = Phase::None;
            s.ready = DONE;
        });
        let (name, message) = error.dom();
        let e = DomException::new(cx, name.into(), message.into(), None);
        this.error.set(cx, Some(e));
        Self::fire(this, cx, "error");
        if this.state.with(cx, |s| s.ready != LOADING) {
            Self::fire(this, cx, "loadend");
        }
    }

    /// Blink `DidFinishLoading`.
    fn finish<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let (read_type, encoding, bytes, blob_type) = this.state.with(cx, |s| {
            let l = s.loader.as_mut().expect("чтение идёт");
            l.loaded = l.total;
            l.finished = true;
            s.loading = Phase::None;
            (s.read_type, s.encoding.clone(), std::mem::take(&mut l.bytes), std::mem::take(&mut l.blob_type))
        });
        let loaded = bytes.len();
        match read_type {
            ReadType::ArrayBuffer => {
                let v: Option<JsValue<'s>> = JsBuffer::new(cx, BufferKind::ArrayBuffer, bytes).map(Into::into);
                this.buffer.set(cx, v);
            }
            ReadType::BinaryString => {
                let text: String = bytes.iter().map(|&b| char::from(b)).collect();
                this.state.with(cx, |s| s.text = Some(text));
            }
            ReadType::Text => {
                let text = if bytes.is_empty() {
                    String::new()
                } else {
                    crate::xhr::decode_charset(cx, &bytes, Some(encoding.as_deref().unwrap_or("utf-8")))
                };
                this.state.with(cx, |s| s.text = Some(text));
            }
            ReadType::DataUrl => {
                let ty = if blob_type.is_empty() { "application/octet-stream" } else { blob_type.as_str() };
                let text = format!("data:{ty};base64,{}", crate::global::base64(&bytes));
                this.state.with(cx, |s| s.text = Some(text));
            }
        }
        if loaded > 0 {
            Self::fire(this, cx, "progress");
        }
        this.state.with(cx, |s| s.ready = DONE);
        Self::fire(this, cx, "load");
        if this.state.with(cx, |s| s.ready != LOADING) {
            Self::fire(this, cx, "loadend");
        }
    }
}

impl FileReaderMethods<Dom> for FileReader {
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        Ok(Gc::new(
            cx,
            FileReader {
                wrapper: WrapperSlot::new(),
                listeners: MemberVec::new(),
                buffer: TracedRef::empty(),
                error: Member::empty(),
                state: GcCell::new(State {
                    ready: EMPTY,
                    loading: Phase::None,
                    read_type: ReadType::ArrayBuffer,
                    encoding: None,
                    loader: None,
                    text: None,
                    read: 0,
                }),
            },
        ))
    }

    fn read_as_array_buffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, blob: Gc<'s, Blob>) -> Fallible<()> {
        Self::read(this, cx, blob, ReadType::ArrayBuffer, None)
    }

    fn read_as_binary_string<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, blob: Gc<'s, Blob>) -> Fallible<()> {
        Self::read(this, cx, blob, ReadType::BinaryString, None)
    }

    fn read_as_text<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        blob: Gc<'s, Blob>,
        encoding: Option<String>,
    ) -> Fallible<()> {
        Self::read(this, cx, blob, ReadType::Text, encoding)
    }

    fn read_as_data_url<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, blob: Gc<'s, Blob>) -> Fallible<()> {
        Self::read(this, cx, blob, ReadType::DataUrl, None)
    }

    /// Blink `FileReader::abort` (с `Terminate`).
    fn abort<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let running = this.state.with(cx, |s| {
            if s.loading != Phase::Running {
                return false;
            }
            s.loading = Phase::Aborted;
            // `Terminate`: загрузчик снят, `DONE`, результата нет.
            s.loader = None;
            s.ready = DONE;
            s.text = None;
            s.loading = Phase::None;
            s.read += 1;
            true
        });
        if !running {
            return;
        }
        this.buffer.set(cx, None);
        let e = DomException::new(
            cx,
            "AbortError".into(),
            "An ongoing operation was aborted, typically with a call to abort().".into(),
            None,
        );
        this.error.set(cx, Some(e));
        Self::fire(this, cx, "abort");
        if this.state.with(cx, |s| s.ready != LOADING) {
            Self::fire(this, cx, "loadend");
        }
    }

    fn ready_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u16 {
        this.state.with(cx, |s| s.ready)
    }

    /// Blink `FileReader::result`: есть, только если загрузчик закончил, `DONE` и ошибки нет.
    fn result<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<ArrayBufferOrString<'s>> {
        let (ok, text) = this.state.with(cx, |s| {
            let ok = s.ready == DONE && s.loader.as_ref().is_some_and(|l| l.finished);
            (ok, s.text.clone())
        });
        if !ok || this.error.get(cx).is_some() {
            return None;
        }
        if let Some(t) = text {
            return Some(ArrayBufferOrString::String(t));
        }
        this.buffer.get(cx).and_then(JsValue::as_buffer).map(ArrayBufferOrString::ArrayBuffer)
    }

    fn error<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, DomException>> {
        this.error.get(cx)
    }

    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }

    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

impl EventTargetMethods<Dom> for FileReader {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::Reader(this), type_, listener, options);
    }

    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::Reader(this), &type_, listener, options);
    }

    fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, Event>) -> Fallible<bool> {
        events::dispatch_event(cx, Target::Reader(this), event)
    }
}
