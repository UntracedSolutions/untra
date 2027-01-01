// Copyright 2013-2024 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из эталонной версии Chromium (`versions.toml`):
//   third_party/blink/renderer/core/animation/animation.cc

//! Машина состояний `Animation` (Web Animations §4.4, §5.1): время начала и удержания,
//! ожидающие `play`/`pause`, завершение, отмена, замена, промисы и события. Время — секунды.
//!
//! Анимацию сильно держат только те, кто держит её у Blink: список ожидающих и таймлайн, пока
//! ей нужны обновления, стек действующих эффектов цели, событие в очереди кадра и она сама
//! (`HasPendingActivity`, [`refresh`]). Завершённая без заполнения и ссылок — собирается.

use super::css::CssState;
use super::effect::{self, KeyframeEffect};
use super::timeline::{self, DocumentTimeline};
use super::timing::{Phase, reached};
use crate::events::{self, Event, Listeners};
use crate::microtask::Waiting;
use crate::node::{Node, dom_err};
use std::cmp::Ordering;
use untra_js::{
    Fallible, Gc, GcCell, JsPromise, JsValue, Member, MemberVec, Scope, Trace, TracedPromise, WeakMember, Wrappable,
    WrapperSlot,
};

/// `V8AnimationPlayState`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum PlayState {
    Idle,
    Running,
    Paused,
    Finished,
}

/// `V8ReplaceState`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Replace {
    Active,
    Removed,
    Persisted,
}

/// Состояние промиса (`AnimationPromise::GetState`); `None` — не создан или сброшен.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Settled {
    None,
    Pending,
    Resolved,
}

/// `TimingUpdateReason`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Reason {
    OnDemand,
    Frame,
    CommitStyles,
}

/// `AutoRewind`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Rewind {
    Enabled,
    Disabled,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct State {
    rate: f64,
    pending_rate: Option<f64>,
    start: Option<f64>,
    hold: Option<f64>,
    previous: Option<f64>,
    pending_play: bool,
    pending_pause: bool,
    pending_finish: bool,
    committed_finish: bool,
    outdated: bool,
    inactive: bool,
    replace: Replace,
    ready: Settled,
    finished: Settled,
}

/// Blink `Animation`.
#[derive(Trace)]
pub struct Animation {
    wrapper: WrapperSlot,
    pub(crate) listeners: Listeners,
    doc: Member<Node>,
    timeline: Member<DocumentTimeline>,
    effect: Member<KeyframeEffect>,
    #[no_trace]
    seq: u64,
    #[no_trace]
    id: GcCell<String>,
    #[no_trace]
    state: GcCell<State>,
    /// Микрозадача [`schedule_finish`] (Blink `has_queued_microtask_`).
    #[no_trace]
    finish_queued: Waiting,
    ready: TracedPromise,
    finished: TracedPromise,
    keep: Member<Keep>,
    /// `CSSAnimation`: имя и связь со стилем; `None` — анимация скрипта.
    #[no_trace]
    css: Option<GcCell<CssState>>,
    /// `owning_element_`: пока задан, порядок и события — по правилам CSS.
    owning: Member<Node>,
}

/// Хранитель анимации в списке документа: `weak` — всегда, `strong` — пока
/// `HasPendingActivity`.
#[derive(Trace)]
pub(super) struct Keep {
    pub(super) weak: WeakMember<Animation>,
    strong: Member<Animation>,
}

impl Wrappable for Animation {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        if self.css.is_some() { "CSSAnimation" } else { "Animation" }
    }
}

#[derive(Clone, Copy)]
enum Which {
    Ready,
    Finished,
}

impl Animation {
    /// `Animation::Animation`: `timeline` — `None` для `null`.
    pub(super) fn create<'s>(
        cx: &mut Scope<'s, '_>,
        doc: Gc<'s, Node>,
        timeline: Option<Gc<'s, DocumentTimeline>>,
        effect: Option<Gc<'s, KeyframeEffect>>,
    ) -> Gc<'s, Animation> {
        Self::with_css(cx, doc, timeline, effect, None)
    }

    /// `CSSAnimation::CSSAnimation`, если `css` задан: состояние и хозяин.
    pub(super) fn with_css<'s>(
        cx: &mut Scope<'s, '_>,
        doc: Gc<'s, Node>,
        timeline: Option<Gc<'s, DocumentTimeline>>,
        effect: Option<Gc<'s, KeyframeEffect>>,
        css: Option<(CssState, Gc<'s, Node>)>,
    ) -> Gc<'s, Animation> {
        let owning = css.as_ref().map(|(_, el)| *el);
        let a = Gc::new(
            cx,
            Animation {
                wrapper: WrapperSlot::new(),
                listeners: MemberVec::new(),
                doc: Member::empty(),
                timeline: Member::empty(),
                effect: Member::empty(),
                seq: timeline::next_sequence(),
                id: GcCell::new(String::new()),
                finish_queued: Waiting::default(),
                state: GcCell::new(State {
                    rate: 1.0,
                    pending_rate: None,
                    start: None,
                    hold: None,
                    previous: None,
                    pending_play: false,
                    pending_pause: false,
                    pending_finish: false,
                    committed_finish: false,
                    outdated: false,
                    inactive: true,
                    replace: Replace::Active,
                    ready: Settled::None,
                    finished: Settled::None,
                }),
                ready: TracedPromise::empty(),
                finished: TracedPromise::empty(),
                keep: Member::empty(),
                css: css.map(|(state, _)| GcCell::new(state)),
                owning: Member::empty(),
            },
        );
        a.owning.set(cx, owning);
        a.doc.set(cx, Some(doc));
        a.timeline.set(cx, timeline);
        let keep = Gc::new(cx, Keep { weak: WeakMember::empty(), strong: Member::empty() });
        keep.weak.set(cx, Some(a));
        a.keep.set(cx, Some(keep));
        timeline::register(cx, doc, keep);
        if let Some(e) = effect {
            if let Some(old) = effect::owner(cx, e) {
                set_effect(cx, old, None);
            }
            a.effect.set(cx, Some(e));
            effect::attach(cx, e, a);
        }
        a
    }

    pub(super) fn seq(&self) -> u64 {
        self.seq
    }

    pub(super) fn id_cell(&self) -> &GcCell<String> {
        &self.id
    }
}

/// Состояние CSS-анимации; `None` — анимация скрипта.
pub(super) fn with_css_state<R>(
    cx: &mut Scope<'_, '_>,
    a: Gc<'_, Animation>,
    f: impl FnOnce(&mut CssState) -> R,
) -> Option<R> {
    a.css.as_ref().map(|c| c.with(cx, f))
}

pub(super) fn owning<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) -> Option<Gc<'s, Node>> {
    a.owning.get(cx)
}

/// `ClearOwningElement`: только отмена обновлением стиля (`MaybeApplyPendingUpdate`).
pub(super) fn disown(cx: &mut Scope<'_, '_>, a: Gc<'_, Animation>) {
    a.owning.set(cx, None);
}

/// `IsEventDispatchAllowed`.
pub(super) fn events_allowed<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) -> bool {
    if a.css.is_some() && a.owning.get(cx).is_none() {
        return false;
    }
    st(cx, a).start.is_some() || play_state(cx, a) == PlayState::Paused
}

/// `HasLowerCompositeOrdering`: сначала CSS-анимации с хозяином — по дереву, псевдоэлементу и
/// месту в `animation-name`, — затем остальные по времени создания.
pub(super) fn compare<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>, b: Gc<'s, Animation>) -> Ordering {
    let by_seq = a.seq.cmp(&b.seq);
    match (a.owning.get(cx), b.owning.get(cx)) {
        (None, None) => by_seq,
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (Some(x), Some(y)) => {
            let tree = if Gc::ptr_eq(x, y) { Ordering::Equal } else { tree_order(cx, x, y) };
            if tree.is_ne() {
                return tree;
            }
            let [p, q] = [a, b].map(|a| {
                with_css_state(cx, a, |c| (pseudo_priority(&c.pseudo), c.pseudo.clone(), c.index)).unwrap_or_default()
            });
            p.cmp(&q).then(by_seq)
        }
    }
}

/// `ConvertStringtoPriority`.
fn pseudo_priority(pseudo: &str) -> u8 {
    match pseudo {
        "" => 0,
        "::marker" => 1,
        "::before" => 2,
        "::after" => 4,
        _ => 3,
    }
}

/// `compareDocumentPosition(kTreatShadowTreesAsComposed)`: хозяин — раньше узлов своей тени.
pub(super) fn tree_order<'s>(cx: &mut Scope<'s, '_>, x: Gc<'s, Node>, y: Gc<'s, Node>) -> Ordering {
    let host = |cx: &mut Scope<'s, '_>, n: Gc<'s, Node>| {
        let root = crate::node::root_of(cx, n);
        crate::shadow::host_of(cx, root)
    };
    let depth = |cx: &mut Scope<'s, '_>, mut n: Gc<'s, Node>| {
        let mut d = 0usize;
        while let Some(host) = host(cx, n) {
            n = host;
            d += 1;
        }
        d
    };
    let (dx, dy) = (depth(cx, x), depth(cx, y));
    let (mut a, mut b) = (x, y);
    let lift = |cx: &mut Scope<'s, '_>, n: Gc<'s, Node>| host(cx, n).unwrap_or(n);
    for _ in dy..dx {
        a = lift(cx, a);
    }
    for _ in dx..dy {
        b = lift(cx, b);
    }
    for _ in 0..dx.min(dy) {
        if Gc::ptr_eq(crate::node::root_of(cx, a), crate::node::root_of(cx, b)) {
            break;
        }
        a = lift(cx, a);
        b = lift(cx, b);
    }
    if Gc::ptr_eq(a, b) {
        return dx.cmp(&dy);
    }
    // `DOCUMENT_POSITION_FOLLOWING`: `b` стоит после `a`.
    if crate::tree::compare_position(cx, a, b) & 4 != 0 { Ordering::Less } else { Ordering::Greater }
}

fn st(cx: &mut Scope<'_, '_>, a: Gc<'_, Animation>) -> State {
    a.state.get(cx)
}

fn edit<R>(cx: &mut Scope<'_, '_>, a: Gc<'_, Animation>, f: impl FnOnce(&mut State) -> R) -> R {
    a.state.with(cx, f)
}

pub(super) fn document<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) -> Option<Gc<'s, Node>> {
    a.doc.get(cx)
}

pub(super) fn timeline_of<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) -> Option<Gc<'s, DocumentTimeline>> {
    a.timeline.get(cx)
}

pub(super) fn effect_of<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) -> Option<Gc<'s, KeyframeEffect>> {
    a.effect.get(cx)
}

pub(super) fn is_outdated(cx: &mut Scope<'_, '_>, a: Gc<'_, Animation>) -> bool {
    st(cx, a).outdated
}

pub(super) fn is_removed(cx: &mut Scope<'_, '_>, a: Gc<'_, Animation>) -> bool {
    st(cx, a).replace == Replace::Removed
}

pub(super) fn replace_state(cx: &mut Scope<'_, '_>, a: Gc<'_, Animation>) -> Replace {
    st(cx, a).replace
}

pub(super) fn pending(cx: &mut Scope<'_, '_>, a: Gc<'_, Animation>) -> bool {
    let s = st(cx, a);
    s.pending_play || s.pending_pause
}

pub(super) fn playback_rate(cx: &mut Scope<'_, '_>, a: Gc<'_, Animation>) -> f64 {
    st(cx, a).rate
}

pub(super) fn start_time(cx: &mut Scope<'_, '_>, a: Gc<'_, Animation>) -> Option<f64> {
    st(cx, a).start
}

/// Время активного таймлайна анимации.
fn timeline_time<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) -> Option<f64> {
    let t = a.timeline.get(cx)?;
    timeline::current_time(cx, t)
}

/// `EffectivePlaybackRate`.
fn effective_rate(cx: &mut Scope<'_, '_>, a: Gc<'_, Animation>) -> f64 {
    let s = st(cx, a);
    s.pending_rate.unwrap_or(s.rate)
}

/// `EffectEnd`.
fn effect_end<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) -> f64 {
    match a.effect.get(cx) {
        Some(e) => effect::end_time(cx, e),
        None => 0.0,
    }
}

/// `CalculateCurrentTime`.
fn calculate_current<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) -> Option<f64> {
    let s = st(cx, a);
    let start = s.start?;
    Some((timeline_time(cx, a)? - start) * s.rate)
}

/// `CalculateStartTime`.
fn calculate_start<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>, current: f64) -> Option<f64> {
    let rate = st(cx, a).rate;
    timeline_time(cx, a).map(|t| t - current / rate)
}

/// `CurrentTimeInternal`.
pub(super) fn current_time<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) -> Option<f64> {
    match st(cx, a).hold {
        Some(h) => Some(h),
        None => calculate_current(cx, a),
    }
}

/// `CalculateAnimationPlayState`.
pub(super) fn play_state<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) -> PlayState {
    let s = st(cx, a);
    let current = current_time(cx, a);
    if current.is_none() && s.start.is_none() && !s.pending_play && !s.pending_pause {
        return PlayState::Idle;
    }
    if s.pending_pause || (s.start.is_none() && !s.pending_play) {
        return PlayState::Paused;
    }
    let rate = s.pending_rate.unwrap_or(s.rate);
    let limited = match current {
        Some(t) => (rate < 0.0 && t <= 0.0) || (rate > 0.0 && reached(t, effect_end(cx, a))),
        None => false,
    };
    if limited { PlayState::Finished } else { PlayState::Running }
}

/// `SetOutdated`. Без таймлайна и с целью в чужом документе обновления ждать не от кого:
/// анимация обновляется сразу (`SyncCrossDocumentAnimationTiming`).
pub(super) fn set_outdated<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) {
    if edit(cx, a, |s| std::mem::replace(&mut s.outdated, true)) {
        return;
    }
    let t = a.timeline.get(cx);
    if let Some(t) = t {
        timeline::set_outdated(cx, t, a);
    }
    if t.is_none_or(|t| targets_other_document(cx, a, t)) {
        update(cx, a, Reason::OnDemand);
    }
}

/// Цель эффекта — не в документе таймлайна `t`.
fn targets_other_document<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>, t: Gc<'s, DocumentTimeline>) -> bool {
    let Some(el) = a.effect.get(cx).and_then(|e| effect::effect_target(cx, e)) else { return false };
    match (crate::node::doc_of(cx, el), timeline::document(cx, t)) {
        (Some(target), Some(own)) => !Gc::ptr_eq(target, own),
        _ => false,
    }
}

/// Время, по которому считается эффект: у бездействующей анимации его нет.
pub(super) fn inherited_time<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) -> Option<f64> {
    if play_state(cx, a) == PlayState::Idle { None } else { current_time(cx, a) }
}

/// `Update`: `false` — таймлайну больше не нужно обновлять анимацию.
pub(super) fn update<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>, reason: Reason) -> bool {
    let outdated = edit(cx, a, |s| std::mem::replace(&mut s.outdated, false));
    let idle = play_state(cx, a) == PlayState::Idle;
    if !idle && reason == Reason::Frame {
        update_finished(cx, a, false, false);
    }
    if let Some(e) = a.effect.get(cx) {
        let inherited = inherited_time(cx, a);
        let rate = st(cx, a).rate;
        effect::update(cx, e, inherited, idle, rate, reason, outdated);
    }
    if reason == Reason::Frame && (idle || play_state(cx, a) == PlayState::Finished) {
        edit(cx, a, |s| s.inactive = true);
    }
    refresh(cx, a);
    !st(cx, a).inactive || time_to_effect_change(cx, a).is_some()
}

/// `TimeToEffectChange`: секунды таймлайна до смены эффекта, `0` — нужен каждый кадр,
/// бесконечность — сам эффект кадров не требует.
///
/// У Blink эффект на композиторе кадров главного потока не заказывает; эффект без конца здесь
/// — тоже: его выбирает чтение стиля по часам таймлайна (долг в `SPEC.md`).
pub(super) fn time_to_effect_change<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) -> Option<f64> {
    let s = st(cx, a);
    if s.start.is_none() || s.hold.is_some() || s.rate == 0.0 {
        return None;
    }
    let Some(e) = a.effect.get(cx) else {
        return current_time(cx, a).map(|t| -t / s.rate);
    };
    let left = effect::time_to_change(cx, e, s.rate > 0.0) / s.rate.abs();
    if effect::calculated(cx, e).phase == Phase::Active && left.is_finite() && !effect::composited(cx, e) {
        return Some(0.0);
    }
    Some(left)
}

/// `ApplyPendingPlaybackRate`.
fn apply_pending_rate(cx: &mut Scope<'_, '_>, a: Gc<'_, Animation>) {
    edit(cx, a, |s| {
        if let Some(r) = s.pending_rate.take() {
            s.rate = r;
        }
    });
}

/// `SetCurrentTimeInternal`.
fn seek<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>, time: f64) {
    let before = st(cx, a);
    let active = timeline_time(cx, a).is_some();
    if before.hold.is_some() || before.start.is_none() || !active || before.rate == 0.0 {
        edit(cx, a, |s| s.hold = Some(time));
    } else {
        let start = calculate_start(cx, a, time);
        edit(cx, a, |s| s.start = start);
    }
    edit(cx, a, |s| {
        if !active {
            s.start = None;
        }
        s.previous = None;
    });
    let after = st(cx, a);
    if before.start != after.start || before.hold != after.hold {
        set_outdated(cx, a);
    }
}

/// `setCurrentTime`.
pub(super) fn set_current_time<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>, time: Option<f64>) -> Fallible<()> {
    let Some(time) = time else {
        if current_time(cx, a).is_some() {
            return Err(untra_js::Error::Type("currentTime may not be changed from resolved to unresolved".into()));
        }
        return Ok(());
    };
    seek(cx, a, time);
    if st(cx, a).pending_pause {
        edit(cx, a, |s| s.hold = Some(time));
        apply_pending_rate(cx, a);
        edit(cx, a, |s| {
            s.start = None;
            s.pending_pause = false;
        });
        resolve(cx, a, Which::Ready);
    }
    update_finished(cx, a, true, false);
    refresh(cx, a);
    Ok(())
}

/// `setStartTime`.
pub(super) fn set_start_time<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>, time: Option<f64>) {
    let had_start = st(cx, a).start.is_some();
    let now = timeline_time(cx, a);
    if now.is_none() && time.is_some() {
        edit(cx, a, |s| s.hold = None);
    }
    let previous = current_time(cx, a);
    apply_pending_rate(cx, a);
    let start = match (time, now) {
        (Some(t), Some(n)) if super::timing::near(t, n) => Some(n),
        _ => time,
    };
    edit(cx, a, |s| {
        s.start = start;
        if start.is_none() {
            s.hold = previous;
        } else if s.rate != 0.0 {
            s.hold = None;
        }
    });
    if pending(cx, a) {
        edit(cx, a, |s| {
            s.pending_pause = false;
            s.pending_play = false;
        });
        resolve(cx, a, Which::Ready);
    }
    update_finished(cx, a, true, false);
    if previous != current_time(cx, a) || (!had_start && start.is_some()) {
        set_outdated(cx, a);
    }
    refresh(cx, a);
}

/// `NotifyReady`: ожидающая анимация начата или остановлена во время `ready` таймлайна.
pub(super) fn notify_ready<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>, ready: f64) {
    let s = st(cx, a);
    if s.pending_play {
        commit_play(cx, a, ready);
    } else if s.pending_pause {
        commit_pause(cx, a, ready);
    }
    refresh(cx, a);
}

/// `CommitPendingPlay`.
fn commit_play<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>, ready: f64) {
    edit(cx, a, |s| s.pending_play = false);
    let s = st(cx, a);
    if let Some(hold) = s.hold {
        apply_pending_rate(cx, a);
        edit(cx, a, |s| {
            if s.rate == 0.0 {
                s.start = Some(ready);
            } else {
                s.start = Some(ready - hold / s.rate);
                s.hold = None;
            }
        });
    } else if let (Some(start), Some(_)) = (s.start, s.pending_rate) {
        let current = (ready - start) * s.rate;
        apply_pending_rate(cx, a);
        edit(cx, a, |s| {
            if s.rate == 0.0 {
                s.hold = Some(current);
                s.start = Some(ready);
            } else {
                s.start = Some(ready - current / s.rate);
            }
        });
    }
    resolve(cx, a, Which::Ready);
    update_finished(cx, a, false, false);
}

/// `CommitPendingPause`.
fn commit_pause<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>, ready: f64) {
    edit(cx, a, |s| {
        s.pending_pause = false;
        if let (Some(start), None) = (s.start, s.hold) {
            s.hold = Some((ready - start) * s.rate);
        }
    });
    apply_pending_rate(cx, a);
    edit(cx, a, |s| s.start = None);
    resolve(cx, a, Which::Ready);
    update_finished(cx, a, false, false);
}

fn infinite_reverse() -> untra_js::Error {
    dom_err("InvalidStateError", "Cannot play reversed Animation with infinite target effect end.")
}

/// `PlayInternal`.
pub(super) fn play<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>, rewind: Rewind) -> Fallible<()> {
    let aborted_pause = st(cx, a).pending_pause;
    let seekable = rewind == Rewind::Enabled;
    let rate = effective_rate(cx, a);
    let current = current_time(cx, a);
    let end = effect_end(cx, a);
    if rate > 0.0 && seekable && current.is_none_or(|t| t < 0.0 || t >= end) {
        edit(cx, a, |s| s.hold = Some(0.0));
    } else if rate < 0.0 && seekable && current.is_none_or(|t| t <= 0.0 || t > end) {
        if end.is_infinite() {
            return Err(infinite_reverse());
        }
        edit(cx, a, |s| s.hold = Some(end));
    } else if rate == 0.0 && current.is_none() {
        edit(cx, a, |s| s.hold = Some(0.0));
    }
    let had_pending = edit(cx, a, |s| {
        if s.hold.is_some() {
            s.start = None;
        }
        let had = s.pending_play || s.pending_pause;
        s.pending_play = false;
        s.pending_pause = false;
        had
    });
    let s = st(cx, a);
    if s.hold.is_none() && !aborted_pause && s.pending_rate.is_none() {
        return Ok(());
    }
    if !had_pending {
        reset(cx, a, Which::Ready);
    }
    edit(cx, a, |s| {
        s.pending_play = true;
        s.inactive = false;
        s.committed_finish = false;
    });
    set_outdated(cx, a);
    timeline::add_pending(cx, a);
    update_finished(cx, a, false, false);
    refresh(cx, a);
    Ok(())
}

/// `PauseInternal`.
pub(super) fn pause<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) -> Fallible<()> {
    if st(cx, a).pending_pause || play_state(cx, a) == PlayState::Paused {
        return Ok(());
    }
    if current_time(cx, a).is_none() {
        let time = if st(cx, a).rate >= 0.0 {
            0.0
        } else {
            let end = effect_end(cx, a);
            if end.is_infinite() {
                return Err(infinite_reverse());
            }
            end
        };
        edit(cx, a, |s| s.hold = Some(time));
    }
    if !edit(cx, a, |s| std::mem::replace(&mut s.pending_play, false)) {
        reset(cx, a, Which::Ready);
    }
    edit(cx, a, |s| s.pending_pause = true);
    set_outdated(cx, a);
    timeline::add_pending(cx, a);
    update_finished(cx, a, false, false);
    refresh(cx, a);
    Ok(())
}

/// `ReverseInternal`.
pub(super) fn reverse<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) -> Fallible<()> {
    if timeline_time(cx, a).is_none() {
        return Err(dom_err("InvalidStateError", "Cannot reverse an animation with no active timeline"));
    }
    let original = st(cx, a).pending_rate;
    let rate = -effective_rate(cx, a);
    edit(cx, a, |s| s.pending_rate = Some(if rate == 0.0 { 0.0 } else { rate }));
    let r = play(cx, a, Rewind::Enabled);
    if r.is_err() {
        edit(cx, a, |s| s.pending_rate = original);
    }
    r
}

/// `finish`.
pub(super) fn finish<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) -> Fallible<()> {
    let rate = effective_rate(cx, a);
    if rate == 0.0 || rate.is_nan() {
        return Err(dom_err("InvalidStateError", "Cannot finish Animation with a playbackRate of 0."));
    }
    let end = effect_end(cx, a);
    if rate > 0.0 && end.is_infinite() {
        return Err(dom_err("InvalidStateError", "Cannot finish Animation with an infinite target effect end."));
    }
    apply_pending_rate(cx, a);
    let time = if st(cx, a).rate < 0.0 { 0.0 } else { end };
    seek(cx, a, time);
    if st(cx, a).start.is_none() && timeline_time(cx, a).is_some() {
        let start = calculate_start(cx, a, time);
        edit(cx, a, |s| s.start = start);
    }
    let s = st(cx, a);
    if s.start.is_some() && (s.pending_pause || s.pending_play) {
        edit(cx, a, |s| {
            if s.pending_pause {
                s.hold = None;
            }
            s.pending_pause = false;
            s.pending_play = false;
        });
        resolve(cx, a, Which::Ready);
    }
    set_outdated(cx, a);
    update_finished(cx, a, true, true);
    refresh(cx, a);
    Ok(())
}

/// `cancel`.
pub(super) fn cancel<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) {
    if play_state(cx, a) == PlayState::Idle {
        edit(cx, a, |s| {
            s.pending_rate = None;
            s.pending_pause = false;
            s.pending_play = false;
        });
    } else {
        if pending(cx, a) {
            edit(cx, a, |s| {
                s.pending_play = false;
                s.pending_pause = false;
            });
            apply_pending_rate(cx, a);
            reject_and_reset(cx, a, Which::Ready);
        }
        if st(cx, a).finished == Settled::Pending {
            reject_and_reset(cx, a, Which::Finished);
        } else {
            reset(cx, a, Which::Finished);
        }
        queue_event(cx, a, "cancel", None);
        if let Some(e) = a.effect.get(cx) {
            let now = current_time(cx, a).unwrap_or(0.0);
            effect::set_cancelled(cx, e, now);
        }
    }
    edit(cx, a, |s| {
        s.hold = None;
        s.start = None;
    });
    set_outdated(cx, a);
    update(cx, a, Reason::OnDemand);
}

/// `UpdateFinishedState`: `seek` — `kDiscontinuous`, `sync` — `kSync`.
fn update_finished<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>, seek: bool, sync: bool) {
    let unconstrained = if seek { current_time(cx, a) } else { calculate_current(cx, a) };
    let s = st(cx, a);
    if let (Some(now), Some(_), false) = (unconstrained, s.start, s.pending_play || s.pending_pause) {
        let rate = s.pending_rate.unwrap_or(s.rate);
        let end = effect_end(cx, a);
        if rate > 0.0 && reached(now, end) {
            let hold = if seek { now } else { s.previous.filter(|p| *p > end).unwrap_or(end) };
            edit(cx, a, |s| s.hold = Some(hold));
        } else if rate < 0.0 && now <= 0.0 {
            // `std::optional`: пустое прежнее время меньше нуля и остаётся пустым.
            let hold = match (seek, s.previous) {
                (true, _) => Some(now),
                (false, Some(p)) if p > 0.0 => Some(0.0),
                (false, p) => p,
            };
            let hold = hold.map(|h| if super::timing::near(h, 0.0) { 0.0 } else { h });
            edit(cx, a, |s| s.hold = hold);
        } else if rate != 0.0 {
            if let (true, Some(h)) = (seek, s.hold) {
                let start = calculate_start(cx, a, h);
                edit(cx, a, |s| s.start = start);
            }
            edit(cx, a, |s| s.hold = None);
        }
    }
    let previous = current_time(cx, a);
    edit(cx, a, |s| s.previous = previous);
    if play_state(cx, a) == PlayState::Finished {
        if !st(cx, a).committed_finish {
            if sync { commit_finish(cx, a) } else { schedule_finish(cx, a) }
        }
        return;
    }
    edit(cx, a, |s| {
        s.inactive = false;
        s.pending_finish = false;
        s.committed_finish = false;
    });
    if st(cx, a).finished == Settled::Resolved {
        reset(cx, a, Which::Finished);
    }
}

/// `ScheduleAsyncFinish`.
fn schedule_finish<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) {
    if super::window(cx, a).is_none() {
        return;
    }
    edit(cx, a, |s| s.pending_finish = true);
    if a.finish_queued.is_set() {
        return;
    }
    let ticket = a.finish_queued.start();
    refresh(cx, a);
    super::microtask(cx, a, move |cx, a| {
        let _ticket = ticket;
        if st(cx, a).pending_finish {
            if pending(cx, a) && a.timeline.get(cx).is_some() {
                let now = timeline_time(cx, a).unwrap_or(0.0);
                notify_ready(cx, a, now);
            }
            commit_finish(cx, a);
        }
        a.finish_queued.clear();
        refresh(cx, a);
    });
}

/// `CommitFinishNotification`.
fn commit_finish<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) {
    if st(cx, a).committed_finish {
        return;
    }
    edit(cx, a, |s| s.pending_finish = false);
    if play_state(cx, a) != PlayState::Finished {
        return;
    }
    resolve(cx, a, Which::Finished);
    let now = current_time(cx, a);
    queue_event(cx, a, "finish", now);
    edit(cx, a, |s| s.committed_finish = true);
}

/// Событие анимации в очередь кадра — только при слушателях в момент постановки
/// (`QueueFinishedEvent`, `cancel`, `RemoveReplacedAnimation`).
fn queue_event<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>, type_: &str, current: Option<f64>) {
    let Some(w) = super::window(cx, a) else { return };
    if !events::has_listener(cx, &a.listeners, type_) {
        return;
    }
    let time = timeline_time(cx, a);
    let e = Event::for_animation(cx, a, type_, super::millis(current), super::millis(time));
    crate::rendering::enqueue_animation_event(cx, w, e);
}

/// `updatePlaybackRate`.
pub(super) fn update_playback_rate<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>, rate: f64) -> Fallible<()> {
    let state = play_state(cx, a);
    edit(cx, a, |s| s.pending_rate = Some(rate));
    if pending(cx, a) {
        return Ok(());
    }
    match state {
        PlayState::Idle | PlayState::Paused => apply_pending_rate(cx, a),
        PlayState::Finished => {
            let current = calculate_current(cx, a);
            let now = timeline_time(cx, a);
            if rate == 0.0 {
                edit(cx, a, |s| s.start = now);
            } else if let Some(n) = now {
                edit(cx, a, |s| s.start = current.map(|c| (n - c) / rate));
            }
            apply_pending_rate(cx, a);
            update_finished(cx, a, false, false);
            set_outdated(cx, a);
        }
        PlayState::Running => return play(cx, a, Rewind::Disabled),
    }
    refresh(cx, a);
    Ok(())
}

/// `setPlaybackRate`.
pub(super) fn set_playback_rate<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>, rate: f64) -> Fallible<()> {
    edit(cx, a, |s| s.pending_rate = None);
    // Через миллисекунды, как `currentTime()` и `setCurrentTime` Blink.
    let previous = current_time(cx, a).map(|t| t * 1000.0 / 1000.0);
    edit(cx, a, |s| s.rate = rate);
    if previous.is_some() && a.timeline.get(cx).is_some() {
        set_current_time(cx, a, previous)?;
    }
    set_outdated(cx, a);
    Ok(())
}

/// `setEffect`.
pub(super) fn set_effect<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>, new: Option<Gc<'s, KeyframeEffect>>) {
    let old = a.effect.get(cx);
    match (old, new) {
        (None, None) => return,
        (Some(o), Some(n)) if Gc::ptr_eq(o, n) => return,
        _ => {}
    }
    if let Some(owner) = new.and_then(|n| effect::owner(cx, n)) {
        set_effect(cx, owner, None);
    }
    if let Some(o) = old {
        effect::detach(cx, o);
    }
    a.effect.set(cx, new);
    if let Some(n) = new {
        effect::attach(cx, n, a);
    }
    effect_invalidated(cx, a);
    if a.css.is_none() {
        return;
    }
    // `CSSAnimation::setEffect`: эффект скрипта стилю больше не подчиняется.
    if let Some(n) = new {
        effect::set_overrides(cx, n, effect::Overrides::ALL);
    }
    if let Some(o) = old {
        let now = current_time(cx, a);
        effect::move_events(cx, a, o, new, now);
        update(cx, a, Reason::OnDemand);
    }
}

/// `EffectInvalidated`.
pub(super) fn effect_invalidated<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) {
    set_outdated(cx, a);
    update_finished(cx, a, false, false);
    refresh(cx, a);
}

/// `setTimeline` для монотонных таймлайнов.
pub(super) fn set_timeline<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>, new: Option<Gc<'s, DocumentTimeline>>) {
    let old = a.timeline.get(cx);
    match (old, new) {
        (None, None) => return,
        (Some(o), Some(n)) if Gc::ptr_eq(o, n) => return,
        _ => {}
    }
    if st(cx, a).outdated {
        update(cx, a, Reason::OnDemand);
    }
    if let Some(o) = old {
        timeline::detach(cx, o, a);
    }
    a.timeline.set(cx, new);
    set_outdated(cx, a);
    let s = st(cx, a);
    if s.start.is_none() && s.hold.is_none() {
        // Бесконечный конец при обратном ходе Blink исключает (`ASSERT_NO_EXCEPTION`).
        let _ = if s.pending_pause {
            pause(cx, a)
        } else if s.pending_play {
            play(cx, a, Rewind::Enabled)
        } else {
            Ok(())
        };
    }
    edit(cx, a, |s| {
        if s.start.is_some() {
            s.hold = None;
        }
    });
    update_finished(cx, a, false, false);
    if new.is_none()
        && let Some(e) = a.effect.get(cx)
    {
        effect::invalidate(cx, e);
        update(cx, a, Reason::OnDemand);
    }
    if pending(cx, a) {
        timeline::add_pending(cx, a);
    }
    refresh(cx, a);
}

/// `IsReplaceable`.
pub(super) fn is_replaceable<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) -> bool {
    if play_state(cx, a) != PlayState::Finished || is_removed(cx, a) || a.timeline.get(cx).is_none() {
        return false;
    }
    if a.owning.get(cx).is_some() {
        return false;
    }
    let Some(e) = a.effect.get(cx) else { return false };
    effect::calculated(cx, e).in_effect && effect::has_target(cx, e)
}

/// `RemoveReplacedAnimation`.
pub(super) fn remove_replaced<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) {
    edit(cx, a, |s| s.replace = Replace::Removed);
    let now = current_time(cx, a);
    queue_event(cx, a, "remove", now);
    if let Some(e) = a.effect.get(cx) {
        effect::invalidate(cx, e);
    }
    update(cx, a, Reason::OnDemand);
}

/// `persist`.
pub(super) fn persist<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) {
    if st(cx, a).replace == Replace::Persisted {
        return;
    }
    edit(cx, a, |s| s.replace = Replace::Persisted);
    if let Some(e) = a.effect.get(cx) {
        effect::invalidate(cx, e);
    }
    update(cx, a, Reason::OnDemand);
}

/// Самоудержание (`HasPendingActivity`): событие в очереди кадра держит анимацию своей целью.
pub(crate) fn refresh<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) {
    let Some(keep) = a.keep.get(cx) else { return };
    let s = st(cx, a);
    let active = super::window(cx, a).is_some()
        && (s.pending_finish
            || (s.finished == Settled::Pending && play_state(cx, a) != PlayState::Idle)
            || (!s.inactive && events::has_listener(cx, &a.listeners, "finish")));
    keep.strong.set(cx, active.then_some(a));
}

/// Контекст окна уничтожен (`ContextDestroyed`).
pub(super) fn context_destroyed(cx: &mut Scope<'_, '_>, keep: Gc<'_, Keep>) {
    if let Some(a) = keep.weak.get(cx) {
        edit(cx, a, |s| s.inactive = true);
    }
    keep.strong.set(cx, None);
}

// ---------- промисы ----------

fn slot(a: &Animation, which: Which) -> &TracedPromise {
    match which {
        Which::Ready => &a.ready,
        Which::Finished => &a.finished,
    }
}

fn settled(s: &mut State, which: Which) -> &mut Settled {
    match which {
        Which::Ready => &mut s.ready,
        Which::Finished => &mut s.finished,
    }
}

/// `AnimationPromise::Reset`: следующее чтение создаст новый промис. Прочитанный хоть раз
/// снова ждёт и без ожидающей анимации — шаг 6 отмены (сразу разрешённый) Blink не делает.
fn reset(cx: &mut Scope<'_, '_>, a: Gc<'_, Animation>, which: Which) {
    edit(cx, a, |s| {
        let state = settled(s, which);
        if *state != Settled::None {
            *state = Settled::Pending;
        }
    });
    slot(&a, which).set(cx, None);
}

/// Ожидающий промис разрешается самой анимацией.
fn resolve<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>, which: Which) {
    if edit(cx, a, |s| *settled(s, which)) != Settled::Pending {
        return;
    }
    edit(cx, a, |s| *settled(s, which) = Settled::Resolved);
    let Some(p) = slot(&a, which).get(cx) else { return };
    super::in_window(cx, a, |cx| {
        let value = untra_js::to_js(cx, a).into();
        let _ = p.resolve(cx, value);
    });
}

/// `RejectAndResetPromise`.
fn reject_and_reset<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>, which: Which) {
    let p = slot(&a, which).get(cx);
    reset(cx, a, which);
    let Some(p) = p else { return };
    super::in_window(cx, a, |cx| {
        let e = crate::exception::DomException::new(cx, "AbortError".into(), "The user aborted a request.".into(), None);
        let reason: JsValue = untra_js::to_js(cx, e).into();
        let _ = p.reject(cx, reason);
    });
}

/// Чтение промиса; самое первое решает по `done`, разрешён ли он сразу.
fn promise<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>, which: Which, done: bool) -> Fallible<JsPromise<'s>> {
    if let Some(p) = slot(&a, which).get(cx) {
        return Ok(p);
    }
    let p = JsPromise::new(cx).ok_or(untra_js::Error::Thrown)?;
    p.promise(cx).mark_handled();
    slot(&a, which).set(cx, Some(p));
    let before = edit(cx, a, |s| std::mem::replace(settled(s, which), Settled::Pending));
    if before == Settled::Resolved || (before == Settled::None && done) {
        resolve(cx, a, which);
    }
    refresh(cx, a);
    Ok(p)
}

/// `ready`.
pub(super) fn ready<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) -> Fallible<JsPromise<'s>> {
    let done = !pending(cx, a);
    promise(cx, a, Which::Ready, done)
}

/// `finished`.
pub(super) fn finished<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) -> Fallible<JsPromise<'s>> {
    let done = play_state(cx, a) == PlayState::Finished && !st(cx, a).pending_finish;
    promise(cx, a, Which::Finished, done)
}
