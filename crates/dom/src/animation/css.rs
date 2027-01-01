// Copyright 2013-2024 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из эталонной версии Chromium (`versions.toml`):
//   third_party/blink/renderer/core/animation/css/css_animations.cc
//   third_party/blink/renderer/core/animation/css/css_animation_data.cc
//   third_party/blink/renderer/core/animation/css/css_animation.cc
//   third_party/blink/renderer/core/css/resolver/scoped_style_resolver.cc (KeyframesRulesForAnimation)

//! CSS Animations: `@keyframes` документа и связь `animation-*` вычисленного стиля с
//! анимациями (`CSSAnimations::CalculateAnimationUpdate`, `MaybeApplyPendingUpdate`).
//!
//! Blink считает обновление при пересчёте стиля элемента и применяет после него; здесь стиль
//! пересчитывает каскад, поэтому обновление — отдельный проход ([`update`]) перед каждым чтением
//! стиля и в конце кадра. Проход без смены стилей ничего не делает ([`DocCss::key`]).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use untra_css::{self as css, Context, MediaEnv, PropertyId, Rule, TimingFunction, Value, ValueId};
use untra_js::{Gc, MemberVec, Scope, Trace};
use untra_style::{AnimatedProp, Composite, ComputedStyle, Pseudo};

use super::effect::{self, KeyframeEffect};
use super::event::Delegate;
use super::keyframes::{self, Keyframe, Keyframes};
use super::playback::{self, Animation, PlayState, Reason, Rewind};
use super::timeline::{self, Bag, DocumentTimeline};
use super::timing::{Direction, Fill, Timing};
use crate::node::Node;
use crate::sheets::Parsed;

// ---------- @keyframes ----------

/// Состояние дерева, таблиц, псевдоклассов и окна, с которым сверен документ.
pub(crate) type Key = (u64, u64, u64, (u32, u32));

/// Таблица автора: содержимое, атрибут `media`, область дерева.
pub(crate) type Source = (Arc<Parsed>, Option<String>, u32);

/// Правило `@keyframes`: таблица и путь к нему по вложенным правилам.
struct Entry {
    sheet: Arc<css::StyleSheet>,
    path: Vec<usize>,
}

/// CSS-анимации документа: действующие `@keyframes` и последний проход.
#[derive(Default)]
pub(crate) struct DocCss {
    /// Состояние, для которого проход уже ничего не изменил.
    pub(crate) key: Option<Key>,
    /// То же для неполных проходов: состояние и элементы, сверенные вместе с предками.
    checked: (Option<Key>, HashSet<u32>),
    /// Проход идёт: вложенные чтения стиля его не начинают.
    pub(crate) busy: bool,
    /// В документе встречен `animation-name`. Носителей помнит [`super::watch::Watch`].
    pub(crate) named: bool,
    sources: Vec<Source>,
    /// Номер смены таблиц ресурсов: таблицы `@import` в `sources` не видны.
    sheets: u64,
    env: Option<MediaEnv>,
    /// Ключ — область дерева и имя.
    rules: HashMap<(u32, String), Entry>,
    /// Номер сборки `rules` (`StyleRuleKeyframes::Version`): при другом номере сравнивается
    /// текст правила.
    epoch: u64,
    /// Псевдоэлементы, убранные своей анимацией (`Element::UpdatePseudoElement` →
    /// `ClearPseudoElement`): элемент, псевдоэлемент и базовый стиль псевдоэлемента в тот момент.
    cleared: HashMap<u32, Vec<(Pseudo, Arc<ComputedStyle>)>>,
}

impl DocCss {
    /// Отдаёт состояние проходу; до его конца документ занят.
    pub(crate) fn take(&mut self) -> DocCss {
        std::mem::replace(self, DocCss { busy: true, ..DocCss::default() })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Элемент `idx` уже сверен при состоянии `key`, и сверка ничего не изменила.
    pub(crate) fn is_checked(&self, key: Key, idx: u32) -> bool {
        self.checked.0 == Some(key) && self.checked.1.contains(&idx)
    }

    /// Конец прохода при состоянии `key`; `None` — сверку нужно повторить. `visited` — как в
    /// [`Pass::visited`].
    pub(crate) fn settle(&mut self, key: Option<Key>, visited: Option<Vec<u32>>) {
        self.key = key.filter(|_| visited.is_none());
        let checked = key.zip(visited);
        if self.checked.0 != checked.as_ref().map(|(k, _)| *k) {
            self.checked = (key.filter(|_| checked.is_some()), HashSet::new());
        }
        if let Some((_, v)) = checked {
            self.checked.1.extend(v);
        }
    }

    /// Собирает `@keyframes` заново, если изменились таблицы или среда медиазапросов.
    pub(crate) fn refresh(
        &mut self,
        w: &crate::Window,
        sources: Vec<Source>,
        sheets: u64,
        env: &MediaEnv,
        ctx: &Context,
    ) {
        let same = self.sheets == sheets
            && self.env.as_ref() == Some(env)
            && self.sources.len() == sources.len()
            && self.sources.iter().zip(&sources).all(|(a, b)| Arc::ptr_eq(&a.0, &b.0) && a.1 == b.1 && a.2 == b.2);
        if same {
            return;
        }
        let mut scopes: HashMap<u32, Found> = HashMap::new();
        for (sheet, media, scope) in &sources {
            let on = match media.as_deref() {
                Some(m) if !m.trim().is_empty() => css::MediaList::parse(m, ctx).matches(env),
                _ => true,
            };
            if on {
                scopes.entry(*scope).or_default().sheet(w, sheet, env, 0, &mut Vec::new());
            }
        }
        self.rules.clear();
        for (scope, found) in scopes {
            found.resolve(scope, &mut self.rules);
        }
        self.sources = sources;
        self.sheets = sheets;
        self.env = Some(env.clone());
        self.epoch += 1;
    }

    /// Псевдоэлемент `pseudo` элемента `idx` убран своей анимацией, и его стиль с тех пор тот же.
    /// Blink заводит псевдоэлемент заново (и с ним анимации) лишь при пересчёте стиля элемента;
    /// здесь пересчёт без смены значений не отличить от его отсутствия.
    pub(crate) fn cleared(&self, idx: u32, pseudo: Pseudo, base: &ComputedStyle) -> bool {
        self.cleared.get(&idx).is_some_and(|own| own.iter().any(|(p, s)| *p == pseudo && **s == *base))
    }

    /// Элементы памяти убранных псевдоэлементов ([`DocCss::cleared`]).
    pub(crate) fn cleared_elements(&self) -> impl ExactSizeIterator<Item = u32> + '_ {
        self.cleared.keys().copied()
    }

    /// Элемент `idx` снят: его убранные псевдоэлементы забыты.
    pub(crate) fn forget(&mut self, idx: u32) {
        self.cleared.remove(&idx);
    }

    /// Номера элементов сменились: `to` — новый номер, `None` — элемент снят.
    pub(crate) fn renumber(&mut self, to: impl Fn(u32) -> Option<u32>) {
        self.cleared = std::mem::take(&mut self.cleared).into_iter().filter_map(|(i, own)| Some((to(i)?, own))).collect();
    }

    /// `StyleResolver::FindKeyframesRule`: области `scopes` по убыванию силы.
    fn find(&self, scopes: [Option<u32>; 2], name: &str) -> Option<&css::KeyframesRule> {
        let name = name.to_string();
        let entry = scopes.into_iter().flatten().find_map(|s| self.rules.get(&(s, name.clone())))?;
        rule_at(&entry.sheet.rules, &entry.path)
    }
}

/// Правила внутри правила-группы.
fn inner(rule: &Rule) -> Option<&[Rule]> {
    match rule {
        Rule::Media(m) => Some(&m.rules),
        Rule::Supports(s) => Some(&s.rules),
        Rule::LayerBlock(b) => Some(&b.rules),
        Rule::Unparsed(u) => match (u.container(), u.scope()) {
            (Some(c), _) => Some(&c.rules),
            (None, Some(s)) => Some(&s.rules),
            _ => None,
        },
        _ => None,
    }
}

/// Правило — `@keyframes` или группа с ним.
pub(crate) fn has_keyframes(rule: &Rule) -> bool {
    match rule {
        Rule::Unparsed(u) if u.keyframes().is_some() => true,
        _ => inner(rule).is_some_and(|r| r.iter().any(has_keyframes)),
    }
}

/// Есть ли `@keyframes` в таблице или её пришедших `@import`, при любой среде.
pub(crate) fn sheet_has_keyframes(w: &crate::Window, sheet: &Arc<Parsed>) -> bool {
    let mut seen = HashSet::new();
    let mut todo = vec![sheet.clone()];
    while let Some(p) = todo.pop() {
        if p.sheet.rules.iter().any(has_keyframes) {
            return true;
        }
        for i in p.imports.iter().flatten().filter(|i| seen.insert(i.key().to_owned())) {
            todo.extend(w.with_sheets(|s| s.parsed(i.key())));
        }
    }
    false
}

fn rule_at<'a>(rules: &'a [Rule], path: &[usize]) -> Option<&'a css::KeyframesRule> {
    let (first, rest) = path.split_first()?;
    let rule = rules.get(*first)?;
    match rule {
        Rule::Unparsed(u) if rest.is_empty() => u.keyframes(),
        _ => rule_at(inner(rule)?, rest),
    }
}

/// Каскадный слой области: имя, родитель и подслои по порядку появления.
#[derive(Default)]
struct Layer {
    name: String,
    children: Vec<usize>,
}

/// Правила одной области дерева до разбора порядка слоёв.
struct Found {
    /// Слой 0 — вне слоёв.
    layers: Vec<Layer>,
    /// Имя, слой, `@-webkit-keyframes`, правило.
    rules: Vec<(String, usize, bool, Entry)>,
}

impl Default for Found {
    fn default() -> Self {
        Found { layers: vec![Layer::default()], rules: Vec::new() }
    }
}

impl Found {
    /// `CascadeLayer::GetOrAddSubLayer`; пустое имя — новый анонимный слой.
    fn layer(&mut self, at: usize, name: &[String]) -> usize {
        if name.is_empty() {
            return self.add(at, String::new());
        }
        let mut at = at;
        for part in name {
            let known = self.layers[at].children.iter().copied().find(|&c| self.layers[c].name == *part);
            at = known.unwrap_or_else(|| self.add(at, part.clone()));
        }
        at
    }

    fn add(&mut self, at: usize, name: String) -> usize {
        self.layers.push(Layer { name, children: Vec::new() });
        let new = self.layers.len() - 1;
        self.layers[at].children.push(new);
        new
    }

    /// Таблица и её `@import` в слое `layer`; `chain` — адреса таблиц-предков.
    fn sheet(&mut self, w: &crate::Window, sheet: &Parsed, env: &MediaEnv, layer: usize, chain: &mut Vec<String>) {
        let mut imports = sheet.imports.iter();
        for (i, rule) in sheet.sheet.rules.iter().enumerate() {
            let Rule::Import(import) = rule else {
                self.rule(&sheet.sheet, rule, &mut vec![i], env, layer);
                continue;
            };
            let target = imports.next().and_then(Option::as_ref);
            if !import.supported || !import.media.matches(env) {
                continue;
            }
            let layer = match &import.layer {
                Some(name) => self.layer(layer, name),
                None => layer,
            };
            let Some(child) = target.and_then(|t| w.with_sheets(|s| s.parsed(&t.key))) else { continue };
            let url = child.url.split('#').next().unwrap_or_default().to_owned();
            if chain.contains(&url) {
                continue;
            }
            chain.push(url);
            self.sheet(w, &child, env, layer, chain);
            chain.pop();
        }
    }

    fn rule(&mut self, sheet: &Arc<css::StyleSheet>, rule: &Rule, path: &mut Vec<usize>, env: &MediaEnv, layer: usize) {
        let layer = match rule {
            Rule::LayerStatement(names) => {
                for name in names {
                    self.layer(layer, name);
                }
                return;
            }
            Rule::Media(m) if !m.media.matches(env) => return,
            Rule::Supports(s) if !s.supported => return,
            Rule::LayerBlock(b) => self.layer(layer, &b.name),
            Rule::Unparsed(u) => {
                if let Some(k) = u.keyframes() {
                    let entry = Entry { sheet: sheet.clone(), path: path.clone() };
                    self.rules.push((k.name().to_string(), layer, k.is_vendor_prefixed(), entry));
                    return;
                }
                layer
            }
            _ => layer,
        };
        for (i, rule) in inner(rule).unwrap_or_default().iter().enumerate() {
            path.push(i);
            self.rule(sheet, rule, path, env, layer);
            path.pop();
        }
    }

    /// `ScopedStyleResolver::AddKeyframeStyle`: правило без префикса сильнее
    /// `@-webkit-keyframes`, затем — порядок слоёв, затем — последнее.
    fn resolve(self, scope: u32, out: &mut HashMap<(u32, String), Entry>) {
        let mut order = vec![0; self.layers.len()];
        let mut next = 0;
        number(&self.layers, 0, &mut order, &mut next);
        let mut best: HashMap<String, (bool, usize)> = HashMap::new();
        for (name, layer, prefixed, entry) in self.rules {
            let rank = order[layer];
            let wins = match best.get(&name) {
                None => true,
                Some(&(old, _)) if old != prefixed => old,
                Some(&(_, old)) => rank >= old,
            };
            if wins {
                best.insert(name.clone(), (prefixed, rank));
                out.insert((scope, name), entry);
            }
        }
    }
}

/// `CascadeLayerMap`: подслои слабее своего слоя, вне слоёв — сильнее всех.
fn number(layers: &[Layer], at: usize, order: &mut [usize], next: &mut usize) {
    for &c in &layers[at].children {
        number(layers, c, order, next);
    }
    order[at] = *next;
    *next += 1;
}

// ---------- свойства animation-* ----------

/// Список значения свойства; пусто — начальное значение.
fn list(style: &ComputedStyle, prop: PropertyId) -> Vec<Value> {
    match style.get(prop) {
        Some(Value::List(css::Sep::Comma, items)) => items.clone(),
        Some(v) => vec![v.clone()],
        None => Vec::new(),
    }
}

/// `CSSTimingData::GetRepeated`.
fn repeated(list: &[Value], i: usize) -> Option<&Value> {
    if list.is_empty() { None } else { list.get(i % list.len()) }
}

/// Секунды.
fn time(v: &Value) -> Option<f64> {
    match v {
        Value::Numeric(x, css::Unit::Time(unit)) => Some(if *unit == "ms" { x / 1000.0 } else { *x }),
        Value::Math(m) => m.value_if_known(),
        _ => None,
    }
}

/// `animation-*` вычисленного стиля (`CSSAnimationData`).
struct Data {
    names: Vec<Value>,
    delay: Vec<Value>,
    duration: Vec<Value>,
    iterations: Vec<Value>,
    direction: Vec<Value>,
    fill: Vec<Value>,
    easing: Vec<Value>,
    composition: Vec<Value>,
    timeline: Vec<Value>,
    /// `PlayStateList`: остановлена.
    paused: Vec<bool>,
}

/// `animation-name` стиля называет хоть одну анимацию.
pub(crate) fn named(style: &ComputedStyle) -> bool {
    list(style, PropertyId::AnimationName).iter().any(|v| name_of(v).is_some())
}

fn name_of(v: &Value) -> Option<&str> {
    match v {
        Value::CustomIdent(s) | Value::String(s) => Some(s),
        _ => None,
    }
}

fn composite(v: Option<&Value>) -> Composite {
    match v {
        Some(Value::Ident(ValueId::Add)) => Composite::Add,
        Some(Value::Ident(ValueId::Accumulate)) => Composite::Accumulate,
        _ => Composite::Replace,
    }
}

impl Data {
    fn of(style: &ComputedStyle) -> Data {
        let paused = list(style, PropertyId::AnimationPlayState);
        let paused: Vec<bool> = paused.iter().map(|v| matches!(v, Value::Ident(ValueId::Paused))).collect();
        Data {
            names: list(style, PropertyId::AnimationName),
            delay: list(style, PropertyId::AnimationDelay),
            duration: list(style, PropertyId::AnimationDuration),
            iterations: list(style, PropertyId::AnimationIterationCount),
            direction: list(style, PropertyId::AnimationDirection),
            fill: list(style, PropertyId::AnimationFillMode),
            easing: list(style, PropertyId::AnimationTimingFunction),
            composition: list(style, PropertyId::AnimationComposition),
            timeline: list(style, PropertyId::AnimationTimeline),
            paused: if paused.is_empty() { vec![false] } else { paused },
        }
    }

    /// `ConvertToTiming`.
    fn timing(&self, i: usize) -> Timing {
        Timing {
            delay: repeated(&self.delay, i).and_then(time).unwrap_or(0.0),
            end_delay: 0.0,
            fill: match repeated(&self.fill, i) {
                Some(Value::Ident(ValueId::Forwards)) => Fill::Forwards,
                Some(Value::Ident(ValueId::Backwards)) => Fill::Backwards,
                Some(Value::Ident(ValueId::Both)) => Fill::Both,
                _ => Fill::None,
            },
            iteration_start: 0.0,
            iterations: match repeated(&self.iterations, i) {
                Some(Value::Ident(ValueId::Infinite)) => f64::INFINITY,
                Some(Value::Numeric(x, _)) => *x,
                Some(Value::Math(m)) => m.value_if_known().unwrap_or(1.0),
                _ => 1.0,
            },
            duration: repeated(&self.duration, i).and_then(time),
            direction: match repeated(&self.direction, i) {
                Some(Value::Ident(ValueId::Reverse)) => Direction::Reverse,
                Some(Value::Ident(ValueId::Alternate)) => Direction::Alternate,
                Some(Value::Ident(ValueId::AlternateReverse)) => Direction::AlternateReverse,
                _ => Direction::Normal,
            },
            easing: self.easing(i),
        }
    }

    fn easing(&self, i: usize) -> TimingFunction {
        repeated(&self.easing, i).and_then(TimingFunction::from_value).unwrap_or_else(TimingFunction::initial)
    }
}

// ---------- кадры ----------

/// `ProcessKeyframesRule` и `CreateKeyframeEffectModel`. `easing` — функция времени анимации:
/// она действует в каждом кадре без своей.
fn model(rule: &css::KeyframesRule, easing: &TimingFunction, parent: Option<&ComputedStyle>, composition: Composite) -> Keyframes {
    let mut frames = Vec::new();
    for k in rule.keyframes() {
        // Именованные диапазоны действуют только на таймлайнах прокрутки.
        let mut keys = k.keys().iter().filter(|key| key.range.is_none());
        let Some(first) = keys.next() else { continue };
        let mut frame = Keyframe::new(Some(first.offset), easing.clone(), None);
        let block = k.declarations();
        for d in block.declarations().filter(|d| !d.important) {
            let single = match &d.value {
                Value::List(_, items) => items.first().unwrap_or(&d.value),
                v => v,
            };
            match d.property {
                PropertyId::AnimationComposition => frame.composite = Some(composite(Some(single))),
                PropertyId::AnimationTimingFunction => {
                    frame.easing = match single {
                        Value::Ident(ValueId::Inherit) => {
                            parent.map_or_else(TimingFunction::initial, |p| Data::of(p).easing(0))
                        }
                        v if v.is_css_wide() => TimingFunction::initial(),
                        v => TimingFunction::from_value(v).unwrap_or_else(|| easing.clone()),
                    };
                }
                p => {
                    let p = AnimatedProp::Standard(p);
                    if keyframes::animatable(&p) {
                        frame.put(p, &d.value);
                    }
                }
            }
        }
        for d in block.custom_properties().filter(|d| !d.important) {
            frame.put(AnimatedProp::Custom(Arc::from(&*d.name)), &d.value);
        }
        let others: Vec<f64> = keys.map(|key| key.offset).collect();
        for offset in others {
            let mut copy = frame.clone();
            copy.offset = Some(offset);
            frames.push(copy);
        }
        frames.push(frame);
    }
    frames.sort_by(|a, b| a.offset.unwrap_or(0.0).total_cmp(&b.offset.unwrap_or(0.0)));
    Keyframes::with_easing(keyframes::merge(frames), composition, Some(easing.clone()))
}

/// `CssKeyframeEffectModel::GetComputedKeyframes`: кадры `getKeyframes()` с недостающими
/// крайними значениями — из стиля `base` без анимаций; без пользовательских свойств (недостающий
/// крайний кадр заводят и они). `easing` — функция времени крайних кадров.
fn computed_frames(frames: &[Keyframe], easing: &TimingFunction, base: impl Fn(PropertyId) -> Option<String>) -> Vec<Keyframe> {
    let mut out = frames.to_vec();
    for f in &mut out {
        f.drop_custom();
    }
    let mut all: Vec<AnimatedProp> = Vec::new();
    for p in frames.iter().flat_map(Keyframe::props) {
        if !all.contains(p) {
            all.push(p.clone());
        }
    }
    for edge in [0.0, 1.0] {
        let at_edge = |f: &&Keyframe| if edge == 0.0 { f.computed <= 0.0 } else { f.computed >= 1.0 };
        let have: HashSet<AnimatedProp> = out.iter().filter(at_edge).flat_map(Keyframe::props).cloned().collect();
        if have.len() >= all.len() {
            continue;
        }
        let i = edge_frame(&mut out, edge, easing);
        for p in all.iter().filter(|p| !have.contains(*p)) {
            if let AnimatedProp::Standard(id) = p {
                out[i].put_text(p.clone(), base(*id).unwrap_or_default());
            }
        }
    }
    out
}

/// Кадры `getKeyframes()` эффекта; у кадров `@keyframes` — вычисленные.
pub(super) fn keyframes_of<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, KeyframeEffect>) -> Vec<Keyframe> {
    flush_effect(cx, e);
    let (frames, rule) = effect::with_frames(cx, e, |f| (f.frames().to_vec(), f.easing().cloned()));
    let (Some(easing), Some(el)) = (rule, effect::target(cx, e)) else { return frames };
    let view = match effect::pseudo(cx, e) {
        None => crate::style::computed_style(cx, el),
        Some((_, p)) => p.and_then(|p| crate::style::computed_pseudo_style(cx, el, p)),
    };
    computed_frames(&frames, &easing, |p| view.as_ref().and_then(|v| v.base_value(p)))
}

/// `setKeyframes()`: кадры скрипта сильнее `@keyframes`.
pub(super) fn script_frames(cx: &mut Scope<'_, '_>, e: Gc<'_, KeyframeEffect>) {
    let set = effect::Overrides { frames: true, ..effect::overrides(cx, e) };
    effect::set_overrides(cx, e, set);
}

/// `FindOrInsertKeyframe`.
fn edge_frame(frames: &mut Vec<Keyframe>, offset: f64, easing: &TimingFunction) -> usize {
    let plain = |f: &Keyframe| f.easing == *easing && matches!(f.composite, None | Some(Composite::Replace));
    if let Some(i) = frames.iter().position(|f| f.computed == offset && plain(f)) {
        return i;
    }
    let i = frames.iter().position(|f| f.computed > offset).unwrap_or(frames.len());
    let mut f = Keyframe::new(Some(offset), easing.clone(), Some(Composite::Replace));
    f.computed = offset;
    frames.insert(i, f);
    i
}

// ---------- состояние анимации ----------

/// Часть `CSSAnimation` и `RunningAnimation`: имя и стиль, с которым анимация сверена.
#[derive(Clone, Debug)]
pub(super) struct CssState {
    pub(super) name: String,
    /// `""` или `"::before"`.
    pub(super) pseudo: String,
    /// Которая по счёту анимация с этим именем.
    name_index: usize,
    /// `animation_index_`: место в `animation-name`.
    pub(super) index: usize,
    /// `ignore_css_play_state_`: `play()`/`pause()` скрипта сильнее `animation-play-state`.
    pub(super) ignore_play_state: bool,
    /// `ignore_css_timeline_`: `timeline` скрипта сильнее `animation-timeline`.
    ignore_timeline: bool,
    epoch: u64,
    /// Текст `@keyframes`, по которому построены кадры.
    text: String,
    specified: Timing,
    paused: Vec<bool>,
}

impl untra_bindings::CSSAnimationMethods<crate::Dom> for Animation {
    fn animation_name<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        playback::with_css_state(cx, this, |c| c.name.clone()).unwrap_or_default()
    }
}

/// `play()`, `pause()` и смены паузы скриптом (`CSSAnimation::play`).
pub(super) fn script_played(cx: &mut Scope<'_, '_>, a: Gc<'_, Animation>) {
    playback::with_css_state(cx, a, |c| c.ignore_play_state = true);
}

/// `CSSAnimation::setTimeline`.
pub(super) fn script_timeline(cx: &mut Scope<'_, '_>, a: Gc<'_, Animation>) {
    playback::with_css_state(cx, a, |c| c.ignore_timeline = true);
}

/// `CSSAnimation::PlayStateTransitionScope`: `reverse()` и `startTime`, сменившие паузу, тоже
/// сильнее `animation-play-state`.
pub(super) fn script_transition<'s>(
    cx: &mut Scope<'s, '_>,
    a: Gc<'s, Animation>,
    f: impl FnOnce(&mut Scope<'s, '_>) -> untra_js::Fallible<()>,
) -> untra_js::Fallible<()> {
    let was = playback::play_state(cx, a) == PlayState::Paused;
    let r = f(cx);
    if was != (playback::play_state(cx, a) == PlayState::Paused) {
        script_played(cx, a);
    }
    r
}

/// `CSSAnimation::FlushPendingUpdates`: отложенные смены стиля хозяина применяются до чтения.
pub(super) fn flush<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Animation>) {
    if let Some(doc) = playback::owning(cx, a).and_then(|el| crate::node::doc_of(cx, el)) {
        update(cx, doc, None);
    }
}

/// То же для эффекта CSS-анимации.
pub(super) fn flush_effect<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, KeyframeEffect>) {
    if let Some(a) = effect::owner(cx, e) {
        flush(cx, a);
    }
}

// ---------- проход ----------

/// Элемент (или его псевдоэлемент) с `animation-name`.
pub(crate) struct Animated {
    pub(crate) idx: u32,
    pub(crate) pseudo: Option<Pseudo>,
    pub(crate) style: Arc<ComputedStyle>,
    /// Стиль родителя (у псевдоэлемента — хозяина).
    pub(crate) parent: Option<Arc<ComputedStyle>>,
    /// Области поиска `@keyframes`: своя тень элемента, затем его дерево.
    pub(crate) scopes: [Option<u32>; 2],
    pub(crate) shown: Shown,
}

/// Есть ли у псевдоэлемента место в раскладке.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shown {
    Boxed,
    /// Скрыт анимацией `display`: идущие анимации остаются, новых нет.
    Hidden,
    /// Убран значением своей анимации (`content`): анимации отменяются, псевдоэлемент забыт до
    /// смены его стиля ([`DocCss::cleared`]).
    Gone,
}

/// Итог обхода стилей ([`crate::style::animation_pass`]).
pub(crate) struct Pass {
    pub(crate) css: DocCss,
    pub(crate) found: Vec<Animated>,
    /// Посещённые элементы; `None` — весь документ.
    pub(crate) visited: Option<Vec<u32>>,
    /// Псевдоэлементы, не заведённые заново по [`DocCss::cleared`].
    pub(crate) held: Vec<(u32, Pseudo)>,
}

/// Элементы прохода (GC-ссылки — только в полях объектов кучи).
#[derive(Trace)]
struct Elements {
    v: MemberVec<Node>,
}

/// Обновление часов, затем анимаций по стилю: документа целиком или только элемента `only` и его
/// предков. Зовут чтения стиля и раскладки до своего расчёта.
pub(crate) fn update<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, only: Option<Gc<'s, Node>>) {
    timeline::update_if_needed(cx, doc);
    let running = timeline::has_css(cx, doc);
    let Some(mut pass) = crate::style::animation_pass(cx, doc, only, running) else { return };
    let changed = apply(cx, doc, &mut pass);
    crate::style::animation_done(cx, doc, pass.css, pass.visited, !changed);
}

/// [`update`] для чтения стиля элемента `el`. Пока CSS-анимаций нет, `animation-name` ищет само
/// чтение (`DocStyles::first_animation`).
pub(crate) fn update_read<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, el: Gc<'s, Node>) {
    timeline::update_if_needed(cx, doc);
    if timeline::has_css(cx, doc) || crate::style::animation_named(cx, doc) {
        update(cx, doc, Some(el));
    }
}

/// Смена стиля документа может начать, сменить или отменить CSS-анимации: Blink применяет её в
/// кадре, который заказывает сама смена.
pub(crate) fn wants_frame<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> bool {
    timeline::has_css(cx, doc) || crate::style::animation_rules(cx, doc)
}

/// Снимает анимации элементов, вышедших из документа: до тика, чтобы он их не двигал.
pub(super) fn cancel_detached<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    if !timeline::has_css(cx, doc) {
        return;
    }
    let running = timeline::css_running(cx, doc);
    let mut detached = Vec::new();
    for i in 0..running.v.len(cx) {
        if let Some(a) = running.v.get(cx, i)
            && !attached(cx, doc, a)
        {
            detached.push(i);
        }
    }
    drop_detached(cx, doc, running, detached);
}

fn attached<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, a: Gc<'s, Animation>) -> bool {
    let Some(el) = playback::owning(cx, a) else { return false };
    Gc::ptr_eq(crate::shadow::including_root(cx, el), doc)
}

/// `CSSAnimations::Cancel` — элемент потерял бокс: хозяин остаётся, и `play()` скрипта снова даёт
/// события. Псевдоэлемент при этом снят с хозяина (`PseudoElement::Dispose`), и дальнейших его
/// событий страница не видит.
fn drop_box<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, a: Gc<'s, Animation>) {
    playback::cancel(cx, a);
    timeline::css_remove(cx, doc, a);
    if playback::with_css_state(cx, a, |c| !c.pseudo.is_empty()) == Some(true)
        && let Some(e) = playback::effect_of(cx, a)
    {
        effect::drop_event_target(cx, e);
    }
}

/// Порядок псевдоэлементов в `PseudoElementData::ClearPseudoElements`.
fn clear_order(pseudo: &str) -> u8 {
    match pseudo {
        "" => 0,
        "::before" => 1,
        "::after" => 2,
        "::marker" => 3,
        _ => 4,
    }
}

/// `Element::DetachLayoutTree` снятых поддеревьев: по дереву, псевдоэлементы — раньше хозяина.
/// Порядок самих снятий неизвестен, поддеревья идут по первой своей анимации.
fn drop_detached<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, running: Gc<'s, Bag>, detached: Vec<usize>) {
    let roots = Gc::new(cx, Elements { v: MemberVec::new() });
    let mut order = Vec::new();
    for i in detached {
        let Some(a) = running.v.get(cx, i) else { continue };
        let Some(el) = playback::owning(cx, a) else { continue };
        let root = crate::shadow::including_root(cx, el);
        let mut n = 0;
        while roots.v.get(cx, n).is_some_and(|r| !Gc::ptr_eq(r, root)) {
            n += 1;
        }
        if n == roots.v.len(cx) {
            roots.v.push(cx, root);
        }
        let pseudo = playback::with_css_state(cx, a, |c| clear_order(&c.pseudo)).unwrap_or_default();
        order.push((n, if pseudo == 0 { u8::MAX } else { pseudo }, i));
    }
    let owner = |cx: &mut Scope<'s, '_>, i: usize| running.v.get(cx, i).and_then(|a| playback::owning(cx, a));
    order.sort_by(|x, y| {
        let tree = match (owner(cx, x.2), owner(cx, y.2)) {
            (Some(a), Some(b)) if x.0 == y.0 && !Gc::ptr_eq(a, b) => playback::tree_order(cx, a, b),
            _ => std::cmp::Ordering::Equal,
        };
        x.0.cmp(&y.0).then(tree).then(x.1.cmp(&y.1)).then(x.2.cmp(&y.2))
    });
    for (_, _, i) in order {
        if let Some(a) = running.v.get(cx, i) {
            drop_box(cx, doc, a);
        }
    }
}

/// Отмена стилем (`MaybeApplyPendingUpdate`, шаг отмен).
fn cancel<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, a: Gc<'s, Animation>) {
    playback::disown(cx, a);
    playback::cancel(cx, a);
    timeline::css_remove(cx, doc, a);
}

/// Применяет проход; `true` — что-то изменилось, и стили нужно сверить ещё раз.
fn apply<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, pass: &mut Pass) -> bool {
    // Список элементов берётся до правок: сами они стили документа не трогают.
    let nodes = &doc.ensure_rare(cx).style_elements;
    let elements = Gc::new(cx, Elements { v: MemberVec::new() });
    for item in &pass.found {
        let Some(el) = nodes.get(cx, item.idx as usize) else { return true };
        elements.v.push(cx, el);
    }
    let mut changed = false;
    // Идущие анимации по элементу и псевдоэлементу, в порядке `running_animations_`.
    let mut mine: HashMap<(u32, String), Vec<usize>> = HashMap::new();
    let running = timeline::css_running(cx, doc);
    // `CSSAnimations::Cancel` пересчёта стиля: по дереву, раньше отложенных обновлений.
    let mut boxless: Vec<(u32, u8, usize)> = Vec::new();
    // Имён больше нет: отложенное обновление элемента, отмены с конца.
    let mut unnamed: BTreeMap<(u32, u8), Vec<usize>> = BTreeMap::new();
    if !running.v.is_empty(cx) {
        let targets: HashSet<(u32, String)> = pass.found.iter().map(|f| (f.idx, pseudo_text(f.pseudo))).collect();
        let visited: Option<HashSet<u32>> = pass.visited.as_ref().map(|v| v.iter().copied().collect());
        let mut detached = Vec::new();
        for i in 0..running.v.len(cx) {
            let Some(a) = running.v.get(cx, i) else { continue };
            let pseudo = playback::with_css_state(cx, a, |c| c.pseudo.clone()).unwrap_or_default();
            let idx = match playback::owning(cx, a) {
                Some(el) => {
                    let idx = el.style_index.get(cx);
                    let same = nodes.get(cx, idx as usize).is_some_and(|n| Gc::ptr_eq(n, el));
                    same.then_some(idx)
                }
                None => None,
            };
            let Some(idx) = idx else {
                detached.push(i);
                continue;
            };
            let place = clear_order(&pseudo);
            if targets.contains(&(idx, pseudo.clone())) {
                mine.entry((idx, pseudo)).or_default().push(i);
            } else if visited.as_ref().is_some_and(|v| !v.contains(&idx)) {
                // Проход его не видел.
            } else if !crate::style::animation_boxed(cx, doc, idx, &pseudo) {
                boxless.push((idx, place, i));
            } else {
                unnamed.entry((idx, place)).or_default().push(i);
            }
        }
        changed = !(detached.is_empty() && boxless.is_empty() && unnamed.is_empty());
        drop_detached(cx, doc, running, detached);
    }
    // Запомненные убранные псевдоэлементы остаются, пока проход их не завёл заново.
    let held = &pass.held;
    let visited = pass.visited.as_deref();
    pass.css.cleared.retain(|i, own| {
        own.retain(|(p, _)| held.contains(&(*i, *p)) || visited.is_some_and(|v| !v.contains(i)));
        !own.is_empty()
    });
    for item in pass.found.iter().filter(|item| item.shown == Shown::Gone) {
        let pseudo = pseudo_text(item.pseudo);
        let place = clear_order(&pseudo);
        let Some(own) = mine.remove(&(item.idx, pseudo)) else { continue };
        boxless.extend(own.into_iter().map(|j| (item.idx, place, j)));
        if let Some(p) = item.pseudo {
            pass.css.cleared.entry(item.idx).or_default().push((p, item.style.clone()));
        }
        changed = true;
    }
    boxless.sort_unstable();
    for (_, _, j) in boxless {
        if let Some(a) = running.v.get(cx, j) {
            drop_box(cx, doc, a);
        }
    }
    for j in unnamed.into_values().flat_map(|own| own.into_iter().rev()) {
        if let Some(a) = running.v.get(cx, j) {
            cancel(cx, doc, a);
        }
    }
    for (i, item) in pass.found.iter().enumerate() {
        let Some(el) = elements.v.get(cx, i) else { continue };
        let own = mine.remove(&(item.idx, pseudo_text(item.pseudo))).unwrap_or_default();
        if item.shown != Shown::Boxed && own.is_empty() {
            continue;
        }
        changed |= element(cx, doc, el, item, &pass.css, running, &own);
    }
    changed
}

/// Имя псевдоэлемента в событиях и порядке анимаций.
pub(crate) fn pseudo_text(pseudo: Option<Pseudo>) -> String {
    match pseudo {
        None => String::new(),
        Some(Pseudo::Before) => "::before".into(),
        Some(Pseudo::After) => "::after".into(),
        Some(Pseudo::Marker) => "::marker".into(),
        Some(Pseudo::Backdrop) => "::backdrop".into(),
        Some(p) => format!("{p:?}"),
    }
}

/// Кадры и тайминг эффекта из стиля (`InertEffect`).
struct Inert {
    index: usize,
    frames: Keyframes,
    specified: Timing,
    text: String,
}

/// `CalculateAnimationUpdate` и `MaybeApplyPendingUpdate` одного элемента; `own` — его анимации в
/// `running`.
fn element<'s>(
    cx: &mut Scope<'s, '_>,
    doc: Gc<'s, Node>,
    el: Gc<'s, Node>,
    item: &Animated,
    css: &DocCss,
    running: Gc<'s, Bag>,
    own: &[usize],
) -> bool {
    let data = Data::of(&item.style);
    let pseudo = pseudo_text(item.pseudo);
    let at = |cx: &mut Scope<'s, '_>, j: usize| running.v.get(cx, own[j]);
    let mut cancelled = vec![true; own.len()];
    let mut toggles: Vec<usize> = Vec::new();
    let mut updates: Vec<(usize, Inert, Option<Gc<'s, DocumentTimeline>>)> = Vec::new();
    let mut started: Vec<(String, usize, Inert)> = Vec::new();
    for (i, v) in data.names.iter().enumerate() {
        let Some(name) = name_of(v) else { continue };
        let name_index = data.names[..i].iter().filter(|v| name_of(v) == Some(name)).count();
        let Some(rule) = css.find(item.scopes, name) else { continue };
        let is_paused = data.paused[i % data.paused.len()];
        let specified = data.timing(i);
        let inert = |text: String, specified: Timing| Inert {
            index: i,
            frames: model(rule, &specified.easing, item.parent.as_deref(), composite(repeated(&data.composition, i))),
            specified,
            text,
        };
        let mut existing = None;
        for j in 0..own.len() {
            let Some(a) = at(cx, j) else { continue };
            if playback::with_css_state(cx, a, |c| c.name == name && c.name_index == name_index) == Some(true) {
                existing = Some((j, a));
                break;
            }
        }
        let Some((j, a)) = existing else {
            started.push((name.to_string(), name_index, inert(text_of(rule), specified)));
            continue;
        };
        cancelled[j] = false;
        let known = playback::with_css_state(cx, a, |c| {
            c.index = i;
            let same = (c.epoch == css.epoch, c.specified == specified);
            (c.paused[i % c.paused.len()], c.ignore_play_state, c.ignore_timeline, same)
        });
        let Some((was_paused, ignored, own_timeline, (same_epoch, same_timing))) = known else { continue };
        if is_paused != was_paused && !ignored {
            let toggle = match playback::play_state(cx, a) {
                PlayState::Idle => false,
                PlayState::Paused => !is_paused,
                PlayState::Running | PlayState::Finished => is_paused,
            };
            if toggle {
                toggles.push(j);
            }
        }
        let mut text = None;
        if !same_epoch {
            let now = text_of(rule);
            let same = playback::with_css_state(cx, a, |c| {
                c.epoch = css.epoch;
                c.text == now
            });
            if same != Some(true) {
                text = Some(now);
            }
        }
        let current = playback::timeline_of(cx, a);
        let timeline = if own_timeline { current } else { style_timeline(cx, doc, &data, i) };
        let moved = !same_object(timeline, current);
        if text.is_some() || !same_timing || is_paused != was_paused || moved {
            let text = match text {
                Some(t) => t,
                None => playback::with_css_state(cx, a, |c| c.text.clone()).unwrap_or_default(),
            };
            updates.push((j, inert(text, specified), timeline));
        }
    }
    if toggles.is_empty() && updates.is_empty() && started.is_empty() && !cancelled.contains(&true) {
        return false;
    }
    for j in toggles {
        let Some(a) = at(cx, j) else { continue };
        // Обратный ход без конца Blink исключает (`ASSERT_NO_EXCEPTION`).
        let _ = if playback::play_state(cx, a) == PlayState::Paused {
            playback::play(cx, a, Rewind::Disabled)
        } else {
            playback::pause(cx, a)
        };
        playback::with_css_state(cx, a, |c| c.ignore_play_state = false);
        if playback::is_outdated(cx, a) {
            playback::update(cx, a, Reason::OnDemand);
        }
    }
    for (j, inert, timeline) in updates {
        if let Some(a) = at(cx, j) {
            refresh(cx, a, inert, timeline, &data.paused);
        }
    }
    for j in (0..own.len()).rev().filter(|&j| cancelled[j]) {
        if let Some(a) = at(cx, j) {
            cancel(cx, doc, a);
        }
    }
    for (name, name_index, inert) in started {
        start(cx, doc, el, item.pseudo, &pseudo, name, name_index, inert, css.epoch, &data);
    }
    true
}

fn text_of(rule: &css::KeyframesRule) -> String {
    rule.css_text(&|_| true)
}

/// Обновление идущей анимации (`AnimationsWithUpdates`).
fn refresh<'s>(
    cx: &mut Scope<'s, '_>,
    a: Gc<'s, Animation>,
    inert: Inert,
    timeline: Option<Gc<'s, DocumentTimeline>>,
    paused: &[bool],
) {
    let timing = Timing { easing: TimingFunction::linear(), ..inert.specified.clone() };
    let mut shown = None;
    if let Some(e) = playback::effect_of(cx, a) {
        let frames = if effect::overrides(cx, e).frames {
            shown = Some((e, inert.frames));
            None
        } else {
            Some(inert.frames)
        };
        effect::set_css(cx, e, &timing, frames);
    }
    let current = playback::timeline_of(cx, a);
    if !same_object(timeline, current) {
        playback::set_timeline(cx, a, timeline);
        playback::with_css_state(cx, a, |c| c.ignore_timeline = false);
    }
    playback::update(cx, a, Reason::OnDemand);
    if let Some((e, frames)) = shown {
        let time = playback::inherited_time(cx, a);
        let rate = playback::playback_rate(cx, a);
        effect::show_inert(cx, e, &timing, &frames, time, rate);
    }
    playback::with_css_state(cx, a, |c| {
        c.text = inert.text;
        c.specified = inert.specified;
        c.paused = paused.to_vec();
    });
}

/// `ComputeTimeline`. Таймлайны прокрутки не исполняются: анимация с ними неактивна (долг в
/// `SPEC.md`).
fn style_timeline<'s>(
    cx: &mut Scope<'s, '_>,
    doc: Gc<'s, Node>,
    data: &Data,
    i: usize,
) -> Option<Gc<'s, DocumentTimeline>> {
    match repeated(&data.timeline, i) {
        None | Some(Value::Ident(ValueId::Auto)) => Some(timeline::default_timeline(cx, doc)),
        Some(_) => None,
    }
}

fn same_object<'s>(a: Option<Gc<'s, DocumentTimeline>>, b: Option<Gc<'s, DocumentTimeline>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Gc::ptr_eq(a, b),
        (a, b) => a.is_none() && b.is_none(),
    }
}

/// Новая анимация (`NewAnimations`).
#[allow(clippy::too_many_arguments)]
fn start<'s>(
    cx: &mut Scope<'s, '_>,
    doc: Gc<'s, Node>,
    el: Gc<'s, Node>,
    kind: Option<Pseudo>,
    pseudo: &str,
    name: String,
    name_index: usize,
    inert: Inert,
    epoch: u64,
    data: &Data,
) {
    let timeline = style_timeline(cx, doc, data, inert.index);
    let timing = Timing { easing: TimingFunction::linear(), ..inert.specified.clone() };
    let delegate = Delegate::new(name.clone(), pseudo.to_string());
    let target = kind.map(|k| (pseudo.to_string(), Some(k)));
    let e = KeyframeEffect::create_css(cx, el, target, timing, inert.frames, delegate);
    let state = CssState {
        name,
        pseudo: pseudo.to_string(),
        name_index,
        index: inert.index,
        ignore_play_state: false,
        ignore_timeline: false,
        epoch,
        text: inert.text,
        specified: inert.specified,
        paused: data.paused.clone(),
    };
    let is_paused = data.paused[inert.index % data.paused.len()];
    let a = Animation::with_css(cx, doc, timeline, Some(e), Some((state, el)));
    let _ = playback::play(cx, a, Rewind::Enabled);
    if is_paused {
        let _ = playback::pause(cx, a);
    }
    playback::update(cx, a, Reason::OnDemand);
    timeline::css_add(cx, doc, a);
}
