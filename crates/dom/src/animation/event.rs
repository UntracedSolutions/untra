// Copyright 2013-2024 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из эталонной версии Chromium (`versions.toml`):
//   third_party/blink/renderer/core/animation/css/css_animations.cc (AnimationEventDelegate)
//   third_party/blink/renderer/core/events/animation_event.cc

//! `AnimationEvent` и события фаз CSS-анимации (`CSSAnimations::AnimationEventDelegate`).

use super::playback::Animation;
use super::timing::{Calculated, Phase, Timing};
use crate::events::{self, Event, EventKind};
use crate::node::{self, Node};
use crate::{Dom, event_path};
use untra_bindings::{AnimationEventInit, AnimationEventMethods, EventInit};
use untra_js::{AnyGc, Fallible, Gc, Scope};

/// Данные события; `animation` хранит само событие.
pub(crate) struct Data {
    name: String,
    /// Секунды.
    elapsed: f64,
    pseudo: String,
}

/// `AnimationEventDelegate`: имя, псевдоэлемент и прошлая фаза. Цель — в поле эффекта.
#[derive(Clone, Debug)]
pub(super) struct Delegate {
    pub(super) name: String,
    /// `""` или `"::before"`.
    pub(super) pseudo: String,
    pub(super) phase: Phase,
    pub(super) iteration: Option<f64>,
}

/// Событие: тип и `elapsedTime`.
type Fired = (&'static str, f64);

impl Delegate {
    pub(super) fn new(name: String, pseudo: String) -> Self {
        Delegate { name, pseudo, phase: Phase::None, iteration: None }
    }

    /// `OnEventCondition`: события перехода к `now` в порядке постановки. `cancelled` — время
    /// анимации до отмены.
    pub(super) fn step(&mut self, timing: &Timing, now: &Calculated, cancelled: f64) -> Vec<Fired> {
        let (was, cur) = (self.phase, now.phase);
        let active = timing.active_duration();
        let start = (-timing.delay).min(active).max(0.0);
        let end = (timing.end_time() - timing.delay).min(active).max(0.0);
        let mut out = Vec::new();
        if was != cur {
            let fresh = matches!(was, Phase::None | Phase::Before);
            let ran = matches!(was, Phase::Active | Phase::After);
            if (fresh && matches!(cur, Phase::Active | Phase::After))
                || (was == Phase::After && matches!(cur, Phase::Active | Phase::Before))
            {
                out.push(("animationstart", if was == Phase::After { end } else { start }));
            }
            if cur == Phase::After || (ran && cur == Phase::Before) {
                out.push(("animationend", if cur == Phase::After { end } else { start }));
            }
            if cur == Phase::None && was != Phase::After {
                out.push(("animationcancel", cancelled));
            }
        } else if cur == Phase::Active && self.iteration != now.current_iteration {
            let (prev, next) = (self.iteration.unwrap_or(0.0), now.current_iteration.unwrap_or(0.0));
            let boundary = if prev > next { next + 1.0 } else { next };
            let elapsed = timing.iteration_duration() * (boundary - timing.iteration_start);
            out.push(("animationiteration", elapsed));
        }
        self.iteration = now.current_iteration;
        self.phase = cur;
        out
    }
}

/// Слушает ли событие `type_` кто-нибудь на его пути от `target`: у Blink — любой узел документа
/// (`Document::HasListenerType`), лишнее событие никто не увидит.
pub(super) fn listened<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, Node>, type_: &str) -> bool {
    let stop = event_path::stop_at(cx, target, false);
    let mut n = target;
    loop {
        if events::node_has_listener(cx, n, type_, false) {
            return true;
        }
        match event_path::parent(cx, n, stop) {
            Some(p) => n = p,
            None => break,
        }
    }
    n.is_document()
        && node::window_of(cx, n).is_some_and(|w| events::has_listener(cx, &w.listeners, type_))
}

/// `MaybeEnqueueEvent`: события `fired` анимации `a` с целью `target` — в очередь кадра.
pub(super) fn enqueue<'s>(
    cx: &mut Scope<'s, '_>,
    a: Gc<'s, Animation>,
    target: Gc<'s, Node>,
    name: &str,
    pseudo: &str,
    fired: Vec<Fired>,
) {
    for (type_, elapsed) in fired {
        if !listened(cx, target, type_) {
            continue;
        }
        let Some(w) = super::window(cx, a) else { return };
        let init = EventInit { bubbles: true, cancelable: true, composed: false };
        let e = Event::new(cx, EventKind::Animation, type_.into(), &init, true);
        e.set_animation_data(cx, Data { name: name.into(), elapsed, pseudo: pseudo.into() });
        e.set_related(cx, Some(AnyGc::from(a)));
        e.set_node_target(cx, target);
        crate::rendering::enqueue_animation_event(cx, w, e);
    }
}

impl AnimationEventMethods<Dom> for Event {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: AnimationEventInit<'s, Dom>,
    ) -> Fallible<Gc<'s, Self>> {
        let e = Event::new(cx, EventKind::Animation, type_, &init.base, false);
        let data = Data { name: init.animation_name, elapsed: init.elapsed_time, pseudo: init.pseudo_element };
        e.set_animation_data(cx, data);
        e.set_related(cx, init.animation.map(AnyGc::from));
        Ok(e)
    }
    fn animation_name<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.animation_data(cx, |d| d.name.clone()).unwrap_or_default()
    }
    fn elapsed_time<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        this.animation_data(cx, |d| d.elapsed).unwrap_or(0.0)
    }
    fn pseudo_element<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.animation_data(cx, |d| d.pseudo.clone()).unwrap_or_default()
    }
    fn animation<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Animation>> {
        this.related(cx)?.downcast::<Animation>()
    }
}
