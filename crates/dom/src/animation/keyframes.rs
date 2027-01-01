// Copyright 2013-2024 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из эталонной версии Chromium (`versions.toml`):
//   third_party/blink/renderer/core/animation/string_keyframe.cc
//   third_party/blink/renderer/core/animation/keyframe_effect_model.cc
//   third_party/blink/renderer/core/animation/interpolation_effect.cc
//   third_party/blink/renderer/core/animation/animation_input_helpers.cc (имена свойств)

//! Модель кадров эффекта (Web Animations §5.3): кадры с заданными значениями, вычисленные
//! смещения, интервалы по свойствам и выборка в `untra_style::AnimatedDecl`. Значения интерполирует
//! каскад (`style`), здесь — только какая пара кадров действует и в какой доле.

use std::sync::Arc;

use untra_css::{Context, DeclarationBlock, NameMatch, PropertyId, TimingFunction, Value};
use untra_style::{AnimatedDecl, AnimatedProp, AnimationOrigin, Composite};

use super::timing::evaluate;

/// Свойство кадра, как его задала страница (`StringKeyframe::PropertyResolver`).
#[derive(Clone, Debug)]
struct Input {
    /// Longhand, shorthand или `--*`.
    prop: AnimatedProp,
    /// `CssText` заданного значения.
    text: String,
    /// Longhand-ы значения; у shorthand — все.
    values: Vec<(AnimatedProp, Value)>,
}

impl Input {
    fn shorthand(&self) -> bool {
        matches!(self.prop, AnimatedProp::Standard(p) if p.is_shorthand())
    }

    /// `IsLogical`: у shorthand — если логический хоть один longhand.
    fn logical(&self) -> bool {
        self.values.iter().any(|(p, _)| matches!(p, AnimatedProp::Standard(p) if untra_style::is_logical(*p)))
    }

    /// `HasLowerPriority`: раньше — слабее.
    fn priority(&self) -> (bool, bool, usize) {
        let short = self.shorthand();
        (!short, !self.logical(), if short { usize::MAX - self.values.len() } else { 0 })
    }
}

/// Слияние кадров `@keyframes` (`CreateKeyframeEffectModel`, шаг 6): обход с конца; кадр
/// вливается в более поздний с тем же смещением, функцией времени и операцией. `frames` —
/// по возрастанию смещений.
pub(super) fn merge(mut frames: Vec<Keyframe>) -> Vec<Keyframe> {
    let count = frames.len();
    let mut merged = 0;
    let mut seen: Vec<AnimatedProp> = Vec::new();
    let mut last = None;
    for i in (0..count).rev() {
        let rule = frames[i].clone();
        if last != Some(rule.offset) {
            seen.clear();
            last = Some(rule.offset);
        }
        let same = |f: &Keyframe| f.offset == rule.offset && f.easing == rule.easing && f.composite == rule.composite;
        let existing = (i + merged + 1..count).find(|&j| same(&frames[j]));
        let target = match existing {
            Some(j) => {
                merged += 1;
                j
            }
            None => {
                let j = i + merged;
                frames[j] = rule.clone();
                j
            }
        };
        for input in rule.inputs {
            if seen.contains(&input.prop) {
                continue;
            }
            seen.push(input.prop.clone());
            if existing.is_some() {
                frames[target].replace(input);
            }
        }
    }
    frames.drain(..merged);
    frames
}

/// `StringKeyframe`.
#[derive(Clone, Debug)]
pub(crate) struct Keyframe {
    /// Заданное смещение; `None` — `null`.
    pub(crate) offset: Option<f64>,
    /// `computedOffset`, заполняет [`Keyframes::new`].
    pub(crate) computed: f64,
    pub(crate) easing: TimingFunction,
    /// `None` — `auto`: операция эффекта.
    pub(crate) composite: Option<Composite>,
    inputs: Vec<Input>,
}

/// `KeyframeAttributeToCSSProperty`: имя члена кадра → свойство.
pub(crate) fn property_of_attribute(name: &str, enabled: &dyn Fn(&str) -> bool) -> Option<AnimatedProp> {
    if name.len() >= 3 && name.starts_with("--") {
        return Some(AnimatedProp::Custom(Arc::from(name)));
    }
    let css_name = match name {
        "cssFloat" => "float".to_string(),
        "cssOffset" => "offset".to_string(),
        _ => {
            if name.starts_with('-') || name.starts_with(|c: char| c.is_ascii_uppercase()) {
                return None;
            }
            let mut out = String::with_capacity(name.len() + 4);
            for c in name.chars() {
                match c {
                    '-' => return None,
                    'A'..='Z' => {
                        out.push('-');
                        out.push(c.to_ascii_lowercase());
                    }
                    _ => out.push(c),
                }
            }
            out
        }
    };
    match PropertyId::parse_name(&css_name, enabled, false)? {
        NameMatch::Property(p) => Some(AnimatedProp::Standard(p.resolve())),
        NameMatch::Variable => None,
    }
}

/// `PropertyHandleToKeyframeAttribute`: свойство → имя члена кадра в `getKeyframes()`.
fn attribute_of_property(p: &AnimatedProp) -> &str {
    match p {
        AnimatedProp::Custom(name) => name,
        AnimatedProp::Standard(PropertyId::Float) => "cssFloat",
        AnimatedProp::Standard(PropertyId::Offset) => "cssOffset",
        AnimatedProp::Standard(p) => p.js_name(),
    }
}

/// Обратное `IsAnimationAffectingProperty`: на такое свойство анимация действует. Из shorthand-ов
/// `is_animation_affecting` (css_properties.json5) отмечены четыре.
pub(crate) fn animatable(p: &AnimatedProp) -> bool {
    match p {
        AnimatedProp::Custom(_) => true,
        AnimatedProp::Standard(
            PropertyId::All | PropertyId::Animation | PropertyId::AnimationRange | PropertyId::Transition,
        ) => false,
        AnimatedProp::Standard(p) => !untra_style::animation_affecting(*p),
    }
}

impl Keyframe {
    pub(crate) fn new(offset: Option<f64>, easing: TimingFunction, composite: Option<Composite>) -> Self {
        Keyframe { offset, computed: f64::NAN, easing, composite, inputs: Vec::new() }
    }

    /// `SetCSSProperty`: повторное свойство заменяет прежнее. `false` — значение не разобрано и
    /// в кадр не попало.
    pub(crate) fn set(&mut self, prop: AnimatedProp, text: &str, ctx: &Context) -> bool {
        let mut block = DeclarationBlock::new();
        let (text, values) = match &prop {
            AnimatedProp::Custom(name) => {
                if !block.set_custom(name, text, false, ctx) {
                    return false;
                }
                let Some(d) = block.custom_properties().next() else { return false };
                (d.value.css_text(), vec![(prop.clone(), d.value.clone())])
            }
            AnimatedProp::Standard(p) => {
                if !block.set(*p, text, false, ctx) {
                    return false;
                }
                let values = block.declarations().map(|d| (AnimatedProp::Standard(d.property), d.value.clone()));
                (block.value(*p, ctx.enabled), values.collect())
            }
        };
        self.replace(Input { prop, text, values });
        true
    }

    /// `SetCSSPropertyValue` разобранным значением longhand-а или `--*`.
    pub(crate) fn put(&mut self, prop: AnimatedProp, value: &Value) {
        let input = Input { text: value.css_text(), values: vec![(prop.clone(), value.clone())], prop };
        self.replace(input);
    }

    /// Текст вычисленного значения для `getKeyframes()`: в выборку такой кадр не идёт.
    pub(crate) fn put_text(&mut self, prop: AnimatedProp, text: String) {
        self.replace(Input { prop, text, values: Vec::new() });
    }

    fn replace(&mut self, input: Input) {
        match self.inputs.iter_mut().find(|i| i.prop == input.prop) {
            Some(old) => *old = input,
            None => self.inputs.push(input),
        }
    }

    /// Заданные свойства в порядке вставки.
    pub(crate) fn props(&self) -> impl Iterator<Item = &AnimatedProp> {
        self.inputs.iter().map(|i| &i.prop)
    }

    /// Убирает пользовательские свойства (`GetComputedKeyframes`: странице их не показывают).
    pub(crate) fn drop_custom(&mut self) {
        self.inputs.retain(|i| !matches!(i.prop, AnimatedProp::Custom(_)));
    }

    /// Члены свойств для `getKeyframes()`: имя и текст.
    pub(crate) fn attributes(&self) -> impl Iterator<Item = (&str, &str)> {
        hash_order(self.inputs.iter().map(|i| i.prop.clone()))
            .into_iter()
            .filter_map(|p| self.inputs.iter().find(|i| i.prop == p))
            .map(|i| (attribute_of_property(&i.prop), i.text.as_str()))
    }

    /// `EnsureCssPropertyMap`: значение каждого longhand после приоритетов — longhand сильнее
    /// shorthand, физическое сильнее логического, узкий shorthand сильнее широкого. Логические
    /// идут раньше физических: стек каскада накладывает их в этом порядке.
    fn longhands(&self) -> Vec<(AnimatedProp, Value)> {
        let mut sorted: Vec<&Input> = self.inputs.iter().collect();
        sorted.sort_by_key(|i| i.priority());
        let mut out: Vec<(AnimatedProp, Value)> = Vec::new();
        for (p, v) in sorted.into_iter().flat_map(|i| &i.values) {
            if !animatable(p) {
                continue;
            }
            out.retain(|(old, _)| old != p);
            out.push((p.clone(), v.clone()));
        }
        out
    }
}

/// `GetComputedOffsets` (§5.3.3 «compute missing keyframe offsets») без смещений таймлайна.
fn compute_offsets(frames: &mut [Keyframe]) {
    for f in frames.iter_mut() {
        f.computed = f.offset.unwrap_or(f64::NAN);
    }
    let Some(last) = frames.last_mut() else { return };
    if last.offset.is_none() {
        last.computed = 1.0;
    }
    if frames[0].computed.is_nan() {
        frames[0].computed = 0.0;
    }
    let mut from = 0;
    for i in 1..frames.len() {
        let end = frames[i].computed;
        if end.is_nan() {
            continue;
        }
        let start = frames[from].computed;
        for j in 1..i - from {
            frames[from + j].computed = start + (end - start) * j as f64 / (i - from) as f64;
        }
        from = i;
    }
}

/// Кадр одного свойства (`PropertySpecificKeyframe`); `value: None` — нейтральный.
#[derive(Clone, Debug)]
struct Point {
    offset: f64,
    easing: TimingFunction,
    value: Option<Value>,
    composite: Composite,
}

/// `KeyframeEffectModelBase`: кадры и их раскладка по свойствам.
#[derive(Clone, Debug, Default)]
pub(crate) struct Keyframes {
    frames: Vec<Keyframe>,
    composite: Composite,
    /// `default_keyframe_easing_`: функция нейтрального кадра, если кадра 0 нет; `None` — linear.
    easing: Option<TimingFunction>,
    groups: Vec<(AnimatedProp, Vec<Point>)>,
}

impl Keyframes {
    pub(crate) fn new(frames: Vec<Keyframe>, composite: Composite) -> Self {
        Self::with_easing(frames, composite, None)
    }

    /// `CssKeyframeEffectModel`: `easing` — функция времени анимации.
    pub(crate) fn with_easing(mut frames: Vec<Keyframe>, composite: Composite, easing: Option<TimingFunction>) -> Self {
        compute_offsets(&mut frames);
        let groups = groups(&frames, composite, easing.as_ref());
        Keyframes { frames, composite, easing, groups }
    }

    pub(crate) fn frames(&self) -> &[Keyframe] {
        &self.frames
    }

    /// Функция времени анимации; есть только у кадров `@keyframes`.
    pub(crate) fn easing(&self) -> Option<&TimingFunction> {
        self.easing.as_ref()
    }

    pub(crate) fn composite(&self) -> Composite {
        self.composite
    }

    pub(crate) fn set_composite(&mut self, composite: Composite) {
        self.composite = composite;
        self.groups = groups(&self.frames, composite, self.easing.as_ref());
    }

    /// `KeyframeEffectModelBase::Properties`.
    pub(crate) fn properties(&self) -> impl Iterator<Item = &AnimatedProp> {
        self.groups.iter().map(|(p, _)| p)
    }

    /// `KeyframeProperties::UniqueProperties` в порядке обхода: виден странице в тексте `style`
    /// после `commitStyles`. Множества Blink — кадра, групп и итога — вставляются друг в друга.
    pub(crate) fn unique_properties(&self) -> Vec<AnimatedProp> {
        let frames = self.frames.iter().filter(|f| f.computed.is_finite());
        let groups = hash_order(frames.flat_map(|f| hash_order(f.longhands().into_iter().map(|(p, _)| p))));
        hash_order(groups)
    }

    /// `KeyframeEffectModelBase::Sample`: действующая пара кадров каждого свойства при доле
    /// итерации `progress`; `left` — `LimitDirection::LEFT` функций времени кадров.
    pub(crate) fn sample(&self, progress: f64, left: bool) -> Vec<AnimatedDecl> {
        self.groups.iter().filter_map(|(prop, points)| sample(prop, points, progress, left)).collect()
    }
}

/// Порядок обхода `HashSet<PropertyHandle>` после вставок по порядку `props` (Blink
/// `wtf/hash_table.h`): хеш свойства — `CSSPropertyID`, таблица от 8 ячеек удваивается при
/// заполнении наполовину, пробы — с растущим шагом. Хеша имён пользовательских свойств нет:
/// они — после остальных, в порядке вставки (долг SPEC).
fn hash_order(props: impl IntoIterator<Item = AnimatedProp>) -> Vec<AnimatedProp> {
    fn insert(table: &mut [Option<PropertyId>], p: PropertyId) -> bool {
        let mask = table.len() - 1;
        // `CSSPropertyID` на 2 больше плотного индекса.
        let mut i = (p.index() + 2) & mask;
        let mut probe = 0;
        while let Some(old) = table[i] {
            if old == p {
                return false;
            }
            probe += 1;
            i = (i + probe) & mask;
        }
        table[i] = Some(p);
        true
    }
    let mut table = vec![None; 8];
    let mut count = 0;
    let mut custom = Vec::new();
    for prop in props {
        match prop {
            AnimatedProp::Standard(p) => {
                if insert(&mut table, p) {
                    count += 1;
                    if count * 2 >= table.len() {
                        let mut larger = vec![None; table.len() * 2];
                        for old in table.into_iter().flatten() {
                            insert(&mut larger, old);
                        }
                        table = larger;
                    }
                }
            }
            AnimatedProp::Custom(_) => {
                if !custom.contains(&prop) {
                    custom.push(prop);
                }
            }
        }
    }
    table.into_iter().flatten().map(AnimatedProp::Standard).chain(custom).collect()
}

/// `EnsureKeyframeGroups`.
fn groups(frames: &[Keyframe], composite: Composite, easing: Option<&TimingFunction>) -> Vec<(AnimatedProp, Vec<Point>)> {
    let mut out: Vec<(AnimatedProp, Vec<Point>)> = Vec::new();
    let mut zero_easing = easing.cloned().unwrap_or_else(TimingFunction::linear);
    for f in frames {
        if f.computed == 0.0 {
            zero_easing = f.easing.clone();
        }
        for (prop, value) in f.longhands() {
            let point = Point {
                offset: f.computed,
                easing: f.easing.clone(),
                value: Some(value),
                composite: f.composite.unwrap_or(composite),
            };
            match out.iter_mut().find(|(p, _)| *p == prop) {
                Some((_, points)) => points.push(point),
                None => out.push((prop, vec![point])),
            }
        }
    }
    let neutral = |offset, easing| Point { offset, easing, value: None, composite: Composite::Add };
    for (_, points) in &mut out {
        // `AddSyntheticKeyframeIfRequired`.
        if points[0].offset > 0.0 {
            points.insert(0, neutral(0.0, zero_easing.clone()));
        }
        if points[points.len() - 1].offset < 1.0 {
            points.push(neutral(1.0, TimingFunction::linear()));
        }
        // `RemoveRedundantKeyframes`.
        for i in (1..points.len() - 1).rev() {
            if points[i - 1].offset == points[i].offset && points[i + 1].offset == points[i].offset {
                points.remove(i);
            }
        }
    }
    // Логическое свойство раньше физического: победу физического решает порядок стека.
    out.sort_by_key(|(p, _)| !matches!(p, AnimatedProp::Standard(p) if untra_style::is_logical(*p)));
    out
}

/// `EnsureInterpolationEffectPopulated` и `InterpolationEffect::GetActiveInterpolations` для
/// одного свойства.
fn sample(prop: &AnimatedProp, points: &[Point], progress: f64, left: bool) -> Option<AnimatedDecl> {
    let last = points.len() - 2;
    for i in 0..=last {
        let (mut start, mut end) = (i, i + 1);
        let (mut from, mut to) = (points[start].offset, points[end].offset);
        if i == 0 {
            from = f64::NEG_INFINITY;
            if points[end].offset == 0.0 {
                end = start;
            }
        }
        if i == last {
            to = f64::INFINITY;
            if points[start].offset == 1.0 {
                start = end;
            }
        }
        if !(progress >= from && progress < to) {
            continue;
        }
        let (a, b) = (&points[start], &points[end]);
        let length = b.offset - a.offset;
        let local = if length == 0.0 { 0.0 } else { (progress - a.offset) / length };
        return Some(AnimatedDecl {
            prop: prop.clone(),
            from: a.value.clone(),
            to: b.value.clone(),
            from_composite: a.composite,
            to_composite: b.composite,
            fraction: evaluate(&a.easing, local, left),
            origin: AnimationOrigin::Animation,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(_: &str) -> bool {
        true
    }

    /// Порядок свойств в `style` после `commitStyles` — замер Chrome for Testing эталонной версии.
    #[test]
    fn unique_properties_order_matches_chrome() {
        for (props, want) in [
            (&["height", "width"][..], &["width", "height"][..]),
            (&["color", "display", "z-index"], &["color", "display", "z-index"]),
            (&["left", "margin-top", "padding-top", "top"], &["left", "margin-top", "padding-top", "top"]),
            (&["color", "margin-left", "transform", "width"], &["width", "transform", "margin-left", "color"]),
            (
                &["bottom", "height", "left", "margin", "opacity", "padding-top", "right", "top", "width", "z-index"],
                &["right", "margin", "padding-top", "opacity", "top", "width", "bottom", "height", "left", "z-index"],
            ),
        ] {
            let props = props.iter().map(|n| AnimatedProp::Standard(PropertyId::from_name(n).expect(n)));
            let got: Vec<_> = hash_order(props)
                .into_iter()
                .map(|p| match p {
                    AnimatedProp::Standard(p) => p.name().to_string(),
                    AnimatedProp::Custom(n) => n.to_string(),
                })
                .collect();
            assert_eq!(got, want);
        }
    }

    const CTX: Context<'static> = Context { enabled: &on, ua_sheet: false, quirks: false };

    fn frame(offset: Option<f64>, props: &[(&str, &str)]) -> Keyframe {
        let mut k = Keyframe::new(offset, TimingFunction::linear(), None);
        for (name, text) in props {
            assert!(k.set(property_of_attribute(name, &on).expect(name), text, &CTX), "{name}: {text}");
        }
        k
    }

    fn text(v: &Option<Value>) -> String {
        v.as_ref().map_or("нейтральный".into(), |v| v.css_text())
    }

    /// Недостающие смещения — поровну между заданными.
    #[test]
    fn missing_offsets_are_spaced_evenly() {
        let k = Keyframes::new([None, None, Some(0.8), None, None].map(|o| frame(o, &[])).to_vec(), Composite::Replace);
        let got: Vec<f64> = k.frames().iter().map(|f| f.computed).collect();
        assert_eq!(got, [0.0, 0.4, 0.8, 0.9, 1.0]);
        let one = Keyframes::new(vec![frame(None, &[])], Composite::Replace);
        assert_eq!(one.frames()[0].computed, 1.0);
    }

    /// Одиночный кадр дополняется нейтральным на другом конце.
    #[test]
    fn single_keyframe_gets_neutral_start() {
        let k = Keyframes::new(vec![frame(None, &[("opacity", "0.5")])], Composite::Replace);
        let d = k.sample(0.25, false);
        assert_eq!(d.len(), 1);
        assert_eq!((text(&d[0].from), text(&d[0].to), d[0].fraction), ("нейтральный".into(), "0.5".into(), 0.25));
        assert_eq!(d[0].from_composite, Composite::Add);
    }

    /// Интервал выбирается по доле; вне [0, 1] действует крайний.
    #[test]
    fn active_pair_follows_progress() {
        let frames = vec![
            frame(Some(0.0), &[("opacity", "0")]),
            frame(Some(0.5), &[("opacity", "0.2")]),
            frame(Some(1.0), &[("opacity", "1")]),
        ];
        let k = Keyframes::new(frames, Composite::Replace);
        let at = |p: f64| {
            let d = k.sample(p, false).remove(0);
            (text(&d.from), text(&d.to), d.fraction)
        };
        assert_eq!(at(0.25), ("0".into(), "0.2".into(), 0.5));
        assert_eq!(at(0.5), ("0.2".into(), "1".into(), 0.0));
        assert_eq!(at(-0.5), ("0".into(), "0.2".into(), -1.0));
        assert_eq!(at(1.5), ("0.2".into(), "1".into(), 2.0));
    }

    /// Longhand сильнее shorthand при любом порядке записи.
    #[test]
    fn longhand_beats_shorthand() {
        let k = Keyframes::new(vec![frame(None, &[("marginLeft", "7px"), ("margin", "1px")])], Composite::Replace);
        let left = AnimatedProp::Standard(PropertyId::MarginLeft);
        let d = k.sample(1.0, false).into_iter().find(|d| d.prop == left).expect("margin-left");
        assert_eq!(text(&d.to), "7px");
        let names: Vec<_> = k.frames()[0].attributes().map(|(n, t)| format!("{n}={t}")).collect();
        assert_eq!(names, ["margin=1px", "marginLeft=7px"]);
    }

    /// Имена членов кадра — по замеру CfT 157.
    #[test]
    fn attribute_names_match_chrome() {
        let ok = |n: &str| property_of_attribute(n, &on).is_some_and(|p| animatable(&p));
        for n in ["cssFloat", "fontSize", "cssOffset", "display", "zoom", "visibility", "--x"] {
            assert!(ok(n), "{n}");
        }
        for n in [
            "css-float", "Opacity", "font-size", "WebkitTransform", "direction", "writingMode", "animationName",
            "transitionDuration", "willChange", "contain",
        ] {
            assert!(!ok(n), "{n}");
        }
    }
}
