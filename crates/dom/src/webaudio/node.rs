// Copyright (C) 2010, Google Inc. All rights reserved.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions
// are met:
// 1.  Redistributions of source code must retain the above copyright
//    notice, this list of conditions and the following disclaimer.
// 2.  Redistributions in binary form must reproduce the above copyright
//    notice, this list of conditions and the following disclaimer in the
//    documentation and/or other materials provided with the distribution.
//
// THIS SOFTWARE IS PROVIDED BY APPLE INC. AND ITS CONTRIBUTORS ``AS IS'' AND
// ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
// IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
// ARE DISCLAIMED. IN NO EVENT SHALL APPLE INC. OR ITS CONTRIBUTORS BE LIABLE
// FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
// DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
// SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
// CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
// LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
// OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH
// DAMAGE.
//
// Перенесено из Chromium 157.0.8103.78, third_party/blink/renderer/modules/webaudio/
//   audio_node.cc, audio_scheduled_source_handler.cc, oscillator_node.cc, analyser_node.cc.

//! Узлы графа: `AudioNode` и потомки (Blink `audio_node.cc`, `audio_scheduled_source_handler.cc`,
//! `oscillator_node.cc`, `analyser_handler.cc`, `dynamics_compressor_node.cc`).
//! Все интерфейсы узлов реализует один тип [`Node`] (вид — [`Kind`]), как у `dom::Node`.

use super::{Ctx, Param, dom_err, outside_range};
use crate::events;
use crate::{Dom, Event};
use untra_audio::{NodeId, OscillatorType, Param as EngineParam};
use untra_bindings::{
    AddEventListenerOptionsOrBoolean, BooleanOrEventListenerOptions, ChannelCountMode, ChannelInterpretation,
    EventTargetMethods,
    AnalyserNodeMethods, AudioDestinationNodeMethods, AudioNodeMethods,
    AudioScheduledSourceNodeMethods, DynamicsCompressorNodeMethods,
    GainNodeMethods, OscillatorNodeMethods, OscillatorType as BindOscillatorType,
};
use untra_js::{
    BufferKind, Error, Fallible, Gc, GcCell, JsBuffer, JsObject, Member, MemberVec, Scope, Trace, Wrappable,
    WrapperSlot,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Destination,
    Oscillator,
    Gain,
    Compressor,
    Analyser,
}

impl Kind {
    /// Параметры узла в порядке IDL.
    fn params(self) -> &'static [EngineParam] {
        match self {
            Kind::Oscillator => &[EngineParam::Frequency, EngineParam::Detune],
            Kind::Gain => &[EngineParam::Gain],
            Kind::Compressor => &[
                EngineParam::Threshold,
                EngineParam::Knee,
                EngineParam::Ratio,
                EngineParam::Attack,
                EngineParam::Release,
            ],
            Kind::Destination | Kind::Analyser => &[],
        }
    }

    /// Blink `numberOfInputs`.
    fn inputs(self) -> u32 {
        u32::from(self != Kind::Oscillator)
    }

    /// Blink `numberOfOutputs`: у `AudioDestinationNode` выходов нет.
    fn outputs(self) -> u32 {
        u32::from(self != Kind::Destination)
    }

    /// Blink `AudioHandler` по умолчанию 2; компрессор — 2 (`DynamicsCompressorHandler`), офлайн-
    /// назначение — число каналов контекста.
    fn default_count(self, channels: u32) -> u32 {
        if self == Kind::Destination { channels } else { 2 }
    }

    fn default_mode(self) -> ChannelCountMode {
        match self {
            Kind::Destination => ChannelCountMode::Explicit,
            Kind::Compressor => ChannelCountMode::ClampedMax,
            _ => ChannelCountMode::Max,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Kind::Destination => "AudioDestinationNode",
            Kind::Oscillator => "OscillatorNode",
            Kind::Gain => "GainNode",
            Kind::Compressor => "DynamicsCompressorNode",
            Kind::Analyser => "AnalyserNode",
        }
    }
}

#[derive(Trace)]
pub struct Node {
    wrapper: WrapperSlot,
    pub(crate) listeners: events::Listeners,
    ctx: Member<Ctx>,
    #[no_trace]
    id: NodeId,
    #[no_trace]
    kind: Kind,
    params: MemberVec<Param>,
    /// `channelCount`/`channelCountMode`/`channelInterpretation`: состояние страницы (движок их не
    /// использует).
    #[no_trace]
    config: GcCell<Config>,
    /// Время последнего `stop()` (для события `ended`).
    #[no_trace]
    stop_at: GcCell<Option<f64>>,
}

#[derive(Clone, Copy)]
struct Config {
    count: u32,
    mode: ChannelCountMode,
    interpretation: ChannelInterpretation,
}

impl Wrappable for Node {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        self.kind.name()
    }
}

impl Node {
    pub(super) fn make<'s>(cx: &mut Scope<'s, '_>, ctx: Gc<'s, Ctx>, id: NodeId, kind: Kind, channels: u32) -> Gc<'s, Node> {
        let node = Gc::new(
            cx,
            Node {
                wrapper: WrapperSlot::new(),
                listeners: MemberVec::new(),
                ctx: Member::empty(),
                id,
                kind,
                params: MemberVec::new(),
                config: GcCell::new(Config {
                    count: kind.default_count(channels),
                    mode: kind.default_mode(),
                    interpretation: ChannelInterpretation::Speakers,
                }),
                stop_at: GcCell::new(None),
            },
        );
        node.ctx.set(cx, Some(ctx));
        for &param in kind.params() {
            let p = Param::make(cx, ctx, id, param);
            node.params.push(cx, p);
        }
        node
    }

    pub(super) fn id(&self) -> NodeId {
        self.id
    }

    /// Момент остановки источника (`stop()`), если задан.
    pub(super) fn end_time(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>) -> Option<f64> {
        this.stop_at.with(cx, |t| *t)
    }

    fn ctx<'s>(this: Gc<'s, Self>, cx: &Scope<'s, '_>) -> Gc<'s, Ctx> {
        this.ctx.get(cx).expect("контекст узла")
    }

    fn param<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, i: usize) -> Gc<'s, Param> {
        this.params.get(cx, i).expect("параметр узла")
    }

    /// Состояние вызова движка узла.
    fn engine<R>(
        this: Gc<'_, Self>,
        cx: &mut Scope<'_, '_>,
        f: impl FnOnce(&mut untra_audio::OfflineAudioContext, NodeId) -> Result<R, untra_audio::AudioError>,
    ) -> Fallible<R> {
        let ctx = Self::ctx(this, cx);
        let id = this.id;
        Ctx::with_engine(ctx, cx, |e| f(e, id))
    }

    fn typed_f32<'s>(cx: &mut Scope<'s, '_>, array: JsBuffer<'s>) -> Fallible<Vec<f32>> {
        if array.kind() != BufferKind::Float32 || array.is_detached(cx) {
            return Err(Error::Type("The provided value is not of type 'Float32Array'.".into()));
        }
        Ok(array.to_vec(cx).as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect())
    }

    fn put_f32<'s>(cx: &mut Scope<'s, '_>, array: JsBuffer<'s>, data: &[f32]) {
        let bytes: Vec<u8> = data.iter().flat_map(|v| v.to_le_bytes()).collect();
        array.write(cx, &bytes);
    }
}

impl AudioNodeMethods<Dom> for Node {
    /// Blink `AudioNode::connect(AudioNode, output, input)`.
    fn connect<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        destination: Gc<'s, Node>,
        output: u32,
        input: u32,
    ) -> Fallible<Gc<'s, Node>> {
        if output >= this.kind.outputs() {
            return Err(dom_err(
                "IndexSizeError",
                format!("output index ({output}) exceeds number of outputs ({}).", this.kind.outputs()),
            ));
        }
        if input >= destination.kind.inputs() {
            return Err(dom_err(
                "IndexSizeError",
                format!("input index ({input}) exceeds number of inputs ({}).", destination.kind.inputs()),
            ));
        }
        let (a, b) = (Self::ctx(this, cx), Self::ctx(destination, cx));
        if !Gc::ptr_eq(a, b) {
            return Err(dom_err(
                "InvalidAccessError",
                "cannot connect to an AudioNode belonging to a different audio context.",
            ));
        }
        let (from, to) = (this.id, destination.id);
        Ctx::with_engine(a, cx, |e| e.connect(from, to))?;
        Ctx::add_edge(a, cx, from, to);
        Ok(destination)
    }

    /// Blink `AudioNode::connect(AudioParam, output)`: проверки Blink; входов-соединений в
    /// параметр в движке нет (SPEC audio, долг) — `NotSupportedError`.
    fn connect_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, destination: Gc<'s, Param>, output: u32) -> Fallible<()> {
        if output >= this.kind.outputs() {
            return Err(dom_err(
                "IndexSizeError",
                format!("output index ({output}) exceeds number of outputs ({}).", this.kind.outputs()),
            ));
        }
        if !Gc::ptr_eq(Self::ctx(this, cx), Param::ctx(destination, cx)) {
            return Err(dom_err(
                "InvalidAccessError",
                "cannot connect to an AudioParam belonging to a different audio context.",
            ));
        }
        Err(dom_err("NotSupportedError", "Connecting an AudioNode to an AudioParam is not supported."))
    }

    fn context<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Ctx> {
        Self::ctx(this, cx)
    }

    fn number_of_inputs<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u32 {
        this.kind.inputs()
    }

    fn number_of_outputs<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u32 {
        this.kind.outputs()
    }

    fn channel_count<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.config.with(cx, |c| c.count)
    }

    /// Blink `AudioHandler::SetChannelCount` (+ `DynamicsCompressorHandler`, офлайн-назначение).
    fn set_channel_count<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: u32) -> Fallible<()> {
        // Blink: `DynamicsCompressorHandler::SetChannelCount` (dynamics_compressor_handler.cc:141-162),
        // иначе `AudioHandler::SetChannelCount` (audio_handler.cc:213-235); у офлайн-назначения своего
        // переопределения нет (offline_audio_destination_handler.cc).
        let (name, max) = match this.kind {
            Kind::Compressor => ("channelCount", 2),
            _ => ("channel count", untra_audio::MAX_CHANNELS),
        };
        if value == 0 || value > max {
            return Err(dom_err("NotSupportedError", outside_range(name, value, 1, max)));
        }
        this.config.with(cx, |c| c.count = value);
        Ok(())
    }

    fn channel_count_mode<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> ChannelCountMode {
        this.config.with(cx, |c| c.mode)
    }

    /// Blink `AudioHandler::SetChannelCountMode` (audio_handler.cc:245-253) и запрет `max` у компрессора (dynamics_compressor_handler.cc:165-184).
    fn set_channel_count_mode<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: ChannelCountMode) -> Fallible<()> {
        match this.kind {
            Kind::Compressor if value == ChannelCountMode::Max => {
                return Err(dom_err(
                    "NotSupportedError",
                    "The provided value 'max' is not an allowed value for ChannelCountMode",
                ));
            }
            _ => {}
        }
        this.config.with(cx, |c| c.mode = value);
        Ok(())
    }

    fn channel_interpretation<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> ChannelInterpretation {
        this.config.with(cx, |c| c.interpretation)
    }

    fn set_channel_interpretation<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: ChannelInterpretation) -> Fallible<()> {
        this.config.with(cx, |c| c.interpretation = value);
        Ok(())
    }
}

impl AudioScheduledSourceNodeMethods<Dom> for Node {
    /// Blink `AudioScheduledSourceHandler::Start`.
    fn start<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, when: Option<f64>) -> Fallible<()> {
        let when = when.unwrap_or(0.0);
        if when < 0.0 {
            return Err(Error::Range(format!("The start time provided ({when}) is less than the minimum bound (0).")));
        }
        Self::engine(this, cx, |e, id| e.start(id, when))
    }

    /// Blink `AudioScheduledSourceHandler::Stop`.
    fn stop<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, when: Option<f64>) -> Fallible<()> {
        let when = when.unwrap_or(0.0);
        let started = Self::engine(this, cx, |e, id| e.stop(id, when));
        match started {
            Err(Error::Range(_)) => {
                Err(Error::Range(format!("The stop time provided ({when}) is less than the minimum bound (0).")))
            }
            Ok(()) => {
                this.stop_at.set(cx, Some(when));
                Ok(())
            }
            r => r,
        }
    }

    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }

    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

impl AudioDestinationNodeMethods<Dom> for Node {
    /// Офлайн-назначение: `maxChannelCount` — число каналов контекста (Blink
    /// `OfflineAudioDestinationHandler::MaxChannelCount`).
    fn max_channel_count<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        Ctx::channels(Self::ctx(this, cx), cx)
    }
}

impl OscillatorNodeMethods<Dom> for Node {
    fn type_<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> BindOscillatorType {
        match Self::engine(this, cx, |e, id| e.oscillator_type(id)) {
            Ok(OscillatorType::Square) => BindOscillatorType::Square,
            Ok(OscillatorType::Sawtooth) => BindOscillatorType::Sawtooth,
            Ok(OscillatorType::Triangle) => BindOscillatorType::Triangle,
            Ok(OscillatorType::Custom) => BindOscillatorType::Custom,
            _ => BindOscillatorType::Sine,
        }
    }

    /// Blink `OscillatorNode::setType`.
    fn set_type<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: BindOscillatorType) -> Fallible<()> {
        let t = match value {
            BindOscillatorType::Sine => OscillatorType::Sine,
            BindOscillatorType::Square => OscillatorType::Square,
            BindOscillatorType::Sawtooth => OscillatorType::Sawtooth,
            BindOscillatorType::Triangle => OscillatorType::Triangle,
            BindOscillatorType::Custom => OscillatorType::Custom,
        };
        Self::engine(this, cx, |e, id| e.set_oscillator_type(id, t))
    }

    fn frequency<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Param> {
        Self::param(this, cx, 0)
    }

    fn detune<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Param> {
        Self::param(this, cx, 1)
    }
}

impl GainNodeMethods<Dom> for Node {
    fn gain<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Param> {
        Self::param(this, cx, 0)
    }
}

impl DynamicsCompressorNodeMethods<Dom> for Node {
    fn threshold<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Param> {
        Self::param(this, cx, 0)
    }

    fn knee<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Param> {
        Self::param(this, cx, 1)
    }

    fn ratio<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Param> {
        Self::param(this, cx, 2)
    }

    fn reduction<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f32 {
        Self::engine(this, cx, |e, id| e.reduction(id)).unwrap_or_default()
    }

    fn attack<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Param> {
        Self::param(this, cx, 3)
    }

    fn release<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Param> {
        Self::param(this, cx, 4)
    }
}

impl AnalyserNodeMethods<Dom> for Node {
    fn fft_size<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        Self::engine(this, cx, |e, id| e.fft_size(id)).unwrap_or_default()
    }

    /// Blink `AnalyserHandler::SetFftSize`.
    fn set_fft_size<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, size: u32) -> Fallible<()> {
        if !(32..=32768).contains(&size) {
            return Err(dom_err("IndexSizeError", outside_range("FFT size", size, 32, 32768)));
        }
        if !size.is_power_of_two() {
            return Err(dom_err("IndexSizeError", format!("The value provided ({size}) is not a power of two.")));
        }
        Self::engine(this, cx, |e, id| e.set_fft_size(id, size))
    }

    fn frequency_bin_count<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        Self::engine(this, cx, |e, id| e.fft_size(id)).unwrap_or_default() / 2
    }

    fn min_decibels<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        Self::engine(this, cx, |e, id| e.analyser_settings(id)).map_or(0.0, |s| s.0)
    }

    /// Blink `AnalyserHandler::SetMinDecibels`.
    fn set_min_decibels<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) -> Fallible<()> {
        let max = Self::engine(this, cx, |e, id| e.analyser_settings(id))?.1;
        if value >= max {
            return Err(dom_err(
                "IndexSizeError",
                format!("The minDecibels provided ({value}) is greater than or equal to the maximum bound ({max})."),
            ));
        }
        Self::engine(this, cx, |e, id| e.set_min_decibels(id, value))
    }

    fn max_decibels<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        Self::engine(this, cx, |e, id| e.analyser_settings(id)).map_or(0.0, |s| s.1)
    }

    /// Blink `AnalyserHandler::SetMaxDecibels`.
    fn set_max_decibels<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) -> Fallible<()> {
        let min = Self::engine(this, cx, |e, id| e.analyser_settings(id))?.0;
        if value <= min {
            return Err(dom_err(
                "IndexSizeError",
                format!("The maxDecibels provided ({value}) is less than or equal to the minimum bound ({min})."),
            ));
        }
        Self::engine(this, cx, |e, id| e.set_max_decibels(id, value))
    }

    fn smoothing_time_constant<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        Self::engine(this, cx, |e, id| e.analyser_settings(id)).map_or(0.0, |s| s.2)
    }

    /// Blink `AnalyserHandler::SetSmoothingTimeConstant`.
    fn set_smoothing_time_constant<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) -> Fallible<()> {
        if !(0.0..=1.0).contains(&value) {
            return Err(dom_err("IndexSizeError", outside_range("smoothing value", value, 0, 1)));
        }
        Self::engine(this, cx, |e, id| e.set_smoothing_time_constant(id, value))
    }

    fn get_float_frequency_data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, array: JsBuffer<'s>) {
        // Тип массива проверяет сгенерированный слой; сбой чтения оставляет массив нетронутым.
        let _ = (|| -> Fallible<()> {
            let mut data = Self::typed_f32(cx, array)?;
            Self::engine(this, cx, |e, id| e.get_float_frequency_data(id, &mut data))?;
            Self::put_f32(cx, array, &data);
            Ok(())
        })();
    }

    fn get_byte_frequency_data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, array: JsBuffer<'s>) {
        // Тип массива проверяет сгенерированный слой; сбой чтения оставляет массив нетронутым.
        let _ = (|| -> Fallible<()> {
            let mut data = Self::bytes(cx, array)?;
            Self::engine(this, cx, |e, id| e.get_byte_frequency_data(id, &mut data))?;
            array.write(cx, &data);
            Ok(())
        })();
    }

    fn get_float_time_domain_data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, array: JsBuffer<'s>) {
        // Тип массива проверяет сгенерированный слой; сбой чтения оставляет массив нетронутым.
        let _ = (|| -> Fallible<()> {
            let mut data = Self::typed_f32(cx, array)?;
            Self::engine(this, cx, |e, id| e.get_float_time_domain_data(id, &mut data))?;
            Self::put_f32(cx, array, &data);
            Ok(())
        })();
    }

    fn get_byte_time_domain_data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, array: JsBuffer<'s>) {
        // Тип массива проверяет сгенерированный слой; сбой чтения оставляет массив нетронутым.
        let _ = (|| -> Fallible<()> {
            let mut data = Self::bytes(cx, array)?;
            Self::engine(this, cx, |e, id| e.get_byte_time_domain_data(id, &mut data))?;
            array.write(cx, &data);
            Ok(())
        })();
    }
}

impl Node {
    fn bytes<'s>(cx: &mut Scope<'s, '_>, array: JsBuffer<'s>) -> Fallible<Vec<u8>> {
        if array.kind() != BufferKind::Uint8 || array.is_detached(cx) {
            return Err(Error::Type("The provided value is not of type 'Uint8Array'.".into()));
        }
        Ok(array.to_vec(cx))
    }
}

impl EventTargetMethods<Dom> for Node {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, events::Target::AudioNode(this), type_, listener, options);
    }

    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, events::Target::AudioNode(this), &type_, listener, options);
    }

    fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, Event>) -> Fallible<bool> {
        events::dispatch_event(cx, events::Target::AudioNode(this), event)
    }
}

/// Достижим ли `to` из `from` по соединениям `connect`.
pub(super) fn reaches(edges: &[(NodeId, NodeId)], from: NodeId, to: NodeId) -> bool {
    let mut seen = vec![from];
    let mut i = 0;
    while i < seen.len() {
        let n = seen[i];
        i += 1;
        if n == to {
            return true;
        }
        for &(a, b) in edges {
            if a == n && !seen.contains(&b) {
                seen.push(b);
            }
        }
    }
    false
}
