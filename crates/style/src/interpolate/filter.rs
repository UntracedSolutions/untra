//! Списки `filter` и `backdrop-filter`.
//!
//! Перенесено из эталонной версии Chromium (`versions.toml`, BSD-3-Clause), каталог
//! `third_party/blink/renderer/core/animation/`: `interpolable_filter.cc` (Copyright 2020),
//! `css_filter_list_interpolation_type.cc` (Copyright 2016), `interpolable_shadow.cc`
//! (Copyright 2020).

use css::{Sep, Unit, Value, ValueId as K};

use super::transform::{degrees, fixed, number};
use super::{length_value, mix, mix_length};
use crate::color::Color;
use crate::color_value::{self, Env};
use crate::values::gradient_angle;

/// Каналы устаревшего цвета в Blink — 0…255 (`InterpolableColor::param0_`).
const LEGACY_UNIT: f64 = 255.0;

/// `kApproxDoubleInfinityAngle` (css_value_clamping_utils.cc:35).
const MAX_ANGLE: f64 = 2_867_080_569_122_160.0;

/// `InterpolableFilter`.
#[derive(Clone, PartialEq, Debug)]
pub(super) struct Filter {
    /// Имя функции.
    kind: K,
    args: Args,
}

#[derive(Clone, PartialEq, Debug)]
enum Args {
    /// Доля или угол в градусах (`InterpolableNumber`).
    Number(f64),
    /// Радиус `blur()` в px (`InterpolableLength`).
    Radius(f64),
    Shadow(Shadow),
}

/// `InterpolableShadow`.
#[derive(Clone, PartialEq, Debug)]
struct Shadow {
    /// `x`, `y`, размытие в px.
    lengths: [f64; 3],
    /// Каналы, умноженные на альфу (устаревшие — 0…255), альфа, доля `currentcolor`.
    color: [f64; 5],
    /// Каналы — sRGB, иначе Oklab.
    legacy: bool,
}

impl Filter {
    /// `InterpolableFilter::MaybeConvertCSSValue`; `None` — `url()` и цвет, которого нет без
    /// элемента.
    fn of(v: &Value) -> Option<Filter> {
        let Value::Function(kind, args) = v else {
            return None;
        };
        let args = match (*kind, args.first()) {
            (
                K::Grayscale | K::Invert | K::Sepia | K::Brightness | K::Contrast | K::Opacity | K::Saturate,
                arg,
            ) => Args::Number(arg.map_or(Some(1.0), number)?),
            (K::HueRotate, arg) => Args::Number(arg.map_or(Some(0.0), degrees)?),
            (K::Blur, arg) => Args::Radius(arg.map_or(Some(0.0), fixed)?),
            (K::DropShadow, Some(arg)) => Args::Shadow(Shadow::of(arg)?),
            _ => return None,
        };
        Some(Filter { kind: *kind, args })
    }

    /// `InterpolableFilter::CreateInitialValue`: чем дополняется короткий список.
    fn initial(&self) -> Filter {
        let args = match self.args {
            Args::Number(_) => Args::Number(if self.one_based() { 1.0 } else { 0.0 }),
            Args::Radius(_) => Args::Radius(0.0),
            Args::Shadow(_) => {
                Args::Shadow(Shadow { lengths: [0.0; 3], color: [0.0; 5], legacy: true })
            }
        };
        Filter { kind: self.kind, args }
    }

    /// Начальное значение — единица.
    fn one_based(&self) -> bool {
        matches!(self.kind, K::Brightness | K::Contrast | K::Opacity | K::Saturate)
    }

    /// `InterpolableFilter::Interpolate` функций одного имени. Пространства цвета теней Blink
    /// здесь не сводит (`SetupColorInterpolationSpaces` не вызывается): каналы смешиваются как
    /// есть, пространство — начала.
    fn blend(from: &Filter, to: &Filter, progress: f64) -> Filter {
        let args = match (&from.args, &to.args) {
            (Args::Number(a), Args::Number(b)) => Args::Number(mix(*a, *b, progress)),
            (Args::Radius(a), Args::Radius(b)) => Args::Radius(mix_length(*a, *b, progress)),
            (Args::Shadow(a), Args::Shadow(b)) => Args::Shadow(Shadow {
                lengths: std::array::from_fn(|i| mix_length(a.lengths[i], b.lengths[i], progress)),
                color: std::array::from_fn(|i| mix(a.color[i], b.color[i], progress)),
                legacy: a.legacy,
            }),
            _ => unreachable!("имена функций равны"),
        };
        Filter { kind: from.kind, args }
    }

    /// `InterpolableFilter::Add`: у функций с начальной единицей сумма на единицу меньше.
    fn add(under: &Filter, value: &Filter) -> Filter {
        let args = match (&under.args, &value.args) {
            (Args::Number(a), Args::Number(b)) => {
                Args::Number(a + b - if under.one_based() { 1.0 } else { 0.0 })
            }
            (Args::Radius(a), Args::Radius(b)) => Args::Radius(a + b),
            (Args::Shadow(a), Args::Shadow(b)) => Args::Shadow(Shadow {
                lengths: std::array::from_fn(|i| a.lengths[i] + b.lengths[i]),
                color: std::array::from_fn(|i| a.color[i] + b.color[i]),
                legacy: a.legacy,
            }),
            _ => unreachable!("имена функций равны"),
        };
        Filter { kind: under.kind, args }
    }

    /// `InterpolableFilter::CreateFilterOperation` с зажимом.
    fn value(&self, current: &dyn Fn() -> Color) -> Value {
        let arg = match &self.args {
            Args::Radius(r) => length_value(*r, 0.0, false, true),
            Args::Shadow(s) => s.value(current),
            Args::Number(n) => match self.kind {
                K::HueRotate => Value::Numeric(*n, Unit::Angle("deg")),
                K::Brightness | K::Contrast | K::Saturate => Value::Numeric(n.max(0.0), Unit::Number),
                _ => Value::Numeric(super::clamp(*n, 0.0, 1.0), Unit::Number),
            },
        };
        Value::Function(self.kind, vec![arg])
    }
}

impl Shadow {
    /// `[цвет?, x, y, размытие?]`; без цвета — `currentcolor`.
    fn of(v: &Value) -> Option<Shadow> {
        let Value::List(_, items) = v else {
            return None;
        };
        let (color, items) = match items.first()? {
            Value::Numeric(..) | Value::Math(_) => (Value::Ident(K::Currentcolor), &items[..]),
            color => {
                // Слова, зависящие от схемы, уже стали цветом при вычислении стиля ([`computed`]).
                let env = Env { dark: false, keyword: &|_| None, bases: None };
                (env.compute(color.clone()), &items[1..])
            }
        };
        let (mut color, legacy) = color_value::interpolable(&color)?;
        if legacy {
            color[..3].iter_mut().for_each(|c| *c *= LEGACY_UNIT);
        }
        let blur = items.get(2).map_or(Some(0.0), fixed)?;
        Some(Shadow { lengths: [fixed(items.first()?)?, fixed(items.get(1)?)?, blur], color, legacy })
    }

    /// `InterpolableShadow::CreateShadowData`.
    fn value(&self, current: &dyn Fn() -> Color) -> Value {
        let mut color = self.color;
        if self.legacy {
            color[..3].iter_mut().for_each(|c| *c /= LEGACY_UNIT);
        }
        let [x, y, blur] = self.lengths;
        Value::List(
            Sep::Space,
            vec![
                color_value::interpolated(&color, self.legacy, current),
                length_value(x, 0.0, false, false),
                length_value(y, 0.0, false, false),
                length_value(blur, 0.0, false, true),
            ],
        )
    }
}

/// Вычисленное значение (`FilterOperationResolver::CreateFilterOperations`,
/// `ComputedStyleUtils::ValueForFilter`): пропущенные аргументы, доли вместо процентов, градусы;
/// у тени — цвет первым и размытие. `currentcolor` остаётся словом.
pub(crate) fn computed(v: Value, colors: &Env<'_>) -> Value {
    let one = |v: Value| match v {
        Value::Function(K::DropShadow, args) => {
            Value::Function(K::DropShadow, args.into_iter().map(|a| shadow_computed(a, colors)).collect())
        }
        Value::Function(K::HueRotate, args) if !args.is_empty() => {
            Value::Function(K::HueRotate, args.iter().map(|a| angle_computed(a, colors)).collect())
        }
        v => Filter::of(&v).map_or(v, |f| f.value(&|| Color::BLACK)),
    };
    match v {
        Value::List(sep, items) => Value::List(sep, items.into_iter().map(one).collect()),
        v => v,
    }
}

/// Угол в `deg`, `calc()` — с длинами элемента; предел — `CSSValueClampingUtils::ClampAngle`.
fn angle_computed(v: &Value, env: &Env<'_>) -> Value {
    match env.bases.map_or_else(|| v.clone(), |b| gradient_angle(v, b)) {
        Value::Numeric(n, Unit::Angle("deg")) => {
            let n = if n.is_nan() { 0.0 } else { n.clamp(-MAX_ANGLE, MAX_ANGLE) };
            Value::Numeric(n, Unit::Angle("deg"))
        }
        v => v,
    }
}

fn shadow_computed(v: Value, colors: &Env<'_>) -> Value {
    let Value::List(sep, mut items) = v else {
        return v;
    };
    if matches!(items.first(), Some(Value::Numeric(..) | Value::Math(_))) {
        items.insert(0, Value::Ident(K::Currentcolor));
    }
    if items.len() == 3 {
        items.push(length_value(0.0, 0.0, false, true));
    }
    Value::List(sep, items.into_iter().map(|i| colors.compute(i)).collect())
}

/// `CSSFilterListInterpolationType::MaybeConvertValue`: `none` — пустой список.
pub(super) fn convert(v: &Value) -> Option<Vec<Filter>> {
    match v {
        Value::Ident(K::None) => Some(Vec::new()),
        Value::List(_, items) => items.iter().map(Filter::of).collect(),
        _ => None,
    }
}

pub(super) fn value(list: &[Filter], current: &dyn Fn() -> Color) -> Value {
    if list.is_empty() {
        return Value::Ident(K::None);
    }
    Value::List(Sep::Space, list.iter().map(|f| f.value(current)).collect())
}

/// Имена функций совпадают на общей длине.
fn aligned(a: &[Filter], b: &[Filter]) -> bool {
    a.iter().zip(b).all(|(a, b)| a.kind == b.kind)
}

/// `MaybeMergeSingles`: короткий список дополняется начальными значениями функций длинного.
pub(super) fn merge(mut a: Vec<Filter>, mut b: Vec<Filter>) -> Option<(Vec<Filter>, Vec<Filter>)> {
    if !aligned(&a, &b) {
        return None;
    }
    let len = a.len();
    a.extend(b.iter().skip(len).map(Filter::initial));
    let len = b.len();
    b.extend(a.iter().skip(len).map(Filter::initial));
    Some((a, b))
}

/// Смешение слитой пары.
pub(super) fn blend_lists(from: &[Filter], to: &[Filter], progress: f64) -> Vec<Filter> {
    from.iter().zip(to).map(|(a, b)| Filter::blend(a, b, progress)).collect()
}

/// `PerformAccumulativeComposition`: сложение общей части и хвост длинного списка; разные имена —
/// замена (`None`).
pub(super) fn accumulate(under: &[Filter], value: &[Filter]) -> Option<Vec<Filter>> {
    if !aligned(under, value) {
        return None;
    }
    let common = under.len().min(value.len());
    let sum = under.iter().zip(value).map(|(u, v)| Filter::add(u, v));
    Some(sum.chain(under[common..].iter().chain(&value[common..]).cloned()).collect())
}
