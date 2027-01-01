/*
 * Copyright (C) 2012 Google Inc. All rights reserved.
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted provided that the following conditions
 * are met:
 * 1.  Redistributions of source code must retain the above copyright
 *     notice, this list of conditions and the following disclaimer.
 * 2.  Redistributions in binary form must reproduce the above copyright
 *     notice, this list of conditions and the following disclaimer in the
 *     documentation and/or other materials provided with the distribution.
 *
 * THIS SOFTWARE IS PROVIDED BY APPLE INC. AND ITS CONTRIBUTORS ``AS IS'' AND
 * ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
 * IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
 * ARE DISCLAIMED. IN NO EVENT SHALL APPLE INC. OR ITS CONTRIBUTORS BE LIABLE
 * FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
 * DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
 * SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
 * CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
 * LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
 * OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
 * SUCH DAMAGE.
 */


//! Поля `input` типов `date`, `month`, `week`, `time`, `datetime-local` от клавиш и мыши (ADR 010
//! п. 5, ADR 015): Blink 157 `DateTimeEditElement` и `DateTimeEditBuilder`
//! (`html/forms/date_time_edit_element.cc`), `DateTimeNumericFieldElement`,
//! `DateTimeSymbolicFieldElement`, `DateTimeHour12FieldElement` (`date_time_field_elements.cc`),
//! `TypeAhead`, `MultipleFieldsTemporalInputTypeView`. Теневого дерева нет: поля — состояние
//! элемента, порядок и тексты — как у раскладки (`untra_layout`, `date_parts`).

use untra_js::{Gc, Scope, event_loop};
use untra_layout::TextMeasure;

use crate::keyboard::KeyInput;
use crate::node::{Node, window_of};
use crate::pointer::MOD_ALT;
use crate::{focus, forms, frame_geometry, html_element, style, text_edit};

/// `DateComponents::MinimumYear`, `MaximumYear`.
const YEARS: (i32, i32) = (1, 275_760);

/// `kTypeAheadTimeout`, мс.
const TYPE_AHEAD: f64 = 1000.0;

const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November",
    "December",
];
const MERIDIEM: [&str; 2] = ["AM", "PM"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Year,
    Month,
    /// Месяц названием: значение — номер с нуля.
    MonthName,
    Day,
    Week,
    Hour12,
    Hour23,
    Minute,
    Second,
    Milli,
    /// Значение: 0 — AM, 1 — PM.
    AmPm,
}

/// Часть строки поля.
#[derive(Clone, Copy)]
enum Part {
    Text(&'static str),
    Field(Kind),
}

/// Порядок и тексты полей языка профиля (раскладка — `FormStrings`).
struct Names {
    day_first: bool,
    date_sep: &'static str,
    hour12: bool,
    /// Отделяет доли секунды.
    decimal: &'static str,
    week: &'static str,
    /// Заполнители месяца, дня, года.
    empty: [&'static str; 3],
}

static EN_US: Names =
    Names { day_first: false, date_sep: "/", hour12: true, decimal: ".", week: "Week ", empty: ["mm", "dd", "yyyy"] };
static RU: Names =
    Names { day_first: true, date_sep: ".", hour12: false, decimal: ",", week: "Неделя ", empty: ["мм", "дд", "гггг"] };

fn names<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> &'static Names {
    let window = Node::owner_document(el, cx).and_then(|d| window_of(cx, d));
    let main = window.and_then(|w| w.profile()?.locale.languages.first()?.split(['-', '_']).next().map(str::to_lowercase));
    if main.as_deref() == Some("ru") { &RU } else { &EN_US }
}

/// Части поля типа `ty`; `seconds` и `millis` — нужны поля секунд и их долей.
fn parts(ty: &str, n: &Names, seconds: bool, millis: bool) -> Vec<Part> {
    use Part::{Field, Text};
    let mut v = Vec::new();
    match ty {
        "month" => return vec![Field(Kind::MonthName), Text(" "), Field(Kind::Year)],
        "week" => return vec![Text(n.week), Field(Kind::Week), Text(", "), Field(Kind::Year)],
        _ => {}
    }
    if ty != "time" {
        let (a, b) = if n.day_first { (Kind::Day, Kind::Month) } else { (Kind::Month, Kind::Day) };
        v.extend([Field(a), Text(n.date_sep), Field(b), Text(n.date_sep), Field(Kind::Year)]);
    }
    if ty == "datetime-local" {
        v.push(Text(", "));
    }
    if ty != "date" {
        v.extend([Field(if n.hour12 { Kind::Hour12 } else { Kind::Hour23 }), Text(":"), Field(Kind::Minute)]);
        if seconds {
            v.extend([Text(":"), Field(Kind::Second)]);
            if millis {
                v.extend([Text(n.decimal), Field(Kind::Milli)]);
            }
        }
        if n.hour12 {
            v.extend([Text(" "), Field(Kind::AmPm)]);
        }
    }
    v
}

/// Составные части строки значения (`DateComponents`); отсутствующие — ноль.
#[derive(Clone, Copy, Default)]
struct Moment {
    year: i32,
    month: i32,
    day: i32,
    week: i32,
    hour: i32,
    minute: i32,
    second: i32,
    milli: i32,
}

impl Moment {
    /// Разбор очищенного значения типа `ty`.
    fn parse(ty: &str, s: &str) -> Option<Moment> {
        let mut m = Moment::default();
        let (date, time) = match ty {
            "time" => (None, Some(s)),
            "datetime-local" => s.split_once('T').map(|(d, t)| (Some(d), Some(t)))?,
            _ => (Some(s), None),
        };
        if let Some(d) = date {
            if ty == "week" {
                let (y, w) = d.split_once("-W")?;
                (m.year, m.week) = (y.parse().ok()?, w.parse().ok()?);
            } else {
                let mut p = d.split('-');
                m.year = p.next()?.parse().ok()?;
                m.month = p.next()?.parse().ok()?;
                m.day = p.next().map_or(Some(0), |d| d.parse().ok())?;
            }
        }
        if let Some(t) = time {
            let mut p = t.split(':');
            m.hour = p.next()?.parse().ok()?;
            m.minute = p.next()?.parse().ok()?;
            if let Some(s) = p.next() {
                let (s, f) = s.split_once('.').unwrap_or((s, ""));
                m.second = s.parse().ok()?;
                m.milli = format!("{f:0<3}").parse().ok()?;
            }
        }
        Some(m)
    }

    /// Время суток, мс.
    fn time(&self) -> i64 {
        i64::from((self.hour * 60 + self.minute) * 60 + self.second) * 1000 + i64::from(self.milli)
    }

    fn get(&self, kind: Kind) -> i32 {
        match kind {
            Kind::Year => self.year,
            Kind::Month => self.month,
            Kind::MonthName => self.month - 1,
            Kind::Day => self.day,
            Kind::Week => self.week,
            Kind::Hour12 if self.hour % 12 == 0 => 12,
            Kind::Hour12 => self.hour % 12,
            Kind::Hour23 => self.hour,
            Kind::Minute => self.minute,
            Kind::Second => self.second,
            Kind::Milli => self.milli,
            Kind::AmPm => i32::from(self.hour >= 12),
        }
    }
}

#[derive(Clone, Debug)]
struct Field {
    kind: Kind,
    value: Option<i32>,
    /// Пределы стрелок (`range_`): по `min` и `max`.
    range: (i32, i32),
    /// Пределы набора (`hard_limits_`).
    hard: (i32, i32),
    /// Шаг стрелок и его основание (`Step`).
    step: (i32, i32),
    /// Набранные цифры (`type_ahead_buffer_`).
    typed: String,
}

impl Field {
    fn symbols(&self) -> &'static [&'static str] {
        match self.kind {
            Kind::MonthName => &MONTHS,
            Kind::AmPm => &MERIDIEM,
            _ => &[],
        }
    }

    /// `VisibleValue`: `None` — заполнитель.
    fn shown(&self) -> Option<i32> {
        self.typed.parse().ok().or(self.value)
    }

    /// Длина записи наибольшего значения (`FormatValue(range_.maximum)`).
    fn max_len(&self) -> usize {
        let pad = match self.hard.1 {
            1000.. => 4,
            100.. => 3,
            _ => 2,
        };
        self.range.1.to_string().len().max(pad)
    }

    /// `RoundUp`, `RoundDown`.
    fn round(&self, n: i32, up: bool) -> i32 {
        let (step, base) = self.step;
        let n = n - base;
        let n = if up { -(-n).div_euclid(step) * step } else { n.div_euclid(step) * step };
        n + base
    }

    fn in_range(&self, n: i32) -> bool {
        (self.range.0..=self.range.1).contains(&n)
    }
}

/// Что внутри элемента в фокусе.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Spot {
    Field(usize),
    /// Значок календаря.
    Picker,
}

/// Вход, по которому построены поля: сменился — поля строятся заново (`UpdateView`).
#[derive(Clone, PartialEq, Eq, Debug)]
struct Seen {
    ty: &'static str,
    /// `min`, `max`, `step`, `value`.
    attrs: [Option<String>; 4],
    value: String,
}

/// Правка полей даты и времени элемента.
#[derive(Clone, Debug)]
pub(crate) struct DateEdit {
    seen: Seen,
    fields: Vec<Field>,
    /// `min` и `max` заданы (`min_is_specified_`, `max_is_specified_`).
    bounded: (bool, bool),
    spot: Spot,
    /// `TypeAhead`: время последней клавиши, набор, повторяемый знак.
    ahead: (Option<f64>, String, Option<char>),
}

pub(crate) fn is_date<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    el.is_html_element("input")
        && matches!(forms::input_type(cx, el), "date" | "month" | "week" | "time" | "datetime-local")
}

fn load<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<DateEdit> {
    if !is_date(cx, el) {
        return None;
    }
    let seen = Seen {
        ty: forms::input_type(cx, el),
        attrs: ["min", "max", "step", "value"].map(|a| el.attribute(cx, a)),
        value: forms::input_value(cx, el),
    };
    let old = el.rare(cx).and_then(|r| r.date_edit.get(cx));
    let spot = match old {
        Some(e) if e.seen == seen => return Some(*e),
        Some(e) => e.spot,
        None => Spot::Field(0),
    };
    let (fields, bounded) = build(cx, el, &seen);
    let spot = match spot {
        Spot::Field(i) => Spot::Field(i.min(fields.len() - 1)),
        Spot::Picker => Spot::Picker,
    };
    Some(DateEdit { seen, fields, bounded, spot, ahead: (None, String::new(), None) })
}

fn save<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, e: DateEdit) {
    el.ensure_rare(cx).date_edit.set(cx, Some(Box::new(e)));
}

/// `CreateStep`: шаг и основание поля с единицей `unit` и полным оборотом `size`, мс.
fn field_step(step: i64, base: i64, unit: i64, size: i64) -> (i32, i32) {
    let step = if step % size == 0 { size } else { step };
    if size % step != 0 || step % unit != 0 {
        return (1, 0);
    }
    let int = |n: i64| i32::try_from(n).unwrap_or(0);
    (int(step / unit), int((base / unit) % (size / unit)))
}

/// `DateTimeEditBuilder`: поля типа, их пределы и шаги, значения — из значения элемента.
fn build<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, seen: &Seen) -> (Vec<Field>, (bool, bool)) {
    let ty = seen.ty;
    let mut moment = |i: usize| {
        let raw = seen.attrs[i].clone()?;
        Moment::parse(ty, &forms::sanitize(cx, el, ty, raw))
    };
    let (lo, hi, attr) = (moment(0), moment(1), moment(3));
    let now = Moment::parse(ty, &seen.value);
    // `ParseStep`: `any` и негодное — 60 с; доли миллисекунды округляются.
    let step = match forms::attr_f64(cx, el, "step") {
        Some(s) if s > 0.0 => ((s * 1000.0).round() as i64).max(1),
        _ => 60_000,
    };
    // Полные сутки основания шаг поля не меняют: его шаг делит сутки.
    let base = lo.or(attr).map_or(0, |m| m.time());
    let least = lo.map_or(0, |m| m.time());
    let current = now.or(lo).unwrap_or_default();
    let seconds = current.second != 0 || current.milli != 0 || least % 60_000 != 0 || step % 60_000 != 0;
    let millis = current.milli != 0 || least % 1000 != 0 || step % 1000 != 0;

    // Пределы сужаются, когда у `min` и `max` общая старшая часть.
    let within = |same: bool, f: fn(&Moment) -> i32, all: (i32, i32)| match (&lo, &hi) {
        (Some(a), Some(b)) if same && f(a) <= f(b) => (f(a), f(b)),
        _ => all,
    };
    let same = |f: fn(&Moment) -> i32| matches!((&lo, &hi), (Some(a), Some(b)) if f(a) == f(b));
    let one = |r: (i32, i32)| r.0 == r.1;
    let same_year = same(|m| m.year);
    let month = within(same_year, |m| m.month, (1, 12));
    let day = within(same_year && same(|m| m.month), |m| m.day, (1, 31));
    let week = within(same_year, |m| m.week, (1, 53));
    let hour = within(ty == "time" || one(day), |m| m.hour, (0, 23));
    let minute = within(one(hour), |m| m.minute, (0, 59));
    let second = within(one(minute), |m| m.second, (0, 59));
    let milli = within(one(second), |m| m.milli, (0, 999));
    let (from, to) = (lo.map_or(YEARS.0, |m| m.year), hi.map_or(YEARS.1, |m| m.year));
    let bounded = (lo.is_some(), hi.is_some());
    let (year, bounded) = if from > to { ((to, from), (bounded.1, bounded.0)) } else { ((from, to), bounded) };

    let names = names(cx, el);
    let mut fields = Vec::new();
    for p in parts(ty, names, seconds, millis) {
        let Part::Field(kind) = p else { continue };
        let clock = |unit, size| field_step(step, base, unit, size);
        let (range, hard, step) = match kind {
            Kind::Year => (year, YEARS, (1, 0)),
            Kind::Month => (month, (1, 12), (1, 0)),
            Kind::MonthName => ((month.0 - 1, month.1 - 1), (0, 11), (1, 0)),
            Kind::Day => (day, (1, 31), (1, 0)),
            Kind::Week => (week, (1, 53), (1, 0)),
            Kind::Hour12 => (range12(hour), (1, 12), clock(3_600_000, 43_200_000)),
            Kind::Hour23 => (hour, (0, 23), clock(3_600_000, 86_400_000)),
            Kind::Minute => (minute, (0, 59), clock(60_000, 3_600_000)),
            Kind::Second => (second, (0, 59), clock(1000, 60_000)),
            Kind::Milli => (milli, (0, 999), clock(1, 1000)),
            Kind::AmPm => ((0, 1), (0, 1), (1, 0)),
        };
        let value = now.map(|m| m.get(kind));
        fields.push(Field { kind, value, range, hard, step, typed: String::new() });
    }
    (fields, bounded)
}

/// `Range12From23`.
fn range12((from, to): (i32, i32)) -> (i32, i32) {
    let (a, b) = match (from, to) {
        (_, ..12) => (from, to),
        (12.., _) => (from - 12, to - 12),
        _ => (1, 12),
    };
    let (a, b) = (if a == 0 { 12 } else { a }, if b == 0 { 12 } else { b });
    if a > b { (1, 12) } else { (a, b) }
}

impl DateEdit {
    fn get(&self, kind: Kind) -> Option<i32> {
        self.fields.iter().find(|f| f.kind == kind)?.value
    }

    /// `HandleAmPmRollover`: `to_pm` — час набран больше 12, иначе часы прошли через 12.
    fn roll(&mut self, to_pm: bool) {
        if let Some(f) = self.fields.iter_mut().find(|f| f.kind == Kind::AmPm) {
            f.value = Some(i32::from(to_pm || f.value == Some(0)));
        }
    }

    /// `SetValueAsInteger`.
    fn put(&mut self, i: usize, n: i32) {
        let n = if self.fields[i].kind == Kind::Hour12 {
            if n > 12 {
                self.roll(true);
            }
            match n.clamp(0, 24) % 12 {
                0 => 12,
                h => h,
            }
        } else {
            n
        };
        let f = &mut self.fields[i];
        f.value = Some(n.clamp(f.hard.0, f.hard.1));
    }

    fn clear(&mut self, i: usize) {
        self.fields[i].value = None;
        self.fields[i].typed.clear();
        self.ahead = (None, String::new(), None);
    }

    /// Цифра в числовое поле; возврат — поле набрано, пора в следующее.
    fn digit(&mut self, i: usize, c: char) -> bool {
        let f = &mut self.fields[i];
        let max_len = f.max_len();
        if f.typed.len() >= max_len {
            f.typed = f.typed.split_off(f.typed.len() + 1 - max_len);
        }
        f.typed.push(c);
        let n: i32 = f.typed.parse().unwrap_or(0);
        let next = f.typed.len() >= max_len || n * 10 > f.hard.1;
        if n >= f.hard.0 {
            self.put(i, n);
        } else {
            f.value = None;
        }
        next
    }

    /// Знак в поле с названиями (`TypeAhead::HandleEvent`: начало названия, повтор знака, номер).
    fn letter(&mut self, i: usize, c: char, time: f64) {
        let f = &self.fields[i];
        let (last, typed, repeating) = &mut self.ahead;
        if f.kind == Kind::AmPm {
            (*last, *repeating) = (None, None);
            typed.clear();
        }
        if last.is_some_and(|t| time - t > TYPE_AHEAD) {
            typed.clear();
        }
        *last = Some(time);
        typed.push(c);
        let mut skip = 1;
        let prefix = if *repeating == Some(c) {
            c.to_string()
        } else {
            let one = typed.chars().count() == 1;
            *repeating = one.then_some(c);
            skip = usize::from(one);
            typed.clone()
        };
        let prefix = prefix.to_lowercase();
        let symbols = f.symbols();
        let from = f.value.and_then(|v| usize::try_from(v).ok()).unwrap_or(0) + skip;
        let found = (0..symbols.len())
            .map(|k| (from + k) % symbols.len())
            .find(|&k| symbols[k].to_lowercase().starts_with(&prefix))
            .or_else(|| {
                let digits: String = typed.trim_start().chars().take_while(char::is_ascii_digit).collect();
                digits.parse::<usize>().ok()?.checked_sub(1).filter(|&k| k < symbols.len())
            });
        if let Some(n) = found.and_then(|k| i32::try_from(k).ok()) {
            self.put(i, n);
        }
    }

    /// `StepUp`, `StepDown`; `year` — текущий год для пустого поля без своего предела.
    fn step(&mut self, i: usize, up: bool, year: i32) {
        let f = &self.fields[i];
        let edge = if up { f.range.0 } else { f.range.1 };
        let d = if up { 1 } else { -1 };
        if !f.symbols().is_empty() {
            let n = f.value.map(|v| v + d).filter(|&n| f.in_range(n)).unwrap_or(edge);
            self.fields[i].value = Some(n);
            return;
        }
        let bounded = if up { self.bounded.0 } else { self.bounded.1 };
        let start = match f.value {
            Some(v) => v + d,
            None if f.kind == Kind::Year && !bounded => year,
            None => edge,
        };
        let mut n = f.round(start, up);
        if !f.in_range(n) {
            n = f.round(edge, up);
        }
        let noon = f.value.is_some_and(|old| old + d * f.step.0 == n && if up { n == 12 } else { old > 11 && n <= 11 });
        if f.kind == Kind::Hour12 && f.step.0 <= 12 && noon {
            self.roll(false);
        }
        self.fields[i].typed.clear();
        self.put(i, n);
    }

    /// `FormatDateTimeFieldsState`: значение элемента; не все поля заполнены — `None`.
    fn text(&self) -> Option<String> {
        let ty = self.seen.ty;
        let mut out = String::new();
        if ty != "time" {
            out = format!("{:04}-", self.get(Kind::Year)?);
            if ty == "week" {
                return Some(format!("{out}W{:02}", self.get(Kind::Week)?));
            }
            let month = self.get(Kind::Month).or_else(|| Some(self.get(Kind::MonthName)? + 1))?;
            out += &format!("{month:02}");
            if ty == "month" {
                return Some(out);
            }
            out += &format!("-{:02}", self.get(Kind::Day)?);
            if ty == "date" {
                return Some(out);
            }
            out.push('T');
        }
        let hour = match self.get(Kind::Hour23) {
            Some(h) => h,
            None => self.get(Kind::Hour12)? % 12 + 12 * self.get(Kind::AmPm)?,
        };
        out += &format!("{hour:02}:{:02}", self.get(Kind::Minute)?);
        let (second, milli) = (self.get(Kind::Second), self.get(Kind::Milli));
        // `datetime-local` нулевых секунд и хвостовых нулей их долей не пишет.
        let short = ty != "time";
        if let Some(ms) = milli.filter(|&ms| ms != 0 || !short) {
            let ms = format!("{ms:03}");
            let ms = if short { ms.trim_end_matches('0') } else { &ms };
            out += &format!(":{:02}.{ms}", second.unwrap_or(0));
        } else if let Some(s) = second.filter(|&s| s != 0 || !short) {
            out += &format!(":{s:02}");
        }
        Some(out)
    }
}

/// Правка поля `i`: сменился его видимый текст — значение элемента пересчитывается.
fn edit<'s, R>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, i: usize, f: impl FnOnce(&mut DateEdit) -> R) -> Option<R> {
    let mut e = load(cx, el)?;
    let was = e.fields.get(i)?.shown();
    let out = f(&mut e);
    let same = e.fields[i].shown() == was;
    save(cx, el, e);
    if !same {
        changed(cx, el);
    }
    Some(out)
}

/// `EditControlValueChanged`: новое значение элемента и `input`.
fn changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let Some(mut e) = load(cx, el) else { return };
    let value = forms::sanitize(cx, el, e.seen.ty, e.text().unwrap_or_default());
    if value == e.seen.value {
        return;
    }
    e.seen.value.clone_from(&value);
    save(cx, el, e);
    text_edit::set_by_user(cx, el, |s| s.value = value);
    forms::fire_bubbling(cx, el, "input", true);
}

/// Переход внутри элемента; набранное в покинутом поле записывается (`SetFocused(false)`).
fn go<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, to: Spot) {
    let Some(mut e) = load(cx, el) else { return };
    if e.spot == to {
        return;
    }
    let from = std::mem::replace(&mut e.spot, to);
    e.ahead = (None, String::new(), None);
    save(cx, el, e);
    leave(cx, el, from);
}

fn leave<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, from: Spot) {
    let Spot::Field(i) = from else { return };
    edit(cx, el, i, |e| {
        let typed = std::mem::take(&mut e.fields[i].typed);
        if let Ok(n) = typed.parse() {
            e.put(i, n);
        }
    });
}

/// Фокус ушёл с элемента: набранное записывается, следующий вход — в первое поле.
pub(crate) fn blurred<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let Some(doc) = crate::node::doc_of(cx, el) else { return };
    if el.rare(cx).is_none_or(|r| r.date_edit.get(cx).is_none())
        || focus::active_element(cx, doc).is_some_and(|a| Gc::ptr_eq(a, el))
    {
        return;
    }
    let Some(mut e) = load(cx, el) else { return };
    let from = std::mem::replace(&mut e.spot, Spot::Field(0));
    e.ahead = (None, String::new(), None);
    save(cx, el, e);
    leave(cx, el, from);
}

/// Год сейчас, по UTC.
fn current_year<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<i32> {
    let window = Node::owner_document(el, cx).and_then(|d| window_of(cx, d))?;
    let since = event_loop::now(cx).saturating_sub(window.time_origin(cx));
    let days = (window.wall_origin(cx) / 1000.0 + since.as_secs_f64()).div_euclid(86_400.0) as i64;
    // Год гражданского календаря, начатый в марте (Хиннант).
    let z = days + 719_468;
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let year = yoe + z.div_euclid(146_097) * 400 + i64::from(doy >= 306);
    i32::try_from(year).ok()
}

/// `keydown` или `keypress` (`press`) элемента; `time` — время события, мс. Возврат — обработано.
pub(crate) fn key<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, input: &KeyInput, press: bool, time: f64) -> bool {
    let Some(e) = load(cx, el) else { return false };
    let readonly = el.attribute(cx, "readonly").is_some();
    let key = input.key.as_str();
    let alt_down = key == "ArrowDown" && input.modifiers & MOD_ALT != 0;
    // Открытие календаря (`OpenPopupView`): сам он не строится.
    if !press && !readonly && (alt_down || key == "F4" || key == " ") {
        return true;
    }
    let Spot::Field(i) = e.spot else { return false };
    let Some(f) = e.fields.get(i) else { return false };
    if press {
        let Some(c) = input.text.chars().next().filter(|c| *c >= ' ' && !readonly) else { return false };
        if !f.symbols().is_empty() {
            edit(cx, el, i, |e| e.letter(i, c, time));
            return true;
        }
        if !c.is_ascii_digit() {
            return false;
        }
        if edit(cx, el, i, |e| e.digit(i, c)) == Some(true) && i + 1 < e.fields.len() {
            go(cx, el, Spot::Field(i + 1));
        }
        return true;
    }
    match key {
        "ArrowLeft" if i > 0 => go(cx, el, Spot::Field(i - 1)),
        "ArrowRight" if i + 1 < e.fields.len() => go(cx, el, Spot::Field(i + 1)),
        "ArrowUp" | "ArrowDown" if !readonly && !alt_down => {
            let year = current_year(cx, el).unwrap_or(YEARS.0);
            edit(cx, el, i, |e| e.step(i, key == "ArrowUp", year));
        }
        "Backspace" | "Delete" if !readonly => {
            edit(cx, el, i, |e| e.clear(i));
        }
        _ => return false,
    }
    true
}

/// Tab внутри элемента: соседнее поле, за последним — значок календаря. Возврат — перешли.
pub(crate) fn tab<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, forward: bool) -> bool {
    if html_element::is_disabled_form_control(cx, el) {
        return false;
    }
    let Some(e) = load(cx, el) else { return false };
    let last = e.fields.len() - 1;
    let to = match (e.spot, forward) {
        (Spot::Field(i), true) if i < last => Spot::Field(i + 1),
        // У `readonly` значок скрыт (`html.css`).
        (Spot::Field(_), true) if el.attribute(cx, "readonly").is_none() => Spot::Picker,
        (Spot::Field(i), false) if i > 0 => Spot::Field(i - 1),
        (Spot::Picker, false) => Spot::Field(last),
        _ => return false,
    };
    go(cx, el, to);
    true
}

/// Вход в элемент по Shift+Tab: последнее место внутри.
pub(crate) fn enter_backward<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let Some(e) = load(cx, el) else { return };
    let readonly = el.attribute(cx, "readonly").is_some();
    go(cx, el, if readonly { Spot::Field(e.fields.len() - 1) } else { Spot::Picker });
}

/// Нажатие левой кнопки в точке окна `at`: в фокусе поле под мышью, мимо полей — прежнее.
pub(crate) fn mouse_down<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, at: (f64, f64)) {
    if !is_date(cx, el) || html_element::is_disabled_form_control(cx, el) {
        return;
    }
    if let Some(spot) = spot_at(cx, el, at) {
        go(cx, el, spot);
    }
}

fn spot_at<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, at: (f64, f64)) -> Option<Spot> {
    let e = load(cx, el)?;
    let names = names(cx, el);
    let (x, _) = frame_geometry::from_parent(cx, el, at)?;
    let view = style::computed_style(cx, el)?;
    let window = Node::owner_document(el, cx).and_then(|d| window_of(cx, d))?;
    let measure = style::text_measure(window.profile()?);
    let measure = measure.as_ref().as_ref()?;
    let width = |s: &str| f64::from(measure.text_width(s, view.style()));
    let has = |k| e.fields.iter().any(|f| f.kind == k);
    let (mut left, mut i) = (0.0, 0);
    for p in parts(e.seen.ty, names, has(Kind::Second), has(Kind::Milli)) {
        match p {
            Part::Text(s) => left += width(s),
            Part::Field(kind) => {
                // `MaximumWidth`: наибольший текст и отступ 1px с обеих сторон.
                let right = left + widest(kind, e.seen.ty, names).iter().map(|s| width(s)).fold(0.0, f64::max) + 2.0;
                if x >= left && x < right {
                    return Some(Spot::Field(i));
                }
                (left, i) = (right, i + 1);
            }
        }
    }
    None
}

fn widest(kind: Kind, ty: &str, n: &Names) -> Vec<&'static str> {
    match kind {
        Kind::Year if matches!(ty, "month" | "week") => vec!["----", "275760"],
        Kind::Year => vec![n.empty[2], "275760"],
        Kind::Month => vec![n.empty[0], "12"],
        Kind::MonthName => [&["---------"], MONTHS.as_slice()].concat(),
        Kind::Day => vec![n.empty[1], "31"],
        Kind::Week => vec!["--", "53"],
        Kind::Hour12 => vec!["--", "12"],
        Kind::Hour23 => vec!["--", "23"],
        Kind::Minute | Kind::Second => vec!["--", "59"],
        Kind::Milli => vec!["---", "999"],
        Kind::AmPm => [&["--"], MERIDIEM.as_slice()].concat(),
    }
}
