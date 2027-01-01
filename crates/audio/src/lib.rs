//! Web Audio: движок офлайн-рендера блоками по 128 кадров, float32, узлы —
//! перенос Chromium 157 (`modules/webaudio`, `platform/audio`). Без привязок.
//! Интерфейс — `SPEC.md`.
#![forbid(unsafe_code)]

mod analyser;
mod buffer_source;
mod compressor;
mod fdlibm;
mod fft;
mod math;
mod oscillator;
mod param;

use analyser::Analyser;
use buffer_source::BufferSource;
use compressor::{CompressorParams, DynamicsCompressor};
pub use oscillator::{Kernel, OscillatorType, PeriodicWave, KERNEL};
use oscillator::{Oscillator, ParamValues, Scheduled};
use param::{AudioParam, Clock};
use std::sync::Arc;

/// Размер кванта рендера (`RenderQuantumFrames` по умолчанию).
pub const RENDER_QUANTUM_FRAMES: usize = 128;

/// Параметры устройства, которые видит страница. Заполняет вызывающий из
/// `profile.audio`; своих значений у крейта нет.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioConfig {
    pub sample_rate: f32,
    pub base_latency: f64,
    pub output_latency: f64,
    pub max_channel_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioError {
    /// `NotSupportedError`: число каналов, длина или частота вне допустимого.
    NotSupported(&'static str),
    /// `InvalidStateError`: повторный `start`, повторный рендер и т. п.
    InvalidState(&'static str),
    /// `IndexSizeError`: длины коэффициентов `PeriodicWave`.
    IndexSize(&'static str),
    /// `RangeError`: отрицательное время `start`/`stop`.
    Range(&'static str),
    /// Узел из другого контекста или неподходящего типа.
    InvalidNode,
}

/// Буфер PCM float32, каналы раздельно.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioBuffer {
    sample_rate: f32,
    length: usize,
    channels: Vec<Vec<f32>>,
}

impl AudioBuffer {
    /// Проверки `AudioBuffer::Create`: каналы 1..=32, длина > 0, частота 3000..=768000.
    pub fn new(channels: u32, length: usize, sample_rate: f32) -> Result<Self, AudioError> {
        if channels == 0 || channels > MAX_CHANNELS {
            return Err(AudioError::NotSupported("numberOfChannels"));
        }
        if length == 0 {
            return Err(AudioError::NotSupported("length"));
        }
        if !(3000.0..=768_000.0).contains(&sample_rate) {
            return Err(AudioError::NotSupported("sampleRate"));
        }
        Ok(Self { sample_rate, length, channels: vec![vec![0.0; length]; channels as usize] })
    }
    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }
    pub fn length(&self) -> usize {
        self.length
    }
    pub fn number_of_channels(&self) -> usize {
        self.channels.len()
    }
    /// `duration = length / sampleRate` в double.
    pub fn duration(&self) -> f64 {
        self.length as f64 / f64::from(self.sample_rate)
    }
    pub fn channel(&self, index: usize) -> Option<&[f32]> {
        self.channels.get(index).map(Vec::as_slice)
    }
    pub fn channel_mut(&mut self, index: usize) -> Option<&mut [f32]> {
        self.channels.get_mut(index).map(Vec::as_mut_slice)
    }
}

/// `BaseAudioContext::MaxNumberOfChannels`.
pub const MAX_CHANNELS: u32 = 32;

/// Идентификатор узла внутри одного графа.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NodeId(usize);

/// Параметры узлов, которые умеет движок (значение k-rate, без автоматизации).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Param {
    Gain,
    Threshold,
    Knee,
    Ratio,
    Attack,
    Release,
    Frequency,
    Detune,
    PlaybackRate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CountMode {
    Max,
    ClampedMax,
    Explicit,
}


struct Compressor {
    params: [AudioParam; 5],
    dsp: DynamicsCompressor,
}

/// Состояние `AudioScheduledSourceHandler`: время старта и остановки.
#[derive(Default)]
struct Schedule {
    start_time: Option<f64>,
    end_time: Option<f64>,
    playing: bool,
    finished: bool,
}

impl Schedule {
    /// `Start`: момент в прошлом сдвигается на `currentTime`.
    fn start(&mut self, when: f64, now: f64) -> Result<(), AudioError> {
        if self.start_time.is_some() {
            return Err(AudioError::InvalidState("cannot call start more than once."));
        }
        if when < 0.0 {
            return Err(AudioError::Range("start time"));
        }
        self.start_time = Some(when.max(now));
        Ok(())
    }

    fn stop(&mut self, when: f64) -> Result<(), AudioError> {
        if self.start_time.is_none() {
            return Err(AudioError::InvalidState("cannot call stop without calling start first."));
        }
        if when < 0.0 {
            return Err(AudioError::Range("stop time"));
        }
        self.end_time = Some(when);
        Ok(())
    }

    /// `UpdateSchedulingInfo`: `None` — квант тихий.
    fn update(&mut self, sample_rate: f64, quantum_start: u64, frames: usize) -> Option<Scheduled> {
        let quantum_end = quantum_start + frames as u64;
        let start_time = self.start_time?;
        let start_frame = time_to_frame_round_up(start_time, sample_rate);
        let end_frame = self.end_time.map(|t| time_to_frame_round_up(t, sample_rate));
        if end_frame.is_some_and(|e| e <= quantum_start) {
            self.finished = true;
        }
        if self.finished || start_frame >= quantum_end {
            return None;
        }
        let start_frame_offset = if self.playing {
            0.0
        } else {
            self.playing = true;
            start_time * sample_rate - start_frame as f64
        };
        let offset = (start_frame.saturating_sub(quantum_start) as usize).min(frames);
        let mut n = frames - offset;
        if n == 0 {
            return None;
        }
        if let Some(end) = end_frame.filter(|&e| e >= quantum_start && e <= quantum_end) {
            if end < quantum_end {
                n = n.saturating_sub((quantum_end - end) as usize);
            }
            self.finished = true;
        }
        // Остановка в том же кванте, что и старт, могла съесть все кадры:
        // `Process` Chromium при нуле кадров выходит с тишиной.
        if n == 0 {
            return None;
        }
        Some(Scheduled { offset, frames: n, start_frame_offset })
    }
}

struct Osc {
    frequency: AudioParam,
    detune: AudioParam,
    schedule: Schedule,
    dsp: Oscillator,
}

enum Kind {
    Destination,
    Gain(AudioParam),
    Compressor(Box<Compressor>),
    BufferSource(Box<BufferSource>),
    Oscillator(Box<Osc>),
    Analyser(Box<Analyser>),
}

struct Node {
    kind: Kind,
    inputs: Vec<NodeId>,
    channel_count: usize,
    mode: CountMode,
    output: Vec<Vec<f32>>,
}

/// Граф узлов одного контекста.
struct Graph {
    sample_rate: f32,
    nodes: Vec<Node>,
    /// `CurrentSampleFrame` — начало следующего кванта.
    frame: u64,
    /// `BaseAudioContext::GetPeriodicWave`: стандартные формы на контекст.
    waves: Vec<(OscillatorType, Arc<PeriodicWave>)>,
    /// Архитектура профиля: ядро осциллятора и план БПФ.
    kernel: Kernel,
}

impl Graph {
    fn new(sample_rate: f32, destination_channels: usize) -> Self {
        let dest = Node {
            kind: Kind::Destination,
            inputs: Vec::new(),
            channel_count: destination_channels,
            mode: CountMode::Explicit,
            output: Vec::new(),
        };
        Self { sample_rate, nodes: vec![dest], frame: 0, waves: Vec::new(), kernel: KERNEL }
    }

    fn add(&mut self, kind: Kind, channel_count: usize, mode: CountMode) -> NodeId {
        self.nodes.push(Node { kind, inputs: Vec::new(), channel_count, mode, output: Vec::new() });
        NodeId(self.nodes.len() - 1)
    }

    fn basic_wave(&mut self, kind: OscillatorType) -> Arc<PeriodicWave> {
        if let Some((_, w)) = self.waves.iter().find(|(k, _)| *k == kind) {
            return w.clone();
        }
        let w = Arc::new(PeriodicWave::basic(self.sample_rate, kind, self.kernel));
        self.waves.push((kind, w.clone()));
        w
    }

    fn oscillator_mut(&mut self, id: NodeId) -> Result<&mut Osc, AudioError> {
        match &mut self.node_mut(id)?.kind {
            Kind::Oscillator(o) => Ok(o),
            _ => Err(AudioError::InvalidNode),
        }
    }

    fn node_mut(&mut self, id: NodeId) -> Result<&mut Node, AudioError> {
        self.nodes.get_mut(id.0).ok_or(AudioError::InvalidNode)
    }

    fn connect(&mut self, from: NodeId, to: NodeId) -> Result<(), AudioError> {
        if from.0 >= self.nodes.len() || matches!(self.nodes[from.0].kind, Kind::Destination) {
            return Err(AudioError::InvalidNode);
        }
        let node = self.node_mut(to)?;
        if matches!(node.kind, Kind::BufferSource(_) | Kind::Oscillator(_)) {
            return Err(AudioError::InvalidNode);
        }
        if !node.inputs.contains(&from) {
            node.inputs.push(from);
        }
        Ok(())
    }

    /// `currentTime`: начало следующего кванта.
    fn current_time(&self) -> f64 {
        self.frame as f64 / f64::from(self.sample_rate)
    }

    fn buffer_source(&mut self, id: NodeId) -> Result<&mut BufferSource, AudioError> {
        match self.nodes.get_mut(id.0).map(|n| &mut n.kind) {
            Some(Kind::BufferSource(s)) => Ok(s),
            _ => Err(AudioError::InvalidNode),
        }
    }

    fn analyser(&mut self, id: NodeId) -> Result<&mut Analyser, AudioError> {
        match self.nodes.get_mut(id.0).map(|n| &mut n.kind) {
            Some(Kind::Analyser(a)) => Ok(a),
            _ => Err(AudioError::InvalidNode),
        }
    }

    fn clock(&self) -> Clock {
        Clock { frame: self.frame, sample_rate: f64::from(self.sample_rate), quantum: RENDER_QUANTUM_FRAMES }
    }

    fn param_mut(&mut self, id: NodeId, param: Param) -> Result<&mut AudioParam, AudioError> {
        let node = self.node_mut(id)?;
        let p = match (&mut node.kind, param) {
            (Kind::Gain(g), Param::Gain) => g,
            (Kind::Compressor(c), Param::Threshold) => &mut c.params[0],
            (Kind::Compressor(c), Param::Knee) => &mut c.params[1],
            (Kind::Compressor(c), Param::Ratio) => &mut c.params[2],
            (Kind::Compressor(c), Param::Attack) => &mut c.params[3],
            (Kind::Compressor(c), Param::Release) => &mut c.params[4],
            (Kind::Oscillator(o), Param::Frequency) => &mut o.frequency,
            (Kind::Oscillator(o), Param::Detune) => &mut o.detune,
            (Kind::BufferSource(s), Param::Detune) => &mut s.detune,
            (Kind::BufferSource(s), Param::PlaybackRate) => &mut s.playback_rate,
            _ => return Err(AudioError::InvalidNode),
        };
        Ok(p)
    }

    /// Порядок обработки: обход от destination в глубину, входы раньше узла.
    fn order(&self) -> Result<Vec<usize>, AudioError> {
        #[derive(Clone, Copy, PartialEq)]
        enum Mark {
            None,
            Active,
            Done,
        }
        fn visit(g: &Graph, i: usize, marks: &mut [Mark], out: &mut Vec<usize>) -> Result<(), AudioError> {
            match marks[i] {
                Mark::Done => return Ok(()),
                Mark::Active => return Err(AudioError::NotSupported("cycle without DelayNode")),
                Mark::None => {}
            }
            marks[i] = Mark::Active;
            for input in &g.nodes[i].inputs {
                visit(g, input.0, marks, out)?;
            }
            marks[i] = Mark::Done;
            out.push(i);
            Ok(())
        }
        let mut marks = vec![Mark::None; self.nodes.len()];
        let mut out = Vec::new();
        visit(self, 0, &mut marks, &mut out)?;
        // `ProcessAutomaticPullNodes`: анализатор со входами, но вне пути к
        // destination, обрабатывается после него.
        for i in 0..self.nodes.len() {
            if matches!(self.nodes[i].kind, Kind::Analyser(_)) && !self.nodes[i].inputs.is_empty() {
                visit(self, i, &mut marks, &mut out)?;
            }
        }
        Ok(out)
    }

    /// Смешивание входов в шину из `channels` каналов (правила «speakers»).
    fn input_bus(&self, i: usize, frames: usize) -> Vec<Vec<f32>> {
        let node = &self.nodes[i];
        let max_in = node.inputs.iter().map(|s| self.nodes[s.0].output.len()).max().unwrap_or(1);
        let channels = match node.mode {
            CountMode::Max => max_in,
            CountMode::ClampedMax => max_in.min(node.channel_count),
            CountMode::Explicit => node.channel_count,
        };
        let mut bus = vec![vec![0.0_f32; frames]; channels];
        for s in &node.inputs {
            sum_from(&mut bus, &self.nodes[s.0].output);
        }
        bus
    }

    /// Один квант. `frame` — номер первого кадра кванта.
    fn render_quantum(&mut self, order: &[usize], frame: u64) -> Vec<Vec<f32>> {
        let frames = RENDER_QUANTUM_FRAMES;
        self.frame = frame;
        let now = self.clock();
        for &i in order {
            let input = self.input_bus(i, frames);
            let node = &mut self.nodes[i];
            node.output = match &mut node.kind {
                Kind::Destination => input,
                Kind::Gain(g) if g.has_sample_accurate_values(now) && g.is_audio_rate() => {
                    let mut gains = vec![0.0; frames];
                    g.sample_accurate_values(&mut gains, now);
                    input.iter().map(|c| c.iter().zip(&gains).map(|(x, g)| x * g).collect()).collect()
                }
                Kind::Gain(g) => {
                    // `GainHandler::Process`: `FinalValue()` при точных по
                    // кадрам значениях k-rate, иначе `Value()`.
                    let gain = if g.has_sample_accurate_values(now) { g.final_value(now) } else { g.value(now) };
                    if gain == 0.0 {
                        input.iter().map(|c| vec![0.0; c.len()]).collect()
                    } else {
                        input.iter().map(|c| c.iter().map(|x| x * gain).collect()).collect()
                    }
                }
                Kind::Compressor(c) => {
                    let p = c.params.each_mut().map(|p| p.final_value(now));
                    let params = CompressorParams {
                        threshold: p[0],
                        knee: p[1],
                        ratio: p[2],
                        attack: p[3],
                        release: p[4],
                    };
                    let mut out = vec![vec![0.0; frames]; 2];
                    c.dsp.process(&input, &mut out, params);
                    out
                }
                Kind::BufferSource(s) => s.process(now, frames),
                Kind::Oscillator(o) => {
                    let mut out = vec![vec![0.0; frames]];
                    let sr = self.sample_rate;
                    if let Some(s) = o.schedule.update(f64::from(sr), frame, frames) {
                        let (mut fv, mut dv) = (vec![0.0; frames], vec![0.0; frames]);
                        let f = if o.frequency.has_sample_accurate_values(now) && o.frequency.is_audio_rate() {
                            o.frequency.sample_accurate_values(&mut fv, now);
                            ParamValues::Sampled(&fv)
                        } else {
                            ParamValues::KRate(o.frequency.final_value(now))
                        };
                        let d = if o.detune.has_sample_accurate_values(now) && o.detune.is_audio_rate() {
                            o.detune.sample_accurate_values(&mut dv, now);
                            ParamValues::Sampled(&dv)
                        } else {
                            ParamValues::KRate(o.detune.final_value(now))
                        };
                        o.dsp.process(&mut out[0], &s, f, d, sr / 2.0, self.kernel);
                    }
                    out
                }
                Kind::Analyser(a) => {
                    let mut mono = vec![vec![0.0_f32; frames]];
                    sum_from(&mut mono, &input);
                    a.write_input(&mono[0]);
                    input
                }
            };
        }
        self.frame = frame + frames as u64;
        std::mem::take(&mut self.nodes[0].output)
    }
}

/// `AudioBus::SumFrom` для одного источника, интерпретация «speakers».
fn sum_from(dest: &mut [Vec<f32>], src: &[Vec<f32>]) {
    match (src.len(), dest.len()) {
        (0, _) => {}
        (s, d) if s == d => {
            for (o, i) in dest.iter_mut().zip(src) {
                o.iter_mut().zip(i).for_each(|(o, i)| *o += i);
            }
        }
        // Вверх 1 -> N: моно в L и R (у Chromium 1->2 и 1->4; 1->5.1 — в центр).
        (1, d) => {
            let targets: &[usize] = if d == 6 { &[2] } else { &[0, 1] };
            for &t in targets.iter().filter(|&&t| t < d) {
                dest[t].iter_mut().zip(&src[0]).for_each(|(o, i)| *o += i);
            }
        }
        // Вниз 2 -> 1: `Vsma(L, 0.5)`, затем `Vsma(R, 0.5)`.
        (2, 1) => {
            for ch in src {
                dest[0].iter_mut().zip(ch).for_each(|(o, i)| *o += i * 0.5);
            }
        }
        // Остальное — discrete: общие каналы, лишние отбрасываются.
        _ => {
            for (o, i) in dest.iter_mut().zip(src) {
                o.iter_mut().zip(i).for_each(|(o, i)| *o += i);
            }
        }
    }
}

/// `audio_utilities::TimeToSampleFrame(..., kRoundUp)`.
fn time_to_frame_round_up(time: f64, sample_rate: f64) -> u64 {
    const OVERSAMPLE: f64 = 1024.0;
    let frame = (time * sample_rate * OVERSAMPLE).round() / OVERSAMPLE;
    frame.ceil() as u64
}

macro_rules! graph_api {
    () => {
        /// Архитектура профиля (x86-64 — `Sse2`, arm64 — `Neon`): ядро осциллятора и план БПФ
        /// таблиц волн и анализатора. Вызывается до создания узлов и волн.
        pub fn set_oscillator_kernel(&mut self, kernel: Kernel) {
            self.graph.kernel = kernel;
        }
        pub fn destination(&self) -> NodeId {
            NodeId(0)
        }
        pub fn create_gain(&mut self) -> NodeId {
            self.graph.add(Kind::Gain(AudioParam::new(1.0, f32::MIN, f32::MAX, true)), 2, CountMode::Max)
        }
        pub fn create_dynamics_compressor(&mut self) -> NodeId {
            let params = [
                AudioParam::new(-24.0, -100.0, 0.0, false),
                AudioParam::new(30.0, 0.0, 40.0, false),
                AudioParam::new(12.0, 1.0, 20.0, false),
                AudioParam::new(0.003, 0.0, 1.0, false),
                AudioParam::new(0.25, 0.0, 1.0, false),
            ];
            let dsp = DynamicsCompressor::new(self.graph.sample_rate);
            self.graph.add(Kind::Compressor(Box::new(Compressor { params, dsp })), 2, CountMode::ClampedMax)
        }
        /// `createBufferSource()`: выход — каналы буфера (без буфера — один).
        pub fn create_buffer_source(&mut self) -> NodeId {
            self.graph.add(Kind::BufferSource(Box::new(BufferSource::new())), 2, CountMode::Max)
        }
        /// `AudioBufferSourceNode.buffer = b` (ненулевой, один раз).
        pub fn set_buffer(&mut self, node: NodeId, buffer: Arc<AudioBuffer>) -> Result<(), AudioError> {
            self.graph.buffer_source(node)?.set_buffer(buffer)
        }
        /// `loop`, `loopStart`, `loopEnd`.
        pub fn set_loop(&mut self, node: NodeId, looping: bool) -> Result<(), AudioError> {
            self.graph.buffer_source(node).map(|s| s.set_loop(looping))
        }
        pub fn set_loop_start(&mut self, node: NodeId, value: f64) -> Result<(), AudioError> {
            self.graph.buffer_source(node).map(|s| s.set_loop_start(value))
        }
        pub fn set_loop_end(&mut self, node: NodeId, value: f64) -> Result<(), AudioError> {
            self.graph.buffer_source(node).map(|s| s.set_loop_end(value))
        }
        /// `AudioBufferSourceNode.start(when, offset[, duration])`.
        pub fn start_grain(&mut self, node: NodeId, when: f64, offset: f64, duration: Option<f64>) -> Result<(), AudioError> {
            let now = self.graph.current_time();
            self.graph.buffer_source(node)?.start_grain(when, offset, duration, now)
        }
        /// `createOscillator()`: синус 440 Гц.
        pub fn create_oscillator(&mut self) -> NodeId {
            let nyquist = self.graph.sample_rate / 2.0;
            let detune_max = 1200.0 * f32::MAX.log2();
            let wave = self.graph.basic_wave(OscillatorType::Sine);
            let osc = Osc {
                frequency: AudioParam::new(440.0, -nyquist, nyquist, true),
                detune: AudioParam::new(0.0, -detune_max, detune_max, true),
                schedule: Schedule::default(),
                dsp: Oscillator::new(wave, OscillatorType::Sine, RENDER_QUANTUM_FRAMES),
            };
            self.graph.add(Kind::Oscillator(Box::new(osc)), 2, CountMode::Max)
        }
        /// `OscillatorNode.type = ...`; `Custom` задаётся только `set_periodic_wave`.
        pub fn set_oscillator_type(&mut self, node: NodeId, kind: OscillatorType) -> Result<(), AudioError> {
            if kind == OscillatorType::Custom {
                return Err(AudioError::InvalidState("'type' cannot be set directly to 'custom'."));
            }
            let wave = self.graph.basic_wave(kind);
            let o = self.graph.oscillator_mut(node)?;
            o.dsp.wave = wave;
            o.dsp.kind = kind;
            Ok(())
        }
        pub fn oscillator_type(&mut self, node: NodeId) -> Result<OscillatorType, AudioError> {
            Ok(self.graph.oscillator_mut(node)?.dsp.kind)
        }
        /// `createPeriodicWave(real, imag, {disableNormalization})`.
        pub fn create_periodic_wave(
            &self,
            real: &[f32],
            imag: &[f32],
            disable_normalization: bool,
        ) -> Result<Arc<PeriodicWave>, AudioError> {
            PeriodicWave::new(self.graph.sample_rate, real, imag, disable_normalization, self.graph.kernel).map(Arc::new)
        }
        /// `setPeriodicWave(wave)`: тип становится `Custom`.
        pub fn set_periodic_wave(&mut self, node: NodeId, wave: Arc<PeriodicWave>) -> Result<(), AudioError> {
            let o = self.graph.oscillator_mut(node)?;
            o.dsp.wave = wave;
            o.dsp.kind = OscillatorType::Custom;
            Ok(())
        }
        /// `stop(when)` источника по расписанию.
        pub fn stop(&mut self, node: NodeId, when: f64) -> Result<(), AudioError> {
            match &mut self.graph.node_mut(node)?.kind {
                Kind::Oscillator(o) => o.schedule.stop(when),
                Kind::BufferSource(s) => s.schedule.stop(when),
                _ => Err(AudioError::InvalidNode),
            }
        }
        /// `start(when)`: время в секундах контекста.
        pub fn start(&mut self, node: NodeId, when: f64) -> Result<(), AudioError> {
            let now = self.graph.current_time();
            match &mut self.graph.node_mut(node)?.kind {
                Kind::Oscillator(o) => o.schedule.start(when, now),
                Kind::BufferSource(s) => s.schedule.start(when, now),
                _ => Err(AudioError::InvalidNode),
            }
        }
        pub fn connect(&mut self, from: NodeId, to: NodeId) -> Result<(), AudioError> {
            self.graph.connect(from, to)
        }
        /// `AudioParam.value = v`: внутреннее значение (с приведением к
        /// диапазону) и `setValueAtTime(v, currentTime)`.
        pub fn set_param(&mut self, node: NodeId, param: Param, value: f32) -> Result<(), AudioError> {
            let now = self.graph.clock();
            self.graph.param_mut(node, param)?.set_value(value, now)
        }
        /// `AudioParam.setValueAtTime(value, time)`.
        pub fn set_param_at_time(&mut self, node: NodeId, param: Param, value: f32, time: f64) -> Result<(), AudioError> {
            let now = self.graph.clock();
            self.graph.param_mut(node, param)?.set_value_at_time(value, time, now)
        }
        /// `AudioParam.value` (внутреннее значение).
        pub fn param(&mut self, node: NodeId, param: Param) -> Result<f32, AudioError> {
            self.graph.param_mut(node, param).map(|p| p.intrinsic())
        }
        /// `BaseAudioContext.currentTime`.
        pub fn current_time(&self) -> f64 {
            self.graph.current_time()
        }
        /// `createAnalyser()`: channelCount 2, режим max.
        pub fn create_analyser(&mut self) -> NodeId {
            self.graph.add(Kind::Analyser(Box::new(Analyser::new(self.graph.kernel))), 2, CountMode::Max)
        }
        /// `AnalyserNode.fftSize`; `frequencyBinCount` — половина.
        pub fn fft_size(&mut self, node: NodeId) -> Result<u32, AudioError> {
            self.graph.analyser(node).map(|a| a.fft_size())
        }
        pub fn set_fft_size(&mut self, node: NodeId, size: u32) -> Result<(), AudioError> {
            self.graph.analyser(node)?.set_fft_size(size)
        }
        /// `minDecibels`, `maxDecibels`, `smoothingTimeConstant`.
        pub fn analyser_settings(&mut self, node: NodeId) -> Result<(f64, f64, f64), AudioError> {
            self.graph.analyser(node).map(|a| (a.min_decibels(), a.max_decibels(), a.smoothing_time_constant()))
        }
        pub fn set_min_decibels(&mut self, node: NodeId, value: f64) -> Result<(), AudioError> {
            self.graph.analyser(node)?.set_min_decibels(value)
        }
        pub fn set_max_decibels(&mut self, node: NodeId, value: f64) -> Result<(), AudioError> {
            self.graph.analyser(node)?.set_max_decibels(value)
        }
        pub fn set_smoothing_time_constant(&mut self, node: NodeId, value: f64) -> Result<(), AudioError> {
            self.graph.analyser(node)?.set_smoothing_time_constant(value)
        }
        /// `getFloatFrequencyData`: БПФ пересчитывается, если `currentTime`
        /// продвинулся с прошлого анализа.
        pub fn get_float_frequency_data(&mut self, node: NodeId, dest: &mut [f32]) -> Result<(), AudioError> {
            let t = self.graph.current_time();
            self.graph.analyser(node)?.get_float_frequency_data(dest, t);
            Ok(())
        }
        pub fn get_byte_frequency_data(&mut self, node: NodeId, dest: &mut [u8]) -> Result<(), AudioError> {
            let t = self.graph.current_time();
            self.graph.analyser(node)?.get_byte_frequency_data(dest, t);
            Ok(())
        }
        pub fn get_float_time_domain_data(&mut self, node: NodeId, dest: &mut [f32]) -> Result<(), AudioError> {
            self.graph.analyser(node)?.get_float_time_domain_data(dest);
            Ok(())
        }
        pub fn get_byte_time_domain_data(&mut self, node: NodeId, dest: &mut [u8]) -> Result<(), AudioError> {
            self.graph.analyser(node)?.get_byte_time_domain_data(dest);
            Ok(())
        }
        /// `DynamicsCompressorNode.reduction`.
        pub fn reduction(&self, node: NodeId) -> Result<f32, AudioError> {
            match self.graph.nodes.get(node.0).map(|n| &n.kind) {
                Some(Kind::Compressor(c)) => Ok(c.dsp.reduction()),
                _ => Err(AudioError::InvalidNode),
            }
        }
    };
}

/// `OfflineAudioContext`: рендер в буфер заданной длины.
pub struct OfflineAudioContext {
    graph: Graph,
    channels: u32,
    length: usize,
    rendered: bool,
}

impl OfflineAudioContext {
    /// Проверки конструктора Chromium: каналы 1..=32, длина > 0, частота 3000..=768000.
    pub fn new(channels: u32, length: usize, sample_rate: f32) -> Result<Self, AudioError> {
        AudioBuffer::new(channels, length, sample_rate)?;
        Ok(Self { graph: Graph::new(sample_rate, channels as usize), channels, length, rendered: false })
    }
    pub fn sample_rate(&self) -> f32 {
        self.graph.sample_rate
    }
    pub fn length(&self) -> usize {
        self.length
    }

    graph_api!();

    /// `startRendering()`: синхронный рендер; асинхронность — у вызывающего.
    pub fn start_rendering(&mut self) -> Result<AudioBuffer, AudioError> {
        if self.rendered {
            return Err(AudioError::InvalidState("already rendered"));
        }
        self.rendered = true;
        let order = self.graph.order()?;
        let mut out = AudioBuffer::new(self.channels, self.length, self.graph.sample_rate)?;
        let mut done = 0;
        while done < self.length {
            let bus = self.graph.render_quantum(&order, done as u64);
            let n = RENDER_QUANTUM_FRAMES.min(self.length - done);
            for (dst, src) in out.channels.iter_mut().zip(&bus) {
                dst[done..done + n].copy_from_slice(&src[..n]);
            }
            done += n;
        }
        Ok(out)
    }
}

/// `AudioContext` без устройства вывода: свойства — из профиля, граф тот же.
pub struct AudioContext {
    graph: Graph,
    config: AudioConfig,
}

impl AudioContext {
    pub fn new(config: AudioConfig) -> Self {
        Self { graph: Graph::new(config.sample_rate, 2), config }
    }
    pub fn sample_rate(&self) -> f32 {
        self.config.sample_rate
    }
    pub fn base_latency(&self) -> f64 {
        self.config.base_latency
    }
    pub fn output_latency(&self) -> f64 {
        self.config.output_latency
    }
    /// `destination.maxChannelCount`.
    pub fn max_channel_count(&self) -> u32 {
        self.config.max_channel_count
    }

    graph_api!();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Старт и остановка в одном кадре: ×1024-округление даёт
    /// `start_frame_offset > 0`, после обрезки по `stop` кадров не остаётся.
    const START: f64 = 11.0001 / 44100.0;
    const STOP: f64 = 11.0002 / 44100.0;

    #[test]
    fn stop_in_start_frame_leaves_quantum_silent() {
        let mut s = Schedule::default();
        s.start(START, 0.0).unwrap();
        s.stop(STOP).unwrap();
        assert!(s.update(44100.0, 0, RENDER_QUANTUM_FRAMES).is_none());
        assert!(s.finished);
    }

    #[test]
    fn oscillator_stopped_in_start_frame_renders_silence() {
        let mut c = OfflineAudioContext::new(1, 256, 44100.0).unwrap();
        let o = c.create_oscillator();
        c.connect(o, c.destination()).unwrap();
        c.start(o, START).unwrap();
        c.stop(o, STOP).unwrap();
        let out = c.start_rendering().unwrap();
        assert!(out.channel(0).unwrap().iter().all(|&x| x == 0.0));
    }
}
