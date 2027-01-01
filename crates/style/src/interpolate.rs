//! Интерполяция и композиция вычисленных значений для анимаций и переходов (ADR «Web Animations:
//! модель в dom, интерполяция в style»): чистая функция `animate` над вычисленными значениями
//! longhand-а и анимированным объявлением (`AnimatedDecl`); стек шагов одного свойства для каскада —
//! `stack`.
//!
//! Перенесено из эталонной версии Chromium (`versions.toml`, BSD-3-Clause), каталог
//! `third_party/blink/renderer/core/animation/`:
//! - `interpolation_types_map.cc` (Copyright 2016): типы свойства (`InterpolationTypesMap::Get`);
//! - `invalidatable_interpolation.cc` (Copyright 2015): пара — первый тип, сливший оба конца,
//!   иначе переключение; композиция — тип нижележащего значения, иначе замена;
//! - `primitive_interpolation.h` (Copyright 2015): `FlipPrimitiveInterpolation` — переключение
//!   на доле 0.5;
//! - `css_default_interpolation_type.{h,cc}` (Copyright 2016): тип по умолчанию;
//! - `css_number_interpolation_type.cc`, `number_property_functions.cc` (Copyright 2015-2016):
//!   числа и их зажим (`ClampNumber`);
//! - `css_length_interpolation_type.cc`, `interpolable_length.cc`,
//!   `length_property_functions.cc` (Copyright 2015-2019): длины `px` и `%`, `GetValueRange`;
//! - `css_color_interpolation_type.cc`, `interpolable_color.cc` (Copyright 2015-2022): цвет в
//!   sRGB, а если хоть один конец современный — в Oklab, с умножением на альфу; системные слова и
//!   функции от `currentcolor` каскад заменяет цветом до вызова (`color_value::frame_color`), само
//!   `currentcolor` — доля, к которой цвет добавляется в конце;
//! - `css_custom_{length,list}_interpolation_type.cc`,
//!   `css_{percentage,angle,time,resolution}_interpolation_type.cc` (Copyright 2016-2025): типы
//!   синтаксиса зарегистрированных свойств;
//! - `css_gap_length_list_interpolation_type.cc`, `gap_data_list_interpolation_functions.cc`
//!   (Copyright 2025): списки ширин `column-rule-width`/`row-rule-width`;
//! - `css_font_{weight,stretch,style,size,size_adjust,variation_settings}_interpolation_type.cc`
//!   (Copyright 2016-2023): свойства шрифта;
//! - `css_{visibility,translate,rotate,scale,transform}_interpolation_type.cc` (Copyright
//!   2015-2016): видимость и преобразования; списки функций — `transform.rs`, повороты —
//!   `rotation.rs`, фильтры — `filter.rs`.
//!
//! Copyright 2015-2023 The Chromium Authors. Use of this source code is governed by a BSD-style
//! license that can be found in the LICENSE file (third_party/chromium-data/LICENSE).

mod decompose;
mod filter;
mod rotation;
mod transform;

use std::sync::Arc;

use crate::cascade::{animated_rule_width, gap_rule_width};
use crate::color::Color;
use crate::color_value;
pub(crate) use filter::computed as filter_computed;
use rotation::Rotation;
use css::{PixelsAndPercent, PropertyId, Sep, Syntax, SyntaxType, Unit, Value, ValueId as K, ValueRange};

/// Операция композиции кадра (`EffectModel::CompositeOperation`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Composite {
    #[default]
    Replace,
    Add,
    Accumulate,
}

/// Источник анимированного объявления: уровень в каскаде (CSS Cascade 5 §6.1) — анимации выше
/// обычных авторских и ниже `!important`, переходы — выше всего.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AnimationOrigin {
    Animation,
    Transition,
}

/// Анимируемое свойство (`PropertyHandle`).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum AnimatedProp {
    /// Longhand, в том числе логический.
    Standard(PropertyId),
    /// Пользовательское свойство: имя вместе с `--`.
    Custom(Arc<str>),
}

impl From<PropertyId> for AnimatedProp {
    fn from(p: PropertyId) -> Self {
        AnimatedProp::Standard(p)
    }
}

/// Анимированное объявление свойства у элемента в момент выборки.
#[derive(Clone, PartialEq, Debug)]
pub struct AnimatedDecl {
    pub prop: AnimatedProp,
    /// Заданное значение начального кадра; `None` — нейтральный кадр (нижележащее значение). У
    /// `--*` — как в `css::CustomDeclaration`: `Value::Unparsed` или CSS-wide слово.
    pub from: Option<Value>,
    /// Заданное значение конечного кадра; `None` — нейтральный кадр.
    pub to: Option<Value>,
    pub from_composite: Composite,
    pub to_composite: Composite,
    /// Доля после функции времени; может выходить за [0, 1].
    pub fraction: f64,
    pub origin: AnimationOrigin,
}

/// Значение анимированного объявления поверх нижележащего вычисленного `underlying` (один шаг
/// `InvalidatableInterpolation::ApplyStack`, invalidatable_interpolation.cc:334-401).
///
/// Концы кадров — вычисленные значения; `None` — нейтральный кадр (`Add`, string_keyframe.cc:301).
/// Пара сливается первым типом свойства, принявшим оба конца (`MaybeConvertPairwise`, :42-71; с
/// нейтральным кадром — только тип нижележащего), иначе — переключение на доле 0.5
/// (`FlipPrimitiveInterpolation`, primitive_interpolation.h:113-147; NaN — `to`). Композиция — над
/// типизированным значением: доля нижележащего — смесь долей кадров (`Replace` — 0, иначе 1,
/// keyframe.h:226), `ScaleAndAdd(доля, значение)` (interpolation_type.h:96-105); у длин — до
/// интерполяции (`PreInterpolationCompositeIfNeeded`, css_length_interpolation_type.cc:149-196).
/// Нижележащее другого типа или формы заменяется (`UnderlyingValueOwner::Set`). Зажим типа —
/// один раз, при применении (`ApplyStandardPropertyValue`). `Add` и `Accumulate` у перенесённых
/// типов совпадают.
pub fn animate(prop: PropertyId, underlying: &Value, d: &AnimatedDecl) -> Value {
    let shown = stack(prop, Some(underlying), std::slice::from_ref(d), &|| Color::BLACK);
    match shown {
        Some(v) if gap_rule_width(prop) => animated_rule_width(v, 1.0),
        v => v.unwrap_or_else(|| underlying.clone()),
    }
}

/// Значение стека шагов свойства, от нижнего к верхнему, над вычисленным базовым `underlying`
/// (`InvalidatableInterpolation::ApplyStack`, invalidatable_interpolation.cc:334-404): пара
/// каждого шага считается относительно накопленного под ней, зажим типа — один раз в конце.
/// `None` — не применён ни один шаг: остаётся базовое значение. `current` зовётся, только если в
/// итоге есть доля `currentcolor`.
pub(crate) fn stack(
    prop: PropertyId,
    underlying: Option<&Value>,
    steps: &[AnimatedDecl],
    current: &dyn Fn() -> Color,
) -> Option<Value> {
    stack_of(Some(prop), types(prop), underlying, steps, current)
}

/// [`stack`] зарегистрированного пользовательского свойства с синтаксисом `syntax`
/// (`InterpolationTypesMap::CreateInterpolationTypesForCSSSyntax`, interpolation_types_map.cc:573):
/// значения — вычисленные, разобранные по нему же. Не перенесено: `<transform-function>` и
/// `<transform-list>` (`CSSCustomTransformInterpolationType`) — переключение.
pub(crate) fn stack_registered(
    syntax: &Syntax,
    underlying: Option<&Value>,
    steps: &[AnimatedDecl],
    current: Color,
) -> Option<Value> {
    let types: Vec<Type> = syntax
        .components()
        .filter_map(|(ty, repeat)| Some(Type::Item(Item::of(ty)?, repeat)))
        .collect();
    stack_of(None, &types, underlying, steps, &|| current)
}

/// `prop` — стандартное свойство; у пользовательского — `None`.
fn stack_of(
    prop: Option<PropertyId>,
    types: &[Type],
    underlying: Option<&Value>,
    steps: &[AnimatedDecl],
    current: &dyn Fn() -> Color,
) -> Option<Value> {
    // Шаг без зависимости от нижележащего стирает всё под собой (effect_stack.cc:51-62).
    let first = steps.iter().rposition(|d| !depends(d)).unwrap_or(0);
    let (head, rest) = steps[first..].split_first()?;
    let mut under = if depends(head) {
        // `MaybeConvertUnderlyingValue` (:113-125).
        underlying.and_then(|u| {
            types
                .iter()
                .find_map(|&ty| Some(Conv::Typed((ty, convert(prop, ty, u)?))))
        })
    } else {
        step(prop, types, head, None).map(|(c, _)| c)
    };
    if !depends(head) && rest.is_empty() {
        return under.map(|c| finish(prop, c, current));
    }
    let rest = if depends(head) { &steps[first..] } else { rest };
    let mut applied = false;
    for d in rest {
        let Some((current, uf)) = step(prop, types, d, under.as_ref()) else {
            continue;
        };
        applied = true;
        under = Some(match (under.as_ref().and_then(Conv::typed), current) {
            // Сложенное до интерполяции `Composite` заменяет (у длин — :199-207).
            (Some((uty, ut)), Conv::Typed((ty, t))) if *uty == ty && !ty.composes_early() => {
                let t = scale_and_add(ut, uf, &t).unwrap_or(t);
                Conv::Typed((ty, t))
            }
            // `CSSDefaultInterpolationType::Composite` заменяет
            // (css_default_interpolation_type.cc:65-71).
            (_, current) => current,
        });
    }
    under.filter(|_| applied).map(|c| finish(prop, c, current))
}

/// `DependsOnUnderlyingValue` (:127-130).
pub(crate) fn depends(d: &AnimatedDecl) -> bool {
    underlying_fraction(d.from.as_ref(), d.from_composite) != 0.0
        || underlying_fraction(d.to.as_ref(), d.to_composite) != 0.0
}

/// Значение шага относительно нижележащего `under` и доля нижележащего (`EnsureValidConversion`);
/// `None` — значения нет (нейтральный кадр без нижележащего).
fn step(
    prop: Option<PropertyId>,
    types: &[Type],
    d: &AnimatedDecl,
    under: Option<&Conv>,
) -> Option<(Conv, f64)> {
    let f = d.fraction;
    let (ufa, ufb) = (
        underlying_fraction(d.from.as_ref(), d.from_composite),
        underlying_fraction(d.to.as_ref(), d.to_composite),
    );
    let u = under.and_then(Conv::typed);
    let neutral = d.from.is_none() || d.to.is_none();
    let pairwise = types.iter().find_map(|&ty| {
        if neutral && u.map(|(t, _)| *t) != Some(ty) {
            return None;
        }
        let a = endpoint(prop, ty, d.from.as_ref(), d.from_composite, u)?;
        let b = endpoint(prop, ty, d.to.as_ref(), d.to_composite, u)?;
        let (a, b) = merge(a, b)?;
        Some((ty, a.blend(&b, f)))
    });
    if let Some(t) = pairwise {
        // `PairwisePrimitiveInterpolation::InterpolateUnderlyingFraction` — смесь.
        return Some((Conv::Typed(t), ufa + (ufb - ufa) * f));
    }
    let (side, op, uf) = *flip(
        &(d.from.as_ref(), d.from_composite, ufa),
        &(d.to.as_ref(), d.to_composite, ufb),
        f,
    );
    Some((single(prop, types, side, op, u)?, uf))
}

/// Применение итога стека (`InterpolationType::Apply`).
fn finish(prop: Option<PropertyId>, c: Conv, current: &dyn Fn() -> Color) -> Value {
    match c {
        Conv::Raw(v) => v,
        Conv::Typed((ty, t)) => apply(prop, ty, &t, current),
    }
}

/// Плавно ли интерполируется пара вычисленных значений (`MaybeMergeSingles` успешен и тип не
/// дискретный, css_animations.cc:2791-2808): без `allow-discrete` переход иначе не стартует. Тип
/// по умолчанию (`CSSDefaultInterpolationType::MaybeMergeSingles`, css_default_interpolation_type.h:69)
/// не сливает никакую пару, в том числе равную (равные значения переход отсекает раньше —
/// `ComputedTransitionValuesEqual`, css_animations.cc:2760).
pub fn interpolable(prop: PropertyId, from: &Value, to: &Value) -> bool {
    // `currentcolor`, слова и функции от них — тоже цвета (`ConvertStyleColorPair`).
    if types(prop) == [Type::Color] {
        return color_value::is_color(from) && color_value::is_color(to);
    }
    types(prop).iter().any(|&ty| {
        convert(Some(prop), ty, from)
            .zip(convert(Some(prop), ty, to))
            .and_then(|(a, b)| merge(a, b))
            .is_some_and(|(a, b)| match (&a.shape, &b.shape) {
                // `IsNonTransitionableTransformInterpolation` (css_animations.cc:1086).
                (Shape::Transform(a), Shape::Transform(b)) => transform::smooth(a, b),
                _ => true,
            })
    })
}

/// Анимируется типом `CSSColorInterpolationType`.
pub(crate) fn animates_as_color(p: PropertyId) -> bool {
    types(p) == [Type::Color]
}

/// `is_animation_property` (css_properties.json5): во втором проходе каскада не применяются
/// (`kNotAnimation`, style_resolver.cc:2826), остаётся базовое значение.
pub(crate) fn animation_property(p: PropertyId) -> bool {
    matches!(
        p.name(),
        "animation-delay"
            | "animation-direction"
            | "animation-duration"
            | "animation-fill-mode"
            | "animation-iteration-count"
            | "animation-name"
            | "animation-play-state"
            | "animation-range-start"
            | "animation-range-end"
            | "animation-timeline"
            | "animation-timing-function"
            | "transition-delay"
            | "transition-duration"
            | "transition-property"
            | "transition-behavior"
            | "transition-timing-function"
    )
}

/// Longhand-ы, от которых зависят анимации (`IsAnimationAffectingProperty`,
/// css_animations.cc:3859; `is_animation_affecting` в css_properties.json5 и внутренние).
pub fn animation_affecting(p: PropertyId) -> bool {
    p.is_internal()
        || animation_property(p)
        || matches!(
            p.name(),
            "animation-composition"
                | "animation-trigger"
                | "timeline-trigger-name"
                | "timeline-trigger-activation-range-start"
                | "timeline-trigger-activation-range-end"
                | "timeline-trigger-active-range-start"
                | "timeline-trigger-active-range-end"
                | "timeline-trigger-source"
                | "direction"
                | "text-orientation"
                | "writing-mode"
                | "-webkit-writing-mode"
                | "contain"
                | "container-name"
                | "container-type"
                | "interpolate-size"
                | "scroll-timeline-axis"
                | "scroll-timeline-name"
                | "text-combine-upright"
                | "timeline-scope"
                | "unicode-bidi"
                | "view-timeline-axis"
                | "view-timeline-inset"
                | "view-timeline-name"
                | "will-change"
        )
}

/// `PropertySpecificKeyframe::UnderlyingFraction` (keyframe.h:226-228); нейтральный кадр — `Add`.
fn underlying_fraction(v: Option<&Value>, op: Composite) -> f64 {
    if v.is_none() || op != Composite::Replace {
        1.0
    } else {
        0.0
    }
}

/// Сторона дискретного переключения (`FlipPrimitiveInterpolation`).
pub(crate) fn flip<'a, T>(from: &'a T, to: &'a T, fraction: f64) -> &'a T {
    if fraction < 0.5 { from } else { to }
}

/// Конец пары в представлении типа `ty` (`CSSInterpolationType::MaybeConvertSingle`,
/// css_interpolation_type.cc:226-256): нейтральный кадр — ноль формы нижележащего
/// (`MaybeConvertNeutral`), у длин — само нижележащее (`IsNeutralValue`,
/// css_length_interpolation_type.cc:180-183); кадр не `Replace` у длин складывается с
/// нижележащим сразу (`PreInterpolationCompositeIfNeeded`, :149-196).
fn endpoint(
    prop: Option<PropertyId>,
    ty: Type,
    v: Option<&Value>,
    op: Composite,
    u: Option<&(Type, Typed)>,
) -> Option<Typed> {
    let u = u.filter(|(t, _)| *t == ty).map(|(_, t)| t);
    let Some(v) = v else {
        return Some(neutral(ty, u?));
    };
    let t = convert(prop, ty, v)?;
    match u {
        Some(u) if ty.composes_early() && op != Composite::Replace => Some(compose_early(u, op, t)),
        // Нижележащее не этого типа (`url()`): складывать не с чем, кадр остаётся как есть.
        None if ty == Type::Filter && op != Composite::Replace => None,
        _ => Some(t),
    }
}

/// Нейтральный кадр над нижележащим `u` того же типа (`MaybeConvertNeutral` вместе с
/// `PreInterpolationCompositeIfNeeded`).
fn neutral(ty: Type, u: &Typed) -> Typed {
    match &u.shape {
        // `font-size` той же формы складывается в `Composite`.
        Shape::Length { .. } if ty != Type::Length => u.zeroed(),
        Shape::Length { .. } | Shape::Transform(_) | Shape::Filter(_) => u.clone(),
        // css_visibility_interpolation_type.cc:103-118.
        Shape::Visibility(..) => visibility(visibility_at(u)),
        // Единичный масштаб и нулевой поворот, сложенные с нижележащим.
        Shape::Scale => compose_early(u, Composite::Add, Typed::new(vec![1.0; 3], Shape::Scale)),
        Shape::Rotate(_) => compose_early(
            u,
            Composite::Add,
            Typed::new(Vec::new(), Shape::Rotate(Some(Rotation::default()))),
        ),
        // Нулевой сдвиг и там, где нижележащее — `none`.
        Shape::Translate { .. } => translate_zero(),
        _ => u.zeroed(),
    }
}

/// Кадр `t` не `Replace` над нижележащим `u` у типов, складывающих до интерполяции
/// ([`Type::composes_early`]).
fn compose_early(u: &Typed, op: Composite, t: Typed) -> Typed {
    match (&u.shape, &t.shape) {
        // `CSSScaleInterpolationType::Composite` (:281-317): произведение, `none` — единица.
        (Shape::Scale, Shape::Scale) => {
            let one = |t: &Typed| if t.nums.is_empty() { vec![1.0; 3] } else { t.nums.clone() };
            let nums = one(u).iter().zip(one(&t)).map(|(u, v)| u * v).collect();
            Typed::new(nums, Shape::Scale)
        }
        // `OptionalRotation::Add` (css_rotate_interpolation_type.cc).
        (Shape::Rotate(a), Shape::Rotate(b)) => {
            let sum = match (*a, *b) {
                (Some(a), Some(b)) => Some(Rotation::add(a, b)),
                (a, b) => a.or(b),
            };
            Typed::new(Vec::new(), Shape::Rotate(sum))
        }
        // `CSSTransformInterpolationType::PreInterpolationCompositeIfNeeded`: `add` — сцепление.
        (Shape::Transform(a), Shape::Transform(b)) => {
            let ops = if op == Composite::Accumulate {
                transform::accumulate(a, b)
            } else {
                Some([&a[..], &b[..]].concat())
            };
            ops.map_or(t, |ops| Typed::new(Vec::new(), Shape::Transform(ops)))
        }
        // `CSSFilterListInterpolationType::PreInterpolationCompositeIfNeeded`.
        (Shape::Filter(a), Shape::Filter(b)) => {
            let list = if op == Composite::Accumulate {
                filter::accumulate(a, b)
            } else {
                Some([&a[..], &b[..]].concat())
            };
            list.map_or(t, |list| Typed::new(Vec::new(), Shape::Filter(list)))
        }
        (Shape::Visibility(..), _) => t,
        _ => scale_and_add(u, 1.0, &t).unwrap_or(t),
    }
}

/// Значение одного кадра для переключения (`ConvertSingleKeyframe`,
/// invalidatable_interpolation.cc:73-101): первый тип, принявший его, иначе тип по умолчанию
/// (вычисленное как есть); нейтральный кадр без нижележащего — нет значения.
fn single(
    prop: Option<PropertyId>,
    types: &[Type],
    v: Option<&Value>,
    op: Composite,
    u: Option<&(Type, Typed)>,
) -> Option<Conv> {
    types
        .iter()
        .find_map(|&ty| Some(Conv::Typed((ty, endpoint(prop, ty, v, op, u)?))))
        // Список ширин мог быть обрезан при развёртке: без пары кадр остаётся целым.
        .filter(|c| v.is_none() || c.typed().is_none_or(|(_, t)| !cut(t)))
        .or_else(|| v.map(|v| Conv::Raw(v.clone())))
}

/// `InterpolableNumber::Interpolate` (interpolable_value.cc:105-115).
fn mix(from: f64, to: f64, progress: f64) -> f64 {
    if progress == 0.0 || from == to {
        from
    } else if progress == 1.0 {
        to
    } else {
        from * (1.0 - progress) + to * progress
    }
}

/// `Blend(double, double, double)` (platform/geometry/blend.h:30): им смешиваются массивы длин
/// `InterpolableLength::Interpolate` (interpolable_length.cc:649-658) — без особых случаев для
/// 0, 1 и равных концов.
fn mix_length(from: f64, to: f64, progress: f64) -> f64 {
    from + (to - from) * progress
}

/// `TypedInterpolationValue`: значение типа или вычисленное значение типа по умолчанию.
enum Conv {
    Typed((Type, Typed)),
    Raw(Value),
}

impl Conv {
    fn typed(&self) -> Option<&(Type, Typed)> {
        match self {
            Conv::Typed(t) => Some(t),
            Conv::Raw(_) => None,
        }
    }
}

/// Тип интерполяции (`CSSInterpolationType`), перенесённый из Blink.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Type {
    /// `CSSLengthInterpolationType`.
    Length,
    /// `CSSNumberInterpolationType`.
    Number,
    /// `CSSColorInterpolationType`.
    Color,
    FontWeight,
    FontStretch,
    FontStyle,
    FontSize,
    FontSizeAdjust,
    FontVariationSettings,
    /// `CSSGapLengthListInterpolationType`.
    RuleWidths,
    /// `CSSVisibilityInterpolationType`.
    Visibility,
    Translate,
    Rotate,
    Scale,
    Transform,
    /// `CSSFilterListInterpolationType`.
    Filter,
    /// Компонент синтаксиса зарегистрированного свойства; с множителем —
    /// `CSSCustomListInterpolationType` над ним.
    Item(Item, Option<Sep>),
}

impl Type {
    /// Кадр складывается с нижележащим до интерполяции, а `Composite` заменяет. У `rotate` и
    /// `scale` Blink складывает в `Composite`, но каждый конец отдельно и до смешения — то же
    /// самое.
    fn composes_early(self) -> bool {
        matches!(
            self,
            Type::Length
                | Type::Visibility
                | Type::Rotate
                | Type::Scale
                | Type::Transform
                | Type::Filter
        )
    }
}

/// Плавно интерполируемый тип синтаксиса (`CreateInterpolationTypeForCSSSyntax`,
/// interpolation_types_map.cc:510-571).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Item {
    Length,
    LengthPercentage,
    Color,
    Number,
    Integer,
    Percentage,
    Angle,
    Time,
    Resolution,
}

impl Item {
    fn of(ty: &SyntaxType) -> Option<Item> {
        Some(match ty {
            SyntaxType::Length => Item::Length,
            SyntaxType::LengthPercentage => Item::LengthPercentage,
            SyntaxType::Color => Item::Color,
            SyntaxType::Number => Item::Number,
            SyntaxType::Integer => Item::Integer,
            SyntaxType::Percentage => Item::Percentage,
            SyntaxType::Angle => Item::Angle,
            SyntaxType::Time => Item::Time,
            SyntaxType::Resolution => Item::Resolution,
            _ => return None,
        })
    }

    /// Единица вычисленного значения числового типа.
    fn unit(self) -> Option<Unit> {
        Some(match self {
            Item::Number => Unit::Number,
            Item::Integer => Unit::Integer,
            Item::Percentage => Unit::Percent,
            Item::Angle => Unit::Angle("deg"),
            Item::Time => Unit::Time("s"),
            Item::Resolution => Unit::Resolution("dppx"),
            Item::Length | Item::LengthPercentage | Item::Color => return None,
        })
    }

    fn convert(self, v: &Value) -> Option<Typed> {
        match (self, v) {
            // `CSSCustomLengthInterpolationType`: без процентов.
            (Item::Length, _) => {
                length(v).filter(|t| t.shape == Shape::Length { percent: false })
            }
            (Item::LengthPercentage, _) => length(v),
            (Item::Color, _) => convert(None, Type::Color, v),
            // `CSSPrimitiveValue::IsNumber` — и целое.
            (Item::Number | Item::Integer, Value::Numeric(n, Unit::Number | Unit::Integer)) => {
                Some(Typed::new(vec![*n], Shape::Number { integer: false }))
            }
            (_, Value::Numeric(n, unit)) if self.unit() == Some(*unit) => {
                Some(Typed::new(vec![*n], Shape::Number { integer: false }))
            }
            _ => None,
        }
    }

    /// `CreateCSSValue` типа: без зажима диапазоном, целое — `round`.
    fn value(self, t: &Typed, current: &dyn Fn() -> Color) -> Value {
        match (self.unit(), &t.shape) {
            (Some(unit), _) => {
                let n = t.nums[0];
                Value::Numeric(if self == Item::Integer { n.round() } else { n }, unit)
            }
            (None, Shape::Length { percent }) => {
                length_value(t.nums[0], t.nums[1], *percent, false)
            }
            (None, shape) => color_value::interpolated(&t.nums, *shape == Shape::Color, current),
        }
    }
}

/// Типы свойства по порядку (`InterpolationTypesMap::Get`, interpolation_types_map.cc:130-506);
/// пусто — только тип по умолчанию.
fn types(prop: PropertyId) -> &'static [Type] {
    use PropertyId as P;
    use Type::*;
    match prop {
        // :135-199
        P::BaselineShift
        | P::BorderBottomWidth
        | P::BorderLeftWidth
        | P::BorderRightWidth
        | P::BorderTopWidth
        | P::Bottom
        | P::ColumnRuleInsetCapEnd
        | P::RowRuleInsetCapEnd
        | P::ColumnRuleInsetCapStart
        | P::RowRuleInsetCapStart
        | P::ColumnRuleInsetJunctionEnd
        | P::RowRuleInsetJunctionEnd
        | P::ColumnRuleInsetJunctionStart
        | P::RowRuleInsetJunctionStart
        | P::Cx
        | P::Cy
        | P::FlexBasis
        | P::FlowTolerance
        | P::Height
        | P::Left
        | P::LetterSpacing
        | P::MarginBottom
        | P::MarginLeft
        | P::MarginRight
        | P::MarginTop
        | P::MaxHeight
        | P::MaxWidth
        | P::MinHeight
        | P::MinWidth
        | P::OffsetDistance
        | P::OutlineOffset
        | P::OutlineWidth
        | P::PaddingBottom
        | P::PaddingLeft
        | P::PaddingRight
        | P::PaddingTop
        | P::PathLength
        | P::Perspective
        | P::R
        | P::Right
        | P::Rx
        | P::Ry
        | P::ShapeMargin
        | P::StrokeDashoffset
        | P::StrokeWidth
        | P::TextDecorationThickness
        | P::TextUnderlineOffset
        | P::Top
        | P::VerticalAlign
        | P::WebkitBorderHorizontalSpacing
        | P::WebkitBorderVerticalSpacing
        | P::ColumnGap
        | P::RowGap
        | P::ColumnWidth
        | P::ColumnHeight
        | P::WebkitPerspectiveOriginX
        | P::WebkitPerspectiveOriginY
        | P::WebkitTransformOriginX
        | P::WebkitTransformOriginY
        | P::WebkitTransformOriginZ
        | P::Width
        | P::WordSpacing
        | P::X
        | P::Y => &[Length],
        // :235-252
        P::FlexGrow
        | P::FlexShrink
        | P::FillOpacity
        | P::FloodOpacity
        | P::MathDepth
        | P::Opacity
        | P::Order
        | P::Orphans
        | P::ReadingOrder
        | P::ShapeImageThreshold
        | P::StopOpacity
        | P::StrokeMiterlimit
        | P::StrokeOpacity
        | P::ColumnCount
        | P::Widows
        | P::ZIndex => &[Number],
        // :271-276
        P::LineHeight | P::TabSize => &[Length, Number],
        // :283-300
        P::AccentColor
        | P::BackgroundColor
        | P::BorderBottomColor
        | P::BorderLeftColor
        | P::BorderRightColor
        | P::BorderTopColor
        | P::CaretColor
        | P::Color
        | P::FloodColor
        | P::LightingColor
        | P::OutlineColor
        | P::StopColor
        | P::TextDecorationColor
        | P::TextEmphasisColor
        | P::WebkitTextFillColor
        | P::WebkitTextStrokeColor => &[Color],
        // :340-360, :415-422
        P::FontWeight => &[FontWeight],
        P::FontStretch => &[FontStretch],
        P::FontStyle => &[FontStyle],
        P::FontVariationSettings => &[FontVariationSettings],
        P::FontSize => &[FontSize],
        P::FontSizeAdjust => &[FontSizeAdjust],
        P::ColumnRuleWidth | P::RowRuleWidth => &[RuleWidths],
        P::Visibility => &[Visibility],
        P::Translate => &[Translate],
        P::Rotate => &[Rotate],
        P::Scale => &[Scale],
        P::Transform => &[Transform],
        P::Filter | P::BackdropFilter => &[Filter],
        _ => &[],
    }
}

/// Синтаксис наклона (`FontDescription::StyleSyntax`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Slope {
    ImplicitAngle,
    ExplicitAngle,
    ItalicKeyword,
}

/// Неинтерполируемая часть (`NonInterpolableValue`): форма, которую числа не меняют.
#[derive(Clone, PartialEq, Debug)]
enum Shape {
    /// Число; `integer` — вычисленное значение целое (`<integer>`).
    Number {
        integer: bool,
    },
    /// `[px, %]`; `percent` — процент задан у конца (`HasPercentage`).
    Length {
        percent: bool,
    },
    /// `[r·a, g·a, b·a, a, доля currentcolor]` в sRGB (`InterpolableColor`, interpolable_color.cc:63-79).
    Color,
    /// То же в Oklab — современный цвет (`GetColorInterpolationSpace`,
    /// color.cc:1338-1345).
    Oklab,
    Weight,
    Stretch,
    Style(Slope),
    /// Метрика `font-size-adjust` (`CSSFontSizeAdjustNonInterpolableValue`).
    SizeAdjust(K),
    /// Теги осей по порядку (`CSSFontVariationSettingsNonInterpolableValue`).
    Axes(Vec<[u8; 4]>),
    /// Ширины списка подряд; `Some((до, после))` — есть `repeat(auto, …)`: число ширин перед ним
    /// и за ним, остальные — внутри (`GapSegmentsData`).
    Widths(Option<(usize, usize)>),
    /// Список значений одного типа (`InterpolableList`): формы по порядку, числа — подряд.
    Items(Vec<Shape>),
    /// Начало и конец; число — доля между ними (`CSSVisibilityNonInterpolableValue`).
    Visibility(K, K),
    /// `[x px, x %, y px, y %, z px, 0]`, без чисел — `none`; `percent` — процент задан у `x`, `y`.
    Translate {
        percent: [bool; 2],
    },
    /// Три множителя, без чисел — `none`.
    Scale,
    /// Смешивается не числами; `None` — `none` (`OptionalRotation`).
    Rotate(Option<Rotation>),
    /// Список функций (`TransformOperations`), смешивается не числами.
    Transform(Vec<transform::Op>),
    /// Список функций `filter`, смешивается не общими числами.
    Filter(Vec<filter::Filter>),
}

/// `InterpolationValue`: интерполируемые числа и форма.
#[derive(Clone, PartialEq, Debug)]
struct Typed {
    nums: Vec<f64>,
    shape: Shape,
}

/// Чисел в цвете: каналы, альфа и доля `currentcolor`. Массивы `color_value` той же длины — иначе не
/// соберётся.
const COLOR_NUMS: usize = 5;

impl Typed {
    fn new(nums: Vec<f64>, shape: Shape) -> Self {
        Typed { nums, shape }
    }

    /// `InterpolableValue::Interpolate` по каждому числу, формула — по хранилищу типа в Blink.
    /// Форма — `self`. Ветки выражений длин (interpolable_length.cc:664-680, веса `1 - p` и `p`)
    /// нет: такие длины не типизируются (`length`).
    fn blend(&self, to: &Typed, fraction: f64) -> Typed {
        let mix: fn(f64, f64, f64) -> f64 = match self.shape {
            Shape::Items(_) => {
                let items = self.items().into_iter().zip(to.items());
                return join(items.map(|(a, b)| a.blend(&b, fraction)).collect());
            }
            // `OptionalRotation::Slerp`: `none` против поворота — нулевой поворот.
            Shape::Rotate(a) => {
                let Shape::Rotate(b) = to.shape else {
                    unreachable!("пара слита");
                };
                let r = (a.is_some() || b.is_some())
                    .then(|| Rotation::slerp(a.unwrap_or_default(), b.unwrap_or_default(), fraction));
                return Typed::new(Vec::new(), Shape::Rotate(r));
            }
            Shape::Transform(ref a) => {
                let Shape::Transform(b) = &to.shape else {
                    unreachable!("пара слита");
                };
                let ops = transform::blend_lists(a, b, fraction)
                    .unwrap_or_else(|| flip(a, b, fraction).clone());
                return Typed::new(Vec::new(), Shape::Transform(ops));
            }
            Shape::Filter(ref a) => {
                let Shape::Filter(b) = &to.shape else {
                    unreachable!("пара слита");
                };
                let list = filter::blend_lists(a, b, fraction);
                return Typed::new(Vec::new(), Shape::Filter(list));
            }
            // `InterpolableLength`; ширины и сдвиг — `InterpolableList` из них.
            Shape::Length { .. } | Shape::Widths(_) | Shape::Translate { .. } => mix_length,
            // `InterpolableNumber`; оси — `InterpolableList` из них, цвет — `InterpolableColor`,
            // каналы той же формулой (interpolable_color.cc:322-328).
            Shape::Number { .. }
            | Shape::Color
            | Shape::Oklab
            | Shape::Weight
            | Shape::Stretch
            | Shape::Style(_)
            | Shape::SizeAdjust(_)
            | Shape::Axes(_)
            | Shape::Visibility(..)
            | Shape::Scale => mix,
        };
        let nums = self
            .nums
            .iter()
            .zip(&to.nums)
            .map(|(&a, &b)| mix(a, b, fraction))
            .collect();
        Typed::new(nums, self.shape.clone())
    }

    /// `CloneAndZero`: ноль той же формы (`MaybeConvertNeutral`).
    fn zeroed(&self) -> Typed {
        Typed::new(vec![0.0; self.nums.len()], self.shape.clone())
    }

    /// Элементы списка [`Shape::Items`]; прочее — само значение.
    fn items(&self) -> Vec<Typed> {
        let Shape::Items(shapes) = &self.shape else {
            return vec![self.clone()];
        };
        let mut rest = &self.nums[..];
        shapes
            .iter()
            .map(|shape| {
                let n = match shape {
                    Shape::Length { .. } => 2,
                    Shape::Color | Shape::Oklab => COLOR_NUMS,
                    _ => 1,
                };
                let (own, tail) = rest.split_at(n);
                rest = tail;
                Typed::new(own.to_vec(), shape.clone())
            })
            .collect()
    }
}

/// Вычисленное значение в представлении типа (`MaybeConvertValue` над вычисленным); `None` —
/// тип значение не принимает.
fn convert(prop: Option<PropertyId>, ty: Type, v: &Value) -> Option<Typed> {
    match ty {
        Type::Number => match v {
            Value::Numeric(n, Unit::Number) => {
                Some(Typed::new(vec![*n], Shape::Number { integer: false }))
            }
            Value::Numeric(n, Unit::Integer) => {
                Some(Typed::new(vec![*n], Shape::Number { integer: true }))
            }
            _ => None,
        },
        Type::Length => length(v).or_else(|| keyword_length(prop?, v)),
        Type::FontSize => length(v),
        Type::Color => color_value::interpolable(v).map(|(nums, legacy): ([f64; COLOR_NUMS], bool)| {
            Typed::new(nums.to_vec(), if legacy { Shape::Color } else { Shape::Oklab })
        }),
        Type::FontWeight => match v {
            Value::Numeric(n, Unit::Number | Unit::Integer) => {
                Some(Typed::new(vec![*n], Shape::Weight))
            }
            _ => None,
        },
        Type::FontStretch => match v {
            Value::Numeric(n, Unit::Percent) => Some(Typed::new(vec![*n], Shape::Stretch)),
            _ => None,
        },
        Type::FontStyle => font_style(v),
        Type::FontSizeAdjust => size_adjust(v),
        Type::FontVariationSettings => axes(v),
        Type::RuleWidths => rule_widths(prop?, v),
        Type::Visibility => match v {
            Value::Ident(k) => Some(visibility(*k)),
            _ => None,
        },
        Type::Translate => translate(v),
        Type::Scale => scale(v),
        Type::Rotate => rotate(v),
        Type::Filter => Some(Typed::new(Vec::new(), Shape::Filter(filter::convert(v)?))),
        Type::Transform => Some(Typed::new(Vec::new(), Shape::Transform(transform::convert(v)?))),
        Type::Item(item, None) => item.convert(v),
        // `CSSCustomListInterpolationType::MaybeConvertValue`.
        Type::Item(item, Some(sep)) => match v {
            Value::List(s, l) if *s == sep => {
                Some(join(l.iter().map(|v| item.convert(v)).collect::<Option<_>>()?))
            }
            _ => None,
        },
    }
}

/// Длина в `px`, процент или `calc()` из пары «px + %».
fn length(v: &Value) -> Option<Typed> {
    let (px, pc, has_pc) = match v {
        Value::Numeric(n, Unit::Length("px")) => (*n, 0.0, false),
        Value::Numeric(n, Unit::Percent) => (0.0, *n, true),
        Value::Math(m) => {
            let p = m.to_pixels_and_percent(&|_, _| None, 1.0)?;
            (
                f64::from(p.pixels),
                f64::from(p.percent),
                p.has_explicit_percent,
            )
        }
        _ => return None,
    };
    Some(Typed::new(vec![px, pc], Shape::Length { percent: has_pc }))
}

/// Одно значение `visibility` (`CreateVisibilityValue`).
fn visibility(k: K) -> Typed {
    Typed::new(vec![0.0], Shape::Visibility(k, k))
}

/// `CSSVisibilityNonInterpolableValue::Visibility`: внутри интервала — `visible`.
fn visibility_at(t: &Typed) -> K {
    match t.shape {
        Shape::Visibility(start, end) if start == end || t.nums[0] <= 0.0 => start,
        Shape::Visibility(_, end) if t.nums[0] >= 1.0 => end,
        _ => K::Visible,
    }
}

/// `CreateTranslateIdentity`.
fn translate_zero() -> Typed {
    Typed::new(vec![0.0; 6], Shape::Translate { percent: [false; 2] })
}

/// `CSSTranslateInterpolationType::MaybeConvertValue`: недостающие составляющие — 0.
fn translate(v: &Value) -> Option<Typed> {
    let items = match v {
        Value::Ident(K::None) => {
            return Some(Typed::new(Vec::new(), Shape::Translate { percent: [false; 2] }));
        }
        Value::List(_, items) => items,
        _ => return None,
    };
    let mut t = translate_zero();
    let mut percent = [false; 2];
    for (i, v) in items.iter().enumerate().take(3) {
        let l = length(v)?;
        t.nums[i * 2..][..2].copy_from_slice(&l.nums);
        if let (Some(p), Shape::Length { percent }) = (percent.get_mut(i), l.shape) {
            *p = percent;
        }
    }
    Some(Typed::new(t.nums, Shape::Translate { percent }))
}

/// `CSSScaleInterpolationType::MaybeConvertValue`: одно значение — на обе оси плоскости.
fn scale(v: &Value) -> Option<Typed> {
    let nums = match v {
        Value::Ident(K::None) => Vec::new(),
        Value::List(_, items) => {
            let items: Vec<f64> = items.iter().map(transform::number).collect::<Option<_>>()?;
            let x = *items.first()?;
            vec![x, *items.get(1).unwrap_or(&x), *items.get(2).unwrap_or(&1.0)]
        }
        _ => return None,
    };
    Some(Typed::new(nums, Shape::Scale))
}

/// `StyleBuilderConverter::ConvertRotation`.
fn rotate(v: &Value) -> Option<Typed> {
    let rotation = match v {
        Value::Ident(K::None) => None,
        Value::List(_, items) => {
            let (axis, angle) = match &items[..] {
                [angle] => ([0.0, 0.0, 1.0], angle),
                [Value::Ident(K::X), angle] => ([1.0, 0.0, 0.0], angle),
                [Value::Ident(K::Y), angle] => ([0.0, 1.0, 0.0], angle),
                [Value::Ident(K::Z), angle] => ([0.0, 0.0, 1.0], angle),
                [Value::List(_, axis), angle] => {
                    let [x, y, z] = &axis[..] else {
                        return None;
                    };
                    let n = |v| Some(transform::number(v)? as f32);
                    ([n(x)?, n(y)?, n(z)?], angle)
                }
                _ => return None,
            };
            Some(Rotation { axis, angle: transform::degrees(angle)? })
        }
        _ => return None,
    };
    Some(Typed::new(Vec::new(), Shape::Rotate(rotation)))
}

/// Вычисленная форма `rotate`: ось `z` не пишется, у отрицательной оси переворачивается угол
/// (`CanonicalizeAxis`).
fn rotate_value(r: Rotation) -> Value {
    let deg = |n: f64| Value::Numeric(n, Unit::Angle("deg"));
    let sign = |n: f32| if n < 0.0 { -r.angle } else { r.angle };
    let items = match r.axis {
        [0.0, 0.0, z] if z != 0.0 => vec![deg(sign(z))],
        [x, 0.0, 0.0] if x != 0.0 => vec![Value::Ident(K::X), deg(sign(x))],
        [0.0, y, 0.0] if y != 0.0 => vec![Value::Ident(K::Y), deg(sign(y))],
        axis => {
            let axis = axis.iter().map(|&n| Value::Numeric(f64::from(n), Unit::Number)).collect();
            vec![Value::List(Sep::Space, axis), deg(r.angle)]
        }
    };
    Value::List(Sep::Space, items)
}

/// Ключевое слово длины в px (`LengthPropertyFunctions::GetPixelsForKeyword`,
/// length_property_functions.cc:93-129).
fn keyword_length(prop: PropertyId, v: &Value) -> Option<Typed> {
    use PropertyId as P;
    let Value::Ident(k) = v else {
        return None;
    };
    let px = match (prop, k) {
        (P::BaselineShift, K::Baseline) => 0.0,
        (
            P::BorderBottomWidth
            | P::BorderLeftWidth
            | P::BorderRightWidth
            | P::BorderTopWidth
            | P::ColumnRuleWidth
            | P::RowRuleWidth
            | P::OutlineWidth,
            K::Thin,
        ) => 1.0,
        (
            P::BorderBottomWidth
            | P::BorderLeftWidth
            | P::BorderRightWidth
            | P::BorderTopWidth
            | P::ColumnRuleWidth
            | P::RowRuleWidth
            | P::OutlineWidth,
            K::Medium,
        ) => 3.0,
        (
            P::BorderBottomWidth
            | P::BorderLeftWidth
            | P::BorderRightWidth
            | P::BorderTopWidth
            | P::ColumnRuleWidth
            | P::RowRuleWidth
            | P::OutlineWidth,
            K::Thick,
        ) => 5.0,
        (P::LetterSpacing | P::WordSpacing, K::Normal) => 0.0,
        _ => return None,
    };
    Some(Typed::new(vec![px, 0.0], Shape::Length { percent: false }))
}

/// `font-style`: вычисленная форма `normal` / `italic` / `oblique` / `oblique <угол>`
/// (`CSSFontStyleInterpolationType::MaybeConvertValue`, css_font_style_interpolation_type.cc:156).
fn font_style(v: &Value) -> Option<Typed> {
    let (slope, syntax) = match v {
        Value::Ident(K::Normal) => (0.0, Slope::ImplicitAngle),
        Value::Ident(K::Italic) => (ITALIC_SLOPE, Slope::ItalicKeyword),
        Value::Ident(K::Oblique) => (ITALIC_SLOPE, Slope::ImplicitAngle),
        Value::List(_, items) => match items.as_slice() {
            [
                Value::Ident(K::Oblique),
                Value::Numeric(a, Unit::Angle("deg")),
            ] => (*a, Slope::ExplicitAngle),
            _ => return None,
        },
        _ => return None,
    };
    Some(Typed::new(vec![slope], Shape::Style(syntax)))
}

/// `kItalicSlopeValue` (font_selection_types.h:172).
const ITALIC_SLOPE: f64 = 14.0;

/// `font-size-adjust`: число с метрикой; `none` и `from-font` не интерполируются
/// (`CreateFontSizeAdjustValue`, css_font_size_adjust_interpolation_type.cc:56-62).
fn size_adjust(v: &Value) -> Option<Typed> {
    let (metric, n) = match v {
        Value::Numeric(n, Unit::Number) => (K::ExHeight, *n),
        Value::List(_, items) => match items.as_slice() {
            [Value::Ident(m), Value::Numeric(n, Unit::Number)] => (*m, *n),
            _ => return None,
        },
        _ => return None,
    };
    Some(Typed::new(vec![n], Shape::SizeAdjust(metric)))
}

/// `font-variation-settings`: оси без повторов (последняя побеждает) по возрастанию тега
/// (`StyleBuilderConverter::ConvertFontVariationSettings`, style_builder_converter.cc:745-762);
/// `normal` (пустой список) не интерполируется (`ConvertFontVariationSettings`,
/// css_font_variation_settings_interpolation_type.cc:99-101).
fn axes(v: &Value) -> Option<Typed> {
    let items: Vec<&Value> = match v {
        Value::List(Sep::Comma, items) => items.iter().collect(),
        Value::List(Sep::Space, _) => vec![v],
        _ => return None,
    };
    let mut axes: Vec<([u8; 4], f64)> = Vec::new();
    for item in items {
        let Value::List(_, pair) = item else {
            return None;
        };
        let [
            Value::String(tag),
            Value::Numeric(n, Unit::Number | Unit::Integer),
        ] = pair.as_slice()
        else {
            return None;
        };
        let tag: [u8; 4] = tag.as_bytes().try_into().ok()?;
        let n = f64::from(*n as f32);
        match axes.iter_mut().find(|(t, _)| *t == tag) {
            Some(axis) => axis.1 = n,
            None => axes.push((tag, n)),
        }
    }
    if axes.is_empty() {
        return None;
    }
    axes.sort_by_key(|(t, _)| u32::from_be_bytes(*t));
    let (tags, nums) = axes.into_iter().unzip();
    Some(Typed::new(nums, Shape::Axes(tags)))
}

/// Список ширин линий (`MaybeConvertValue`, css_gap_length_list_interpolation_type.cc):
/// `repeat(N, …)` развёрнут, `repeat(auto, …)` — нет; ширины в нём каскад уже привёл
/// к целым физическим px (`auto_widths`), остальные — как заданы. Blink разворачивает любое число повторов
/// (`GetExpandedCSSValueListForGapData`); здесь — до `MAX_LIST`: длина слитой пары им и так
/// ограничена, и её ширины те же. С `repeat(auto, …)` сравниваются полные длины начала и хвоста,
/// поэтому такой список сверх предела не разворачивается (переключение).
fn rule_widths(prop: PropertyId, v: &Value) -> Option<Typed> {
    let px = |v: &Value| {
        length(v)
            .or_else(|| keyword_length(prop, v))
            .filter(|t| t.shape == Shape::Length { percent: false })
            .map(|t| t.nums[0])
    };
    let items = match v {
        Value::List(Sep::Comma, items) => items.as_slice(),
        v => std::slice::from_ref(v),
    };
    let is_auto = |item: &Value| {
        matches!(item, Value::Function(K::Repeat, args)
            if matches!(args.first(), Some(Value::Ident(K::Auto))))
    };
    let has_auto = items.iter().any(is_auto);
    let mut nums = Vec::new();
    // Место и число ширин `repeat(auto, …)`.
    let mut auto = None;
    for item in items {
        let Value::Function(K::Repeat, args) = item else {
            nums.push(px(item)?);
            continue;
        };
        let (head, widths) = args.split_first()?;
        match head {
            Value::Ident(K::Auto) => {
                auto = Some((nums.len(), widths.len()));
                for w in widths {
                    nums.push(px(w)?);
                }
            }
            Value::Numeric(n, _) => {
                let widths = widths.iter().map(px).collect::<Option<Vec<_>>>()?;
                let total = widths.len().saturating_mul(*n as usize);
                let room = MAX_LIST.saturating_sub(nums.len());
                if has_auto && total > room {
                    return None;
                }
                nums.extend(widths.iter().cycle().take(total.min(room)));
            }
            _ => return None,
        }
    }
    let auto = auto.map(|(lead, inner)| (lead, nums.len() - lead - inner));
    (!nums.is_empty()).then(|| Typed::new(nums, Shape::Widths(auto)))
}

/// `ListInterpolationFunctions::kRepeatableListMaxLength`.
const MAX_LIST: usize = 1000;

/// Список ширин, возможно обрезанный `rule_widths`.
fn cut(t: &Typed) -> bool {
    matches!(t.shape, Shape::Widths(None)) && t.nums.len() >= MAX_LIST
}

/// Списки ширин одной длины: без `repeat(auto, …)` — наименьшее общее кратное длин; с ним —
/// у обоих, начало и хвост равной длины (`GapSegmentShapesMatch`), кратное — внутри повтора.
fn align_widths(a: &Typed, b: &Typed) -> Option<(Typed, Typed)> {
    let (Shape::Widths(sa), Shape::Widths(sb)) = (&a.shape, &b.shape) else {
        return None;
    };
    if sa != sb {
        return None;
    }
    let (lead, trail) = sa.unwrap_or((0, 0));
    let inner = |t: &Typed| t.nums.len() - lead - trail;
    let (la, lb) = (inner(a), inner(b));
    let (mut gcd, mut rem) = (la, lb);
    while rem != 0 {
        (gcd, rem) = (rem, gcd % rem);
    }
    let len = (la / gcd.max(1)).saturating_mul(lb).min(MAX_LIST);
    let grow = |t: &Typed| {
        let (head, rest) = t.nums.split_at(lead);
        let (inner, tail) = rest.split_at(rest.len() - trail);
        let nums = head
            .iter()
            .chain(inner.iter().cycle().take(len))
            .chain(tail)
            .copied()
            .collect();
        Typed::new(nums, t.shape.clone())
    };
    Some((grow(a), grow(b)))
}

/// Список [`Shape::Items`] из значений.
fn join(items: Vec<Typed>) -> Typed {
    let (nums, shapes): (Vec<_>, Vec<_>) = items.into_iter().map(|t| (t.nums, t.shape)).unzip();
    Typed::new(nums.concat(), Shape::Items(shapes))
}

/// Поэлементно над списками равной длины (`LengthMatchingStrategy::kEqual`).
fn pairs(a: &Typed, b: &Typed) -> Option<impl Iterator<Item = (Typed, Typed)> + use<>> {
    let (a, b) = (a.items(), b.items());
    (a.len() == b.len()).then(|| a.into_iter().zip(b))
}

/// `MaybeMergeSingles`: пара одного типа сливается, если сходятся формы.
fn merge(a: Typed, b: Typed) -> Option<(Typed, Typed)> {
    match (&a.shape, &b.shape) {
        // `CSSFontStyleInterpolationType::MaybeMergeSingles` (:218-238): курсив сливается только
        // с курсивом; разный синтаксис при равном наклоне — нет.
        (Shape::Style(sa), Shape::Style(sb)) => {
            let (sa, sb) = (*sa, *sb);
            if (sa == Slope::ItalicKeyword) != (sb == Slope::ItalicKeyword) {
                return None;
            }
            if sa != sb && a.nums == b.nums {
                return None;
            }
            let merged = if sb == Slope::ItalicKeyword {
                sb
            } else {
                merge_non_italic(sa, sb)
            };
            Some((
                Typed::new(a.nums, Shape::Style(merged)),
                Typed::new(b.nums, Shape::Style(merged)),
            ))
        }
        // Длины: процент у одного — у обоих (`InterpolableLength::MaybeMergeSingles`,
        // interpolable_length.cc:267-289).
        (Shape::Length { percent: qa }, Shape::Length { percent: qb }) => {
            let shape = Shape::Length {
                percent: *qa || *qb,
            };
            Some((Typed::new(a.nums, shape.clone()), Typed::new(b.nums, shape)))
        }
        // Число: целое, только если целые оба конца.
        (Shape::Number { integer: ia }, Shape::Number { integer: ib }) => {
            let shape = Shape::Number {
                integer: *ia && *ib,
            };
            Some((Typed::new(a.nums, shape.clone()), Typed::new(b.nums, shape)))
        }
        (Shape::Widths(_), Shape::Widths(_)) => align_widths(&a, &b),
        // `InterpolableColor::SetupColorInterpolationSpaces` (interpolable_color.cc:174-189).
        (Shape::Color, Shape::Oklab) => Some((oklab(&a), b)),
        (Shape::Oklab, Shape::Color) => {
            let b = oklab(&b);
            Some((a, b))
        }
        (Shape::Items(_), Shape::Items(_)) => {
            let merged: Vec<_> = pairs(&a, &b)?.map(|(a, b)| merge(a, b)).collect::<Option<_>>()?;
            let (a, b) = merged.into_iter().unzip();
            Some((join(a), join(b)))
        }
        // css_visibility_interpolation_type.cc:163-184: одно и то же или один конец `visible`.
        (Shape::Visibility(..), Shape::Visibility(..)) => {
            let (from, to) = (visibility_at(&a), visibility_at(&b));
            if from != to && from != K::Visible && to != K::Visible {
                return None;
            }
            let shape = Shape::Visibility(from, to);
            Some((Typed::new(vec![0.0], shape.clone()), Typed::new(vec![1.0], shape)))
        }
        // `none` против сдвига — нули, против масштаба — единицы (`MaybeMergeSingles`).
        (Shape::Translate { percent: pa }, Shape::Translate { percent: pb }) => {
            let shape = Shape::Translate { percent: [pa[0] || pb[0], pa[1] || pb[1]] };
            let (a, b) = pad(a.nums, b.nums, 6, 0.0);
            Some((Typed::new(a, shape.clone()), Typed::new(b, shape)))
        }
        (Shape::Scale, Shape::Scale) => {
            let (a, b) = pad(a.nums, b.nums, 3, 1.0);
            Some((Typed::new(a, Shape::Scale), Typed::new(b, Shape::Scale)))
        }
        (Shape::Rotate(_), Shape::Rotate(_)) => Some((a, b)),
        // Плавно ли, решает само смешение (`MaybeMergeSingles` принимает любую пару).
        (Shape::Transform(_), Shape::Transform(_)) => Some((a, b)),
        (Shape::Filter(fa), Shape::Filter(fb)) => {
            let (a, b) = filter::merge(fa.clone(), fb.clone())?;
            let typed = |list| Typed::new(Vec::new(), Shape::Filter(list));
            Some((typed(a), typed(b)))
        }
        // Метрика `font-size-adjust` (:184-200), теги осей (:180-189), прочие — форма одна.
        (sa, sb) if sa == sb => Some((a, b)),
        _ => None,
    }
}

/// `none` (пустой список чисел) против значения — единичное из `len` чисел `identity`.
fn pad(a: Vec<f64>, b: Vec<f64>, len: usize, identity: f64) -> (Vec<f64>, Vec<f64>) {
    match (a.is_empty(), b.is_empty()) {
        (true, false) => (vec![identity; len], b),
        (false, true) => (a, vec![identity; len]),
        _ => (a, b),
    }
}

/// `MergeNonItalic` (css_font_style_interpolation_type.cc:44-52).
fn merge_non_italic(a: Slope, b: Slope) -> Slope {
    if a == Slope::ExplicitAngle || b == Slope::ExplicitAngle {
        Slope::ExplicitAngle
    } else {
        Slope::ImplicitAngle
    }
}

/// `Composite` типа: `ScaleAndAdd(fraction, value)` над нижележащим `u` при совместимой форме,
/// иначе замена (`None`). Курсив заменяет и заменяется (css_font_style_interpolation_type.cc:196-214),
/// метрика и теги — только равные (css_font_size_adjust_interpolation_type.cc:184-200,
/// css_font_variation_settings_interpolation_type.cc:191-202), длины — `InterpolableLength::Add`
/// (interpolable_length.cc:591-600), цвет — `InterpolableColor::Composite`
/// (interpolable_color.cc:341-362), списки ширин — поэлементно после выравнивания длин.
fn scale_and_add(u: &Typed, fraction: f64, v: &Typed) -> Option<Typed> {
    let aligned = match (&u.shape, &v.shape) {
        (Shape::Color, Shape::Oklab) => Some((oklab(u), v.clone())),
        (Shape::Oklab, Shape::Color) => Some((u.clone(), oklab(v))),
        _ => align_widths(u, v),
    };
    let (u, v) = aligned.as_ref().map_or((u, v), |(u, v)| (u, v));
    let shape = match (&u.shape, &v.shape) {
        (Shape::Items(_), Shape::Items(_)) => {
            let items = pairs(u, v)?.map(|(u, v)| scale_and_add(&u, fraction, &v));
            return Some(join(items.collect::<Option<_>>()?));
        }
        (Shape::Style(su), Shape::Style(sv)) => {
            if *su == Slope::ItalicKeyword || *sv == Slope::ItalicKeyword {
                return None;
            }
            Shape::Style(merge_non_italic(*su, *sv))
        }
        (Shape::Length { percent: qa }, Shape::Length { percent: qb }) => Shape::Length {
            percent: *qa || *qb,
        },
        (Shape::Number { integer: ia }, Shape::Number { integer: ib }) => Shape::Number {
            integer: *ia && *ib,
        },
        // `CSSTranslateInterpolationType::Composite` (:171-188): `none` ничего не меняет, под
        // сдвигом `none` — нули.
        (Shape::Translate { percent: pu }, Shape::Translate { percent: pv }) => {
            if v.nums.is_empty() {
                return Some(u.clone());
            }
            if u.nums.is_empty() {
                return Some(v.clone());
            }
            Shape::Translate { percent: [pu[0] || pv[0], pu[1] || pv[1]] }
        }
        (su, sv) if su == sv => sv.clone(),
        _ => return None,
    };
    let mut nums: Vec<f64> = u
        .nums
        .iter()
        .zip(&v.nums)
        .map(|(a, b)| a * fraction + b)
        .collect();
    // Равная альфа цвета не складывается (`InterpolableColor::Composite`,
    // interpolable_color.cc:351-353).
    if matches!(shape, Shape::Color | Shape::Oklab) && u.nums[3] == v.nums[3] {
        nums[3] = u.nums[3];
    }
    Some(Typed::new(nums, shape))
}

/// `float` значения стиля Blink.
fn float(v: f64) -> f64 {
    f64::from(v as f32)
}

/// `FontSelectionValue`: знаковое число с двумя дробными битами (`ClampTo<int16_t>(x * 4)`).
fn selection_value(x: f64) -> f64 {
    let x = if x.is_nan() { 0.0 } else { x };
    (float(x) * 4.0).clamp(-32768.0, 32767.0).trunc() / 4.0
}

/// `ClampTo<T>(v, lo, hi)`: NaN — нижняя граница.
fn clamp(v: f64, lo: f64, hi: f64) -> f64 {
    if v.is_nan() { lo } else { v.clamp(lo, hi) }
}

/// Значение типа обратно в вычисленное (`ApplyStandardPropertyValue` с зажимом типа).
fn apply(prop: Option<PropertyId>, ty: Type, t: &Typed, current: &dyn Fn() -> Color) -> Value {
    let n = t.nums.first().copied().unwrap_or(0.0);
    match (&t.shape, ty) {
        (_, Type::Item(item, None)) => item.value(t, current),
        (_, Type::Item(item, Some(sep))) => {
            Value::List(sep, t.items().iter().map(|t| item.value(t, current)).collect())
        }
        (Shape::Items(_), _) => unreachable!("список бывает только у Type::Item"),
        (Shape::Number { integer }, _) => {
            let unit = if *integer { Unit::Integer } else { Unit::Number };
            Value::Numeric(prop.map_or(n, |p| clamp_number(p, n)), unit)
        }
        (Shape::Length { percent }, _) => {
            let non_negative = ty == Type::FontSize || prop.is_some_and(non_negative_length);
            length_value(t.nums[0], t.nums[1], *percent, non_negative)
        }
        (Shape::Color | Shape::Oklab, _) => {
            color_value::interpolated(&t.nums, t.shape == Shape::Color, current)
        }
        // css_font_weight_interpolation_type.cc:101-108.
        (Shape::Weight, _) => Value::Numeric(selection_value(clamp(n, 1.0, 1000.0)), Unit::Number),
        // css_font_stretch_interpolation_type.cc:98-106.
        (Shape::Stretch, _) => {
            Value::Numeric(selection_value(clamp(n, 0.0, f64::MAX)), Unit::Percent)
        }
        // css_font_style_interpolation_type.cc:249-262; форма — `ValueForFontStyle`
        // (computed_style_utils.cc:1121-1157).
        (Shape::Style(syntax), _) => {
            if *syntax == Slope::ItalicKeyword {
                return Value::Ident(K::Italic);
            }
            let slope = selection_value(clamp(n, -90.0, 90.0));
            if slope == 0.0 {
                Value::Ident(K::Normal)
            } else if *syntax == Slope::ImplicitAngle && slope == ITALIC_SLOPE {
                Value::Ident(K::Oblique)
            } else {
                Value::List(
                    Sep::Space,
                    vec![
                        Value::Ident(K::Oblique),
                        Value::Numeric(slope, Unit::Angle("deg")),
                    ],
                )
            }
        }
        // css_font_size_adjust_interpolation_type.cc:204-214.
        (Shape::SizeAdjust(metric), _) => {
            let n = Value::Numeric(float(clamp(n, 0.0, f64::MAX)), Unit::Number);
            if *metric == K::ExHeight {
                n
            } else {
                Value::List(Sep::Space, vec![Value::Ident(*metric), n])
            }
        }
        // `GapData<int>`: до целых физических px усекает каскад (`animated_rule_width`).
        (Shape::Widths(auto), _) => {
            let mut widths: Vec<Value> = t
                .nums
                .iter()
                .map(|n| length_value(*n, 0.0, false, true))
                .collect();
            if let Some((lead, trail)) = *auto {
                let tail = widths.split_off(widths.len() - trail);
                let mut args = vec![Value::Ident(K::Auto)];
                args.extend(widths.drain(lead..));
                widths.push(Value::Function(K::Repeat, args));
                widths.extend(tail);
            }
            Value::List(Sep::Comma, widths)
        }
        (Shape::Visibility(..), _) => Value::Ident(visibility_at(t)),
        (Shape::Transform(ops), _) => transform::value(ops),
        (Shape::Filter(list), _) => filter::value(list, current),
        (Shape::Rotate(r), _) => r.map_or(Value::Ident(K::None), rotate_value),
        (Shape::Translate { .. } | Shape::Scale, _) if t.nums.is_empty() => Value::Ident(K::None),
        // `ComputedStyleUtils::ValueForTranslate`: нулевые хвостовые составляющие не пишутся.
        (Shape::Translate { percent }, _) => {
            let axis = |i: usize| length_value(t.nums[i * 2], t.nums[i * 2 + 1], percent[i], false);
            let z = length_value(t.nums[4], 0.0, false, false);
            let zero = |v: &Value| matches!(v, Value::Numeric(0.0, Unit::Length(_)));
            let mut items = vec![axis(0), axis(1)];
            if !zero(&z) {
                items.push(z);
            } else if zero(&items[1]) {
                items.pop();
            }
            Value::List(Sep::Space, items)
        }
        // `ComputedStyleUtils::ValueForScale`.
        (Shape::Scale, _) => {
            let len = match t.nums[..] {
                [_, _, z] if z != 1.0 => 3,
                [x, y, _] if x != y => 2,
                _ => 1,
            };
            let number = |n: &f64| Value::Numeric(*n, Unit::Number);
            Value::List(Sep::Space, t.nums[..len].iter().map(number).collect())
        }
        // css_font_variation_settings_interpolation_type.cc:205-222.
        (Shape::Axes(tags), _) => Value::List(
            Sep::Comma,
            tags.iter()
                .zip(&t.nums)
                .map(|(tag, n)| {
                    Value::List(
                        Sep::Space,
                        vec![
                            Value::String(String::from_utf8_lossy(tag).into_owned()),
                            Value::Numeric(float(*n), Unit::Number),
                        ],
                    )
                })
                .collect(),
        ),
    }
}

/// `NumberPropertyFunctions::ClampNumber` (number_property_functions.cc:108-147).
fn clamp_number(prop: PropertyId, n: f64) -> f64 {
    use PropertyId as P;
    let f32_max = f64::from(f32::MAX);
    match prop {
        P::StrokeMiterlimit => float(clamp(n, 1.0, f32_max)),
        P::FloodOpacity
        | P::StopOpacity
        | P::StrokeOpacity
        | P::ShapeImageThreshold
        | P::FillOpacity
        | P::Opacity => float(clamp(n, 0.0, 1.0)),
        P::FlexGrow | P::FlexShrink | P::LineHeight | P::TabSize | P::Zoom => {
            float(clamp(n, 0.0, f32_max))
        }
        P::Orphans | P::Widows => clamp(n.round(), 1.0, f64::from(i16::MAX)),
        P::ColumnCount => clamp(n.round(), 1.0, f64::from(u16::MAX)),
        // `RoundHalfTowardsPositiveInfinity`.
        P::MathDepth | P::Order | P::ReadingOrder | P::ZIndex => {
            clamp((n + 0.5).floor(), f64::from(i32::MIN), f64::from(i32::MAX))
        }
        _ => float(n),
    }
}

/// `LengthPropertyFunctions::GetValueRange` (length_property_functions.cc:12-50): `kNonNegative`.
fn non_negative_length(prop: PropertyId) -> bool {
    use PropertyId as P;
    matches!(
        prop,
        P::BorderBottomWidth
            | P::BorderLeftWidth
            | P::BorderRightWidth
            | P::BorderTopWidth
            | P::FlexBasis
            | P::FlowTolerance
            | P::Height
            | P::LineHeight
            | P::MaxHeight
            | P::MaxWidth
            | P::MinHeight
            | P::MinWidth
            | P::OutlineWidth
            | P::PaddingBottom
            | P::PaddingLeft
            | P::PaddingRight
            | P::PaddingTop
            | P::PathLength
            | P::Perspective
            | P::R
            | P::Rx
            | P::Ry
            | P::ShapeMargin
            | P::StrokeWidth
            | P::WebkitBorderHorizontalSpacing
            | P::WebkitBorderVerticalSpacing
            | P::ColumnGap
            | P::RowGap
            | P::ColumnWidth
            | P::ColumnHeight
            | P::Width
            | P::TabSize
    )
}

/// Границы длины CSS в px (`kMinValueForCssLength`, `kMaxValueForCssLength`,
/// css_primitive_value.cc).
const MIN_CSS_LENGTH: f64 = -33_554_430.0;
const MAX_CSS_LENGTH: f64 = 33_554_429.0;

/// `InterpolableLength::CreateLength` (interpolable_length.cc:440-497): процент есть, если он задан
/// у конца пары или не ноль; процент и ненулевые пиксели — `calc()` с диапазоном свойства
/// (`CalculationValue(PixelsAndPercent, range)`), только процент — процент, иначе `px`. Простое
/// значение зажимается диапазоном (`ClampToRange`), пиксели без процента — ещё и границами длины
/// CSS (`ClampToCSSLengthRange`); NaN — 0 (`ClampLength`).
fn length_value(px: f64, percent: f64, has_percent: bool, non_negative: bool) -> Value {
    let number = |x: f64| if x.is_nan() { 0.0 } else { x };
    let (px, percent) = (number(px), number(percent));
    let f32_max = f64::from(f32::MAX);
    let lo = if non_negative { 0.0 } else { -f32_max };
    let has_percent = has_percent || percent != 0.0;
    if has_percent && px != 0.0 {
        let range = if non_negative {
            ValueRange::NonNegative
        } else {
            ValueRange::All
        };
        let px = if percent == 0.0 {
            px.clamp(MIN_CSS_LENGTH, MAX_CSS_LENGTH)
        } else {
            px.clamp(-f32_max, f32_max)
        };
        let calc = PixelsAndPercent {
            pixels: px as f32,
            percent: percent.clamp(-f32_max, f32_max) as f32,
            has_explicit_pixels: true,
            has_explicit_percent: true,
        };
        return Value::Math(Box::new(calc.to_math(range)));
    }
    if has_percent {
        return Value::Numeric(float(percent.clamp(lo, f32_max)), Unit::Percent);
    }
    let px = px.clamp(lo, f32_max).clamp(MIN_CSS_LENGTH, MAX_CSS_LENGTH);
    Value::Numeric(float(px), Unit::Length("px"))
}

/// `InterpolableColor::ConvertToColorSpace` в Oklab.
fn oklab(t: &Typed) -> Typed {
    let nums: [f64; COLOR_NUMS] = color_value::to_oklab(&t.nums);
    Typed::new(nums.to_vec(), Shape::Oklab)
}
