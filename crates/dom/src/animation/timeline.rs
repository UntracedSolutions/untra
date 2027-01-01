// Copyright 2013-2024 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из эталонной версии Chromium (`versions.toml`):
//   third_party/blink/renderer/core/animation/animation_clock.cc
//   third_party/blink/renderer/core/animation/animation_timeline.cc
//   third_party/blink/renderer/core/animation/document_timeline.cc
//   third_party/blink/renderer/core/animation/document_animations.cc
//   third_party/blink/renderer/core/animation/pending_animations.cc

//! Часы анимаций страницы, `DocumentTimeline` и обслуживание анимаций документа: тик в
//! кадре, снятие заменённых, старт ожидающих и заказ следующего кадра. Документ без анимаций
//! не получает ни таймлайна, ни списка, ни кадров.

use super::playback::{self, Animation, Keep, Reason};
use super::effect;
use crate::node::{self, Node};
use crate::rendering::WindowBag;
use crate::Window;
use std::cell::Cell;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use untra_js::{
    Gc, GcCell, Member, MemberVec, Root, Scope, Trace, Wrappable, WrapperSlot,
    event_loop::{self, TaskHandle, TaskSource},
};

/// `AnimationClock::approximate_frame_time_`, мкс.
const FRAME_US: u64 = 16_666;

/// `DocumentTimeline::kMinimumDelay`, с.
const MINIMUM_DELAY: f64 = 0.04;

/// `AnimationClock`: время кадра; вне кадра — сетка кадров от последнего, одно на задачу.
/// Живёт у кадров корневого окна страницы ([`crate::rendering::AnimationFrames`]).
#[derive(Debug)]
pub(crate) struct Clock {
    /// Мкс часов цикла событий.
    time: u64,
    /// `can_dynamically_update_time_`.
    dynamic: bool,
    /// Время этой задачи уже посчитано (`task_for_which_time_was_calculated_`).
    fixed: Arc<AtomicBool>,
}

/// Держит время часов до конца задачи: отпускает его удаление, чем бы ни кончилась задача
/// контрольной точки — исполнением, снятием её окна или прерыванием сторожем.
struct Hold(Arc<AtomicBool>);

impl Drop for Hold {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

impl Clock {
    pub(crate) fn new() -> Self {
        Clock { time: 0, dynamic: true, fixed: Arc::default() }
    }

    /// `UpdateTime` и `SetAllowedToDynamicallyUpdateTime(false)` в начале кадра.
    pub(crate) fn begin_frame(&mut self, frame: Duration) {
        self.time = self.time.max(micros(frame));
        self.dynamic = false;
    }

    /// Конец кадра: время меняется само, только если следующего кадра не ждёт скрипт.
    pub(crate) fn end_frame(&mut self, script_waits: bool) {
        self.dynamic = !script_waits;
    }

    /// `CurrentTime`; посчитанное сейчас время закреплено, пока жив возвращённый [`Hold`].
    fn read(&mut self, now: u64) -> Option<Hold> {
        if !self.dynamic || self.fixed.swap(true, Ordering::Relaxed) {
            return None;
        }
        if self.time < now {
            self.time = now - (now - self.time) % FRAME_US;
        }
        Some(Hold(self.fixed.clone()))
    }
}

fn micros(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

/// Blink `DocumentTimeline`.
#[derive(Trace)]
pub struct DocumentTimeline {
    wrapper: WrapperSlot,
    doc: Member<Node>,
    /// `origin_time_`, мкс.
    #[no_trace]
    origin: i64,
    /// `animations_needing_update_`.
    needing: MemberVec<Animation>,
    /// `last_current_time_`.
    #[no_trace]
    last: GcCell<Option<f64>>,
}

impl Wrappable for DocumentTimeline {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "DocumentTimeline"
    }
}

/// Анимации документа (`DocumentAnimations`, `PendingAnimations`); создаёт первое обращение
/// страницы к таймлайну или анимации.
#[derive(Trace)]
pub(crate) struct DocAnimations {
    /// `document.timeline`.
    default: Member<DocumentTimeline>,
    /// Таймлайны, чьим анимациям нужны обновления.
    timelines: MemberVec<DocumentTimeline>,
    /// Все анимации документа, слабо.
    all: MemberVec<Keep>,
    /// Длина `all`, с которой хранители собранных анимаций убираются.
    #[no_trace]
    prune_at: GcCell<usize>,
    /// `PendingAnimations::pending_`.
    pending: MemberVec<Animation>,
    /// CSS-анимации, связанные со стилем (`CSSAnimations::running_animations_` всех элементов),
    /// в порядке создания.
    css: MemberVec<Animation>,
    #[no_trace]
    servicing: GcCell<bool>,
    /// Таймер следующего обслуживания и его срок, мкс.
    #[no_trace]
    timer: GcCell<Option<(TaskHandle, u64)>>,
    /// Задача старта ожидающих без кадров заказана.
    #[no_trace]
    task: GcCell<bool>,
}

/// Список анимаций на время шага (GC-ссылки — только в полях объектов кучи).
#[derive(Trace)]
pub(super) struct Bag {
    pub(super) v: MemberVec<Animation>,
}

thread_local! {
    static SEQUENCE: Cell<u64> = const { Cell::new(0) };
}

/// `NextSequenceNumber`.
pub(super) fn next_sequence() -> u64 {
    SEQUENCE.with(|s| {
        s.set(s.get() + 1);
        s.get()
    })
}

/// Документ таймлайна.
pub(super) fn document<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, DocumentTimeline>) -> Option<Gc<'s, Node>> {
    t.doc.get(cx)
}

fn of<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, DocAnimations>> {
    doc.rare(cx)?.animations.get(cx)
}

fn ensure<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Gc<'s, DocAnimations> {
    let rare = doc.ensure_rare(cx);
    if let Some(d) = rare.animations.get(cx) {
        return d;
    }
    let d = Gc::new(
        cx,
        DocAnimations {
            default: Member::empty(),
            timelines: MemberVec::new(),
            all: MemberVec::new(),
            prune_at: GcCell::new(16),
            pending: MemberVec::new(),
            css: MemberVec::new(),
            servicing: GcCell::new(false),
            timer: GcCell::new(None),
            task: GcCell::new(false),
        },
    );
    rare.animations.set(cx, Some(d));
    d
}

impl DocumentTimeline {
    /// `origin` — миллисекунды.
    pub(super) fn create<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, origin: f64) -> Gc<'s, DocumentTimeline> {
        let t = Gc::new(
            cx,
            DocumentTimeline {
                wrapper: WrapperSlot::new(),
                doc: Member::empty(),
                origin: (origin * 1000.0) as i64,
                needing: MemberVec::new(),
                last: GcCell::new(None),
            },
        );
        t.doc.set(cx, Some(doc));
        t
    }
}

/// `Document::Timeline`.
pub(crate) fn default_timeline<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Gc<'s, DocumentTimeline> {
    let d = ensure(cx, doc);
    if let Some(t) = d.default.get(cx) {
        return t;
    }
    let t = DocumentTimeline::create(cx, doc, 0.0);
    d.default.set(cx, Some(t));
    t
}

/// `CurrentTimeInternal`, с; `None` — таймлайн неактивен (у документа нет окна).
pub(super) fn current_time<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, DocumentTimeline>) -> Option<f64> {
    let doc = t.doc.get(cx)?;
    let w = node::window_of(cx, doc).filter(|w| !w.is_closed(cx))?;
    let zero = i128::from(micros(w.time_origin(cx))) + i128::from(t.origin);
    let now = i128::from(clock(cx, doc)?);
    Some((now - zero).max(0) as f64 / 1e6)
}

/// Время часов страницы документа `doc`, мкс.
fn clock<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<u64> {
    let root = crate::rendering::frame_root(cx, doc)?;
    let frames = crate::rendering::frames_of(cx, root);
    let now = micros(event_loop::now(cx));
    if let Some(hold) = frames.clock.with(cx, |c| c.read(now)) {
        event_loop::queue_end_of_checkpoint_task(cx, move |_| {
            drop(hold);
            Ok(())
        });
    }
    Some(frames.clock.with(cx, |c| c.time))
}

/// Новая анимация документа `doc`.
pub(super) fn register<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, keep: Gc<'s, Keep>) {
    let d = ensure(cx, doc);
    if d.all.len(cx) >= d.prune_at.get(cx) {
        let mut i = 0;
        while let Some(k) = d.all.get(cx, i) {
            if k.weak.get(cx).is_none() {
                d.all.remove(cx, i);
            } else {
                i += 1;
            }
        }
        let next = (d.all.len(cx) * 2).max(16);
        d.prune_at.set(cx, next);
    }
    d.all.push(cx, keep);
}

/// Живые анимации всех документов страницы документа `doc` (`PageAnimator::GetAnimations`: цель
/// бывает в чужом документе), прошедшие `keep`. Порядок — по документам.
pub(super) fn animations<'s>(
    cx: &mut Scope<'s, '_>,
    doc: Gc<'s, Node>,
    mut keep: impl FnMut(&mut Scope<'s, '_>, Gc<'s, Animation>) -> bool,
) -> Gc<'s, Bag> {
    let out = Gc::new(cx, Bag { v: MemberVec::new() });
    let Some(top) = crate::rendering::frame_root(cx, doc).filter(|w| !w.is_closed(cx)) else {
        // Документ вне страницы (снятый кадр): только его собственные.
        living(cx, doc, out, &mut keep);
        return out;
    };
    let windows = crate::rendering::documents(cx, top);
    let mut i = 0;
    while let Some(w) = windows.v.get(cx, i) {
        i += 1;
        let doc = w.document(cx);
        living(cx, doc, out, &mut keep);
    }
    out
}

/// Живые анимации документа, прошедшие `keep`, — в конец `out`.
fn living<'s>(
    cx: &mut Scope<'s, '_>,
    doc: Gc<'s, Node>,
    out: Gc<'s, Bag>,
    keep: &mut impl FnMut(&mut Scope<'s, '_>, Gc<'s, Animation>) -> bool,
) {
    let Some(d) = of(cx, doc) else { return };
    let mut i = 0;
    while let Some(k) = d.all.get(cx, i) {
        i += 1;
        if let Some(a) = k.weak.get(cx)
            && keep(cx, a)
        {
            out.v.push(cx, a);
        }
    }
}

/// У документа есть CSS-анимации, связанные со стилем.
pub(super) fn has_css<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> bool {
    of(cx, doc).is_some_and(|d| !d.css.is_empty(cx))
}

/// Снимок списка CSS-анимаций документа: отмена по ходу обхода его не сдвигает.
pub(super) fn css_running<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Gc<'s, Bag> {
    let out = Gc::new(cx, Bag { v: MemberVec::new() });
    if let Some(d) = of(cx, doc) {
        let mut i = 0;
        while let Some(a) = d.css.get(cx, i) {
            i += 1;
            out.v.push(cx, a);
        }
    }
    out
}

pub(super) fn css_add<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, a: Gc<'s, Animation>) {
    ensure(cx, doc).css.push(cx, a);
}

pub(super) fn css_remove<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, a: Gc<'s, Animation>) {
    let Some(d) = of(cx, doc) else { return };
    if let Some(i) = position(cx, &d.css, a) {
        d.css.remove(cx, i);
    }
}

/// Номера анимаций `bag` в порядке `Animation::CompareAnimations`.
pub(super) fn sorted<'s>(cx: &mut Scope<'s, '_>, bag: Gc<'s, Bag>) -> Vec<usize> {
    let mut order = Vec::new();
    let mut css = false;
    while let Some(a) = bag.v.get(cx, order.len()) {
        css |= playback::owning(cx, a).is_some();
        order.push((a.seq(), order.len()));
    }
    order.sort_unstable();
    let mut order: Vec<usize> = order.into_iter().map(|(_, i)| i).collect();
    if css {
        order.sort_by(|&i, &j| match (bag.v.get(cx, i), bag.v.get(cx, j)) {
            (Some(a), Some(b)) => playback::compare(cx, a, b),
            _ => std::cmp::Ordering::Equal,
        });
    }
    order
}

fn position<'s>(cx: &mut Scope<'s, '_>, v: &MemberVec<Animation>, a: Gc<'s, Animation>) -> Option<usize> {
    let mut i = 0;
    while let Some(x) = v.get(cx, i) {
        if Gc::ptr_eq(x, a) {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// `SetOutdatedAnimation`.
pub(super) fn set_outdated<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, DocumentTimeline>, a: Gc<'s, Animation>) {
    let Some(doc) = t.doc.get(cx) else { return };
    let d = ensure(cx, doc);
    if position(cx, &t.needing, a).is_none() {
        t.needing.push(cx, a);
    }
    let mut i = 0;
    while let Some(x) = d.timelines.get(cx, i) {
        if Gc::ptr_eq(x, t) {
            break;
        }
        i += 1;
    }
    if i == d.timelines.len(cx) {
        d.timelines.push(cx, t);
    }
    if !d.servicing.get(cx) {
        schedule(cx, doc);
    }
}

/// `AnimationDetached`.
pub(super) fn detach<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, DocumentTimeline>, a: Gc<'s, Animation>) {
    if let Some(i) = position(cx, &t.needing, a) {
        t.needing.remove(cx, i);
    }
}

/// `PendingAnimations::Add`.
pub(super) fn add_pending<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) {
    let Some(doc) = playback::document(cx, a) else { return };
    let d = ensure(cx, doc);
    if position(cx, &d.pending, a).is_none() {
        d.pending.push(cx, a);
    }
    schedule(cx, doc);
    start_without_frames(cx, doc, d);
}

/// Старт ожидающих без кадров (`PendingAnimations::TimerFired`): страница скрыта или у профиля
/// нет частоты экрана. Тика в этом случае нет и у Blink — как и колбэков кадра.
fn start_without_frames<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, d: Gc<'s, DocAnimations>) {
    if event_loop::frames_available(cx) || d.task.with(cx, |t| std::mem::replace(t, true)) {
        return;
    }
    let Some(w) = node::window_of(cx, doc) else { return };
    let w = Root::new(w);
    event_loop::post_task(cx, TaskSource::DomManipulation, move |cx| {
        let w = w.get(cx);
        let doc = w.document(cx);
        let Some(d) = of(cx, doc) else { return Ok(()) };
        d.task.set(cx, false);
        if !w.is_closed(cx) {
            start_pending(cx, d);
        }
        Ok(())
    });
}

/// `ScheduleServiceOnNextFrame`; пока кадров нет, заказ ждёт их.
fn schedule<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    if node::window_of(cx, doc).is_some_and(|w| !w.is_closed(cx)) {
        event_loop::request_frame(cx);
    }
}

/// `DocumentAnimations::UpdateAnimationTimingIfNeeded`: выборка к текущему времени перед
/// чтением стиля документа `doc`.
pub(crate) fn update_if_needed<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    let Some(d) = of(cx, doc) else { return };
    let mut i = 0;
    let mut stale = false;
    while let Some(t) = d.timelines.get(cx, i) {
        i += 1;
        stale |= current_time(cx, t) != t.last.get(cx);
        let mut j = 0;
        while let (false, Some(a)) = (stale, t.needing.get(cx, j)) {
            stale = playback::is_outdated(cx, a);
            j += 1;
        }
    }
    if stale {
        service(cx, doc, d, Reason::OnDemand);
    }
}

/// `ServiceAnimations` всех таймлайнов документа.
fn service<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, d: Gc<'s, DocAnimations>, reason: Reason) {
    if d.servicing.with(cx, |s| std::mem::replace(s, true)) {
        return;
    }
    // Выборка кадров не меняет, кому и какие анимации назначены: проход стилей не повторяется.
    let mut settled = crate::style::animation_settled(cx, doc);
    let mut i = 0;
    while let Some(t) = d.timelines.get(cx, i) {
        let now = current_time(cx, t);
        t.last.set(cx, now);
        let picked = Gc::new(cx, Bag { v: MemberVec::new() });
        let mut count = 0;
        while let Some(a) = t.needing.get(cx, count) {
            picked.v.push(cx, a);
            count += 1;
        }
        for j in sorted(cx, picked) {
            let Some(a) = picked.v.get(cx, j) else { continue };
            settled = settled && !playback::effect_of(cx, a).is_some_and(|e| effect::moves_animations(cx, e));
            if !playback::update(cx, a, reason) {
                detach(cx, t, a);
            }
        }
        if t.needing.is_empty(cx) {
            d.timelines.remove(cx, i);
        } else {
            i += 1;
        }
    }
    if settled {
        crate::style::animation_keep(cx, doc);
    }
    d.servicing.set(cx, false);
}

/// Тик кадра документа окна `w` (`UpdateAnimationTimingForAnimationFrame`): обновление,
/// снятие заменённых, контрольная точка микрозадач.
fn tick<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let doc = w.document(cx);
    let Some(d) = of(cx, doc) else { return };
    event_loop::microtasks_scope(cx, |cx| {
        super::css::cancel_detached(cx, doc);
        service(cx, doc, d, Reason::Frame);
        remove_replaced(cx, doc);
    });
}

/// Начало кадра: время часов страницы и тик документов.
pub(crate) fn begin_frame<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>, docs: Gc<'s, WindowBag>, frame: Duration) {
    let frames = crate::rendering::frames_of(cx, top);
    frames.clock.with(cx, |c| c.begin_frame(frame));
    for i in 0..docs.v.len(cx) {
        if let Some(w) = docs.v.get(cx, i).filter(|w| !w.is_closed(cx)) {
            tick(cx, w);
        }
    }
}

/// Конец кадра: старт ожидающих, заказ следующего обслуживания, часы. `script_waits` —
/// скрипт заказал следующий кадр.
pub(crate) fn end_frame<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>, docs: Gc<'s, WindowBag>, script_waits: bool) {
    for i in 0..docs.v.len(cx) {
        if let Some(w) = docs.v.get(cx, i).filter(|w| !w.is_closed(cx)) {
            end_document(cx, w);
        }
    }
    let frames = crate::rendering::frames_of(cx, top);
    frames.clock.with(cx, |c| c.end_frame(script_waits));
}

/// `PendingAnimations::Update` и `ScheduleNextService` документа окна `w`.
fn end_document<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let doc = w.document(cx);
    if super::css::wants_frame(cx, doc) {
        super::css::update(cx, doc, None);
    }
    let Some(d) = of(cx, doc) else { return };
    // Старт (`PendingAnimations::Update`) заказывает кадр: в нём уходит `animationstart`.
    if start_pending(cx, d) {
        schedule(cx, doc);
    }
    schedule_next(cx, doc, d);
}

/// `PendingAnimations::Update`; `true` — начата анимация с событиями.
fn start_pending<'s>(cx: &mut Scope<'s, '_>, d: Gc<'s, DocAnimations>) -> bool {
    if d.pending.is_empty(cx) {
        return false;
    }
    let mut events = false;
    event_loop::microtasks_scope(cx, |cx| {
        // Начатые при старте (микрозадачи ещё не шли) ждут следующего кадра.
        let count = d.pending.len(cx);
        for _ in 0..count {
            let Some(a) = d.pending.get(cx, 0) else { break };
            d.pending.remove(cx, 0);
            let now = match playback::timeline_of(cx, a) {
                Some(t) => current_time(cx, t),
                None => None,
            };
            if let Some(now) = now {
                events |= playback::effect_of(cx, a).is_some_and(|e| effect::has_events(cx, e));
                playback::notify_ready(cx, a, now);
            }
        }
    });
    events
}

/// `ScheduleNextService`.
fn schedule_next<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, d: Gc<'s, DocAnimations>) {
    let mut next = f64::INFINITY;
    let mut i = 0;
    while let Some(t) = d.timelines.get(cx, i) {
        i += 1;
        let mut j = 0;
        while let Some(a) = t.needing.get(cx, j) {
            j += 1;
            if playback::is_outdated(cx, a) {
                next = 0.0;
            } else if let Some(left) = playback::time_to_effect_change(cx, a) {
                next = next.min(left);
            }
        }
    }
    if next < MINIMUM_DELAY {
        schedule(cx, doc);
        return;
    }
    let Ok(delay) = Duration::try_from_secs_f64(next - MINIMUM_DELAY) else { return };
    let due = micros(event_loop::now(cx)).saturating_add(micros(delay));
    if let Some((timer, at)) = d.timer.get(cx) {
        if at <= due {
            return;
        }
        event_loop::cancel_task(cx, timer);
    }
    let doc = Root::new(doc);
    let timer = event_loop::post_cancelable_delayed_task(cx, TaskSource::DomManipulation, delay, move |cx| {
        let doc = doc.get(cx);
        if let Some(d) = of(cx, doc) {
            d.timer.set(cx, None);
            schedule(cx, doc);
        }
        Ok(())
    });
    d.timer.set(cx, Some((timer, due)));
}

/// `RemoveReplacedAnimations`: снимается завершённая анимация документа, все свойства которой
/// перекрыты более поздними завершёнными анимациями того же документа и той же цели.
fn remove_replaced<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    let bag = Gc::new(cx, Bag { v: MemberVec::new() });
    living(cx, doc, bag, &mut |cx, a| playback::is_replaceable(cx, a));
    let count = bag.v.len(cx);
    if count < 2 {
        return;
    }
    // Группы по цели: номер первой анимации группы и уже перекрытые свойства.
    let mut groups: Vec<(usize, HashSet<untra_style::AnimatedProp>)> = Vec::new();
    let mut removed = Vec::new();
    for i in (0..count).rev() {
        let Some(e) = bag.v.get(cx, i).and_then(|a| playback::effect_of(cx, a)) else { continue };
        let (target, pseudo) = (effect::target(cx, e), effect::pseudo(cx, e).map(|p| p.1));
        let same = groups.iter().position(|(j, _)| {
            let Some(x) = bag.v.get(cx, *j).and_then(|a| playback::effect_of(cx, a)) else { return false };
            let hit = matches!((effect::target(cx, x), target), (Some(a), Some(b)) if Gc::ptr_eq(a, b));
            hit && effect::pseudo(cx, x).map(|p| p.1) == pseudo
        });
        let k = same.unwrap_or_else(|| {
            groups.push((i, HashSet::new()));
            groups.len() - 1
        });
        let mut covered = true;
        for p in effect::with_frames(cx, e, |f| f.properties().cloned().collect::<Vec<_>>()) {
            covered &= !groups[k].1.insert(p);
        }
        if covered {
            removed.push(i);
        }
    }
    for i in removed.into_iter().rev() {
        let Some(a) = bag.v.get(cx, i) else { continue };
        if playback::replace_state(cx, a) == playback::Replace::Active {
            super::microtask(cx, a, playback::remove_replaced);
        }
    }
}

/// Контекст окна `w` уничтожен.
pub(crate) fn context_destroyed<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let doc = w.document(cx);
    let Some(d) = of(cx, doc) else { return };
    if let Some((timer, _)) = d.timer.with(cx, Option::take) {
        event_loop::cancel_task(cx, timer);
    }
    let mut i = 0;
    while let Some(k) = d.all.get(cx, i) {
        i += 1;
        playback::context_destroyed(cx, k);
    }
    while !d.pending.is_empty(cx) {
        d.pending.remove(cx, 0);
    }
    while !d.css.is_empty(cx) {
        d.css.remove(cx, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::Clock;
    use std::time::Duration;

    /// Вне кадра — сетка 16666 мкс от последнего кадра, одно время на задачу; пока следующего
    /// кадра ждёт скрипт — время кадра.
    #[test]
    fn clock_grid() {
        let mut c = Clock::new();
        c.begin_frame(Duration::from_micros(50_000));
        assert!(c.read(60_000).is_none());
        c.end_frame(true);
        assert!(c.read(90_000).is_none());
        assert_eq!(c.time, 50_000);
        c.end_frame(false);
        let hold = c.read(90_000);
        assert!(hold.is_some());
        assert_eq!(c.time, 50_000 + 2 * 16_666);
        assert!(c.read(120_000).is_none());
        drop(hold);
        assert!(c.read(120_000).is_some());
        assert_eq!(c.time, 50_000 + 4 * 16_666);
        c.begin_frame(Duration::from_micros(100_000));
        assert_eq!(c.time, 50_000 + 4 * 16_666);
    }
}
