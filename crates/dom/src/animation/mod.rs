// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из эталонной версии Chromium (`versions.toml`):
//   third_party/blink/renderer/core/animation/animation.cc (Create, commitStyles)
//   third_party/blink/renderer/core/animation/keyframe_effect.cc (Create, getKeyframes)
//   third_party/blink/renderer/core/animation/timing_input.cc
//   third_party/blink/renderer/core/animation/document_animations.cc (getAnimations)
//   third_party/blink/renderer/core/dom/element.cc (animate)

//! Web Animations: `Element.animate`, `Animation`, `KeyframeEffect`, `DocumentTimeline` (ADR 134).
//!
//! Тайминг — `timing`, кадры и их выборка — `keyframes`, состояние воспроизведения —
//! `playback`, эффект и стек цели — `effect`, часы, тик и списки документа — `timeline`, разбор
//! аргументов страницы — `input`. Значения интерполирует и каскадирует `untra-style`.

pub(crate) mod css;
pub(crate) mod effect;
pub(crate) mod event;
mod input;
mod keyframes;
pub(crate) mod playback;
pub(crate) mod timeline;
mod timing;
pub(crate) mod watch;

pub use effect::KeyframeEffect;
pub use playback::Animation;
pub use timeline::DocumentTimeline;

use crate::events::{self, Target};
use crate::node::{Node, dom_err};
use crate::typed_om::Numberish;
use crate::{Dom, Window};
use keyframes::{Keyframe, Keyframes};
use playback::{PlayState, Replace, Rewind};
use timing::{Direction, Fill, Timing};
use untra_bindings::{
    self as b, AddEventListenerOptionsOrBoolean, AnimationEffectMethods, AnimationMethods, AnimationTimelineMethods,
    BooleanOrEventListenerOptions, DocumentTimelineMethods, EventTargetMethods, KeyframeEffectMethods, Platform,
};
use untra_css::{Context, Unit};
use untra_js::{AnyGc, Error, Fallible, Gc, JsObject, JsPromise, JsValue, Root, Scope, event_loop};
use untra_style::Composite;

/// Окно документа анимации; снятого кадра — нет.
fn window<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) -> Option<Gc<'s, Window>> {
    let doc = playback::document(cx, a)?;
    crate::node::window_of(cx, doc).filter(|w| !w.is_closed(cx))
}

/// Микрозадача над анимацией.
fn microtask<'s>(
    cx: &mut Scope<'s, '_>,
    a: Gc<'s, Animation>,
    f: impl for<'a, 'b> FnOnce(&mut Scope<'a, 'b>, Gc<'a, Animation>) + 'static,
) {
    let root = Root::new(a);
    event_loop::queue_native_microtask(cx, move |cx| {
        let a = root.get(cx);
        f(cx, a);
        Ok(())
    });
}

/// `f` в контексте окна анимации; снятого — не исполняется.
fn in_window<'s, 'i>(cx: &mut Scope<'s, 'i>, a: Gc<'s, Animation>, f: impl FnOnce(&mut Scope<'s, 'i>)) {
    let Some(w) = window(cx, a) else { return };
    let global = untra_js::to_js(cx, w);
    let _ = untra_js::with_context_of(cx, global, f);
}

/// Разбор значений CSS с возможностями профиля текущего окна.
fn with_css<'s, 'i, R>(cx: &mut Scope<'s, 'i>, f: impl FnOnce(&mut Scope<'s, 'i>, &Context) -> R) -> R {
    let platform = crate::node::current_window(cx)
        .and_then(|w| w.profile().map(|p| crate::style::platform_of(p)))
        .unwrap_or_else(Platform::host);
    let enabled = move |name: &str| b::runtime_enabled(name, platform);
    f(cx, &Context { enabled: &enabled, ua_sheet: false, quirks: false })
}

const MS: f64 = 1000.0;

fn millis<'s>(s: Option<f64>) -> Option<Numberish<'s>> {
    s.map(|t| Numberish::Double(t * MS))
}

// ---------- кадры и тайминг ----------

fn composite(c: b::CompositeOperation) -> Composite {
    match c {
        b::CompositeOperation::Replace => Composite::Replace,
        b::CompositeOperation::Add => Composite::Add,
        b::CompositeOperation::Accumulate => Composite::Accumulate,
    }
}

fn composite_of(c: Composite) -> b::CompositeOperation {
    match c {
        Composite::Replace => b::CompositeOperation::Replace,
        Composite::Add => b::CompositeOperation::Add,
        Composite::Accumulate => b::CompositeOperation::Accumulate,
    }
}

fn fill_of(f: Fill) -> b::FillMode {
    match f {
        Fill::Auto => b::FillMode::Auto,
        Fill::None => b::FillMode::None,
        Fill::Forwards => b::FillMode::Forwards,
        Fill::Backwards => b::FillMode::Backwards,
        Fill::Both => b::FillMode::Both,
    }
}

fn direction_of(d: Direction) -> b::PlaybackDirection {
    match d {
        Direction::Normal => b::PlaybackDirection::Normal,
        Direction::Reverse => b::PlaybackDirection::Reverse,
        Direction::Alternate => b::PlaybackDirection::Alternate,
        Direction::AlternateReverse => b::PlaybackDirection::AlternateReverse,
    }
}

/// Заданные члены `OptionalEffectTiming` (у `EffectTiming` заданы все: умолчания IDL).
#[derive(Default)]
struct TimingInput {
    delay: Option<Fallible<f64>>,
    end_delay: Option<Fallible<f64>>,
    fill: Option<b::FillMode>,
    iteration_start: Option<f64>,
    iterations: Option<f64>,
    duration: Option<Duration>,
    direction: Option<b::PlaybackDirection>,
    easing: Option<String>,
}

/// `(unrestricted double or CSSNumericValue or DOMString)`.
enum Duration {
    Number(f64),
    Text(String),
    Typed,
}

/// `TimingInput::Update`: сначала все проверки, затем запись.
///
/// `set` — что задано скриптом (`Timing::SetTimingOverride`): при отказе проверок не меняется.
fn update_timing(timing: &mut Timing, set: &mut effect::Overrides, input: TimingInput, ctx: &Context) -> Fallible<()> {
    if input.iteration_start.is_some_and(|x| x < 0.0) {
        return Err(Error::Type("iterationStart must be non-negative".into()));
    }
    if input.iterations.is_some_and(|x| x.is_nan() || x < 0.0) {
        return Err(Error::Type("iterationCount must be non-negative".into()));
    }
    let duration = match input.duration {
        None => None,
        Some(Duration::Number(x)) if x >= 0.0 => Some(Some(x / MS)),
        Some(Duration::Text(t)) if t == "auto" => Some(None),
        Some(Duration::Typed) => {
            return Err(Error::Type("Setting duration using CSSNumericValue is not supported.".into()));
        }
        Some(_) => return Err(Error::Type("duration must be non-negative or auto".into())),
    };
    let easing = input.easing.map(|t| input::easing(&t, ctx)).transpose()?;
    set.delay |= input.delay.is_some();
    set.end_delay |= input.end_delay.is_some();
    set.fill |= input.fill.is_some();
    set.iteration_start |= input.iteration_start.is_some();
    set.iterations |= input.iterations.is_some();
    set.duration |= duration.is_some();
    set.direction |= input.direction.is_some();
    set.easing |= easing.is_some();
    // Негодная задержка становится нулём и остальную запись не прерывает.
    let mut failed = None;
    let mut delay = |d: Fallible<f64>| {
        d.unwrap_or_else(|e| {
            failed = Some(e);
            0.0
        }) / MS
    };
    if let Some(d) = input.delay {
        timing.delay = delay(d);
    }
    if let Some(d) = input.end_delay {
        timing.end_delay = delay(d);
    }
    if let Some(f) = input.fill {
        timing.fill = match f {
            b::FillMode::Auto => Fill::Auto,
            b::FillMode::None => Fill::None,
            b::FillMode::Forwards => Fill::Forwards,
            b::FillMode::Backwards => Fill::Backwards,
            b::FillMode::Both => Fill::Both,
        };
    }
    if let Some(x) = input.iteration_start {
        timing.iteration_start = x;
    }
    if let Some(x) = input.iterations {
        timing.iterations = x;
    }
    if let Some(d) = duration {
        timing.duration = d;
    }
    if let Some(d) = input.direction {
        timing.direction = match d {
            b::PlaybackDirection::Normal => Direction::Normal,
            b::PlaybackDirection::Reverse => Direction::Reverse,
            b::PlaybackDirection::Alternate => Direction::Alternate,
            b::PlaybackDirection::AlternateReverse => Direction::AlternateReverse,
        };
    }
    if let Some(e) = easing {
        timing.easing = e;
    }
    failed.map_or(Ok(()), Err)
}

/// Параметры эффекта (`KeyframeEffectOptions` или длительность).
#[derive(Default)]
struct EffectInit {
    timing: TimingInput,
    composite: Option<b::CompositeOperation>,
    pseudo: Option<String>,
}

/// `KeyframeEffect::Create`: тайминг, псевдоэлемент, кадры — в этом порядке.
fn create_effect<'s>(
    cx: &mut Scope<'s, '_>,
    target: Option<Gc<'s, Node>>,
    frames: Option<JsObject<'s>>,
    init: EffectInit,
) -> Fallible<Gc<'s, KeyframeEffect>> {
    with_css(cx, |cx, ctx| {
        let mut timing = Timing::default();
        update_timing(&mut timing, &mut effect::Overrides::default(), init.timing, ctx)?;
        let composite = init.composite.map_or(Composite::Replace, composite);
        let pseudo = input::pseudo_element(init.pseudo, ctx)?;
        let frames = input::keyframes(cx, frames, ctx)?;
        Ok(KeyframeEffect::create(cx, target, pseudo, timing, Keyframes::new(frames, composite)))
    })
}

/// `DocumentTimeline::Play`.
fn play_new<'s>(
    cx: &mut Scope<'s, '_>,
    doc: Gc<'s, Node>,
    timeline: Gc<'s, DocumentTimeline>,
    effect: Gc<'s, KeyframeEffect>,
) -> Fallible<Gc<'s, Animation>> {
    let a = Animation::create(cx, doc, Some(timeline), Some(effect));
    playback::play(cx, a, Rewind::Enabled)?;
    Ok(a)
}

// ---------- getAnimations ----------

/// Анимации дерева узла `root` (`DocumentAnimations::getAnimations`,
/// `Element::GetAnimationsInternal`): текущие или действующие, не снятые, с подключённой целью.
pub(crate) fn of_tree<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, subtree: bool) -> Vec<AnyGc<'s>> {
    let Some(doc) = crate::node::doc_of(cx, root) else { return Vec::new() };
    css::update(cx, doc, None);
    let found = timeline::animations(cx, doc, |cx, a| {
        if playback::is_removed(cx, a) {
            return false;
        }
        let Some(e) = playback::effect_of(cx, a) else { return false };
        effect::ensure_calculated(cx, e);
        if !effect::relevant(cx, e) {
            return false;
        }
        let Some(target) = effect::target(cx, e).filter(|t| crate::shadow::is_connected(cx, *t)) else { return false };
        if root.is_element() {
            if effect::effect_target(cx, e).is_none() {
                return false;
            }
            if Gc::ptr_eq(target, root) {
                return subtree || effect::pseudo(cx, e).is_none();
            }
            if !subtree {
                return false;
            }
        }
        let mut n = target.parent(cx);
        while let Some(p) = n {
            if Gc::ptr_eq(p, root) {
                return true;
            }
            n = p.parent(cx);
        }
        false
    });
    let order = timeline::sorted(cx, found);
    order.into_iter().filter_map(|i| found.v.get(cx, i)).map(AnyGc::from).collect()
}

// ---------- commitStyles ----------

/// `Animation::commitStyles`.
fn commit_styles<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) -> Fallible<()> {
    let effect = playback::effect_of(cx, a);
    let target = effect.and_then(|e| if effect::pseudo(cx, e).is_none() { effect::target(cx, e) } else { None });
    let (Some(e), Some(el)) = (effect, target.filter(|t| is_styled(t))) else {
        return Err(dom_err("NoModificationAllowedError", "Animation not associated with a styled element"));
    };
    let values = effect::committed(cx, a, e, el, |cx| {
        let view = crate::style::computed_style(cx, el)?;
        let names: Vec<String> = effect::with_frames(cx, e, |f| f.unique_properties().iter().map(input::property_name).collect());
        Some(names.into_iter().filter_map(|n| view.value(&n).map(|v| (n, v))).collect::<Vec<_>>())
    });
    let Some(values) = values.flatten() else {
        return Err(dom_err("InvalidStateError", "Target element is not rendered."));
    };
    crate::cssom::CssStyleDeclaration::inline(cx, el).set_values(cx, &values);
    Ok(())
}

/// `Element::IsStyledElement`: HTML, SVG и MathML.
fn is_styled(el: &Node) -> bool {
    el.qual_name().is_some_and(|q| {
        q.ns == html5ever::ns!(html) || q.ns == html5ever::ns!(svg) || q.ns == html5ever::ns!(mathml)
    })
}

// ---------- интерфейсы ----------

impl TimingInput {
    fn full(cx: &mut Scope<'_, '_>, t: b::EffectTiming<'_, Dom>) -> Self {
        TimingInput {
            delay: Some(delay_of(cx, t.delay)),
            end_delay: Some(delay_of(cx, t.end_delay)),
            fill: Some(t.fill),
            iteration_start: Some(t.iteration_start),
            iterations: Some(t.iterations),
            duration: Some(Duration::of(t.duration)),
            direction: Some(t.direction),
            easing: Some(t.easing),
        }
    }
}

impl Duration {
    fn of(d: b::CSSNumericValueOrStringOrUnrestrictedDouble<'_, Dom>) -> Self {
        use b::CSSNumericValueOrStringOrUnrestrictedDouble as D;
        match d {
            D::CSSNumericValue(_) => Duration::Typed,
            D::String(t) => Duration::Text(t),
            D::UnrestrictedDouble(x) => Duration::Number(x),
        }
    }
}

/// `ConvertDelay`: доля у таймлайна времени ничего не сдвигает (`Timing::Delay::AsTimeValue`).
fn delay_of(cx: &mut Scope<'_, '_>, d: Numberish<'_>) -> Fallible<f64> {
    match d {
        Numberish::Double(ms) => Ok(ms),
        Numberish::CSSNumericValue(v) => v.snapshot(cx).and_then(|n| n.to_unit(Unit::Percent)).map(|_| 0.0).ok_or_else(
            || Error::Type("Delay must be a finite double or percentage for animation delay.".into()),
        ),
    }
}

/// `Animation::ConvertCSSNumberishToTime` таймлайна документа: секунды.
fn time_of(cx: &mut Scope<'_, '_>, time: Option<Numberish<'_>>, name: &str) -> Fallible<Option<f64>> {
    let ms = match time {
        None => return Ok(None),
        Some(Numberish::Double(ms)) => ms,
        Some(Numberish::CSSNumericValue(v)) => v
            .snapshot(cx)
            .and_then(|n| n.to_unit(Unit::Number).or_else(|| n.to_unit(Unit::Time("ms"))))
            .ok_or_else(|| {
                Error::Type(format!(
                    "Invalid {name}. CSSNumericValue must be either a number or a time value for time based animations."
                ))
            })?,
    };
    Ok(Some(ms / MS))
}

impl EffectInit {
    /// Одна длительность вместо словаря.
    fn duration(ms: f64) -> Self {
        EffectInit {
            timing: TimingInput { duration: Some(Duration::Number(ms)), ..TimingInput::default() },
            ..EffectInit::default()
        }
    }

    fn options(cx: &mut Scope<'_, '_>, o: b::KeyframeEffectOptions<'_, Dom>) -> Self {
        EffectInit { timing: TimingInput::full(cx, o.base), composite: Some(o.composite), pseudo: o.pseudo_element }
    }
}

/// `Element.animate`; без окна у документа цели — `null`.
pub(crate) fn animate<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    frames: Option<JsObject<'s>>,
    options: Option<b::KeyframeAnimationOptionsOrUnrestrictedDouble<'s, Dom>>,
) -> Fallible<Option<Gc<'s, Animation>>> {
    let (init, id, timeline) = match options {
        None => (EffectInit::default(), None, None),
        Some(b::KeyframeAnimationOptionsOrUnrestrictedDouble::UnrestrictedDouble(ms)) => {
            (EffectInit::duration(ms), None, None)
        }
        Some(b::KeyframeAnimationOptionsOrUnrestrictedDouble::KeyframeAnimationOptions(o)) => {
            (EffectInit::options(cx, o.base), Some(o.id), o.timeline)
        }
    };
    if document_of(cx, el).is_none() {
        return Ok(None);
    }
    let effect = create_effect(cx, Some(el), frames, init)?;
    // Разбор кадров исполняет код страницы: окно могло исчезнуть.
    let Some(doc) = document_of(cx, el) else { return Ok(None) };
    let a = match timeline {
        Some(None) => Animation::create(cx, doc, None, Some(effect)),
        Some(Some(t)) => play_new(cx, doc, t, effect)?,
        None => {
            let t = timeline::default_timeline(cx, doc);
            play_new(cx, doc, t, effect)?
        }
    };
    if let Some(id) = id {
        a.id_cell().set(cx, id);
    }
    Ok(Some(a))
}

/// Документ узла с действующим окном.
fn document_of<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let doc = crate::node::doc_of(cx, n)?;
    crate::node::window_of(cx, doc).filter(|w| !w.is_closed(cx)).map(|_| doc)
}

fn current_document<'s>(cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, Node>> {
    match crate::node::current_window(cx) {
        Some(w) => Ok(w.document(cx)),
        None => Err(Error::Type("Illegal constructor".into())),
    }
}

impl EventTargetMethods<Dom> for Animation {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::Animation(this), type_, listener, options);
    }
    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::Animation(this), &type_, listener, options);
    }
    fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, crate::Event>) -> Fallible<bool> {
        let r = events::dispatch_event(cx, Target::Animation(this), event);
        // Слушатели `once` сняты рассылкой.
        playback::refresh(cx, this);
        r
    }
}

impl AnimationMethods<Dom> for Animation {
    /// `Animation::Create(context, effect, timeline)`: без второго аргумента — таймлайн документа.
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        effect: Option<Gc<'s, KeyframeEffect>>,
        timeline: Option<Option<Gc<'s, DocumentTimeline>>>,
    ) -> Fallible<Gc<'s, Self>> {
        let doc = current_document(cx)?;
        let timeline = match timeline {
            Some(t) => t,
            None => Some(timeline::default_timeline(cx, doc)),
        };
        Ok(Animation::create(cx, doc, timeline, effect))
    }
    fn effect<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, KeyframeEffect>> {
        playback::effect_of(cx, this)
    }
    fn set_effect<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, effect: Option<Gc<'s, KeyframeEffect>>) {
        playback::set_effect(cx, this, effect);
    }
    fn timeline<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, DocumentTimeline>> {
        playback::timeline_of(cx, this)
    }
    fn set_timeline<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, timeline: Option<Gc<'s, DocumentTimeline>>) {
        playback::set_timeline(cx, this, timeline);
        css::script_timeline(cx, this);
    }
    fn id<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.id_cell().with(cx, |id| id.clone())
    }
    fn set_id<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, id: String) {
        this.id_cell().set(cx, id);
    }
    fn start_time<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Numberish<'s>> {
        millis(playback::start_time(cx, this))
    }
    fn set_start_time<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, time: Option<Numberish<'s>>) -> Fallible<()> {
        let time = time_of(cx, time, "startTime")?;
        css::script_transition(cx, this, |cx| {
            playback::set_start_time(cx, this, time);
            Ok(())
        })
    }
    fn current_time<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Numberish<'s>> {
        millis(playback::current_time(cx, this))
    }
    fn set_current_time<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, time: Option<Numberish<'s>>) -> Fallible<()> {
        let time = time_of(cx, time, "currentTime")?;
        playback::set_current_time(cx, this, time)
    }
    fn playback_rate<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        playback::playback_rate(cx, this)
    }
    fn set_playback_rate<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, rate: f64) -> Fallible<()> {
        playback::set_playback_rate(cx, this, rate)
    }
    fn update_playback_rate<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, rate: f64) -> Fallible<()> {
        playback::update_playback_rate(cx, this, rate)
    }
    fn play_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> b::AnimationPlayState {
        css::flush(cx, this);
        match playback::play_state(cx, this) {
            PlayState::Idle => b::AnimationPlayState::Idle,
            PlayState::Running => b::AnimationPlayState::Running,
            PlayState::Paused => b::AnimationPlayState::Paused,
            PlayState::Finished => b::AnimationPlayState::Finished,
        }
    }
    fn replace_state<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> b::ReplaceState {
        match playback::replace_state(cx, this) {
            Replace::Active => b::ReplaceState::Active,
            Replace::Removed => b::ReplaceState::Removed,
            Replace::Persisted => b::ReplaceState::Persisted,
        }
    }
    fn pending<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        css::flush(cx, this);
        playback::pending(cx, this)
    }
    fn ready<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        css::flush(cx, this);
        playback::ready(cx, this)
    }
    fn finished<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<JsPromise<'s>> {
        playback::finished(cx, this)
    }
    fn play<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        playback::play(cx, this, Rewind::Enabled)?;
        css::script_played(cx, this);
        Ok(())
    }
    fn pause<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        playback::pause(cx, this)?;
        css::script_played(cx, this);
        Ok(())
    }
    fn reverse<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        css::script_transition(cx, this, |cx| playback::reverse(cx, this))
    }
    fn finish<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        playback::finish(cx, this)
    }
    fn cancel<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        playback::cancel(cx, this);
    }
    fn persist<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        playback::persist(cx, this);
    }
    fn commit_styles<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        commit_styles(cx, this)
    }
    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }
    fn set_event_handler<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        name: &'static str,
        value: Option<JsObject<'s>>,
    ) {
        events::set_event_handler(cx, &this.listeners, name, value);
        playback::refresh(cx, this);
    }
}

/// `Timing::ConvertToEffectTiming`.
fn effect_timing<'s>(t: &Timing) -> b::EffectTiming<'s, Dom> {
    b::EffectTiming {
        delay: Numberish::Double(t.delay * MS),
        direction: direction_of(t.direction),
        duration: match t.duration {
            Some(x) => b::CSSNumericValueOrStringOrUnrestrictedDouble::UnrestrictedDouble(x * MS),
            None => b::CSSNumericValueOrStringOrUnrestrictedDouble::String("auto".into()),
        },
        easing: t.easing.to_string(),
        end_delay: Numberish::Double(t.end_delay * MS),
        fill: fill_of(t.fill),
        iteration_start: t.iteration_start,
        iterations: t.iterations,
    }
}

impl AnimationEffectMethods<Dom> for KeyframeEffect {
    fn get_timing<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> b::EffectTiming<'s, Dom> {
        css::flush_effect(cx, this);
        effect_timing(&effect::timing(cx, this))
    }
    /// `Timing::getComputedTiming`: `auto` разрешены.
    fn get_computed_timing<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> b::ComputedEffectTiming<'s, Dom> {
        css::flush_effect(cx, this);
        let (calculated, local) = effect::ensure_calculated(cx, this);
        let mut timing = effect::timing(cx, this);
        timing.fill = timing.fill.resolved();
        timing.duration = Some(timing.iteration_duration());
        b::ComputedEffectTiming {
            base: effect_timing(&timing),
            active_duration: Some(Numberish::Double(timing.active_duration() * MS)),
            current_iteration: Some(calculated.current_iteration),
            end_time: Some(Numberish::Double(timing.end_time() * MS)),
            local_time: Some(millis(local)),
            progress: Some(calculated.progress),
        }
    }
    fn update_timing<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, t: b::OptionalEffectTiming<'s, Dom>) -> Fallible<()> {
        let mut timing = effect::timing(cx, this);
        let input = TimingInput {
            delay: t.delay.map(|d| delay_of(cx, d)),
            end_delay: t.end_delay.map(|d| delay_of(cx, d)),
            fill: t.fill,
            iteration_start: t.iteration_start,
            iterations: t.iterations,
            duration: t.duration.map(Duration::of),
            direction: t.direction,
            easing: t.easing,
        };
        let mut set = effect::overrides(cx, this);
        let updated = with_css(cx, |_, ctx| update_timing(&mut timing, &mut set, input, ctx));
        effect::set_overrides(cx, this, set);
        effect::set_timing(cx, this, timing);
        updated
    }
}

impl KeyframeEffectMethods<Dom> for KeyframeEffect {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        target: Option<Gc<'s, Node>>,
        keyframes: Option<JsObject<'s>>,
        options: Option<b::KeyframeEffectOptionsOrUnrestrictedDouble<'s, Dom>>,
    ) -> Fallible<Gc<'s, Self>> {
        let init = match options {
            None => EffectInit::default(),
            Some(b::KeyframeEffectOptionsOrUnrestrictedDouble::UnrestrictedDouble(ms)) => EffectInit::duration(ms),
            Some(b::KeyframeEffectOptionsOrUnrestrictedDouble::KeyframeEffectOptions(o)) => EffectInit::options(cx, o),
        };
        create_effect(cx, target, keyframes, init)
    }
    /// `KeyframeEffect::Create(source)`: копия цели, тайминга и кадров.
    fn constructor_2<'s>(cx: &mut Scope<'s, '_>, source: Gc<'s, KeyframeEffect>) -> Fallible<Gc<'s, Self>> {
        let (target, pseudo) = (effect::target(cx, source), effect::pseudo(cx, source));
        let timing = effect::timing(cx, source);
        let frames = effect::with_frames(cx, source, |f| f.clone());
        Ok(KeyframeEffect::create(cx, target, pseudo, timing, frames))
    }
    fn target<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        effect::target(cx, this)
    }
    fn set_target<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, target: Option<Gc<'s, Node>>) {
        let pseudo = effect::pseudo(cx, this);
        effect::set_target(cx, this, target, pseudo);
    }
    fn pseudo_element<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<String> {
        effect::pseudo(cx, this).map(|(text, _)| text)
    }
    fn set_pseudo_element<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, text: Option<String>) -> Fallible<()> {
        let pseudo = with_css(cx, |_, ctx| input::pseudo_element(text, ctx))?;
        let target = effect::target(cx, this);
        effect::set_target(cx, this, target, pseudo);
        Ok(())
    }
    fn composite<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> b::CompositeOperation {
        composite_of(effect::with_frames(cx, this, |f| f.composite()))
    }
    fn set_composite<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: b::CompositeOperation) {
        effect::set_composite(cx, this, composite(value));
    }
    /// `KeyframeEffect::getKeyframes`.
    fn get_keyframes<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<JsObject<'s>> {
        let frames = css::keyframes_of(cx, this);
        frames.iter().map(|f| frame_object(cx, f)).collect()
    }
    fn set_keyframes<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, frames: Option<JsObject<'s>>) -> Fallible<()> {
        let frames = with_css(cx, |cx, ctx| input::keyframes(cx, frames, ctx))?;
        let composite = effect::with_frames(cx, this, |f| f.composite());
        css::script_frames(cx, this);
        effect::set_frames(cx, this, Keyframes::new(frames, composite));
        Ok(())
    }
}

/// `StringKeyframe::AddKeyframePropertiesToV8Object` и `computedOffset`.
fn frame_object<'s>(cx: &mut Scope<'s, '_>, f: &Keyframe) -> JsObject<'s> {
    let o = JsObject::object(cx);
    let offset = match f.offset {
        Some(x) => JsValue::number(cx, x),
        None => JsValue::null(cx),
    };
    let _ = o.create_data_property(cx, "offset", offset);
    let easing = JsValue::string(cx, &f.easing.to_string());
    let _ = o.create_data_property(cx, "easing", easing);
    let composite = match f.composite {
        Some(Composite::Replace) => "replace",
        Some(Composite::Add) => "add",
        Some(Composite::Accumulate) => "accumulate",
        None => "auto",
    };
    let composite = JsValue::string(cx, composite);
    let _ = o.create_data_property(cx, "composite", composite);
    for (name, text) in f.attributes() {
        let text = JsValue::string(cx, text);
        let _ = o.create_data_property(cx, name, text);
    }
    let computed = JsValue::number(cx, f.computed);
    let _ = o.create_data_property(cx, "computedOffset", computed);
    o
}

impl AnimationTimelineMethods<Dom> for DocumentTimeline {
    fn current_time<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Numberish<'s>> {
        millis(timeline::current_time(cx, this))
    }
    /// У таймлайна документа длительности нет.
    fn duration<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<Numberish<'s>> {
        None
    }
}

impl DocumentTimelineMethods<Dom> for DocumentTimeline {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, options: b::DocumentTimelineOptions) -> Fallible<Gc<'s, Self>> {
        let doc = current_document(cx)?;
        Ok(DocumentTimeline::create(cx, doc, options.origin_time))
    }
}
