//! `filter` и `mix-blend-mode` стекового контекста (Blink `FilterOperationResolver::
//! CreateFilterOperations`, `FragmentPaintPropertyTreeBuilder::UpdateEffect` и `UpdateFilter`).

use std::sync::Arc;

use untra_css::{PropertyId as P, Sep, Value, ValueId as K};
use untra_gfx::{Blend, FilterOp, Rgba};
use untra_style::ComputedStyle;

use crate::{convert, counts, transform};

/// Пределы длины `Length` (`kMaxValueForCssLength`, css_primitive_value.cc:51).
const MAX_LENGTH: f64 = 33_554_429.0;

/// Пределы угла (`CSSValueClampingUtils::ClampAngle`): наибольшее кратное 360°, точное в `double`.
const MAX_ANGLE: f64 = 2_867_080_569_122_160.0;

/// Эффекты бокса; хранятся только там, где есть хотя бы один.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Effects {
    /// Функции `filter`; пусто — фильтра нет.
    pub(super) filter: Arc<[FilterOp]>,
    pub(super) blend: Option<Blend>,
}

impl Effects {
    pub(crate) fn of(s: &ComputedStyle) -> Option<Box<Effects>> {
        let list = match s.get(P::Filter) {
            Some(Value::List(Sep::Space, list)) => list.as_slice(),
            _ => &[],
        };
        let mode = convert::ident(s, P::MixBlendMode).filter(|k| *k != K::Normal);
        if list.is_empty() && mode.is_none() {
            return None;
        }
        counts::add(|c| c.effects += 1);
        // `url()`: фильтры SVG не поддержаны, функция пропускается, как ненайденная ссылка.
        let filter: Arc<[FilterOp]> = list.iter().filter_map(|v| op(v, s)).collect();
        let blend = mode.and_then(|k| Blend::from_css(k.name()));
        (!filter.is_empty() || blend.is_some()).then(|| Box::new(Effects { filter, blend }))
    }
}

fn op(v: &Value, s: &ComputedStyle) -> Option<FilterOp> {
    let Value::Function(id, args) = v else { return None };
    let arg = args.first();
    // `calc(infinity)` больше `f32` — бесконечность, как у Blink: функция тогда не действует.
    let amount = arg.map_or(1.0, transform::number) as f32;
    let or_zero = arg.map_or(0.0, transform::number);
    let part = amount.clamp(0.0, 1.0);
    Some(match id {
        K::Grayscale => FilterOp::Grayscale(part),
        K::Sepia => FilterOp::Sepia(part),
        K::Invert => FilterOp::Invert(part),
        K::Opacity => FilterOp::Opacity(part),
        K::Saturate => FilterOp::Saturate(amount),
        K::Brightness => FilterOp::Brightness(amount),
        K::Contrast => FilterOp::Contrast(amount),
        K::HueRotate => FilterOp::HueRotate(or_zero.clamp(-MAX_ANGLE, MAX_ANGLE) as f32),
        K::Blur => FilterOp::Blur(or_zero.min(MAX_LENGTH) as f32),
        K::DropShadow => drop_shadow(arg?, untra_style::used_color(s, P::Color), s.dark_scheme())?,
        _ => return None,
    })
}

/// `x, y, размытие?` и цвет на любом месте; без цвета — `currentcolor`.
fn drop_shadow(v: &Value, current: Option<untra_css::Rgba>, dark: bool) -> Option<FilterOp> {
    let Value::List(_, parts) = v else { return None };
    let is_length = |v: &&Value| matches!(v, Value::Numeric(..) | Value::Math(_));
    let color = match parts.iter().find(|v| !is_length(v)) {
        Some(c) => untra_style::part_color(c, current, dark),
        None => current,
    };
    // `ComputeLength<float>`: за пределами `f32` — его крайние значения.
    let length = |v| transform::number(v).clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32;
    let mut lengths = parts.iter().filter(is_length).map(length);
    let offset = (lengths.next()?, lengths.next()?);
    let c = color?;
    let byte = |v: f64| v.round().clamp(0.0, 255.0) as u8;
    Some(FilterOp::DropShadow {
        offset,
        blur: lengths.next().unwrap_or(0.0),
        color: Rgba::new(byte(c.r), byte(c.g), byte(c.b), byte(c.a * 255.0)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Цвет `drop-shadow`: системное слово — по схеме элемента, `currentcolor` и без слова — `color`.
    #[test]
    fn drop_shadow_words_follow_the_scheme() {
        let red = untra_css::Rgba { r: 255.0, g: 0.0, b: 0.0, a: 1.0 };
        let color = |word: Option<K>, dark| {
            let px = Value::Numeric(1.0, untra_css::Unit::Length("px"));
            let parts = word.map(Value::Ident).into_iter().chain([px.clone(), px]).collect();
            match drop_shadow(&Value::List(Sep::Space, parts), Some(red), dark) {
                Some(FilterOp::DropShadow { color, .. }) => color,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(color(Some(K::Canvastext), false), Rgba::new(0, 0, 0, 255));
        assert_eq!(color(Some(K::Canvastext), true), Rgba::new(255, 255, 255, 255));
        assert_eq!(color(Some(K::Buttonface), true), Rgba::new(107, 107, 107, 255));
        assert_eq!(color(Some(K::Currentcolor), true), Rgba::new(255, 0, 0, 255));
        assert_eq!(color(None, true), Rgba::new(255, 0, 0, 255));
    }
}
