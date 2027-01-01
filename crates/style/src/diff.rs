// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/style/computed_style.cc).

//! Вид различия вычисленных стилей (Blink `StyleDifference`): что нужно сделать с раскладкой,
//! прочитавшей прежний стиль. Как `ComputedStyle::ComputeDifference` (computed_style.cc:409) с
//! `VisualInvalidationDiff` (:705): по видам `invalidate` изменившихся полей
//! (`ComputedStyleBase::FieldInvalidationDiff`, таблицы `build.rs`).

use std::sync::{Arc, OnceLock};

use crate::computed::ComputedStyle;
use crate::groups::{EXTRA_INVALIDATE, INVALIDATE_KINDS, SLOT_INVALIDATE, layout};
use crate::vars::share_vars;

/// Различие стилей по возрастанию: `None` — стили равны для раскладки и отрисовки; `Paint` —
/// геометрия та же, отрисовка устарела (`NeedsNormalPaintInvalidation` без `NeedsFullLayout`,
/// computed_style.cc:1038); `Layout` — нужна раскладка (`DiffNeedsFullLayout`, :920, и
/// `DiffNeedsReshape`, :872).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StyleDifference {
    #[default]
    None,
    Paint,
    Layout,
}

impl StyleDifference {
    /// Нужна раскладка.
    pub fn needs_layout(self) -> bool {
        self == StyleDifference::Layout
    }

    /// Устарела хотя бы отрисовка.
    pub fn needs_paint(self) -> bool {
        self != StyleDifference::None
    }
}

/// Виды `invalidate`, которые раскладка не читает: только отрисовка и доступность (ветви
/// `VisualInvalidationDiff` без `SetNeedsFullLayout`). Общий вид `paint` сюда не входит: в Blink
/// его поля (`object-fit`, `shape-outside`, `fill`…) часть раскладки трогают в
/// `LayoutObject::StyleDidChange`, поэтому они, как и поля без `invalidate`, считаются
/// раскладкой.
const PAINT_ONLY: [&str; 9] = [
    "accent-color",
    "ax-style",
    "background-color",
    "border-outline-visited-color",
    "border-visual",
    "color",
    "currentcolor",
    "outline",
    "text-decoration",
];

/// Отрисовка поимённо. Положение слоёв фона: в Blink это часть поля `Background` (вид `background`),
/// и смена его — только отрисовка (`DiffNeedsNormalPaintInvalidation`, computed_style.cc:1055); у
/// longhand-ов вида нет. `box-shadow`: виды `paint` и `visual-overflow` — область отрисовки
/// (`DiffNeedsRecomputeVisualOverflow`, :1183), которую раскладка не считает; `text-shadow` — `layout`.
const PAINT_NAMED: [css::PropertyId; 3] =
    [css::PropertyId::BackgroundPositionX, css::PropertyId::BackgroundPositionY, css::PropertyId::BoxShadow];

/// Анимации и переходы: `VisualInvalidationDiff` из их данных сверяет только `timeline-trigger-*`
/// (`DiffNeedsFullLayoutForAnimationTriggers`, computed_style.cc:303, :972), а на бокс влияют
/// значения, которые они дают свойствам. Отрисовка, а не «равны»: стиль сменился, новый нужен
/// анимациям и чтениям.
const PAINT_ANIMATION: [css::PropertyId; 17] = {
    use css::PropertyId as P;
    [
        P::AnimationComposition,
        P::AnimationDelay,
        P::AnimationDirection,
        P::AnimationDuration,
        P::AnimationFillMode,
        P::AnimationIterationCount,
        P::AnimationName,
        P::AnimationPlayState,
        P::AnimationRangeEnd,
        P::AnimationRangeStart,
        P::AnimationTimeline,
        P::AnimationTimingFunction,
        P::TransitionBehavior,
        P::TransitionDelay,
        P::TransitionDuration,
        P::TransitionProperty,
        P::TransitionTimingFunction,
    ]
};

/// Признаки «свойство задал автор» без `invalidate`: Blink их не сверяет (`FieldInvalidationDiff`), а
/// читает только тема (`theme.rs`). Её правки свойств видны в своих полях, но действующий вид
/// (`EffectiveAppearance`, у Blink — `layout` и `paint`) в стиль не пишется: его смена у `button`,
/// `textarea`, текстовых полей, `progress` и `meter` здесь не видна. Это верно, пока раскладка читает
/// только заданный `appearance`; начнёт читать действующий — ему нужно своё поле.
///
/// `DarkColorScheme` и `ColorSchemeFlagsIsNormal` — то же: от них системные цвета, `light-dark()`,
/// полосы прокрутки и цвет под холстом, а сам `color-scheme` вида не имеет.
const PAINT_FLAGS: [&str; 5] = [
    "HasAuthorBackground",
    "HasAuthorBorder",
    "HasAuthorBorderRadius",
    "DarkColorScheme",
    "ColorSchemeFlagsIsNormal",
];

/// Биты видов [`PAINT_ONLY`].
fn paint_mask() -> u64 {
    static M: OnceLock<u64> = OnceLock::new();
    *M.get_or_init(|| {
        INVALIDATE_KINDS
            .iter()
            .enumerate()
            .filter(|(_, k)| PAINT_ONLY.contains(k))
            .fold(0, |m, (i, _)| m | 1 << i)
    })
}

/// Биты `invalidate` поля по (группа, слот): longhand-ы и дополнительные поля.
fn table() -> &'static [Box<[u64]>] {
    static T: OnceLock<Box<[Box<[u64]>]>> = OnceLock::new();
    T.get_or_init(|| {
        let l = layout();
        let mut t: Vec<Box<[u64]>> = l.groups.iter().map(|g| vec![0; g.len].into()).collect();
        for (at, bits) in l.slots.iter().zip(SLOT_INVALIDATE) {
            if let Some((g, s)) = *at {
                t[g as usize][s as usize] = bits;
            }
        }
        for p in PAINT_NAMED.into_iter().chain(PAINT_ANIMATION) {
            if let Some((g, s)) = l.slots[p.index()] {
                t[g as usize][s as usize] = SLOT_INVALIDATE[css::PropertyId::BackgroundColor.index()];
            }
        }
        for (e, bits) in l.extra.iter().zip(EXTRA_INVALIDATE) {
            t[e.at.0 as usize][e.at.1 as usize] =
                if PAINT_FLAGS.contains(&e.name()) { SLOT_INVALIDATE[css::PropertyId::BackgroundColor.index()] } else { bits };
        }
        t.into()
    })
}

/// Различие поля с битами `bits`: без `invalidate` (Blink сверяет такие поля вручную) — раскладка.
fn field(bits: u64) -> StyleDifference {
    if bits != 0 && bits & !paint_mask() == 0 {
        StyleDifference::Paint
    } else {
        StyleDifference::Layout
    }
}

/// Различие стилей `old` и `new`. Общие группы равны по указателю; размер шрифта, причуды полей
/// и адреса `url()` — раскладка; пользовательские свойства сами ничего не рисуют, но читаются
/// через `var()` значениями, которые сверяются отдельно, — отрисовка.
pub(crate) fn difference(old: &ComputedStyle, new: &ComputedStyle) -> StyleDifference {
    let d = difference_without_vars(old, new);
    if d.needs_layout() || Arc::ptr_eq(&old.vars, &new.vars) || old.vars == new.vars {
        return d;
    }
    d.max(StyleDifference::Paint)
}

/// `difference` нового стиля элемента с прежним; равный набор пользовательских свойств или равные
/// его части в новом заменяются прежними (`share_vars`): потомки наследуют их, и у них общее
/// равно по указателю. Сравнение наборов одно, в том числе при раскладке.
pub(crate) fn difference_sharing_vars(
    old: &ComputedStyle,
    new: &mut ComputedStyle,
) -> StyleDifference {
    let d = difference_without_vars(old, new);
    if share_vars(&mut new.vars, &old.vars) {
        return d;
    }
    d.max(StyleDifference::Paint)
}

/// Группа и слот `opacity`.
fn opacity_slot() -> Option<(usize, usize)> {
    static S: OnceLock<Option<(usize, usize)>> = OnceLock::new();
    *S.get_or_init(|| layout().slots[css::PropertyId::Opacity.index()].map(|(g, s)| (g as usize, s as usize)))
}

/// Различие `opacity` (Blink `StyleDifference::opacity_changed`, computed_style.cc:797): боксы она не
/// двигает, но переход через 1 создаёт или убирает контекст наложения
/// (`IsStackingContextWithoutContainment`), а порядок наложения хранит раскладка.
fn opacity_difference(old: &ComputedStyle, new: &ComputedStyle) -> StyleDifference {
    if (old.opacity() < 1.0) == (new.opacity() < 1.0) {
        StyleDifference::Paint
    } else {
        StyleDifference::Layout
    }
}

fn difference_without_vars(old: &ComputedStyle, new: &ComputedStyle) -> StyleDifference {
    if old.font_size != new.font_size
        || old.margin_quirks != new.margin_quirks
        || old.no_content != new.no_content
        || old.groups.len() != new.groups.len()
        || !(Arc::ptr_eq(&old.url_bases, &new.url_bases) || old.url_bases == new.url_bases)
    {
        return StyleDifference::Layout;
    }
    let t = table();
    let mut d = StyleDifference::None;
    for (g, (a, b)) in old.groups.iter().zip(new.groups.iter()).enumerate() {
        if Arc::ptr_eq(a, b) {
            continue;
        }
        for (s, (x, y)) in a.iter().zip(b.iter()).enumerate() {
            if x != y {
                d = d.max(if opacity_slot() == Some((g, s)) {
                    opacity_difference(old, new)
                } else {
                    field(t[g][s])
                });
                if d.needs_layout() {
                    return d;
                }
            }
        }
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use css::PropertyId;

    fn bits(name: &str) -> u64 {
        let p = PropertyId::from_name(name).expect("свойство");
        SLOT_INVALIDATE[p.index()]
    }

    /// Виды из `css_properties.json5`: цвет и оформление текста — отрисовка, размеры — раскладка.
    #[test]
    fn kinds_follow_blink_invalidate() {
        for p in ["color", "background-color", "text-decoration-line", "outline-color", "border-top-color"] {
            assert_eq!(field(bits(p)), StyleDifference::Paint, "{p}");
        }
        for p in ["width", "display", "font-size", "border-top-width", "visibility", "cursor", "object-fit"] {
            assert_eq!(field(bits(p)), StyleDifference::Layout, "{p}");
        }
    }

    /// `box-shadow` раскладку не трогает, `text-shadow` у Blink — `layout`.
    #[test]
    fn shadows_follow_blink_invalidate() {
        let of = |p: PropertyId| {
            let (g, s) = layout().slots[p.index()].expect("слот");
            field(table()[g as usize][s as usize])
        };
        assert_eq!(of(PropertyId::BoxShadow), StyleDifference::Paint);
        assert_eq!(of(PropertyId::TextShadow), StyleDifference::Layout);
    }

    /// Все longhand-ы анимаций и переходов — отрисовка, кроме `animation-trigger` и
    /// `timeline-trigger-*`; шкалы (`timeline-scope`, `*-timeline-*`) Blink сверяет для раскладки.
    #[test]
    fn animation_longhands_are_paint() {
        let l = layout();
        for p in PropertyId::all() {
            let name = p.name();
            let Some((g, s)) = l.slots[p.index()] else { continue };
            let d = field(table()[g as usize][s as usize]);
            if (name.starts_with("animation-") || name.starts_with("transition-")) && name != "animation-trigger" {
                assert_eq!(d, StyleDifference::Paint, "{name}");
            } else if name.contains("timeline") {
                assert_eq!(d, StyleDifference::Layout, "{name}");
            }
        }
    }
}
