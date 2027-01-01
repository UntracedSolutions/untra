//! Какие боксы создают стековый контекст (Blink `ComputedStyle::
//! CalculateIsStackingContextWithoutContainment`, computed_style.cc:2900, и
//! `LayoutObject::IsStackingContext`, layout_object.h:735).

use untra_css::{PropertyId as P, Sep, Value, ValueId as K};
use untra_style::ComputedStyle;

use crate::convert;

fn is(s: &ComputedStyle, p: P, k: K) -> bool {
    matches!(s.get(p), Some(Value::Ident(v)) if *v == k)
}

/// Значение задано и не `none`.
fn set(s: &ComputedStyle, p: P) -> bool {
    s.get(p).is_some() && !is(s, p, K::None)
}

/// Значение задано и не начальное `initial`.
fn differs(s: &ComputedStyle, p: P, initial: K) -> bool {
    s.get(p).is_some() && !is(s, p, initial)
}

/// Группирующие свойства (`HasStackingGroupingProperty`, computed_style.h:2230).
pub(crate) fn groups(s: &ComputedStyle) -> bool {
    convert::opacity(s) < 1.0
        || [
            P::Filter,
            P::WebkitBoxReflect,
            P::ClipPath,
            P::MaskImage,
            P::WebkitMaskBoxImageSource,
            P::BackdropFilter,
            P::ViewTransitionName,
        ]
        .into_iter()
        .any(|p| set(s, p))
        || differs(s, P::Isolation, K::Auto)
        || differs(s, P::MixBlendMode, K::Normal)
}

/// `transform-style: preserve-3d` (вычисленный, даже если используется `flat`) и
/// `HasTransformRelatedProperty` (computed_style.h:2275).
fn transforms(s: &ComputedStyle) -> bool {
    is(s, P::TransformStyle, K::Preserve3d)
        || [
            P::Transform,
            P::Translate,
            P::Rotate,
            P::Scale,
            P::OffsetPath,
            P::Perspective,
        ]
        .into_iter()
        .any(|p| set(s, p))
        || !matches!(
            s.get(P::OffsetPosition),
            None | Some(Value::Ident(K::Auto | K::Normal))
        )
}

/// `HasPropertyThatCreatesStackingContext` (computed_style.cc:1249): shorthand в `will-change` —
/// по его longhand-ам; `z-index` — где он действует.
fn will_change(s: &ComputedStyle, z_index: bool) -> bool {
    let items: &[Value] = match s.get(P::WillChange) {
        None | Some(Value::Ident(K::Auto)) => return false,
        Some(Value::List(Sep::Comma | Sep::Space, v)) => v,
        Some(v) => std::slice::from_ref(v),
    };
    let creates = |p: P| match p {
        P::Opacity
        | P::Transform
        | P::TransformStyle
        | P::Perspective
        | P::Translate
        | P::Rotate
        | P::Scale
        | P::OffsetPath
        | P::OffsetPosition
        | P::MaskImage
        | P::WebkitMaskBoxImageSource
        | P::ClipPath
        | P::WebkitBoxReflect
        | P::Filter
        | P::BackdropFilter
        | P::Position
        | P::MixBlendMode
        | P::Isolation
        | P::Contain
        | P::ViewTransitionName => true,
        P::ZIndex => z_index,
        _ => false,
    };
    items.iter().any(|v| {
        let id = match v {
            Value::CustomIdent(n) => P::from_name(&n.to_ascii_lowercase()),
            Value::Ident(k) => P::from_name(k.name()),
            _ => None,
        };
        id.map(P::resolve).is_some_and(|id| match id.longhands() {
            [] => creates(id),
            l => l.iter().copied().any(creates),
        })
    })
}

/// Создаёт ли бокс стековый контекст помимо `z-index`. `positioned` — `position` не `static`,
/// `pinned` — `fixed` или `sticky`, `z_index` — `z-index` действует. `inline` — строчный
/// незамещённый бокс: слой у него только при `position` или группирующем свойстве (Blink
/// `LayoutInline::LayerTypeRequired`, layout_inline.cc:833), сдерживание к нему не применяется.
/// `fixed_block` — бокс содержащий блок для `fixed` (`positioned::claims`): у не строчного бокса без
/// этого нет ни преобразований, ни сдерживания, и их свойства не читаются.
pub(crate) fn creates(
    s: &ComputedStyle,
    positioned: bool,
    pinned: bool,
    z_index: bool,
    inline: bool,
    fixed_block: bool,
) -> bool {
    groups(s)
        || (!inline && fixed_block && convert::layout_paint_containment(s) != taffy::Contain::NONE)
        || ((!inline || positioned) && (pinned || ((inline || fixed_block) && transforms(s)) || will_change(s, z_index)))
}
