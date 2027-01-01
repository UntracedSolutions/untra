/*
 * Copyright (C) 2006, 2007, 2008, 2009 Apple Inc. All rights reserved.
 * Copyright (C) 2010 Google Inc. All rights reserved.
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted provided that the following conditions are
 * met:
 *
 *     * Redistributions of source code must retain the above copyright
 * notice, this list of conditions and the following disclaimer.
 *     * Redistributions in binary form must reproduce the above
 * copyright notice, this list of conditions and the following disclaimer
 * in the documentation and/or other materials provided with the
 * distribution.
 *     * Neither the name of Google Inc. nor the names of its
 * contributors may be used to endorse or promote products derived from
 * this software without specific prior written permission.
 *
 * THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
 * "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
 * LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
 * A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
 * OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
 * SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
 * LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
 * DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
 * THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
 * (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
 * OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
 */

//! Ползунок `input type=range` от мыши и клавиш (ADR 010 п. 5, ADR 015): Blink 157
//! `RangeInputType::HandleMouseDownEvent`, `HandleKeydownEvent` (`html/forms/range_input_type.cc`),
//! `SliderThumbElement` (`html/forms/slider_thumb_element.cc`), `StepRange` (`html/forms/step_range.cc`).
//! Теневого дерева у ползунка нет: место бегунка считается от блока содержимого, захват указателя
//! держит сам `input`.

use html5ever::{QualName, ns};
use untra_bindings::{HTMLInputElementMethods, HTMLOptionElementMethods};
use untra_js::{Gc, Scope};
use untra_layout::LayoutUnit;

use crate::node::Node;
use crate::{forms, frame_geometry, html_element, style, user_state};

/// Сторона бегунка темы (Blink `LayoutThemeDefault::AdjustSliderThumbSize`).
const THUMB: LayoutUnit = LayoutUnit::from_int(16);

/// `snapping_threshold` прилипания к отметкам `list`.
const SNAP: LayoutUnit = LayoutUnit::from_int(5);

fn is_range<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    el.is_html_element("input") && forms::input_type(cx, el) == "range"
}

fn drag_flag<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    el.rare(cx).is_some_and(|r| r.range_drag.get(cx))
}

fn captured<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    crate::node::doc_of(cx, el)
        .and_then(|d| user_state::pending_capture(cx, d))
        .is_some_and(|c| Gc::ptr_eq(c, el))
}

/// `in_drag_mode_` при действующем захвате.
fn dragging<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    drag_flag(cx, el) && captured(cx, el)
}

/// Нажатие левой кнопки в точке окна `at`: мимо бегунка он прыгает под мышь
/// (`SliderThumbElement::DragFrom`), затем протяжка. Нажатие не считается обработанным.
pub(crate) fn mouse_down<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, at: (f64, f64)) {
    if !is_range(cx, el) || html_element::is_disabled_form_control(cx, el) {
        return;
    }
    if let Some(doc) = crate::node::doc_of(cx, el) {
        user_state::set_pending_capture(cx, doc, Some(el));
    }
    el.ensure_rare(cx).range_drag.set(cx, true);
    if !on_thumb(cx, el, at) {
        set_from_point(cx, el, at);
    }
}

pub(crate) fn mouse_move<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, at: (f64, f64)) {
    if !dragging(cx, el) {
        return;
    }
    if !is_range(cx, el) || html_element::is_disabled_form_control(cx, el) {
        stop(cx, el);
        return;
    }
    set_from_point(cx, el, at);
}

pub(crate) fn mouse_up<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if dragging(cx, el) {
        stop(cx, el);
    }
}

/// `lostpointercapture` дошло до `el`.
pub(crate) fn lost_capture<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if drag_flag(cx, el) {
        stop(cx, el);
    }
}

/// `HostDisabledStateChanged`: `disabled` самого ползунка или его `fieldset` кончает протяжку.
pub(crate) fn attr_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &QualName) {
    if name.ns != ns!() || &*name.local != "disabled" {
        return;
    }
    let Some(doc) = crate::node::doc_of(cx, el) else { return };
    if let Some(slider) = user_state::pending_capture(cx, doc)
        && drag_flag(cx, slider)
        && html_element::is_disabled_form_control(cx, slider)
    {
        stop(cx, slider);
    }
}

/// `StopDragging`: `change` — и без смены значения.
fn stop<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if captured(cx, el)
        && let Some(doc) = crate::node::doc_of(cx, el)
    {
        user_state::set_pending_capture(cx, doc, None);
    }
    el.ensure_rare(cx).range_drag.set(cx, false);
    if is_range(cx, el) {
        forms::fire_bubbling(cx, el, "change", false);
    }
}

/// `WritingDirectionMode` ползунка.
#[derive(Clone, Copy)]
struct Direction {
    horizontal: bool,
    /// `IsFlippedInlines`.
    flipped: bool,
    /// `sideways-lr`: верх строки — слева.
    over_left: bool,
}

impl Direction {
    fn of<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Direction {
        let s = style::computed_style(cx, el);
        let mode = s.as_ref().and_then(|s| s.value("writing-mode")).unwrap_or_default();
        let rtl = s.as_ref().and_then(|s| s.value("direction")).as_deref() == Some("rtl");
        let over_left = mode == "sideways-lr";
        Direction {
            horizontal: !(mode.starts_with("vertical") || mode.starts_with("sideways")),
            flipped: rtl != over_left,
            over_left,
        }
    }
}

/// Дорожка: блок содержимого и точка в нём.
struct Track {
    /// Точка вдоль дорожки и поперёк неё.
    along: LayoutUnit,
    across: LayoutUnit,
    /// Ход бегунка: длина дорожки без него.
    travel: LayoutUnit,
    /// Толщина блока содержимого: бегунок стоит посередине.
    thickness: LayoutUnit,
    flipped: bool,
}

/// `None` — бокса нет или бегунку некуда двигаться.
fn track<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, at: (f64, f64)) -> Option<Track> {
    let b = style::element_layout(cx, el, |l, _, scroll, i| l.box_model(scroll, i))??;
    let size = b.border_box.size;
    let width = size.width - b.border.left - b.border.right - b.padding.left - b.padding.right;
    let height = size.height - b.border.top - b.border.bottom - b.padding.top - b.padding.bottom;
    // `PhysicalOffset::FromPointFFloor`.
    let (x, y) = frame_geometry::from_parent(cx, el, (at.0.floor(), at.1.floor()))?;
    let (x, y) = (LayoutUnit::from_f64(x), LayoutUnit::from_f64(y));
    let d = Direction::of(cx, el);
    let (along, across, length, thickness) = if d.horizontal { (x, y, width, height) } else { (y, x, height, width) };
    let travel = length - THUMB;
    (travel > LayoutUnit::from_int(0)).then_some(Track { along, across, travel, thickness, flipped: d.flipped })
}

/// `min` и `max` (`RangeInputType::CreateStepRange`).
fn limits<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> (f64, f64) {
    let min = forms::attr_f64(cx, el, "min").unwrap_or(0.0);
    (min, forms::attr_f64(cx, el, "max").unwrap_or(100.0).max(min))
}

/// Доля дорожки от её физического начала для значения `v`.
fn ratio(v: f64, (min, max): (f64, f64), flipped: bool) -> f64 {
    let part = if max > min { (v - min) / (max - min) } else { 0.0 };
    if flipped { 1.0 - part } else { part }
}

/// Точка попадает в бегунок.
fn on_thumb<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, at: (f64, f64)) -> bool {
    let Some(t) = track(cx, el, at) else { return false };
    let Some(v) = forms::parse_float(&forms::input_value(cx, el)) else { return false };
    let limits = limits(cx, el);
    let start = LayoutUnit::from_f64(t.travel.to_f64() * ratio(v, limits, t.flipped));
    let top = (t.thickness - THUMB) / 2;
    t.along >= start && t.along < start + THUMB && t.across >= top && t.across < top + THUMB
}

/// `SetPositionFromPoint`.
fn set_from_point<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, at: (f64, f64)) {
    let Some(t) = track(cx, el, at) else { return };
    let position = (t.along - THUMB / 2).min(t.travel).clamp_negative_to_zero();
    let part = position.to_f64() / t.travel.to_f64();
    let part = if t.flipped { 1.0 - part } else { part };
    let limits = limits(cx, el);
    let raw = limits.0 + (limits.1 - limits.0) * part;
    let mut value = forms::sanitize(cx, el, "range", raw.to_string());
    if let Some(tick) = forms::parse_float(&value).and_then(|v| closest_tick(cx, el, v)) {
        let place = LayoutUnit::from_f64(t.travel.to_f64() * ratio(tick, limits, t.flipped));
        let gap = if place > position { place - position } else { position - place };
        if gap <= SNAP {
            value = forms::sanitize(cx, el, "range", tick.to_string());
        }
    }
    if value != forms::input_value(cx, el) {
        set_value(cx, el, value);
    }
}

/// Запись значения пользователем: `input` всплывает и проходит теневые границы.
fn set_value<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, value: String) {
    forms::update(cx, el, |s| {
        s.dirty_value = true;
        s.value = value;
    });
    forms::fire_bubbling(cx, el, "input", true);
}

/// `FindClosestTickMarkValue`: ближайшая к `v` отметка `list`, при равенстве — меньшая.
fn closest_tick<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, v: f64) -> Option<f64> {
    let list = <Node as HTMLInputElementMethods<crate::Dom>>::list(el, cx)?;
    let mut best: Option<f64> = None;
    let mut next = Some(list);
    while let Some(n) = next {
        next = crate::node::next_in_tree(cx, n, list);
        if !n.is_html_element("option") || html_element::is_disabled_form_control(cx, n) {
            continue;
        }
        let text = <Node as HTMLOptionElementMethods<crate::Dom>>::value(n, cx);
        let Some(tick) = forms::parse_float(&text) else { continue };
        // `IsValidValue`: в пределах и на шаге.
        if forms::parse_float(&forms::sanitize(cx, el, "range", text)) != Some(tick) {
            continue;
        }
        let closer = best.is_none_or(|b| {
            let (now, was) = ((tick - v).abs(), (b - v).abs());
            now < was || (now == was && tick < b)
        });
        if closer {
            best = Some(tick);
        }
    }
    best
}

/// `keydown` ползунка (`HandleKeydownEvent`). Возврат — клавиша его: событие обработано и без
/// смены значения.
pub(crate) fn key_down<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, key: &str) -> bool {
    let Some(current) = forms::parse_float(&forms::input_value(cx, el)) else { return false };
    let (min, max) = limits(cx, el);
    let any = el.attribute(cx, "step").is_some_and(|s| s.eq_ignore_ascii_case("any"));
    let step = if any {
        (max - min) / 100.0
    } else {
        forms::attr_f64(cx, el, "step").filter(|s| *s > 0.0).unwrap_or(1.0)
    };
    let big = ((max - min) / 10.0).max(step);
    let d = Direction::of(cx, el);
    // `InlineEnd` и `LineOver` — больше, `InlineStart` и `LineUnder` — меньше.
    let up = match key {
        "ArrowRight" if d.horizontal => Some(!d.flipped),
        "ArrowLeft" if d.horizontal => Some(d.flipped),
        "ArrowUp" if d.horizontal => Some(true),
        "ArrowDown" if d.horizontal => Some(false),
        "ArrowDown" => Some(!d.flipped),
        "ArrowUp" => Some(d.flipped),
        "ArrowRight" => Some(!d.over_left),
        "ArrowLeft" => Some(d.over_left),
        _ => None,
    };
    let new = match (key, up) {
        (_, Some(true)) => current + step,
        (_, Some(false)) => current - step,
        ("PageUp", _) => current + big,
        ("PageDown", _) => current - big,
        ("Home", _) => min,
        ("End", _) => max,
        _ => return false,
    };
    let value = forms::sanitize(cx, el, "range", new.to_string());
    if forms::parse_float(&value) != Some(current) {
        set_value(cx, el, value);
        forms::fire_bubbling(cx, el, "change", false);
    }
    true
}
