//! Тени (`box-shadow`, `text-shadow`) в терминах раскладки.

use untra_css::{PropertyId as P, Unit, Value, ValueId as K};
use untra_style::ComputedStyle;

use super::{Color, PaintText};
use crate::RectF;

/// Тень бокса или текста: длины — CSS px, `currentcolor` разрешён.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Shadow {
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    /// У теней текста — ноль.
    pub spread: f32,
    pub color: Color,
    /// `inset`: внутренняя тень бокса.
    pub inset: bool,
    /// Тень строчного бокса (`LayoutInline`, не замещаемый элемент): внешняя не заходит под его фон, даже непрозрачный (Blink
    /// `InlineBoxFragmentPainter`: `background_is_skipped`).
    pub inline_box: bool,
}

impl Shadow {
    /// Область `r` вместе с тенью (`ShadowList::RectOutsetsIncludingOriginal`): внутренняя тень за
    /// `r` не выходит.
    pub(super) fn extent(&self, r: RectF) -> RectF {
        if self.inset {
            return r;
        }
        // `ShadowData::RectOutsets`.
        let reach = (1.5 * self.blur).ceil() + self.spread;
        let [left, right] = [reach - self.x, reach + self.x].map(|v| v.max(0.0));
        let [top, bottom] = [reach - self.y, reach + self.y].map(|v| v.max(0.0));
        RectF { x: r.x - left, y: r.y - top, width: r.width + left + right, height: r.height + top + bottom }
    }
}

/// `box-shadow` стиля в порядке списка; `inline_box` — см. [`Shadow::inline_box`].
pub(super) fn of(s: &ComputedStyle, inline_box: bool) -> Box<[Shadow]> {
    list(s, P::BoxShadow, inline_box, || untra_style::used_color(s, P::Color))
}

impl PaintText<'_> {
    /// `text-shadow` отрезка в порядке списка; `currentcolor` — цвет самого отрезка: у
    /// [`crate::Repaint`] он новее стиля раскладки.
    pub fn shadows(&self) -> Box<[Shadow]> {
        let c = self.color;
        let [r, g, b, a] = [c.r, c.g, c.b, c.a].map(f64::from);
        list(self.style, P::TextShadow, false, || Some(untra_css::Rgba { r, g, b, a }))
    }
}

/// `current` считается, только когда тени есть.
fn list(s: &ComputedStyle, p: P, inline_box: bool, current: impl FnOnce() -> Option<untra_css::Rgba>) -> Box<[Shadow]> {
    let Some(Value::List(_, items)) = s.get(p) else {
        return Box::default();
    };
    let (current, dark) = (current(), s.dark_scheme());
    items
        .iter()
        .filter_map(|v| shadow(v, current, dark, inline_box))
        .collect()
}

/// Вычисленная тень: цвет, сдвиги, размытие, у бокса — `spread` и `inset`.
fn shadow(v: &Value, current: Option<untra_css::Rgba>, dark: bool, inline_box: bool) -> Option<Shadow> {
    let Value::List(_, parts) = v else {
        return None;
    };
    let mut px = parts.iter().filter_map(|v| match v {
        Value::Numeric(n, Unit::Length("px")) => Some(*n as f32),
        _ => None,
    });
    let color = parts
        .iter()
        .find_map(|v| untra_style::part_color(v, current, dark))
        .or(current)?;
    Some(Shadow {
        x: px.next()?,
        y: px.next()?,
        blur: px.next().unwrap_or(0.0),
        spread: px.next().unwrap_or(0.0),
        color: Color {
            r: color.r as f32,
            g: color.g as f32,
            b: color.b as f32,
            a: color.a as f32,
        },
        inset: parts
            .iter()
            .any(|v| matches!(v, Value::Ident(K::Inset))),
        inline_box,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Системное слово — по схеме элемента, `currentcolor` — готовым цветом.
    #[test]
    fn system_words_follow_the_scheme() {
        let red = untra_css::Rgba { r: 255.0, g: 0.0, b: 0.0, a: 1.0 };
        let color = |word, dark| {
            let px = Value::Numeric(1.0, Unit::Length("px"));
            let v = Value::List(untra_css::Sep::Space, vec![Value::Ident(word), px.clone(), px]);
            let c = shadow(&v, Some(red), dark, false).unwrap().color;
            [c.r, c.g, c.b, c.a]
        };
        assert_eq!(color(K::Canvastext, false), [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(color(K::Canvastext, true), [255.0, 255.0, 255.0, 1.0]);
        assert_eq!(color(K::Buttonface, true), [107.0, 107.0, 107.0, 1.0]);
        assert_eq!(color(K::Currentcolor, true), [255.0, 0.0, 0.0, 1.0]);
    }
}
