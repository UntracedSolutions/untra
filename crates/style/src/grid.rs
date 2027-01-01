//! Вычисленные значения longhands сетки в форме `getComputedStyle` Blink 157 без раскладки
//! (`ComputedStyleUtils::ValueForGridTrackList` вне grid-контейнера, `ValueForGridPosition`,
//! `GridAutoFlow::CSSValueFromComputedStyleInternal`). Код не перенесён: только поведение.

use css::{PropertyId, Sep, Unit, Value, ValueId as K};

/// `kGridMaxTracks`.
const MAX_TRACKS: f64 = 10_000_000.0;

/// Вычисленное значение longhand-а сетки после перевода длин в `px` (`values::computed`).
pub(crate) fn computed(prop: PropertyId, v: Value) -> Value {
    match prop {
        PropertyId::GridTemplateRows
        | PropertyId::GridTemplateColumns
        | PropertyId::GridAutoRows
        | PropertyId::GridAutoColumns => track_list(v),
        PropertyId::GridAutoFlow => auto_flow(&v),
        PropertyId::GridRowStart
        | PropertyId::GridRowEnd
        | PropertyId::GridColumnStart
        | PropertyId::GridColumnEnd => position(v),
        _ => v,
    }
}

/// `SpecifiedValueForGridTrackSize`: `minmax(auto, <flex>)` — сама гибкая величина.
fn track_size(v: Value) -> Value {
    match v {
        Value::Function(K::Minmax, mut args)
            if args.len() == 2
                && args[0] == Value::Ident(K::Auto)
                && matches!(args[1], Value::Numeric(_, Unit::Flex)) =>
        {
            args.remove(1)
        }
        v => v,
    }
}

/// Список дорожек: размеры по `track_size`, у `repeat(N, …)` число повторов ограничено
/// `CSSGridIntegerRepeatValue::ClampRepetitions` (не больше `kGridMaxTracks` и его доли на
/// число дорожек — у subgrid на число наборов имён); число — `kNumber`, как в
/// `PopulateIntegerRepeater`.
fn track_list(v: Value) -> Value {
    let Value::List(sep, items) = v else {
        return v;
    };
    let subgrid = items.first() == Some(&Value::Ident(K::Subgrid));
    let items = items
        .into_iter()
        .map(|item| match item {
            Value::Function(K::Repeat, args) => Value::Function(K::Repeat, repeat(args, subgrid)),
            item => track_size(item),
        })
        .collect();
    Value::List(sep, items)
}

fn repeat(mut args: Vec<Value>, subgrid: bool) -> Vec<Value> {
    if let [count, Value::List(_, inner)] = &mut args[..] {
        let per_repeat = inner
            .iter()
            .filter(|i| matches!(i, Value::Bracketed(_)) == subgrid)
            .count()
            .max(1) as f64;
        if let Value::Numeric(n, unit @ (Unit::Integer | Unit::Number)) = count {
            *n = n.min(MAX_TRACKS).min((MAX_TRACKS / per_repeat).floor());
            *unit = Unit::Number;
        }
        let items = std::mem::take(inner).into_iter().map(track_size).collect();
        *inner = items;
    }
    args
}

/// `GridAutoFlow`: `row` | `dense` (строки плотно) | `column` | `column dense`.
fn auto_flow(v: &Value) -> Value {
    let words: Vec<&Value> = match v {
        Value::List(_, items) => items.iter().collect(),
        v => vec![v],
    };
    let column = words.contains(&&Value::Ident(K::Column));
    let dense = words.contains(&&Value::Ident(K::Dense));
    let mut out = Vec::new();
    if column {
        out.push(Value::Ident(K::Column));
    }
    if dense {
        out.push(Value::Ident(K::Dense));
    }
    if out.is_empty() {
        out.push(Value::Ident(K::Row));
    }
    Value::List(Sep::Space, out)
}

/// `ConvertGridPosition` и `ValueForGridPosition` (числа — `kNumber`): число повторов `span` —
/// в `[1, 10⁷]`, номер линии — в `[-10⁷, 10⁷]` (ноль из `calc()` — 1); `span 1` с именем —
/// без числа.
fn position(v: Value) -> Value {
    let Value::List(sep, items) = v else {
        return v;
    };
    let span = items.first() == Some(&Value::Ident(K::Span));
    let name = items
        .iter()
        .find(|i| matches!(i, Value::CustomIdent(_)))
        .cloned();
    let number = items.iter().find_map(|i| match i {
        Value::Numeric(n, _) => Some(*n),
        _ => None,
    });
    let n = match number {
        None => 1.0,
        Some(n) if span => n.clamp(1.0, MAX_TRACKS),
        Some(0.0) => 1.0,
        Some(n) => n.clamp(-MAX_TRACKS, MAX_TRACKS),
    };
    let mut out = Vec::new();
    if span {
        out.push(Value::Ident(K::Span));
    }
    if !(span && n == 1.0 && name.is_some()) {
        out.push(Value::Numeric(n, Unit::Number));
    }
    out.extend(name);
    Value::List(sep, out)
}
