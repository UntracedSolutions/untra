// Copyright 2013-2024 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из эталонной версии Chromium (`versions.toml`):
//   third_party/blink/renderer/core/animation/animation_effect.cc
//   third_party/blink/renderer/core/animation/keyframe_effect.cc
//   third_party/blink/renderer/core/animation/effect_stack.cc

//! `KeyframeEffect`: тайминг и кадры, цель, последняя выборка и стек действующих эффектов
//! элемента. Время — секунды.

use super::event::{self, Delegate};
use super::keyframes::Keyframes;
use super::playback::{self, Animation};
use super::timing::{Calculated, Phase, Timing};
use crate::node::{Node, StyleDirt, TreeBump, bump_dirty};
use crate::rendering::decided::Edit;
use untra_css::PropertyId;
use untra_js::{Gc, GcCell, Member, MemberVec, Scope, Trace, Wrappable, WrapperSlot};
use untra_style::{AnimatedDecl, AnimatedProp, Composite, Pseudo};

/// Blink `AnimationEffect` и `KeyframeEffect`.
#[derive(Trace)]
pub struct KeyframeEffect {
    wrapper: WrapperSlot,
    #[no_trace]
    timing: GcCell<Timing>,
    #[no_trace]
    frames: GcCell<Keyframes>,
    /// `target_element_`.
    target: Member<Node>,
    /// `target_pseudo_`: текст страницы и вид, если он известен каскаду.
    #[no_trace]
    pseudo: GcCell<Option<(String, Option<Pseudo>)>>,
    owner: Member<Animation>,
    #[no_trace]
    state: GcCell<State>,
    /// Действующая выборка (`SampledEffect`).
    #[no_trace]
    sample: GcCell<Vec<AnimatedDecl>>,
    /// `event_delegate_`: события CSS-анимации.
    #[no_trace]
    events: GcCell<Option<Delegate>>,
    /// `AnimationEventDelegate::animation_target_`.
    event_target: Member<Node>,
    #[no_trace]
    ignore: GcCell<Overrides>,
}

/// Что задано скриптом сильнее CSS (`Timing::AnimationTimingOverride`, `ignore_css_keyframes_`).
#[derive(Clone, Copy, Default, Debug)]
pub(super) struct Overrides {
    pub(super) delay: bool,
    pub(super) end_delay: bool,
    pub(super) fill: bool,
    pub(super) iteration_start: bool,
    pub(super) iterations: bool,
    pub(super) duration: bool,
    pub(super) direction: bool,
    pub(super) easing: bool,
    pub(super) frames: bool,
}

impl Overrides {
    /// Эффект задан скриптом целиком (`setEffect`).
    pub(super) const ALL: Overrides = Overrides {
        delay: true,
        end_delay: true,
        fill: true,
        iteration_start: true,
        iterations: true,
        duration: true,
        direction: true,
        easing: true,
        frames: true,
    };
}

#[derive(Clone, Copy, Debug)]
struct State {
    calculated: Calculated,
    last_time: Option<f64>,
    last_idle: bool,
    needs_update: bool,
    /// Эффект — в стеке цели.
    applied: bool,
    /// `effect_target_` есть: цель задана, а её псевдоэлемент существует.
    resolved: bool,
    /// Время анимации до отмены (`cancel_time_`).
    cancelled: f64,
}

/// Действующие эффекты элемента и его псевдоэлементов (`ElementAnimations::effect_stack_`).
#[derive(Trace)]
pub(crate) struct EffectStack {
    effects: MemberVec<KeyframeEffect>,
    /// Каскад видит эффекты не выше этой анимации ([`committed`]); пусто — все.
    last: Member<Animation>,
}

/// Выборка для каскада: `None` — сам элемент.
pub(crate) type Sampled = Vec<(Option<Pseudo>, Vec<AnimatedDecl>)>;

impl Wrappable for KeyframeEffect {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "KeyframeEffect"
    }
}

impl KeyframeEffect {
    pub(super) fn create<'s>(
        cx: &mut Scope<'s, '_>,
        target: Option<Gc<'s, Node>>,
        pseudo: Option<(String, Option<Pseudo>)>,
        timing: Timing,
        frames: Keyframes,
    ) -> Gc<'s, KeyframeEffect> {
        let e = Self::unresolved(cx, target, pseudo, timing, frames);
        let resolved = resolve_target(cx, e);
        e.state.with(cx, |s| s.resolved = resolved);
        e
    }

    /// Эффект CSS-анимации: стиль цели уже вычислен, события — через `delegate`.
    pub(super) fn create_css<'s>(
        cx: &mut Scope<'s, '_>,
        target: Gc<'s, Node>,
        pseudo: Option<(String, Option<Pseudo>)>,
        timing: Timing,
        frames: Keyframes,
        delegate: Delegate,
    ) -> Gc<'s, KeyframeEffect> {
        let e = Self::unresolved(cx, Some(target), pseudo, timing, frames);
        e.state.with(cx, |s| s.resolved = true);
        e.events.set(cx, Some(delegate));
        e.event_target.set(cx, Some(target));
        e
    }

    fn unresolved<'s>(
        cx: &mut Scope<'s, '_>,
        target: Option<Gc<'s, Node>>,
        pseudo: Option<(String, Option<Pseudo>)>,
        timing: Timing,
        frames: Keyframes,
    ) -> Gc<'s, KeyframeEffect> {
        let calculated = timing.calculate(None, 1.0, false);
        let e = Gc::new(
            cx,
            KeyframeEffect {
                wrapper: WrapperSlot::new(),
                timing: GcCell::new(timing),
                frames: GcCell::new(frames),
                target: Member::empty(),
                pseudo: GcCell::new(pseudo),
                owner: Member::empty(),
                state: GcCell::new(State {
                    calculated,
                    last_time: None,
                    last_idle: false,
                    needs_update: true,
                    applied: false,
                    resolved: false,
                    cancelled: 0.0,
                }),
                sample: GcCell::new(Vec::new()),
                events: GcCell::new(None),
                event_target: Member::empty(),
                ignore: GcCell::new(Overrides::default()),
            },
        );
        e.target.set(cx, target);
        e
    }
}

pub(super) fn owner<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, KeyframeEffect>) -> Option<Gc<'s, Animation>> {
    e.owner.get(cx)
}

pub(super) fn target<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, KeyframeEffect>) -> Option<Gc<'s, Node>> {
    e.target.get(cx)
}

/// `effect_target_` задан.
pub(super) fn has_target(cx: &mut Scope<'_, '_>, e: Gc<'_, KeyframeEffect>) -> bool {
    e.state.get(cx).resolved
}

pub(super) fn pseudo(cx: &mut Scope<'_, '_>, e: Gc<'_, KeyframeEffect>) -> Option<(String, Option<Pseudo>)> {
    e.pseudo.with(cx, |p| p.clone())
}

pub(super) fn timing(cx: &mut Scope<'_, '_>, e: Gc<'_, KeyframeEffect>) -> Timing {
    e.timing.with(cx, |t| t.clone())
}

pub(super) fn with_frames<R>(cx: &mut Scope<'_, '_>, e: Gc<'_, KeyframeEffect>, f: impl FnOnce(&Keyframes) -> R) -> R {
    e.frames.with(cx, |k| f(k))
}

pub(super) fn end_time(cx: &mut Scope<'_, '_>, e: Gc<'_, KeyframeEffect>) -> f64 {
    e.timing.with(cx, |t| t.end_time())
}

pub(super) fn calculated(cx: &mut Scope<'_, '_>, e: Gc<'_, KeyframeEffect>) -> Calculated {
    e.state.get(cx).calculated
}

/// `getComputedTiming`, `EnsureCalculated`: расчёт на текущее время анимации; у эффекта без
/// анимации — последний её расчёт.
pub(super) fn ensure_calculated<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, KeyframeEffect>) -> (Calculated, Option<f64>) {
    if let Some(a) = e.owner.get(cx) {
        let now = playback::current_time(cx, a);
        if now != e.state.get(cx).last_time || playback::is_outdated(cx, a) {
            playback::update(cx, a, playback::Reason::OnDemand);
        }
    }
    let s = e.state.get(cx);
    (s.calculated, s.last_time)
}

/// Цель и её псевдоэлемент (`RefreshTarget`): у псевдоэлемента обязан быть стиль.
fn resolve_target<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, KeyframeEffect>) -> bool {
    let Some(el) = e.target.get(cx) else { return false };
    match pseudo(cx, e) {
        None => true,
        Some((_, None)) => false,
        Some((_, Some(p))) => crate::style::computed_pseudo_matched(cx, el, p).is_some(),
    }
}

/// Смена цели или псевдоэлемента: прежняя цель теряет эффект.
pub(super) fn set_target<'s>(
    cx: &mut Scope<'s, '_>,
    e: Gc<'s, KeyframeEffect>,
    target: Option<Gc<'s, Node>>,
    pseudo: Option<(String, Option<Pseudo>)>,
) {
    clear(cx, e, false);
    e.target.set(cx, target);
    e.pseudo.set(cx, pseudo);
    let resolved = resolve_target(cx, e);
    e.state.with(cx, |s| s.resolved = resolved);
    invalidate_and_notify(cx, e);
}

pub(super) fn overrides(cx: &mut Scope<'_, '_>, e: Gc<'_, KeyframeEffect>) -> Overrides {
    e.ignore.get(cx)
}

pub(super) fn set_overrides(cx: &mut Scope<'_, '_>, e: Gc<'_, KeyframeEffect>, o: Overrides) {
    e.ignore.set(cx, o);
}

/// `MaybeApplyPendingUpdate` идущей анимации: кадры (`SetModel`) и тайминг из стиля
/// (`UpdateSpecifiedTiming`), кроме заданного скриптом. Функция времени CSS живёт в кадрах.
pub(super) fn set_css<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, KeyframeEffect>, css: &Timing, frames: Option<Keyframes>) {
    let keep = e.ignore.get(cx);
    if let Some(frames) = frames {
        e.frames.set(cx, frames);
    }
    e.timing.with(cx, |t| {
        if !keep.delay {
            t.delay = css.delay;
        }
        if !keep.end_delay {
            t.end_delay = css.end_delay;
        }
        if !keep.fill {
            t.fill = css.fill;
        }
        if !keep.iteration_start {
            t.iteration_start = css.iteration_start;
        }
        if !keep.iterations {
            t.iterations = css.iterations;
        }
        if !keep.duration {
            t.duration = css.duration;
        }
        if !keep.direction {
            t.direction = css.direction;
        }
    });
    clear(cx, e, false);
    invalidate_and_notify(cx, e);
}

/// Выборка инертного эффекта: в кадре, где стиль обновил анимацию с кадрами скрипта, Blink
/// показывает кадры CSS (`CalculateAnimationActiveInterpolations` берёт `InertEffect`).
pub(super) fn show_inert<'s>(
    cx: &mut Scope<'s, '_>,
    e: Gc<'s, KeyframeEffect>,
    css: &Timing,
    frames: &Keyframes,
    time: Option<f64>,
    rate: f64,
) {
    let c = css.calculate(time, rate, false);
    let (true, Some(progress), true) = (c.in_effect, c.progress, e.state.get(cx).applied) else { return };
    e.sample.set(cx, frames.sample(progress, c.left));
    if let Some(el) = e.target.get(cx) {
        show(cx, el, false);
    }
}

pub(super) fn set_cancelled(cx: &mut Scope<'_, '_>, e: Gc<'_, KeyframeEffect>, time: f64) {
    e.state.with(cx, |s| s.cancelled = time);
}

/// Выборка эффекта меняет сами анимации страницы: `animation-*` видят `var()`, а `display` и
/// `content` решают, есть ли они у элемента, потомков и псевдоэлементов.
pub(super) fn moves_animations(cx: &mut Scope<'_, '_>, e: Gc<'_, KeyframeEffect>) -> bool {
    with_frames(cx, e, |f| {
        f.properties().any(|p| match p {
            AnimatedProp::Custom(_) => true,
            AnimatedProp::Standard(id) => matches!(id.name(), "display" | "content"),
        })
    })
}

/// Есть события фаз (`event_delegate_`).
pub(super) fn has_events(cx: &mut Scope<'_, '_>, e: Gc<'_, KeyframeEffect>) -> bool {
    e.events.with(cx, |d| d.is_some())
}

/// Псевдоэлемент-цель снят: его дальнейшие события до страницы не доходят
/// (`EventPath::EventTargetRespectingTargetRules`).
pub(super) fn drop_event_target(cx: &mut Scope<'_, '_>, e: Gc<'_, KeyframeEffect>) {
    e.event_target.set(cx, None);
}

/// `OnEventCondition`: фаза `now` ещё может быть не записана в эффект (отмена).
fn fire<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, KeyframeEffect>, a: Gc<'s, Animation>, now: &Calculated) {
    let cancelled = e.state.get(cx).cancelled;
    let Some(mut d) = e.events.with(cx, Option::take) else { return };
    let fired = e.timing.with(cx, |t| d.step(t, now, cancelled));
    let (name, pseudo) = (d.name.clone(), d.pseudo.clone());
    e.events.set(cx, Some(d));
    if let (false, Some(target)) = (fired.is_empty(), e.event_target.get(cx)) {
        event::enqueue(cx, a, target, &name, &pseudo, fired);
    }
}

/// `setEffect` CSS-анимации: события прежнего эффекта `old` завершаются по времени анимации, а
/// `new` получает его делегата с прежней фазой.
pub(super) fn move_events<'s>(
    cx: &mut Scope<'s, '_>,
    a: Gc<'s, Animation>,
    old: Gc<'s, KeyframeEffect>,
    new: Option<Gc<'s, KeyframeEffect>>,
    time: Option<f64>,
) {
    let Some(new) = new else {
        let mut now = old.state.get(cx).calculated;
        now.phase = match time {
            None => Phase::None,
            Some(t) if t < 0.0 => Phase::Before,
            Some(_) => Phase::After,
        };
        fire(cx, old, a, &now);
        return;
    };
    let target = old.target.get(cx);
    if target.is_some()
        && let Some(d) = old.events.with(cx, |d| d.clone())
    {
        new.events.set(cx, Some(d));
        new.event_target.set(cx, target);
    }
}

/// `updateTiming`: без изменений анимация не тревожится.
pub(super) fn set_timing<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, KeyframeEffect>, timing: Timing) {
    if e.timing.with(cx, |t| *t == timing) {
        return;
    }
    e.timing.set(cx, timing);
    invalidate_and_notify(cx, e);
}

pub(super) fn set_frames<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, KeyframeEffect>, frames: Keyframes) {
    e.frames.set(cx, frames);
    clear(cx, e, false);
    invalidate_and_notify(cx, e);
}

pub(super) fn set_composite<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, KeyframeEffect>, composite: Composite) {
    e.frames.with(cx, |f| f.set_composite(composite));
    clear(cx, e, false);
    invalidate_and_notify(cx, e);
}

pub(super) fn attach<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, KeyframeEffect>, a: Gc<'s, Animation>) {
    e.owner.set(cx, Some(a));
}

pub(super) fn detach<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, KeyframeEffect>) {
    clear(cx, e, false);
    e.owner.set(cx, None);
}

pub(super) fn invalidate(cx: &mut Scope<'_, '_>, e: Gc<'_, KeyframeEffect>) {
    e.state.with(cx, |s| s.needs_update = true);
}

fn invalidate_and_notify<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, KeyframeEffect>) {
    invalidate(cx, e);
    if let Some(a) = e.owner.get(cx) {
        playback::effect_invalidated(cx, a);
    }
}

/// `UpdateInheritedTime` и `UpdateChildrenAndEffects`. Для `commitStyles` граница активного
/// промежутка входит в него, и эффект снятой анимации тоже применяется
/// (`InterpolationsForCommitStyles`). `outdated` — анимацию сменил скрипт или стиль, а не ход времени.
pub(super) fn update<'s>(
    cx: &mut Scope<'s, '_>,
    e: Gc<'s, KeyframeEffect>,
    time: Option<f64>,
    idle: bool,
    rate: f64,
    reason: playback::Reason,
    outdated: bool,
) {
    let commit = reason == playback::Reason::CommitStyles;
    let s = e.state.get(cx);
    let owner = e.owner.get(cx);
    if !s.needs_update && s.last_time == time && s.last_idle == idle {
        // Анимация могла получить время начала.
        if let Some(a) = owner {
            frame_events(cx, e, a, reason);
        }
        return;
    }
    let calculated = e.timing.with(cx, |t| t.calculate(time, rate, commit));
    // Отмена — до записи расчёта: делегату нужно прежнее время.
    if let Some(a) = owner
        && calculated.phase == Phase::None
        && s.calculated.phase != Phase::None
    {
        fire(cx, e, a, &calculated);
    }
    e.state.with(cx, |s| {
        s.needs_update = false;
        s.last_time = time;
        s.last_idle = idle;
        s.calculated = calculated;
    });
    if let Some(a) = owner {
        frame_events(cx, e, a, reason);
    }
    let applicable = match owner {
        Some(a) => commit || !playback::is_removed(cx, a),
        None => false,
    };
    // Фазу между кадрами спросил скрипт: картинка — фаза последнего кадра, следующую покажет следующий.
    let timed = reason == playback::Reason::OnDemand && !outdated && !s.needs_update && s.last_idle == idle;
    if calculated.in_effect && applicable { apply(cx, e, timed) } else { clear(cx, e, timed) }
}

/// События фазы — только в кадре и только у начатой или остановленной анимации.
fn frame_events<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, KeyframeEffect>, a: Gc<'s, Animation>, reason: playback::Reason) {
    if reason == playback::Reason::Frame && has_events(cx, e) && playback::events_allowed(cx, a) {
        let now = e.state.get(cx).calculated;
        fire(cx, e, a, &now);
    }
}

/// `ApplyEffects`. `timed` — выборку сменил только ход времени ([`show`]).
fn apply<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, KeyframeEffect>, timed: bool) {
    let s = e.state.get(cx);
    let (true, Some(progress), Some(el)) = (s.resolved, s.calculated.progress, e.target.get(cx)) else { return };
    let sample = e.frames.with(cx, |f| f.sample(progress, s.calculated.left));
    if sample.is_empty() && !s.applied {
        return;
    }
    let same = s.applied && e.sample.with(cx, |was| *was == sample);
    e.sample.set(cx, sample);
    if !s.applied {
        let rare = el.ensure_rare(cx);
        let stack = match rare.effects.get(cx) {
            Some(stack) => stack,
            None => {
                let stack = Gc::new(cx, EffectStack { effects: MemberVec::new(), last: Member::empty() });
                rare.effects.set(cx, Some(stack));
                stack
            }
        };
        stack.effects.push(cx, e);
        e.state.with(cx, |s| s.applied = true);
    }
    if same {
        // Blink `KeyframeEffect::ApplyEffects`: та же выборка (`changed` ложно) стиля не меняет.
        restyle(cx, el).silent("выборка прежняя");
    } else {
        show(cx, el, timed);
    }
}

/// `ClearEffects`; `timed` — как у [`apply`].
fn clear<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, KeyframeEffect>, timed: bool) {
    if !e.state.with(cx, |s| std::mem::replace(&mut s.applied, false)) {
        return;
    }
    e.sample.set(cx, Vec::new());
    invalidate(cx, e);
    let Some(el) = e.target.get(cx) else { return };
    let Some(rare) = el.rare(cx) else { return };
    if let Some(stack) = rare.effects.get(cx) {
        let mut i = 0;
        while let Some(x) = stack.effects.get(cx, i) {
            if Gc::ptr_eq(x, e) {
                stack.effects.remove(cx, i);
            } else {
                i += 1;
            }
        }
        if stack.effects.is_empty(cx) {
            rare.effects.set(cx, None);
        }
    }
    show(cx, el, timed);
}

/// `InvalidateEffectTargetStyle`.
fn restyle<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Edit {
    bump_dirty(cx, TreeBump::Other, el, StyleDirt::Animation)
}

/// [`restyle`] после смены выборки или стека эффектов: стиль элемента другой. `timed` — сменил ход времени:
/// Chrome показывает фазу последнего кадра, пока не наступит следующий.
fn show<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, timed: bool) {
    let edit = restyle(cx, el);
    if timed {
        edit.silent("фаза между кадрами");
    } else {
        crate::rendering::animation_changed(cx, el, edit);
    }
}

/// Выборка действующих эффектов элемента `el` для каскада в порядке композиции
/// (`EffectStack::ActiveInterpolations`).
pub(crate) fn sampled<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Sampled {
    let mut out: Sampled = Vec::new();
    let Some(stack) = el.rare(cx).and_then(|r| r.effects.get(cx)) else { return out };
    let last = stack.last.get(cx);
    let mut order = Vec::new();
    let mut i = 0;
    while let Some(e) = stack.effects.get(cx, i) {
        if let Some(a) = e.owner.get(cx)
            && last.is_none_or(|last| playback::compare(cx, a, last).is_le())
        {
            order.push(i);
        }
        i += 1;
    }
    order.sort_by(|&i, &j| {
        let [a, b] = [i, j].map(|i| stack.effects.get(cx, i).and_then(|e| e.owner.get(cx)));
        match (a, b) {
            (Some(a), Some(b)) => playback::compare(cx, a, b),
            _ => i.cmp(&j),
        }
    });
    for i in order {
        let Some(e) = stack.effects.get(cx, i) else { continue };
        let kind = pseudo(cx, e).and_then(|p| p.1);
        let decls = e.sample.with(cx, |s| s.clone());
        match out.iter_mut().find(|(k, _)| *k == kind) {
            Some((_, all)) => all.extend(decls),
            None => out.push((kind, decls)),
        }
    }
    out
}

/// `commitStyles` (`ScopedCommitStylesTiming`, `InterpolationsForCommitStyles`): `f` исполняется,
/// пока эффект рассчитан для `commitStyles` (до смены времени его чтение стиля не пересчитывает),
/// а каскад видит стек не выше анимации-владельца; затем всё возвращается. Документ до этого разложен по
/// полному стеку (`Animation::commitStyles`, animation.cc:3914 `UpdateStyleAndLayout`); `None` — у
/// элемента нет бокса.
pub(super) fn committed<'s, 'i, R>(
    cx: &mut Scope<'s, 'i>,
    a: Gc<'s, Animation>,
    e: Gc<'s, KeyframeEffect>,
    el: Gc<'s, Node>,
    f: impl FnOnce(&mut Scope<'s, 'i>) -> R,
) -> Option<R> {
    let shown = sampled(cx, el);
    invalidate(cx, e);
    playback::update(cx, a, playback::Reason::CommitStyles);
    let whole = sampled(cx, el);
    let rendered = crate::style::element_layout(cx, el, |l, _, _, i| l.border_box(i).is_some()) == Some(true);
    let mut same = shown == whole;
    let r = rendered.then(|| {
        let Some(stack) = el.rare(cx).and_then(|r| r.effects.get(cx)) else { return f(cx) };
        stack.last.set(cx, Some(a));
        restyle(cx, el).silent("урезанный стек — только на время чтения");
        same &= sampled(cx, el) == whole;
        let r = f(cx);
        stack.last.set(cx, None);
        restyle(cx, el).silent("стек прежний, раскладка по урезанному ниже заменена");
        r
    });
    invalidate(cx, e);
    playback::update(cx, a, playback::Reason::OnDemand);
    if !same {
        // Чтение могло разложить документ по урезанному стеку или по фазе `commitStyles`, а кадра
        // может не быть: раскладка снова нынешняя.
        crate::style::element_layout(cx, el, |_, _, _, _| ());
    }
    r
}

/// Эффект выбирает значение псевдоэлемента или элемента `el` (`EffectTarget`).
pub(super) fn effect_target<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, KeyframeEffect>) -> Option<Gc<'s, Node>> {
    if e.state.get(cx).resolved { e.target.get(cx) } else { None }
}

/// Эффект текущий или действующий (`IsCurrent`, `IsInEffect`).
pub(super) fn relevant(cx: &mut Scope<'_, '_>, e: Gc<'_, KeyframeEffect>) -> bool {
    let c = e.state.get(cx).calculated;
    c.in_effect || c.current
}

/// Все анимируемые свойства исполняет композитор: кадры главного потока между фазами не нужны
/// (`HasActiveAnimationsOnCompositor`).
pub(super) fn composited(cx: &mut Scope<'_, '_>, e: Gc<'_, KeyframeEffect>) -> bool {
    e.frames.with(cx, |f| {
        f.properties().all(|p| {
            matches!(
                p,
                AnimatedProp::Standard(
                    PropertyId::Opacity
                        | PropertyId::Transform
                        | PropertyId::Translate
                        | PropertyId::Rotate
                        | PropertyId::Scale
                        | PropertyId::Filter
                        | PropertyId::BackdropFilter
                )
            )
        })
    })
}

/// `CalculateTimeToEffectChange`: секунды местного времени; бесконечность — смены не будет.
pub(super) fn time_to_change(cx: &mut Scope<'_, '_>, e: Gc<'_, KeyframeEffect>, forwards: bool) -> f64 {
    let s = e.state.get(cx);
    let Some(local) = s.last_time else { return f64::INFINITY };
    let (start, active_end, end, iteration, offset) = e.timing.with(cx, |t| {
        let active_end = t.delay + t.active_duration();
        let iteration = t.iteration_duration();
        (t.delay, active_end, active_end + t.end_delay, iteration, t.iteration_start * iteration)
    });
    // Событию `animationiteration` нужен кадр на каждой границе (`RequiresIterationEvents`).
    let target = e.event_target.get(cx).filter(|_| s.calculated.phase == Phase::Active);
    let iterating = iteration > 0.0
        && iteration.is_finite()
        && target.is_some_and(|el| event::listened(cx, el, "animationiteration"));
    let next = if iterating {
        let left = iteration - (local - start + offset).rem_euclid(iteration);
        if active_end - local < left { f64::INFINITY } else { left }
    } else {
        f64::INFINITY
    };
    let after = active_end.min(end);
    match (s.calculated.phase, forwards) {
        (Phase::None, _) => f64::INFINITY,
        (Phase::Before, true) => (start - local).max(0.0),
        (Phase::Before, false) => {
            if start > local { local.max(0.0) } else { f64::INFINITY }
        }
        (Phase::Active, true) => (after - local).min(next),
        (Phase::Active, false) if next.is_finite() => (local - start).min(iteration - next).max(0.0),
        (Phase::Active, false) => (local - start).max(0.0),
        (Phase::After, true) => {
            if end > local { end - local } else { f64::INFINITY }
        }
        (Phase::After, false) => (local - after).max(0.0),
    }
}
