//! `border-*-radius` и `border-radius` (перенос `ParseBorderRadiusCorner`, `ConsumeRadii` из
//! `css_parsing_utils.cc` и `BorderRadius::ParseShorthand`, Chromium 157, BSD).

use super::{Bound, Context, Id, P, Parsed, R, Sep, Value, four, length_percent, slash};

/// `ConsumeLengthOrPercent(kNonNegative)` без quirk.
fn radius(p: &mut P, ctx: &Context) -> R<Value> {
    length_percent(p, ctx, Bound::NonNegative, true)
}

/// `CSSValuePair::kDropIdenticalValues`: равные полуоси — одно значение.
fn pair(x: Value, y: Value) -> Value {
    if x == y { x } else { Value::List(Sep::Space, vec![x, y]) }
}

/// `ParseBorderRadiusCorner`: `<length-percentage [0,∞]>{1,2}`.
pub(super) fn corner(p: &mut P, ctx: &Context) -> R<Value> {
    let x = radius(p, ctx)?;
    Some(match radius(p, ctx) {
        Some(y) => pair(x, y),
        None => x,
    })
}

/// `BorderRadius::ParseShorthand`: `<length-percentage [0,∞]>{1,4} [ / <length-percentage [0,∞]>{1,4} ]?`.
/// `alias` — разбор через `-webkit-border-radius`, где `a b` без `/` значит `a / b`.
pub(super) fn shorthand(lh: &[Id], p: &mut P, ctx: &Context, alias: bool) -> R<Parsed> {
    let mut count = 0;
    let mut horizontal = four(lh, p, |p| {
        let v = radius(p, ctx)?;
        count += 1;
        Some(v)
    })?;
    let vertical = if slash(p) {
        four(lh, p, |p| radius(p, ctx))?
    } else if alias && count == 2 {
        let y = horizontal[1].1.clone();
        let x = horizontal[0].1.clone();
        for (_, v) in &mut horizontal {
            *v = x.clone();
        }
        lh.iter().map(|&l| (l, y.clone())).collect()
    } else {
        return Some(horizontal);
    };
    Some(horizontal.into_iter().zip(vertical).map(|((l, x), (_, y))| (l, pair(x, y))).collect())
}
