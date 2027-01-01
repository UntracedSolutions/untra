// Copyright 2013 The Chromium Authors (Blink `media_source.cc`, `source_buffer.cc`,
// `source_buffer_list.cc`; BSD-3-Clause). Перенос на Rust — Untra (ADR 010 п. 5).
//! Media Source Extensions: `MediaSource`, `SourceBuffer`, `SourceBufferList` и `TimeRanges`.
//! Автомат состояний, проверки и события — как у Chrome 157 до места, где нужен разбор
//! контейнера: данные `appendBuffer` принимаются и не разбираются, поэтому `buffered` пуст, а
//! метаданных нет (SPEC, долги медиа). Связь с элементом — `media.rs`.

use std::cell::RefCell;

use untra_bindings::{
    AddEventListenerOptionsOrBoolean, AppendMode, BooleanOrEventListenerOptions, EndOfStreamError, EventInit,
    EventTargetMethods, MediaSourceMethods, SourceBufferListMethods, SourceBufferMethods, TimeRangesMethods,
};
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{
    Error, Fallible, Gc, GcCell, JsBuffer, JsObject, Member, MemberVec, Root, Scope, Trace, WeakMember, Wrappable,
    WrapperSlot,
};

use crate::events::{self, Event, EventKind, Target};
use crate::media::{self, codecs, format_number};
use crate::node::{self, Node};
use crate::window::Window;
use crate::global::Global;
use crate::Dom;

const NOT_OPEN: &str = "The MediaSource's readyState is not 'open'.";
const PARENT_NOT_OPEN: &str = "The parent media source's readyState is not 'open'.";
const SOURCE_UPDATING: &str = "The 'updating' attribute is true on one or more of this MediaSource's SourceBuffers.";
const REMOVED: &str = "This SourceBuffer has been removed from the parent media source.";
const UPDATING: &str = "This SourceBuffer is still processing an 'appendBuffer' or 'remove' operation.";
const EMPTY_TYPE: &str = "The type provided is empty";

fn invalid_state(message: &str) -> Error {
    Error::Dom { name: "InvalidStateError", message: message.into() }
}

fn unsupported(message: String) -> Error {
    Error::Dom { name: "NotSupportedError", message }
}

/// Blink `ScheduleEvent`: `Event` (не всплывает, не отменяемое) задачей.
fn schedule<'s>(cx: &mut Scope<'s, '_>, target: Target<'s>, name: &'static str) {
    enum Kept {
        Source(Root<MediaSource>),
        Buffer(Root<SourceBuffer>),
        List(Root<SourceBufferList>),
    }
    let kept = match target {
        Target::MediaSource(s) => Kept::Source(Root::new(s)),
        Target::SourceBuffer(b) => Kept::Buffer(Root::new(b)),
        Target::SourceBuffers(l) => Kept::List(Root::new(l)),
        _ => return,
    };
    post_task(cx, TaskSource::DomManipulation, move |cx| {
        let target = match kept {
            Kept::Source(s) => Target::MediaSource(s.get(cx)),
            Kept::Buffer(b) => Target::SourceBuffer(b.get(cx)),
            Kept::List(l) => Target::SourceBuffers(l.get(cx)),
        };
        let init = EventInit { bubbles: false, cancelable: false, composed: false };
        let event = Event::new(cx, EventKind::Event, name.to_owned(), &init, true);
        events::dispatch(cx, target, event, None);
        Ok(())
    });
}

/// Принимает ли `MediaSource` тип по профилю текущего глобального объекта.
fn type_supported(cx: &mut Scope<'_, '_>, ty: &str) -> bool {
    let profile = Global::current(cx).and_then(Global::profile);
    let (known, listed) = profile.as_deref().map_or((&[][..], &[][..]), |p| {
        (&p.media.codecs[..], &p.media.media_source_types[..])
    });
    codecs::media_source_type(known, listed, ty)
}

// --- реестр `blob:` URL источников ---

struct Entry {
    url: String,
    origin: String,
    source: Root<MediaSource>,
    /// Окно, создавшее URL: с ним запись и умирает.
    window: Root<Window>,
}

/// Слабая ячейка подключённого источника.
#[derive(Trace)]
struct SourceSlot {
    source: WeakMember<MediaSource>,
}

thread_local! {
    /// Blink `MediaSourceRegistryImpl`: общий для страниц потока.
    static REGISTRY: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
    /// Подключённые источники потока: их закрывает конец окна.
    static ATTACHED: RefCell<Vec<Root<SourceSlot>>> = const { RefCell::new(Vec::new()) };
}

/// Новая страница потока.
pub(crate) fn reset() {
    drop(REGISTRY.take());
    drop(ATTACHED.take());
}

/// Подключённые источники потока; собранные и отключённые из списка уходят.
fn attached<'s>(cx: &mut Scope<'s, '_>) -> Vec<Root<MediaSource>> {
    let mut live = Vec::new();
    let mut slots = ATTACHED.take();
    slots.retain(|slot| {
        let source = slot.get(cx).source.get(cx).filter(|s| s.element.get(cx).is_some());
        live.extend(source.map(Root::new));
        source.is_some()
    });
    ATTACHED.replace(slots);
    live
}

/// Окно уничтожено: его URL отозваны (Blink `PublicURLManager::ContextDestroyed`), его источники
/// закрыты (`MediaSource::ContextDestroyed`), его элементы сброшены (`HTMLMediaElement::ContextDestroyed`).
pub(crate) fn context_destroyed<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let (gone, live): (Vec<_>, Vec<_>) = REGISTRY.take().into_iter().partition(|e| Gc::ptr_eq(e.window.get(cx), w));
    REGISTRY.replace(live);
    drop(gone);
    for source in attached(cx) {
        let source = source.get(cx);
        let Some(el) = source.element.get(cx) else { continue };
        if source.window.get(cx).is_some_and(|x| Gc::ptr_eq(x, w)) {
            MediaSource::context_destroyed(source, cx);
        }
        if media::window(cx, el).is_some_and(|x| Gc::ptr_eq(x, w)) {
            media::context_destroyed(cx, el);
        }
    }
}

/// Убирает URL из реестра.
pub(crate) fn revoke(url: &str) {
    let gone = REGISTRY.with_borrow_mut(|v| v.iter().position(|e| e.url == url).map(|i| v.remove(i)));
    drop(gone);
}

/// Источник под `url` для элемента `el` того же происхождения.
pub(crate) fn lookup<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, url: &str) -> Option<Gc<'s, MediaSource>> {
    if !url.starts_with("blob:") {
        return None;
    }
    let w = node::doc_of(cx, el).and_then(|d| node::window_of(cx, d))?;
    let origin = w.origin_text(cx);
    REGISTRY.with_borrow(|v| v.iter().find(|e| e.url == url && e.origin == origin).map(|e| e.source.get(cx)))
}

impl untra_web::ObjectUrlSource for MediaSource {
    fn register_url<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, url: &str, origin: &str) -> bool {
        let Some(Global::Window(w)) = Global::current(cx) else { return false };
        let entry = Entry { url: url.into(), origin: origin.into(), source: Root::new(this), window: Root::new(w) };
        REGISTRY.with_borrow_mut(|v| v.push(entry));
        true
    }

    fn revoke_url(url: &str) {
        revoke(url);
    }
}

// --- MediaSource ---

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ready {
    Closed,
    Open,
    Ended,
}

struct SourceState {
    ready: Ready,
    /// `None` — NaN.
    duration: Option<f64>,
    /// Blink `live_seekable_range_`.
    live: Option<(f64, f64)>,
    /// В буферы приходили данные: что из них понял бы демуксер, без разбора неизвестно.
    appended: bool,
    /// Blink `context_already_destroyed_`: окна источника больше нет.
    destroyed: bool,
}

#[derive(Trace)]
pub struct MediaSource {
    wrapper: WrapperSlot,
    pub(crate) listeners: events::Listeners,
    source_buffers: Member<SourceBufferList>,
    active: Member<SourceBufferList>,
    /// Элемент, к которому источник подключён (Blink `attachment_tracer_`).
    element: Member<Node>,
    /// Окно, создавшее источник; в воркере пусто.
    window: Member<Window>,
    #[no_trace]
    state: GcCell<SourceState>,
}

impl Wrappable for MediaSource {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "MediaSource"
    }
}

impl MediaSource {
    fn ready(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> Ready {
        this.state.with(cx, |s| s.ready)
    }

    /// Длительность; у закрытого источника её нет.
    fn current_duration(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> Option<f64> {
        this.state.with(cx, |s| s.duration.filter(|_| s.ready != Ready::Closed))
    }

    fn buffers<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<Root<SourceBuffer>> {
        this.source_buffers.get(cx).map_or_else(Vec::new, |l| SourceBufferList::items(l, cx))
    }

    /// Blink `StartAttachingToMediaElement`: `false` — источник занят.
    pub(crate) fn attach<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
        if this.element.get(cx).is_some() || this.state.with(cx, |s| s.destroyed) {
            return false;
        }
        attached(cx);
        this.element.set(cx, Some(el));
        let slot = Gc::new(cx, SourceSlot { source: WeakMember::empty() });
        slot.source.set(cx, Some(this));
        let slot = Root::new(slot);
        ATTACHED.with_borrow_mut(|v| v.push(slot));
        true
    }

    /// Blink `CompleteAttachingToMediaElement`.
    pub(crate) fn open<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let opened = this.state.with(cx, |s| {
            if !s.destroyed {
                s.ready = Ready::Open;
                s.duration = None;
                s.appended = false;
            }
            !s.destroyed
        });
        if opened {
            schedule(cx, Target::MediaSource(this), "sourceopen");
        }
    }

    /// Blink `ContextDestroyed`: источник закрыт, его события и события его буферов не приходят.
    fn context_destroyed<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        this.state.with(cx, |s| {
            s.destroyed = true;
            s.ready = Ready::Closed;
        });
        this.element.set(cx, None);
        for b in Self::buffers(this, cx) {
            let b = b.get(cx);
            b.state.with(cx, |s| s.pending = None);
            b.source.set(cx, None);
        }
        for list in [this.active.get(cx), this.source_buffers.get(cx)].into_iter().flatten() {
            SourceBufferList::truncate(list, cx);
        }
    }

    /// Blink `SetReadyState(kClosed)` и `OnReadyStateChange`. Источник, который ещё не открылся,
    /// остаётся занятым: подключение снимает только смена состояния.
    pub(crate) fn close<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let was = this.state.with(cx, |s| std::mem::replace(&mut s.ready, Ready::Closed));
        if was == Ready::Closed {
            return;
        }
        this.element.set(cx, None);
        if let Some(active) = this.active.get(cx) {
            SourceBufferList::clear(active, cx);
        }
        for b in Self::buffers(this, cx) {
            let b = b.get(cx);
            SourceBuffer::removed(b, cx);
        }
        if let Some(list) = this.source_buffers.get(cx) {
            SourceBufferList::clear(list, cx);
        }
        schedule(cx, Target::MediaSource(this), "sourceclose");
    }

    /// Blink `OpenIfInEndedState`.
    fn open_if_ended<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let reopened = this.state.with(cx, |s| {
            let ended = s.ready == Ready::Ended;
            if ended {
                s.ready = Ready::Open;
            }
            ended
        });
        if reopened {
            schedule(cx, Target::MediaSource(this), "sourceopen");
        }
    }

    /// Blink `ThrowExceptionIfClosedOrUpdating` с `IsOpen`.
    fn check_open_idle<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        if Self::ready(this, cx) != Ready::Open {
            return Err(invalid_state(NOT_OPEN));
        }
        if Self::buffers(this, cx).into_iter().any(|b| b.get(cx).state.with(cx, |s| s.pending.is_some())) {
            return Err(invalid_state(SOURCE_UPDATING));
        }
        Ok(())
    }

    /// Blink `DurationChangeAlgorithm`.
    fn change_duration<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, duration: f64) {
        let old = this.state.with(cx, |s| s.duration.replace(duration));
        if old != Some(duration)
            && let Some(el) = this.element.get(cx)
        {
            media::source_duration(cx, el, duration);
        }
    }

    /// Blink `SeekableInternal` при пустом `buffered`.
    pub(crate) fn seekable(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> Option<(f64, f64)> {
        match Self::current_duration(this, cx)? {
            f64::INFINITY => this.state.with(cx, |s| s.live),
            d => Some((0.0, d)),
        }
    }
}

impl MediaSourceMethods<Dom> for MediaSource {
    fn constructor<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Self>> {
        let (buffers, active) = (SourceBufferList::new(cx), SourceBufferList::new(cx));
        let source = Gc::new(
            cx,
            MediaSource {
                wrapper: WrapperSlot::new(),
                listeners: MemberVec::new(),
                source_buffers: Member::empty(),
                active: Member::empty(),
                element: Member::empty(),
                window: Member::empty(),
                state: GcCell::new(SourceState {
                    ready: Ready::Closed,
                    duration: None,
                    live: None,
                    appended: false,
                    destroyed: false,
                }),
            },
        );
        if let Some(Global::Window(w)) = Global::current(cx) {
            source.window.set(cx, Some(w));
        }
        source.source_buffers.set(cx, Some(buffers));
        source.active.set(cx, Some(active));
        Ok(source)
    }

    fn source_buffers<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, SourceBufferList> {
        this.source_buffers.get(cx).expect("список создан вместе с источником")
    }

    fn active_source_buffers<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, SourceBufferList> {
        this.active.get(cx).expect("список создан вместе с источником")
    }

    fn duration<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        Self::current_duration(this, cx).unwrap_or(f64::NAN)
    }

    /// Blink `MediaSource::setDuration`.
    fn set_duration<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) -> Fallible<()> {
        if value.is_nan() {
            return Err(Error::Type("The duration is not a number.".into()));
        }
        if value < 0.0 {
            let given = format_number(value);
            return Err(Error::Type(format!("The duration provided ({given}) is less than the minimum bound (0).")));
        }
        Self::check_open_idle(this, cx)?;
        Self::change_duration(this, cx, value);
        Ok(())
    }

    /// Blink `MediaSource::addSourceBuffer`.
    fn add_source_buffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, ty: String) -> Fallible<Gc<'s, SourceBuffer>> {
        if ty.is_empty() {
            return Err(Error::Type(EMPTY_TYPE.into()));
        }
        if !type_supported(cx, &ty) {
            return Err(unsupported(format!("The type provided ('{ty}') is unsupported.")));
        }
        if Self::ready(this, cx) != Ready::Open {
            return Err(invalid_state(NOT_OPEN));
        }
        let buffer = SourceBuffer::new(cx, this, codecs::generates_timestamps(&ty));
        if let Some(list) = this.source_buffers.get(cx) {
            list.list.push(cx, buffer);
            schedule(cx, Target::SourceBuffers(list), "addsourcebuffer");
        }
        Ok(buffer)
    }

    /// Blink `MediaSource::removeSourceBuffer`.
    fn remove_source_buffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, buffer: Gc<'s, SourceBuffer>) -> Fallible<()> {
        let index = Self::buffers(this, cx).into_iter().position(|b| Gc::ptr_eq(b.get(cx), buffer));
        let (Some(index), Some(list)) = (index, this.source_buffers.get(cx)) else {
            return Err(Error::Dom {
                name: "NotFoundError",
                message: "The SourceBuffer provided is not contained in this MediaSource.".into(),
            });
        };
        SourceBuffer::removed(buffer, cx);
        list.list.remove(cx, index);
        schedule(cx, Target::SourceBuffers(list), "removesourcebuffer");
        Ok(())
    }

    fn ready_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        match Self::ready(this, cx) {
            Ready::Closed => "closed",
            Ready::Open => "open",
            Ready::Ended => "ended",
        }
        .into()
    }

    /// Blink `MediaSource::endOfStream`. До инициализации демуксера конец потока — отказ загрузки;
    /// после непустых данных инициализирован ли он, без разбора неизвестно (долг).
    fn end_of_stream<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, error: Option<EndOfStreamError>) -> Fallible<()> {
        Self::check_open_idle(this, cx)?;
        let appended = this.state.with(cx, |s| {
            s.ready = Ready::Ended;
            s.appended
        });
        schedule(cx, Target::MediaSource(this), "sourceended");
        if appended {
            return Ok(());
        }
        if let Some(el) = this.element.get(cx) {
            if error.is_none() {
                // `NotifyDurationChanged(GetDuration())`: без данных длительность прежняя.
                let duration = Self::current_duration(this, cx).unwrap_or(f64::NAN);
                media::source_duration(cx, el, duration);
            }
            media::source_ended_early(cx, el, this);
        }
        Ok(())
    }

    /// Blink `MediaSource::setLiveSeekableRange`.
    fn set_live_seekable_range<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, start: f64, end: f64) -> Fallible<()> {
        if Self::ready(this, cx) != Ready::Open {
            return Err(invalid_state(NOT_OPEN));
        }
        if start < 0.0 || start > end {
            let (start, end) = (format_number(start), format_number(end));
            return Err(Error::Type(format!("The start value provided ({start}) is outside the range [0, {end}].")));
        }
        this.state.with(cx, |s| s.live = Some((start, end)));
        Ok(())
    }

    fn clear_live_seekable_range<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        if Self::ready(this, cx) != Ready::Open {
            return Err(invalid_state(NOT_OPEN));
        }
        this.state.with(cx, |s| s.live = None);
        Ok(())
    }

    fn is_type_supported<'s>(cx: &mut Scope<'s, '_>, ty: String) -> bool {
        type_supported(cx, &ty)
    }

    fn can_construct_in_dedicated_worker<'s>(_cx: &mut Scope<'s, '_>) -> bool {
        true
    }

    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }

    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

// --- SourceBuffer ---

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    Append,
    Remove,
}

struct BufferState {
    mode: AppendMode,
    /// Blink `generate_timestamps_flag_`.
    generate: bool,
    /// Идущая операция (`updating`).
    pending: Option<Pending>,
    /// Номер операции: задача отменённой ничего не делает.
    operation: u32,
    timestamp_offset: f64,
    window_start: f64,
    window_end: f64,
}

#[derive(Trace)]
pub struct SourceBuffer {
    wrapper: WrapperSlot,
    pub(crate) listeners: events::Listeners,
    /// Источник; пусто — буфер удалён из него (Blink `source_`).
    source: Member<MediaSource>,
    #[no_trace]
    state: GcCell<BufferState>,
}

impl Wrappable for SourceBuffer {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "SourceBuffer"
    }
}

impl SourceBuffer {
    fn new<'s>(cx: &mut Scope<'s, '_>, source: Gc<'s, MediaSource>, generate: bool) -> Gc<'s, Self> {
        let buffer = Gc::new(
            cx,
            SourceBuffer {
                wrapper: WrapperSlot::new(),
                listeners: MemberVec::new(),
                source: Member::empty(),
                state: GcCell::new(BufferState {
                    mode: if generate { AppendMode::Sequence } else { AppendMode::Segments },
                    generate,
                    pending: None,
                    operation: 0,
                    timestamp_offset: 0.0,
                    window_start: 0.0,
                    window_end: f64::INFINITY,
                }),
            },
        );
        buffer.source.set(cx, Some(source));
        buffer
    }

    /// Источник буфера; удалён — `InvalidStateError`.
    fn parent<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, MediaSource>> {
        this.source.get(cx).ok_or_else(|| invalid_state(REMOVED))
    }

    /// Blink `ThrowExceptionIfRemovedOrUpdating`.
    fn idle_parent<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, MediaSource>> {
        let source = Self::parent(this, cx)?;
        if this.state.with(cx, |s| s.pending.is_some()) {
            return Err(invalid_state(UPDATING));
        }
        Ok(source)
    }

    /// Начинает операцию: `updatestart`, затем задачей её конец — `update` и `updateend`.
    fn start<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, pending: Pending) {
        let operation = this.state.with(cx, |s| {
            s.pending = Some(pending);
            s.operation = s.operation.wrapping_add(1);
            s.operation
        });
        schedule(cx, Target::SourceBuffer(this), "updatestart");
        let this = Root::new(this);
        post_task(cx, TaskSource::DomManipulation, move |cx| {
            let this = this.get(cx);
            let current = this.state.with(cx, |s| {
                let current = s.operation == operation && s.pending.is_some();
                if current {
                    s.pending = None;
                }
                current
            });
            if current {
                schedule(cx, Target::SourceBuffer(this), "update");
                schedule(cx, Target::SourceBuffer(this), "updateend");
            }
            Ok(())
        });
    }

    /// Blink `AbortIfUpdating`: прерывает идущий `appendBuffer`.
    fn abort_append<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let aborted = this.state.with(cx, |s| {
            let append = s.pending == Some(Pending::Append);
            if append {
                s.pending = None;
            }
            append
        });
        if aborted {
            schedule(cx, Target::SourceBuffer(this), "abort");
            schedule(cx, Target::SourceBuffer(this), "updateend");
        }
    }

    /// Blink `RemovedFromMediaSource`: идущий `remove` отменяется без событий.
    fn removed<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        if this.source.get(cx).is_none() {
            return;
        }
        Self::abort_append(this, cx);
        this.state.with(cx, |s| s.pending = None);
        this.source.set(cx, None);
    }

    /// Blink `AppendBufferInternal` с `PrepareAppend`.
    fn append<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, data: JsBuffer<'s>) -> Fallible<()> {
        let source = Self::idle_parent(this, cx)?;
        if let Some(el) = source.element.get(cx)
            && media::has_error(cx, el)
        {
            return Err(invalid_state("The HTMLMediaElement.error attribute is not null."));
        }
        MediaSource::open_if_ended(source, cx);
        if data.byte_length(cx) != 0 {
            source.state.with(cx, |s| s.appended = true);
        }
        Self::start(this, cx, Pending::Append);
        Ok(())
    }
}

impl SourceBufferMethods<Dom> for SourceBuffer {
    fn mode<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> AppendMode {
        this.state.with(cx, |s| s.mode)
    }

    /// Blink `SourceBuffer::setMode`.
    fn set_mode<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: AppendMode) -> Fallible<()> {
        let source = Self::idle_parent(this, cx)?;
        if matches!(value, AppendMode::Segments) && this.state.with(cx, |s| s.generate) {
            return Err(Error::Type(
                "The mode value provided (segments) is invalid for a byte stream format that uses generated timestamps."
                    .into(),
            ));
        }
        MediaSource::open_if_ended(source, cx);
        this.state.with(cx, |s| s.mode = value);
        Ok(())
    }

    fn updating<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.state.with(cx, |s| s.pending.is_some())
    }

    fn buffered<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, TimeRanges>> {
        this.source.get(cx).ok_or_else(|| {
            invalid_state(&format!("Failed to read the 'buffered' property from 'SourceBuffer': {REMOVED}"))
        })?;
        Ok(TimeRanges::new(cx, None))
    }

    fn timestamp_offset<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.state.with(cx, |s| s.timestamp_offset)
    }

    fn set_timestamp_offset<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) -> Fallible<()> {
        let source = Self::idle_parent(this, cx)?;
        MediaSource::open_if_ended(source, cx);
        this.state.with(cx, |s| s.timestamp_offset = value);
        Ok(())
    }

    fn append_window_start<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.state.with(cx, |s| s.window_start)
    }

    fn set_append_window_start<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) -> Fallible<()> {
        Self::idle_parent(this, cx)?;
        let end = this.state.with(cx, |s| s.window_end);
        if value < 0.0 || value >= end {
            let (value, end) = (format_number(value), format_number(end));
            return Err(Error::Type(format!("The value provided ({value}) is outside the range (0, {end}].")));
        }
        this.state.with(cx, |s| s.window_start = value);
        Ok(())
    }

    fn append_window_end<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.state.with(cx, |s| s.window_end)
    }

    fn set_append_window_end<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) -> Fallible<()> {
        Self::idle_parent(this, cx)?;
        if value.is_nan() {
            return Err(Error::Type("The value provided is not a number.".into()));
        }
        let start = this.state.with(cx, |s| s.window_start);
        if value <= start {
            let relation = if value < start { "less than" } else { "less than or equal to" };
            let (value, start) = (format_number(value), format_number(start));
            return Err(Error::Type(format!("The value provided ({value}) is {relation} the minimum bound ({start}).")));
        }
        this.state.with(cx, |s| s.window_end = value);
        Ok(())
    }

    fn append_buffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, data: JsBuffer<'s>) -> Fallible<()> {
        Self::append(this, cx, data)
    }

    fn append_buffer_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, data: JsBuffer<'s>) -> Fallible<()> {
        Self::append(this, cx, data)
    }

    /// Blink `SourceBuffer::abort`.
    fn abort<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        let source = Self::parent(this, cx)?;
        if MediaSource::ready(source, cx) != Ready::Open {
            return Err(invalid_state(PARENT_NOT_OPEN));
        }
        if this.state.with(cx, |s| s.pending == Some(Pending::Remove)) {
            return Err(invalid_state("Aborting asynchronous remove() operation is disallowed."));
        }
        Self::abort_append(this, cx);
        this.state.with(cx, |s| {
            s.window_start = 0.0;
            s.window_end = f64::INFINITY;
        });
        Ok(())
    }

    /// Blink `SourceBuffer::remove`.
    fn remove<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, start: f64, end: f64) -> Fallible<()> {
        let source = Self::idle_parent(this, cx)?;
        let duration = MediaSource::current_duration(source, cx);
        if start < 0.0 || duration.is_none_or(|d| start > d) {
            let (start, duration) = (format_number(start), format_number(duration.unwrap_or(0.0)));
            return Err(Error::Type(format!("The start provided ({start}) is outside the range (0, {duration}).")));
        }
        if end <= start || end.is_nan() {
            let (start, end) = (format_number(start), format_number(end));
            return Err(Error::Type(format!(
                "The end value provided ({end}) must be greater than the start value provided ({start})."
            )));
        }
        MediaSource::open_if_ended(source, cx);
        Self::start(this, cx, Pending::Remove);
        Ok(())
    }

    /// Blink `SourceBuffer::changeType`.
    fn change_type<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, ty: String) -> Fallible<()> {
        if ty.is_empty() {
            return Err(Error::Type(EMPTY_TYPE.into()));
        }
        let source = Self::idle_parent(this, cx)?;
        if !type_supported(cx, &ty) {
            return Err(unsupported(format!("Changing to the type provided ('{ty}') is not supported.")));
        }
        MediaSource::open_if_ended(source, cx);
        let generate = codecs::generates_timestamps(&ty);
        this.state.with(cx, |s| {
            s.generate = generate;
            if generate {
                s.mode = AppendMode::Sequence;
            }
        });
        Ok(())
    }

    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }

    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

// --- SourceBufferList ---

#[derive(Trace)]
pub struct SourceBufferList {
    wrapper: WrapperSlot,
    pub(crate) listeners: events::Listeners,
    list: MemberVec<SourceBuffer>,
}

impl Wrappable for SourceBufferList {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "SourceBufferList"
    }
}

impl SourceBufferList {
    fn new<'s>(cx: &mut Scope<'s, '_>) -> Gc<'s, Self> {
        Gc::new(cx, SourceBufferList { wrapper: WrapperSlot::new(), listeners: MemberVec::new(), list: MemberVec::new() })
    }

    fn items<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<Root<SourceBuffer>> {
        (0..this.list.len(cx)).filter_map(|i| this.list.get(cx, i)).map(Root::new).collect()
    }

    fn truncate<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        while let Some(last) = this.list.len(cx).checked_sub(1) {
            this.list.remove(cx, last);
        }
    }

    /// Blink `SourceBufferList::Clear`: событие — и у пустого списка.
    fn clear<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        Self::truncate(this, cx);
        schedule(cx, Target::SourceBuffers(this), "removesourcebuffer");
    }
}

impl SourceBufferListMethods<Dom> for SourceBufferList {
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        u32::try_from(this.list.len(cx)).unwrap_or(u32::MAX)
    }

    fn indexed_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, SourceBuffer>> {
        this.list.get(cx, index as usize)
    }

    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }

    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

// --- EventTarget ---

macro_rules! event_target {
    ($ty:ident, $target:ident) => {
        impl EventTargetMethods<Dom> for $ty {
            fn add_event_listener<'s>(
                this: Gc<'s, Self>,
                cx: &mut Scope<'s, '_>,
                type_: String,
                listener: Option<JsObject<'s>>,
                options: Option<AddEventListenerOptionsOrBoolean<'s>>,
            ) {
                events::add_event_listener(cx, Target::$target(this), type_, listener, options);
            }

            fn remove_event_listener<'s>(
                this: Gc<'s, Self>,
                cx: &mut Scope<'s, '_>,
                type_: String,
                listener: Option<JsObject<'s>>,
                options: Option<BooleanOrEventListenerOptions>,
            ) {
                events::remove_event_listener(cx, Target::$target(this), &type_, listener, options);
            }

            fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, Event>) -> Fallible<bool> {
                events::dispatch_event(cx, Target::$target(this), event)
            }
        }
    };
}

event_target!(MediaSource, MediaSource);
event_target!(SourceBuffer, SourceBuffer);
event_target!(SourceBufferList, SourceBuffers);

// --- TimeRanges ---

/// `TimeRanges` (HTML «TimeRanges»): снимок, новый объект на каждое чтение атрибута.
#[derive(Trace)]
pub struct TimeRanges {
    wrapper: WrapperSlot,
    #[no_trace]
    ranges: Vec<(f64, f64)>,
}

impl Wrappable for TimeRanges {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "TimeRanges"
    }
}

impl TimeRanges {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, range: Option<(f64, f64)>) -> Gc<'s, Self> {
        Gc::new(cx, TimeRanges { wrapper: WrapperSlot::new(), ranges: range.into_iter().collect() })
    }

    /// Диапазон по номеру; вне списка — `IndexSizeError` (`ExceptionMessages::IndexExceedsMaximumBound`).
    fn range(&self, index: u32) -> Fallible<(f64, f64)> {
        self.ranges.get(index as usize).copied().ok_or_else(|| {
            let max = self.ranges.len();
            let relation = if index as usize == max { "greater than or equal to" } else { "greater than" };
            Error::Dom {
                name: "IndexSizeError",
                message: format!("The index provided ({index}) is {relation} the maximum bound ({max})."),
            }
        })
    }
}

impl TimeRangesMethods<Dom> for TimeRanges {
    fn length<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u32 {
        u32::try_from(this.ranges.len()).unwrap_or(u32::MAX)
    }

    fn start<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>, index: u32) -> Fallible<f64> {
        this.range(index).map(|r| r.0)
    }

    fn end<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>, index: u32) -> Fallible<f64> {
        this.range(index).map(|r| r.1)
    }
}
