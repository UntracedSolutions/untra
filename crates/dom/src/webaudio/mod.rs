//! Web Audio (`modules/webaudio` Chromium 157): `BaseAudioContext`/`OfflineAudioContext`, узлы,
//! `AudioParam`, `AudioBuffer`. Числа и рендер — только из `untra_audio` (ADR 067); здесь —
//! объекты страницы, проверки аргументов и исключения по Blink.
//!
//! Проверки и тексты исключений перенесены из Blink `offline_audio_context.cc`,
//! `base_audio_context.cc`, `audio_node.cc`, `audio_buffer.cc`, `analyser_handler.cc`,
//! `audio_scheduled_source_handler.cc`, `audio_param.cc` (тег 157.0.8103.78).
//! Copyright (C) 2010-2012 Google Inc. Лицензия — BSD (заголовок исходных файлов Chromium,
//! `third_party/chromium-data/LICENSE`, ADR 010 п. 5).

mod buffer;
mod node;
mod param;

pub use buffer::Buffer;
pub use node::Node;
pub use param::Param;

use crate::events;
use crate::events::EventKind;
use crate::{Dom, Event};
use untra_audio::{AudioError, NodeId, OfflineAudioContext};
use untra_bindings::{
    AddEventListenerOptionsOrBoolean, AudioContextState, BaseAudioContextMethods, BooleanOrEventListenerOptions,
    EventTargetMethods,
    AudioContextRenderSizeCategoryOrUnsignedLong, OfflineAudioCompletionEventInit, OfflineAudioCompletionEventMethods,
    OfflineAudioContextMethods, OfflineAudioContextOptions,
};
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{
    Error, Fallible, Gc, GcCell, JsObject, JsPromise, Member, MemberVec, Root, Scope, Trace, TracedPromise, Wrappable,
    WrapperSlot,
};

/// Исключение `DOMException` по имени.
pub(crate) fn dom_err(name: &'static str, message: impl Into<String>) -> Error {
    Error::Dom { name, message: message.into() }
}

/// Ошибка движка → исключение страницы.
pub(crate) fn engine_err(e: AudioError) -> Error {
    match e {
        AudioError::NotSupported(m) => dom_err("NotSupportedError", m),
        AudioError::InvalidState(m) => dom_err("InvalidStateError", m),
        AudioError::IndexSize(m) => dom_err("IndexSizeError", m),
        AudioError::Range(m) => Error::Range(m.into()),
        AudioError::InvalidNode => Error::Type("Illegal invocation".into()),
    }
}

/// Blink `ExceptionMessages::IndexOutsideRange` (границы включены).
pub(crate) fn outside_range(name: &str, given: impl std::fmt::Display, lo: impl std::fmt::Display, hi: impl std::fmt::Display) -> String {
    format!("The {name} provided ({given}) is outside the range [{lo}, {hi}].")
}

/// Состояние `OfflineAudioContext` (`AudioContextState`): `suspended` до `startRendering()`,
/// `running` во время рендера, `closed` после (Blink `FireCompletionEvent` → `SetContextState(kClosed)`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    Suspended,
    Running,
    Closed,
}

/// `BaseAudioContext` и `OfflineAudioContext`: контекст страницы создаёт только офлайн-вариант.
#[derive(Trace)]
pub struct Ctx {
    wrapper: WrapperSlot,
    pub(crate) listeners: events::Listeners,
    #[no_trace]
    engine: GcCell<OfflineAudioContext>,
    #[no_trace]
    state: GcCell<State>,
    /// Число каналов буфера рендера (`destination.maxChannelCount`).
    #[no_trace]
    channels: u32,
    destination: Member<Node>,
    /// Объекты узлов этого контекста (держат граф для сборщика).
    nodes: MemberVec<Node>,
    render: TracedPromise,
    /// Соединения `connect` (для «дошёл ли источник до назначения» при `ended`).
    #[no_trace]
    edges: GcCell<Vec<(NodeId, NodeId)>>,
}

impl Wrappable for Ctx {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "OfflineAudioContext"
    }
}

impl Ctx {
    /// Blink `CreateOfflineAudioContext`: проверки каналов, длины и частоты — в движке.
    fn create<'s>(
        cx: &mut Scope<'s, '_>,
        channels: u32,
        length: u32,
        sample_rate: f32,
        render_quantum: u32,
    ) -> Fallible<Gc<'s, Ctx>> {
        if length == 0 {
            return Err(dom_err(
                "NotSupportedError",
                format!("The number of frames provided ({length}) is less than the minimum bound (1)."),
            ));
        }
        if channels == 0 || channels > untra_audio::MAX_CHANNELS {
            return Err(dom_err(
                "NotSupportedError",
                outside_range("number of channels", channels, 1, untra_audio::MAX_CHANNELS),
            ));
        }
        let kernel = crate::node::current_window(cx).and_then(|w| w.profile().map(|p| match p.meta.os.arch {
            untra_profile::types::Arch::X86_64 => untra_audio::Kernel::Sse2,
            untra_profile::types::Arch::Aarch64 => untra_audio::Kernel::Neon,
        }));
        let mut engine = OfflineAudioContext::new(channels, length as usize, sample_rate).map_err(|e| match e {
            AudioError::NotSupported("sampleRate") => dom_err(
                "NotSupportedError",
                outside_range("sampleRate", sample_rate, 3000, 768000),
            ),
            e => engine_err(e),
        })?;
        if let Some(k) = kernel {
            engine.set_oscillator_kernel(k);
        }
        // `IsValidRenderQuantumSize` (platform/audio/audio_utilities.cc:141-153): [1, 6 * sampleRate].
        let max_quantum = (6.0 * sample_rate) as u32;
        if render_quantum < 1 || render_quantum > max_quantum {
            return Err(dom_err(
                "NotSupportedError",
                outside_range("renderSizeHint", render_quantum, 1, max_quantum),
            ));
        }
        let ctx = Gc::new(
            cx,
            Ctx {
                wrapper: WrapperSlot::new(),
                listeners: MemberVec::new(),
                engine: GcCell::new(engine),
                state: GcCell::new(State::Suspended),
                channels,
                destination: Member::empty(),
                nodes: MemberVec::new(),
                render: TracedPromise::empty(),
                edges: GcCell::new(Vec::new()),
            },
        );
        let id = ctx.engine.with(cx, |e| e.destination());
        let dest = Node::make(cx, ctx, id, node::Kind::Destination, channels);
        ctx.destination.set(cx, Some(dest));
        Ok(ctx)
    }

    /// Доступ к движку; чужой узел — ошибка.
    pub(crate) fn with_engine<R>(
        this: Gc<'_, Self>,
        cx: &mut Scope<'_, '_>,
        f: impl FnOnce(&mut OfflineAudioContext) -> Result<R, AudioError>,
    ) -> Fallible<R> {
        this.engine.with(cx, f).map_err(engine_err)
    }

    pub(crate) fn engine_read<R>(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, f: impl FnOnce(&mut OfflineAudioContext) -> R) -> R {
        this.engine.with(cx, f)
    }

    pub(crate) fn channels(this: Gc<'_, Self>, _cx: &mut Scope<'_, '_>) -> u32 {
        this.channels
    }

    pub(crate) fn add_edge(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, from: NodeId, to: NodeId) {
        this.edges.with(cx, |e| e.push((from, to)));
    }

    fn add<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, id: NodeId, kind: node::Kind) -> Gc<'s, Node> {
        let node = Node::make(cx, this, id, kind, this.channels);
        this.nodes.push(cx, node);
        node
    }
}

impl BaseAudioContextMethods<Dom> for Ctx {
    fn destination<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        this.destination.get(cx).expect("destination создаётся с контекстом")
    }

    fn sample_rate<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f32 {
        this.engine.with(cx, |e| e.sample_rate())
    }

    fn current_time<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.engine.with(cx, |e| e.current_time())
    }

    fn state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> AudioContextState {
        match this.state.with(cx, |s| *s) {
            State::Suspended => AudioContextState::Suspended,
            State::Running => AudioContextState::Running,
            State::Closed => AudioContextState::Closed,
        }
    }

    fn create_analyser<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Node>> {
        let id = Self::with_engine(this, cx, |e| Ok(e.create_analyser()))?;
        Ok(Self::add(this, cx, id, node::Kind::Analyser))
    }

    fn create_buffer<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        channels: u32,
        frames: u32,
        sample_rate: f32,
    ) -> Fallible<Gc<'s, Buffer>> {
        let _ = this;
        Buffer::create(cx, channels, frames, sample_rate)
    }

    fn create_dynamics_compressor<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Node>> {
        let id = Self::with_engine(this, cx, |e| Ok(e.create_dynamics_compressor()))?;
        Ok(Self::add(this, cx, id, node::Kind::Compressor))
    }

    fn create_gain<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Node>> {
        let id = Self::with_engine(this, cx, |e| Ok(e.create_gain()))?;
        Ok(Self::add(this, cx, id, node::Kind::Gain))
    }

    fn create_oscillator<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Node>> {
        let id = Self::with_engine(this, cx, |e| Ok(e.create_oscillator()))?;
        Ok(Self::add(this, cx, id, node::Kind::Oscillator))
    }

    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }

    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

impl Ctx {
    /// Blink `BaseAudioContext::SetContextState` → `NotifyStateChange`: событие `statechange` задачей.
    fn post_statechange<'s>(cx: &mut Scope<'s, '_>, this: Gc<'s, Ctx>) {
        let ctx = Root::new(this);
        post_task(cx, TaskSource::DomManipulation, move |cx| {
            events::fire(cx, events::Target::AudioCtx(ctx.get(cx)), "statechange", false);
            Ok(())
        });
    }

    /// Blink `OfflineAudioContext::OnChunkRendered`: промис, затем `CloseInternal` (состояние `closed`
    /// до обработчиков) и `FireCompletionEvent`.
    fn complete<'s>(cx: &mut Scope<'s, '_>, this: Gc<'s, Ctx>, result: Result<untra_audio::AudioBuffer, AudioError>) -> Result<(), untra_js::JsValue<'s>> {
        let promise = this.render.get(cx).expect("промис рендера");
        let built = result.and_then(|buf| {
            Buffer::from_engine(cx, &buf).map_err(|_| AudioError::NotSupported("memory"))
        });
        this.state.set(cx, State::Closed);
        match built {
            Ok(b) => {
                let v = untra_js::to_js(cx, b);
                promise.resolve(cx, v.into())?;
                Self::post_statechange(cx, this);
                events::fire_offline_completion(cx, events::Target::AudioCtx(this), b);
                Ok(())
            }
            Err(e) => {
                Self::post_statechange(cx, this);
                let (name, message) = match e {
                    AudioError::InvalidState(m) => ("InvalidStateError", m),
                    AudioError::NotSupported("memory") => {
                        ("NotSupportedError", "The audio context could not be created due to memory limitations.")
                    }
                    _ => ("NotSupportedError", "rendering failed"),
                };
                let ex = crate::DomException::new(cx, name.into(), message.into(), None);
                let v = untra_js::to_js(cx, ex);
                promise.reject(cx, v.into())
            }
        }
    }

    /// Источники, завершившиеся за рендер: запущены, соединены с назначением, `stop` попал в
    /// отрендеренные кванты (Blink `UpdateSchedulingInfo`: `end_frame <= quantum_end_frame`).
    fn finished_sources<'s>(this: Gc<'s, Ctx>, cx: &mut Scope<'s, '_>) -> Vec<usize> {
        let (rate, length) = this.engine.with(cx, |e| (f64::from(e.sample_rate()), e.length()));
        let rendered = length.div_ceil(RENDER_QUANTUM) * RENDER_QUANTUM;
        let edges = this.edges.with(cx, |e| e.clone());
        let dest = this.destination.get(cx).expect("назначение").id();
        let mut out: Vec<(usize, usize)> = Vec::new();
        for i in 0..this.nodes.len(cx) {
            let n = this.nodes.get(cx, i).expect("узел");
            let Some(end) = Node::end_time(n, cx) else { continue };
            let end_frame = (end * rate).ceil();
            if end_frame <= rendered as f64 && node::reaches(&edges, n.id(), dest) {
                out.push((end_frame as usize, i));
            }
        }
        out.sort_by_key(|(f, _)| *f);
        out.into_iter().map(|(_, i)| i).collect()
    }
}

/// Кадров в кванте рендера Blink (`RenderQuantumFrames`).
const RENDER_QUANTUM: usize = 128;

impl OfflineAudioContextMethods<Dom> for Ctx {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, channels: u32, length: u32, sample_rate: f32) -> Fallible<Gc<'s, Self>> {
        Self::create(cx, channels, length, sample_rate, RENDER_QUANTUM as u32)
    }

    /// `OfflineAudioContext::Create(options)` (offline_audio_context.cc:162-187).
    fn constructor_2<'s>(cx: &mut Scope<'s, '_>, options: OfflineAudioContextOptions) -> Fallible<Gc<'s, Self>> {
        // `OfflineAudioContextIncrementalRendering` — experimental, в стабильном Chrome выключен (:166-173).
        let Some(length) = options.length else {
            return Err(Error::Type(
                "Failed to read the 'length' property from 'OfflineAudioContextOptions': Required member is undefined."
                    .into(),
            ));
        };
        // `WebAudioConfigurableRenderQuantum` — stable (runtime_enabled_features.json5:7184); категория
        // оставляет 128, число — как есть (:175-183).
        let quantum = match options.render_size_hint {
            AudioContextRenderSizeCategoryOrUnsignedLong::UnsignedLong(n) => n,
            _ => RENDER_QUANTUM as u32,
        };
        Self::create(cx, options.number_of_channels, length, options.sample_rate, quantum)
    }

    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<u32> {
        Some(this.engine.with(cx, |e| e.length()) as u32)
    }

    /// Blink `startOfflineRendering`: состояние проверяется сразу, рендер и разрешение промиса —
    /// отдельной задачей (в Blink — поток аудио и возврат в главный поток).
    fn start_rendering<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        match this.state.with(cx, |s| *s) {
            State::Closed => {
                return Err(dom_err(
                    "InvalidStateError",
                    "cannot call startRendering on an OfflineAudioContext in a stopped state.",
                ));
            }
            State::Running => {
                return Err(dom_err("InvalidStateError", "cannot startRendering when an OfflineAudioContext is running"));
            }
            State::Suspended => {}
        }
        let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
        this.render.set(cx, Some(promise));
        // Blink `SetContextState(kRunning)` → задача `statechange`.
        this.state.set(cx, State::Running);
        Self::post_statechange(cx, this);
        let ctx = Root::new(this);
        post_task(cx, TaskSource::DomManipulation, move |cx| {
            let this = ctx.get(cx);
            let result = this.engine.with(cx, |e| e.start_rendering());
            // Blink `AudioScheduledSourceHandler::Finish`: `ended` — задачами, раньше `OnChunkRendered`.
            for i in Self::finished_sources(this, cx) {
                let n = Root::new(this.nodes.get(cx, i).expect("узел"));
                post_task(cx, TaskSource::DomManipulation, move |cx| {
                    events::fire(cx, events::Target::AudioNode(n.get(cx)), "ended", false);
                    Ok(())
                });
            }
            let ctx = Root::new(this);
            post_task(cx, TaskSource::DomManipulation, move |cx| Self::complete(cx, ctx.get(cx), result));
            Ok(())
        });
        Ok(promise)
    }

    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }

    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

impl EventTargetMethods<Dom> for Ctx {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, events::Target::AudioCtx(this), type_, listener, options);
    }

    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, events::Target::AudioCtx(this), &type_, listener, options);
    }

    fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, Event>) -> Fallible<bool> {
        events::dispatch_event(cx, events::Target::AudioCtx(this), event)
    }
}

impl OfflineAudioCompletionEventMethods<Dom> for Event {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: OfflineAudioCompletionEventInit<'s, Dom>,
    ) -> Fallible<Gc<'s, Self>> {
        let e = Event::new(cx, EventKind::OfflineAudioCompletion, type_, &init.base, false);
        e.set_rendered_buffer(cx, Some(init.rendered_buffer));
        Ok(e)
    }

    fn rendered_buffer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Buffer> {
        this.rendered_buffer(cx).expect("renderedBuffer события")
    }
}
