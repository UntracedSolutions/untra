//! Вычисленные значения longhands шрифта (`StyleBuilderConverter::ConvertFontWeight`,
//! `ConvertFontStretch`, `ConvertFontStyle`) в форме `getComputedStyle` Blink 157
//! (`ComputedStyleUtils::ValueForFont*`). Код не перенесён: только поведение.

use css::{PropertyId, Sep, Unit, Value, ValueId as K};

use crate::computed::ComputedStyle;
use crate::values::{Bases, evaluate};

/// Обрабатывает ли модуль свойство (до общего `values::computed`).
pub(crate) fn handles(prop: PropertyId) -> bool {
    matches!(
        prop,
        PropertyId::FontWeight
            | PropertyId::FontStretch
            | PropertyId::FontStyle
            | PropertyId::FontVariantLigatures
            | PropertyId::FontVariantNumeric
            | PropertyId::FontVariantAlternates
    )
}

/// Вычисленное значение longhand-а шрифта; `parent` — стиль родителя (`bolder`/`lighter`).
pub(crate) fn computed(prop: PropertyId, v: &Value, b: &Bases, parent: &ComputedStyle) -> Value {
    let out = match prop {
        PropertyId::FontWeight => weight(v, b, parent),
        PropertyId::FontStretch => stretch(v, b),
        PropertyId::FontStyle => style(v, b),
        PropertyId::FontVariantLigatures => Some(ligatures(v)),
        PropertyId::FontVariantNumeric => Some(ordered(v, NUMERIC)),
        PropertyId::FontVariantAlternates => Some(alternates(v)),
        _ => None,
    };
    out.unwrap_or_else(|| v.clone())
}

/// `FontSelectionValue`: знаковое число с фиксированной точкой и двумя дробными битами в
/// 16 битах (`ClampTo<int16_t>(x * 4)`, усечение к нулю).
fn selection_value(x: f64) -> f64 {
    let x = if x.is_nan() { 0.0 } else { x };
    (x * 4.0).clamp(-32768.0, 32767.0).trunc() / 4.0
}

/// Число или процент без единиц шрифта: литерал или математическая функция (`percent` — база
/// процента).
fn number(v: &Value, b: &Bases, percent: Option<f64>) -> Option<f64> {
    match v {
        Value::Numeric(n, Unit::Number | Unit::Integer | Unit::Percent) => Some(*n),
        Value::Math(m) => evaluate(m, b, percent),
        _ => None,
    }
}

/// `FontDescription::BolderWeight`/`LighterWeight` от веса родителя.
fn weight(v: &Value, b: &Bases, parent: &ComputedStyle) -> Option<Value> {
    let parent_weight = || match parent.get(PropertyId::FontWeight) {
        Some(Value::Numeric(n, _)) => *n,
        _ => 400.0,
    };
    let w = match v {
        Value::Ident(K::Normal) => 400.0,
        Value::Ident(K::Bold) => 700.0,
        Value::Ident(K::Bolder) => match parent_weight() {
            w if w < 350.0 => 400.0,
            w if w < 550.0 => 700.0,
            w if w < 900.0 => 900.0,
            w => w,
        },
        Value::Ident(K::Lighter) => match parent_weight() {
            w if w < 100.0 => w,
            w if w < 550.0 => 100.0,
            w if w < 750.0 => 400.0,
            _ => 700.0,
        },
        v => selection_value(number(v, b, None)?.clamp(1.0, 1000.0)),
    };
    Some(Value::Numeric(w, Unit::Number))
}

/// Ширина в процентах (`ValueForFontStretch`): ключевые слова — по таблице CSS Fonts 4 §2.4.
fn stretch(v: &Value, b: &Bases) -> Option<Value> {
    let p = match v {
        Value::Ident(id) => match id {
            K::UltraCondensed => 50.0,
            K::ExtraCondensed => 62.5,
            K::Condensed => 75.0,
            K::SemiCondensed => 87.5,
            K::Normal => 100.0,
            K::SemiExpanded => 112.5,
            K::Expanded => 125.0,
            K::ExtraExpanded => 150.0,
            K::UltraExpanded => 200.0,
            _ => return None,
        },
        v => selection_value(number(v, b, Some(100.0))?),
    };
    Some(Value::Numeric(p, Unit::Percent))
}

/// Угол в градусах (`ComputeDegrees`).
fn degrees(v: &Value, b: &Bases) -> Option<f64> {
    match v {
        Value::Numeric(n, Unit::Angle(u)) => Some(match *u {
            "rad" => n.to_degrees(),
            "grad" => n * 0.9,
            "turn" => n * 360.0,
            _ => *n,
        }),
        Value::Math(m) => evaluate(m, b, None),
        _ => None,
    }
}

/// `ValueForFontStyle`: `italic` остаётся, `oblique` без угла — `oblique`; угол — в градусах
/// `FontSelectionValue` в пределах ±90°, нулевой — `normal` (при любом
/// `FontStyleObliqueZeroDegreeAsNormal`).
fn style(v: &Value, b: &Bases) -> Option<Value> {
    let Value::List(_, items) = v else {
        return None;
    };
    let slope = selection_value(degrees(items.get(1)?, b)?).clamp(-90.0, 90.0);
    if slope == 0.0 {
        return Some(Value::Ident(K::Normal));
    }
    Some(Value::List(
        Sep::Space,
        vec![
            Value::Ident(K::Oblique),
            Value::Numeric(slope, Unit::Angle("deg")),
        ],
    ))
}

fn words(v: &Value) -> Vec<&Value> {
    match v {
        Value::List(_, items) => items.iter().collect(),
        v => vec![v],
    }
}

/// Список из значений: пусто — `normal`, одно — само значение.
fn list(mut items: Vec<Value>) -> Value {
    match items.len() {
        0 => Value::Ident(K::Normal),
        1 => items.remove(0),
        _ => Value::List(Sep::Space, items),
    }
}

/// Группы `font-variant-numeric` в порядке `ValueForFontVariantNumeric`.
const NUMERIC: &[&[K]] = &[
    &[K::LiningNums, K::OldstyleNums],
    &[K::ProportionalNums, K::TabularNums],
    &[K::DiagonalFractions, K::StackedFractions],
    &[K::Ordinal],
    &[K::SlashedZero],
];

/// Ключевые слова по группам в порядке групп.
fn ordered(v: &Value, groups: &[&[K]]) -> Value {
    let present = words(v);
    let mut out = Vec::new();
    for group in groups {
        out.extend(
            present
                .iter()
                .filter(|w| matches!(w, Value::Ident(id) if group.contains(id)))
                .map(|w| (*w).clone()),
        );
    }
    if out.len() == present.len() {
        list(out)
    } else {
        v.clone()
    }
}

/// Группы `font-variant-ligatures` (включено, выключено) в порядке
/// `ValueForFontVariantLigatures`.
const LIGATURES: [[K; 2]; 4] = [
    [K::CommonLigatures, K::NoCommonLigatures],
    [K::DiscretionaryLigatures, K::NoDiscretionaryLigatures],
    [K::HistoricalLigatures, K::NoHistoricalLigatures],
    [K::Contextual, K::NoContextual],
];

/// `ValueForFontVariantLigatures`: все четыре выключены — `none`.
fn ligatures(v: &Value) -> Value {
    if matches!(v, Value::Ident(K::None | K::Normal)) {
        return v.clone();
    }
    let present = words(v);
    let all_off = LIGATURES
        .iter()
        .all(|[_, off]| present.contains(&&Value::Ident(*off)));
    if all_off {
        return Value::Ident(K::None);
    }
    let groups: Vec<&[K]> = LIGATURES.iter().map(|g| &g[..]).collect();
    ordered(v, &groups)
}

/// `ValueForFontVariantAlternates`: `stylistic()`, `historical-forms`, `swash()`,
/// `ornaments()`, `annotation()`, `styleset()`, `character-variant()`.
fn alternates(v: &Value) -> Value {
    const ORDER: [K; 7] = [
        K::Stylistic,
        K::HistoricalForms,
        K::Swash,
        K::Ornaments,
        K::Annotation,
        K::Styleset,
        K::CharacterVariant,
    ];
    let present = words(v);
    let key = |w: &Value| match w {
        Value::Ident(id) | Value::Function(id, _) => ORDER.iter().position(|k| k == id),
        _ => None,
    };
    if present.iter().any(|w| key(w).is_none()) {
        return v.clone();
    }
    let mut out: Vec<Value> = present.into_iter().cloned().collect();
    out.sort_by_key(|w| key(w));
    list(out)
}
