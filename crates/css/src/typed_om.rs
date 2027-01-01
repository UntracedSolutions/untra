// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/cssom/):
//   css_numeric_value_type.cc, css_numeric_sum_value.h, css_numeric_value.cc, css_unit_value.cc
//   css_math_{sum,product,negate,invert,min,max,clamp}.cc, css_unparsed_value.cc

//! Числа CSS Typed OM без объектов страницы: тип (`CSSNumericValueType`), единицы, сведение к
//! сумме (`CSSNumericSumValue`), текст и переход к `calc()` и обратно.
//!
//! Объекты `CSSNumericValue` живут в `dom`; здесь — снимок их дерева (`Numeric`).

use crate::calc::{Math, MathNode, MathNodeKind, MathOperator, ValueRange};
use crate::parse::{Context, parse_value};
use crate::properties::PropertyId;
use crate::value::{Unit, Value};
use cssparser::{Parser, ToCss, Token, TokenSerializationType};

/// `CSSNumericValueType::BaseType`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BaseType {
    Length,
    Angle,
    Time,
    Frequency,
    Resolution,
    Flex,
    Percent,
}

impl BaseType {
    pub const ALL: [BaseType; 7] = [
        BaseType::Length,
        BaseType::Angle,
        BaseType::Time,
        BaseType::Frequency,
        BaseType::Resolution,
        BaseType::Flex,
        BaseType::Percent,
    ];

    /// `UnitTypeToBaseType`; у числа базового типа нет.
    fn of(u: Unit) -> Option<BaseType> {
        Some(match u {
            Unit::Number | Unit::Integer => return None,
            Unit::Percent => BaseType::Percent,
            Unit::Length(_) => BaseType::Length,
            Unit::Angle(_) => BaseType::Angle,
            Unit::Time(_) => BaseType::Time,
            Unit::Frequency(_) => BaseType::Frequency,
            Unit::Resolution(_) => BaseType::Resolution,
            Unit::Flex => BaseType::Flex,
        })
    }
}

/// `CSSNumericValueType`: показатели степеней и подсказка процента.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct NumericType {
    exponents: [i32; 7],
    hint: Option<BaseType>,
}

impl NumericType {
    pub fn of_unit(u: Unit) -> Self {
        Self::with_exponent(1, u)
    }

    fn with_exponent(exponent: i32, u: Unit) -> Self {
        let mut t = Self::default();
        if let Some(b) = BaseType::of(u) {
            t.exponents[b as usize] = exponent;
        }
        t
    }

    pub fn exponent(&self, b: BaseType) -> i32 {
        self.exponents[b as usize]
    }

    pub fn percent_hint(&self) -> Option<BaseType> {
        self.hint
    }

    /// `NegateExponents`: подсказка не меняется.
    pub fn negated(mut self) -> Self {
        self.exponents.iter_mut().for_each(|e| *e = e.wrapping_neg());
        self
    }

    /// `ApplyPercentHint`.
    fn apply_hint(&mut self, hint: BaseType) {
        let percent = self.exponents[BaseType::Percent as usize];
        let e = &mut self.exponents[hint as usize];
        *e = e.wrapping_add(percent);
        self.exponents[BaseType::Percent as usize] = 0;
        self.hint = Some(hint);
    }

    /// Общая часть `Add` и `Multiply`: разные подсказки несовместимы.
    fn unify_hints(a: &mut Self, b: &mut Self) -> bool {
        match (a.hint, b.hint) {
            (Some(x), Some(y)) if x != y => return false,
            (Some(x), _) => b.apply_hint(x),
            (None, Some(y)) => a.apply_hint(y),
            (None, None) => {}
        }
        true
    }

    /// `CSSNumericValueType::Add`; `None` — типы несовместимы.
    pub fn checked_add(mut self, mut other: Self) -> Option<Self> {
        if !Self::unify_hints(&mut self, &mut other) {
            return None;
        }
        for b in BaseType::ALL {
            let i = b as usize;
            if self.exponents[i] == other.exponents[i] {
                continue;
            }
            if b != BaseType::Percent {
                self.apply_hint(b);
                other.apply_hint(b);
            }
            if self.exponents[i] != other.exponents[i] {
                return None;
            }
        }
        Some(self)
    }

    /// `CSSNumericValueType::Multiply`.
    pub fn multiply(mut self, mut other: Self) -> Option<Self> {
        if !Self::unify_hints(&mut self, &mut other) {
            return None;
        }
        for (a, b) in self.exponents.iter_mut().zip(other.exponents) {
            *a = a.wrapping_add(b);
        }
        Some(self)
    }

    fn has_entries(&self) -> bool {
        self.exponents.iter().any(|e| *e != 0)
    }

    /// `IsOnlyNonZeroEntry(type, 1)`.
    fn is_only(&self, b: BaseType) -> bool {
        BaseType::ALL.iter().all(|t| self.exponent(*t) == i32::from(*t == b))
    }

    pub fn matches_base(&self, b: BaseType) -> bool {
        self.is_only(b) && self.hint.is_none()
    }

    pub fn matches_percentage(&self) -> bool {
        self.is_only(BaseType::Percent)
    }

    pub fn matches_base_or_percentage(&self, b: BaseType) -> bool {
        self.is_only(b) || self.is_only(BaseType::Percent)
    }

    pub fn matches_number(&self) -> bool {
        !self.has_entries() && self.hint.is_none()
    }
}

/// `CSSNumericValue::UnitFromName` вместе с `IsValidUnit`.
pub fn unit_from_name(name: &str) -> Option<Unit> {
    if name.eq_ignore_ascii_case("number") {
        Some(Unit::Number)
    } else if name.eq_ignore_ascii_case("percent") || name == "%" {
        Some(Unit::Percent)
    } else {
        Unit::from_dimension(name)
    }
}

/// `CSSUnitValue::unit`.
pub fn unit_name(u: Unit) -> &'static str {
    match u {
        Unit::Number | Unit::Integer => "number",
        Unit::Percent => "percent",
        u => u.suffix(),
    }
}

/// `CSSUnitValue::ConvertTo`: `None` — единицы несовместимы.
pub fn convert_unit(value: f64, from: Unit, to: Unit) -> Option<f64> {
    if from == to {
        return Some(value);
    }
    let canonical = canonical(from)?;
    if Some(canonical) != self::canonical(to) {
        return None;
    }
    Some(value * (crate::calc::unit_scale(from) / crate::calc::unit_scale(to)))
}

fn canonical(u: Unit) -> Option<Unit> {
    crate::calc::canonical_unit_of(u)
}

/// Слагаемое `CSSNumericSumValue::Term`: множитель и показатели единиц.
#[derive(Clone, PartialEq, Debug)]
struct Term {
    value: f64,
    /// `UnitMap`: упорядочено по имени единицы, без нулевых показателей.
    units: Vec<(Unit, i32)>,
}

impl Term {
    /// `MultiplyUnitMaps`.
    fn multiply(&self, other: &Term) -> Term {
        let mut units = self.units.clone();
        for &(u, e) in &other.units {
            match units.binary_search_by(|(k, _)| k.suffix().cmp(u.suffix())) {
                Ok(i) => {
                    units[i].1 = units[i].1.wrapping_add(e);
                    if units[i].1 == 0 {
                        units.remove(i);
                    }
                }
                Err(i) => units.insert(i, (u, e)),
            }
        }
        Term { value: self.value * other.value, units }
    }

    /// `NumericTypeFromUnitMap`.
    fn numeric_type(&self) -> NumericType {
        self.units.iter().fold(NumericType::default(), |t, &(u, e)| {
            t.multiply(NumericType::with_exponent(e, u)).unwrap_or(t)
        })
    }

    /// `CSSNumericSumValueEntryToUnitValue`.
    fn as_unit(&self) -> Option<(f64, Unit)> {
        match self.units[..] {
            [] => Some((self.value, Unit::Number)),
            [(u, 1)] => Some((self.value, u)),
            _ => None,
        }
    }
}

/// Снимок дерева `CSSNumericValue`.
#[derive(Clone, PartialEq, Debug)]
pub enum Numeric {
    Unit(f64, Unit),
    Sum(Vec<Numeric>),
    Product(Vec<Numeric>),
    Min(Vec<Numeric>),
    Max(Vec<Numeric>),
    Negate(Box<Numeric>),
    Invert(Box<Numeric>),
    Clamp(Box<[Numeric; 3]>),
}

/// Предел слагаемых произведения сумм: `(a + b) * (a + b) * …` удваивает их каждым множителем.
const MAX_TERMS: usize = 1 << 16;

/// Ошибка `toSum()`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SumError {
    /// `Invalid value for conversion`.
    InvalidValue,
    /// `There were leftover terms that were not converted`.
    Leftover,
}

impl Numeric {
    /// `SumValue`; пустого списка слагаемых не бывает.
    fn sum_value(&self) -> Option<Vec<Term>> {
        match self {
            Numeric::Unit(v, u) => {
                let units = match u {
                    Unit::Number | Unit::Integer => Vec::new(),
                    u => vec![(canonical(*u).unwrap_or(*u), 1)],
                };
                Some(vec![Term { value: v * crate::calc::unit_scale(*u), units }])
            }
            Numeric::Sum(values) => {
                let mut sum: Vec<Term> = Vec::new();
                for v in values {
                    for term in v.sum_value()? {
                        match sum.iter_mut().find(|t| t.units == term.units) {
                            Some(t) => t.value += term.value,
                            None => sum.push(term),
                        }
                    }
                }
                let first = sum.first()?.numeric_type();
                sum.iter().all(|t| first.checked_add(t.numeric_type()).is_some()).then_some(sum)
            }
            Numeric::Product(values) => {
                let mut sum = vec![Term { value: 1.0, units: Vec::new() }];
                for v in values {
                    let child = v.sum_value()?;
                    if sum.len().saturating_mul(child.len()) > MAX_TERMS {
                        return None;
                    }
                    sum = sum.iter().flat_map(|a| child.iter().map(|b| a.multiply(b))).collect();
                }
                Some(sum)
            }
            Numeric::Min(values) => Self::extreme(values, |v, best| v < best),
            Numeric::Max(values) => Self::extreme(values, |v, best| v > best),
            Numeric::Negate(v) => {
                let mut sum = v.sum_value()?;
                sum.iter_mut().for_each(|t| t.value *= -1.0);
                Some(sum)
            }
            Numeric::Invert(v) => {
                let mut term = v.single_term()?;
                term.units.iter_mut().for_each(|(_, e)| *e = e.wrapping_neg());
                term.value = 1.0 / term.value;
                Some(vec![term])
            }
            Numeric::Clamp(parts) => {
                let [lower, value, upper] = &**parts;
                let (lower, mut value, upper) =
                    (lower.single_term()?, value.single_term()?, upper.single_term()?);
                if value.units != lower.units || upper.units != lower.units {
                    return None;
                }
                // `std::min` и `std::max`: при NaN остаётся первый аргумент.
                let least = if upper.value < value.value { upper.value } else { value.value };
                value.value = if lower.value < least { least } else { lower.value };
                Some(vec![value])
            }
        }
    }

    /// `CSSNumericValue::Equals`. `CSSMathInvert` в Blink сравнивает себя с `CSSMathNegate`
    /// (`css_math_invert.h`), поэтому это не `PartialEq`.
    pub fn equals(&self, other: &Numeric) -> bool {
        let all = |a: &[Numeric], b: &[Numeric]| {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.equals(b))
        };
        match (self, other) {
            (Numeric::Unit(a, u), Numeric::Unit(b, w)) => a == b && u == w,
            (Numeric::Sum(a), Numeric::Sum(b))
            | (Numeric::Product(a), Numeric::Product(b))
            | (Numeric::Min(a), Numeric::Min(b))
            | (Numeric::Max(a), Numeric::Max(b)) => all(a, b),
            (Numeric::Clamp(a), Numeric::Clamp(b)) => all(&a[..], &b[..]),
            (Numeric::Negate(a) | Numeric::Invert(a), Numeric::Negate(b)) => a.equals(b),
            _ => false,
        }
    }

    fn single_term(&self) -> Option<Term> {
        let mut sum = self.sum_value()?;
        if sum.len() == 1 { sum.pop() } else { None }
    }

    /// `CSSMathMin::SumValue` / `CSSMathMax::SumValue`.
    fn extreme(values: &[Numeric], better: fn(f64, f64) -> bool) -> Option<Vec<Term>> {
        let mut best = values.first()?.single_term()?;
        for v in &values[1..] {
            let term = v.single_term()?;
            if term.units != best.units {
                return None;
            }
            if better(term.value, best.value) {
                best = term;
            }
        }
        Some(vec![best])
    }

    /// `CSSNumericValue::to(UnitType)`.
    pub fn to_unit(&self, to: Unit) -> Option<f64> {
        let (v, u) = self.single_term()?.as_unit()?;
        convert_unit(v, u, to)
    }

    /// `CSSNumericValue::toSum`: слагаемые результата; без `units` — по имени единицы.
    pub fn to_sum(&self, units: &[Unit]) -> Result<Vec<(f64, Unit)>, SumError> {
        let sum = self.sum_value().ok_or(SumError::InvalidValue)?;
        let mut values = sum
            .iter()
            .map(Term::as_unit)
            .collect::<Option<Vec<_>>>()
            .ok_or(SumError::InvalidValue)?;
        if units.is_empty() {
            values.sort_by_key(|(_, u)| unit_name(*u));
            return Ok(values);
        }
        let mut result = Vec::with_capacity(units.len());
        for &target in units {
            let mut total = 0.0;
            values.retain(|&(v, u)| match convert_unit(v, u, target) {
                Some(v) => {
                    total += v;
                    false
                }
                None => true,
            });
            result.push((total, target));
        }
        if values.is_empty() { Ok(result) } else { Err(SumError::Leftover) }
    }

    /// `CSSNumericValue::toString`.
    pub fn css_text(&self) -> String {
        let mut out = String::new();
        self.write(false, false, &mut out);
        out
    }

    /// `BuildCSSText(Nested, ParenLess)`.
    fn write(&self, nested: bool, paren_less: bool, out: &mut String) {
        let list = |name: &str, values: &[Numeric], out: &mut String| {
            out.push_str(name);
            for (i, v) in values.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                v.write(true, true, out);
            }
            out.push(')');
        };
        match self {
            Numeric::Unit(v, u) => return crate::calc::literal_text(*v, *u, out),
            Numeric::Min(values) => return list("min(", values, out),
            Numeric::Max(values) => return list("max(", values, out),
            Numeric::Clamp(parts) => return list("clamp(", &parts[..], out),
            _ => {}
        }
        if !paren_less {
            out.push_str(if nested { "(" } else { "calc(" });
        }
        match self {
            Numeric::Negate(v) => {
                out.push('-');
                v.write(true, false, out);
            }
            Numeric::Invert(v) => {
                out.push_str("1 / ");
                v.write(true, false, out);
            }
            Numeric::Sum(values) | Numeric::Product(values) => {
                let is_sum = matches!(self, Numeric::Sum(_));
                for (i, v) in values.iter().enumerate() {
                    let (sign, v) = match v {
                        _ if i == 0 => ("", v),
                        Numeric::Negate(inner) if is_sum => (" - ", &**inner),
                        Numeric::Invert(inner) if !is_sum => (" / ", &**inner),
                        _ => (if is_sum { " + " } else { " * " }, v),
                    };
                    out.push_str(sign);
                    v.write(true, false, out);
                }
            }
            _ => {}
        }
        if !paren_less {
            out.push(')');
        }
    }

    /// `CSSNumericValue::FromCSSValue`: `None` — значение числом Typed OM не выражается.
    pub fn from_value(value: &Value) -> Option<Numeric> {
        match value {
            // `CSSUnitValue::FromCSSValue`: `IsValidUnit(kUserUnits)` ложно (css_numeric_value.cc:330).
            Value::Numeric(_, Unit::USER_UNITS) => None,
            Value::Numeric(v, u) => Some(Numeric::Unit(*v, plain_unit(*u))),
            Value::Math(m) if !m.is_opaque() => from_node(m.root()),
            _ => None,
        }
    }

    /// `CSSNumericValue::parse`: число с единицей или `calc()`, `min()`, `max()`, `clamp()`.
    pub fn parse(text: &str) -> Option<Numeric> {
        let mut p = Parser::new(text);
        p.skip_whitespace();
        let start = p.position();
        let token = p.next().ok()?.clone();
        let number = || crate::calc::numeric_prefix(p.slice_from(start));
        let (value, unit) = match &token {
            Token::Function(name) => {
                let known = ["calc", "-webkit-calc", "min", "max", "clamp"];
                if !known.iter().any(|k| name.eq_ignore_ascii_case(k)) {
                    return None;
                }
                // `ParseMathFunction(kCalc, stream)` от самой функции: весь текст — тело `calc()`.
                return from_node(Math::parse_expression(text)?.root());
            }
            Token::Number { .. } => (number()?, Unit::Number),
            Token::Percentage { .. } => (number()?, Unit::Percent),
            Token::Dimension { unit, .. } => (number()?, Unit::from_dimension(unit)?),
            _ => return None,
        };
        p.is_exhausted().then_some(Numeric::Unit(value, unit))
    }

    /// `IsValidScaleCoord` для нелитералов: `ResolvedUnitType` выражения — число.
    pub fn resolves_to_number(&self) -> bool {
        Math::from_numeric(self).is_some_and(|m| m.resolves_to_number())
    }

    /// Значение вне диапазона свойства, завёрнутое в `calc()` (`SetIsNestedCalc`).
    pub fn to_wrapped_value(&self, range: ValueRange) -> Option<Value> {
        Math::from_numeric(self).map(|m| Value::Math(Box::new(m.wrapped(range))))
    }

    /// `ToCSSValue` без свойства; `None` — выражение в `calc()` не выражается.
    pub fn to_value(&self) -> Option<Value> {
        match self {
            Numeric::Unit(v, u) => Some(Value::Numeric(*v, *u)),
            _ => Math::from_numeric(self).map(|m| Value::Math(Box::new(m))),
        }
    }
}

/// `kInteger` в Typed OM — `kNumber`.
fn plain_unit(u: Unit) -> Unit {
    if u == Unit::Integer { Unit::Number } else { u }
}

/// `CalcToNumericValue`.
fn from_node(root: MathNode<'_>) -> Option<Numeric> {
    let op = match root.kind() {
        MathNodeKind::Literal(v, u) => {
            let value = Numeric::Unit(v, plain_unit(u));
            return Some(if root.is_nested() { Numeric::Sum(vec![value]) } else { value });
        }
        MathNodeKind::ClampNone => return None,
        MathNodeKind::Operation(op) => op,
    };
    let all = || root.operands().map(from_node).collect::<Option<Vec<_>>>();
    match op {
        MathOperator::Invert => {
            return Some(Numeric::Invert(Box::new(from_node(root.operands().next()?)?)));
        }
        MathOperator::Min => return all().map(Numeric::Min),
        MathOperator::Max => return all().map(Numeric::Max),
        MathOperator::Clamp => {
            return Some(Numeric::Clamp(Box::new(all()?.try_into().ok()?)));
        }
        MathOperator::Add | MathOperator::Subtract | MathOperator::Multiply => {}
        _ => return None,
    }
    let is_sum = op != MathOperator::Multiply;
    let mut values = Vec::new();
    let mut node = root;
    while let MathNodeKind::Operation(op) = node.kind() {
        let combines = match op {
            MathOperator::Add | MathOperator::Subtract => is_sum,
            MathOperator::Multiply => !is_sum,
            _ => false,
        };
        // `CanCombineNodes`: вложенный `calc()` — отдельный узел.
        if !combines || (!values.is_empty() && node.is_nested()) {
            break;
        }
        let mut operands = node.operands();
        let (left, right) = (operands.next()?, operands.next()?);
        let value = from_node(right)?;
        values.push(if op == MathOperator::Subtract {
            Numeric::Negate(Box::new(value))
        } else {
            value
        });
        node = left;
    }
    values.push(from_node(node)?);
    values.reverse();
    Some(if is_sum { Numeric::Sum(values) } else { Numeric::Product(values) })
}

// --- Значения со ссылками на переменные (`CSSUnparsedValue`) ---

/// Сегмент `CSSUnparsedValue`: текст или `var()` с запасным значением.
#[derive(Clone, PartialEq, Debug)]
pub enum Segment {
    Text(String),
    Var(String, Option<Vec<Segment>>),
}

/// `ParserTokenStreamToTokens`: текст объявления → сегменты.
pub fn unparsed_segments(text: &str) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut text_run = String::new();
    collect_segments(&mut Parser::new(text), &mut out, &mut text_run);
    push_text(&mut out, &mut text_run);
    out
}

fn push_text(out: &mut Vec<Segment>, run: &mut String) {
    if !run.is_empty() {
        out.push(Segment::Text(std::mem::take(run)));
    }
}

/// `false` — разбор прерван: у `var()` или `env()` нет имени `--*`, остаток отбрасывается.
fn collect_segments(p: &mut Parser, out: &mut Vec<Segment>, run: &mut String) -> bool {
    while let Ok(token) = p.next_including_whitespace_and_comments().cloned() {
        match &token {
            Token::Comment(_) => continue,
            Token::WhiteSpace(_) => {
                run.push(' ');
                continue;
            }
            Token::Function(name) if is_reference(name) => {
                push_text(out, run);
                let reference = in_block(p, |p| {
                    let name = match p.next() {
                        Ok(Token::Ident(name)) => name.to_string(),
                        _ => String::new(),
                    };
                    // Запятая отделяет запасное значение; без неё остаток читается так же.
                    let state = p.state();
                    if !matches!(p.next(), Ok(Token::Comma)) {
                        p.reset(&state);
                    }
                    let mut inner = Vec::new();
                    let mut inner_run = String::new();
                    collect_segments(p, &mut inner, &mut inner_run);
                    push_text(&mut inner, &mut inner_run);
                    (name, inner)
                });
                match reference {
                    Some(((name, inner), _)) if name.starts_with("--") => {
                        out.push(Segment::Var(name, (!inner.is_empty()).then_some(inner)));
                    }
                    _ => return false,
                }
                continue;
            }
            _ => run.push_str(&token.to_css_string()),
        }
        let close = match &token {
            Token::Function(_) | Token::ParenthesisBlock => ')',
            Token::SquareBracketBlock => ']',
            Token::CurlyBracketBlock => '}',
            _ => continue,
        };
        match in_block(p, |p| collect_segments(p, out, run)) {
            Some((true, closed)) => {
                if closed {
                    run.push(close);
                }
            }
            _ => return false,
        }
    }
    true
}

fn is_reference(name: &str) -> bool {
    name.eq_ignore_ascii_case("var") || name.eq_ignore_ascii_case("env")
}

/// Содержимое блока целиком; второе поле — закрыт ли блок в тексте. `None` — вложенность
/// больше предела.
fn in_block<R>(p: &mut Parser, f: impl FnOnce(&mut Parser) -> R) -> Option<(R, bool)> {
    let _guard = crate::nest::enter()?;
    let mut f = Some(f);
    let (result, end) = p
        .parse_nested_block(|p| {
            let result = f.take().map(|f| f(p));
            while p.next_including_whitespace_and_comments().is_ok() {}
            Ok::<_, cssparser::ParseError<()>>((result, p.position()))
        })
        .ok()?;
    let closed = !p.slice_from(end).is_empty();
    result.map(|r| (r, closed))
}

/// `CSSUnparsedValue::toString`: токены текста, `/**/` — только там, где без него они
/// слились бы (`NeedsInsertedComment`).
pub fn serialize_unparsed(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    write_tokens(&mut Parser::new(text), &mut TokenSerializationType::Nothing, &mut out);
    out
}

fn write_tokens(p: &mut Parser, last: &mut TokenSerializationType, out: &mut String) {
    while let Ok(token) = p.next_including_whitespace_and_comments().cloned() {
        if matches!(token, Token::Comment(_)) {
            continue;
        }
        let kind = token.serialization_type();
        if last.needs_separator_when_before(kind) {
            out.push_str("/**/");
        }
        *last = kind;
        if matches!(token, Token::WhiteSpace(_)) {
            out.push(' ');
            continue;
        }
        out.push_str(&token.to_css_string());
        let close = match token {
            Token::Function(_) | Token::ParenthesisBlock => ')',
            Token::SquareBracketBlock => ']',
            Token::CurlyBracketBlock => '}',
            _ => continue,
        };
        let closed = in_block(p, |p| write_tokens(p, last, out)).is_some_and(|(_, closed)| closed);
        if closed {
            out.push(close);
            *last = TokenSerializationType::Nothing;
        }
    }
}

/// `CSSUnparsedValue::IsValidDeclarationValue`.
pub fn is_valid_declaration_value(text: &str, ctx: &Context) -> bool {
    crate::variable::unparsed(&mut Parser::new(text), false, false, ctx).is_some()
}

/// Текст объявления без разбора по свойству (`ConsumeUnparsedDeclaration`): `--*` или значение с
/// подстановкой (`must_contain_reference`).
pub fn unparsed_declaration(text: &str, must_contain_reference: bool, ctx: &Context) -> Option<String> {
    crate::variable::unparsed(&mut Parser::new(text), false, must_contain_reference, ctx)
}

// --- Значения, записываемые в объявление ---

/// `CSSParser::ParseSingleValue`: значение длинного свойства; значение с подстановкой не годится.
pub fn parse_single(prop: PropertyId, text: &str, ctx: &Context) -> Option<Value> {
    let mut parsed = parse_value(prop, text, ctx)?;
    match (parsed.pop(), parsed.is_empty()) {
        (Some((_, v)), true) if !matches!(v, Value::Unparsed(_) | Value::PendingSubstitution(..)) => Some(v),
        _ => None,
    }
}

/// Свойства, текст которых разборщик превращает в пару, четвёрку или список, а `StyleValueToCSSValue`
/// одиночное значение в них не заворачивает: записанное через `StylePropertyMap` хранится как есть.
fn is_compound(prop: PropertyId) -> bool {
    use PropertyId::*;
    matches!(
        prop,
        BorderImageOutset | BorderImageRepeat | BorderImageSlice | BorderImageWidth | ColumnRuleColor
            | ColumnRuleStyle | ColumnRuleWidth | RowRuleColor | RowRuleStyle | RowRuleWidth | TextDecorationInset
    )
}

/// Значение Typed OM в том виде, в каком его хранит разборщик свойства. Blink достигает того же
/// веткой на свойство (`StyleValueToCSSValue`: список из одного слова у `contain`, пара у радиусов);
/// здесь форму задаёт сам разборщик, а числа остаются исходными — без округления текста.
pub fn declared(prop: PropertyId, raw: Value, ctx: &Context) -> Value {
    if raw.is_css_wide() || matches!(raw, Value::Unparsed(_)) || is_compound(prop) {
        return raw;
    }
    match parse_single(prop, &raw.css_text(), ctx) {
        Some(parsed) => adopt(parsed, &raw),
        None => raw,
    }
}

/// Форма `parsed` с числами `raw`.
fn adopt(parsed: Value, raw: &Value) -> Value {
    let pairwise = |parsed: Vec<Value>, raw: &[Value]| -> Vec<Value> {
        parsed.into_iter().zip(raw).map(|(p, r)| adopt(p, r)).collect()
    };
    match (parsed, raw) {
        // Единица разборщика отличает целое от числа.
        (Value::Numeric(_, Unit::Integer), Value::Numeric(v, Unit::Number)) => Value::Numeric(*v, Unit::Integer),
        (Value::Numeric(..), Value::Numeric(v, u)) => Value::Numeric(*v, *u),
        (Value::Math(p), Value::Math(r)) => Value::Math(Box::new((**r).clone().with_range(p.range()))),
        (Value::List(sep, p), Value::List(_, r)) if p.len() == r.len() => Value::List(sep, pairwise(p, r)),
        (Value::Function(f, p), Value::Function(g, r)) if f == *g && p.len() == r.len() => {
            Value::Function(f, pairwise(p, r))
        }
        // Одиночное значение разборщик завернул в список или пару.
        (Value::List(sep, p), raw @ (Value::Numeric(..) | Value::Math(_))) => {
            let text = raw.css_text();
            let items = p.into_iter().map(|v| if v.css_text() == text { adopt(v, raw) } else { v });
            Value::List(sep, items.collect())
        }
        (parsed, _) => parsed,
    }
}

/// `LengthPropertyFunctions::GetValueRange` — неотрицательные длины.
fn is_non_negative_length(prop: PropertyId) -> bool {
    use PropertyId::*;
    matches!(
        prop,
        BorderBottomWidth
            | BorderLeftWidth
            | BorderRightWidth
            | BorderTopWidth
            | ColumnGap
            | ColumnHeight
            | ColumnWidth
            | FlexBasis
            | FlowTolerance
            | Height
            | LineHeight
            | MaxHeight
            | MaxWidth
            | MinHeight
            | MinWidth
            | OutlineWidth
            | PaddingBottom
            | PaddingLeft
            | PaddingRight
            | PaddingTop
            | PathLength
            | Perspective
            | R
            | RowGap
            | Rx
            | Ry
            | ShapeMargin
            | StrokeWidth
            | TabSize
            | WebkitBorderHorizontalSpacing
            | WebkitBorderVerticalSpacing
            | Width
    )
}

fn is_integer(v: f64) -> bool {
    // `round(value) != value`: NaN целым не считается.
    v.round() == v
}

/// `IsValueOutOfRangeForProperty`.
fn out_of_range(prop: PropertyId, v: f64, u: Unit) -> bool {
    use PropertyId::*;
    if u == Unit::Flex {
        // `fr` внутри `calc()` не выражается.
        return false;
    }
    if is_non_negative_length(prop) && v < 0.0 {
        return true;
    }
    match prop {
        Order | ReadingOrder | ZIndex | MathDepth => !is_integer(v),
        TabSize => v < 0.0 || (u == Unit::Number && !is_integer(v)),
        Orphans | Widows | ColumnCount => !is_integer(v) || v < 1.0,
        AnimationDuration
        | AnimationIterationCount
        | BackgroundSize
        | BlockSize
        | BorderBlockEndWidth
        | BorderBlockStartWidth
        | BorderImageOutset
        | BorderImageSlice
        | BorderImageWidth
        | BorderInlineEndWidth
        | BorderInlineStartWidth
        | ColumnRuleWidth
        | FlexGrow
        | FlexShrink
        | FontSize
        | FontSizeAdjust
        | FontStretch
        | GridAutoColumns
        | GridAutoRows
        | InlineSize
        | MaxBlockSize
        | MaxInlineSize
        | MinBlockSize
        | MinInlineSize
        | PaddingBlockEnd
        | PaddingBlockStart
        | PaddingInlineEnd
        | PaddingInlineStart
        | ScrollPaddingBlockEnd
        | ScrollPaddingBlockStart
        | ScrollPaddingBottom
        | ScrollPaddingInlineEnd
        | ScrollPaddingInlineStart
        | ScrollPaddingLeft
        | ScrollPaddingRight
        | ScrollPaddingTop
        | StrokeMiterlimit
        | TransitionDuration => v < 0.0,
        FontWeight => v < 1.0 || v > 1000.0,
        _ => false,
    }
}

/// `CSSUnitValue::ToCSSValueWithProperty`: значение вне диапазона свойства заворачивается в
/// `calc()`; `None` — выражение в `calc()` не выражается.
pub fn declared_number(prop: PropertyId, n: &Numeric) -> Option<Value> {
    match n {
        Numeric::Unit(v, u) if out_of_range(prop, *v, *u) => {
            use PropertyId::*;
            let range = match prop {
                Order | ReadingOrder | ZIndex | MathDepth => ValueRange::All,
                _ => ValueRange::NonNegative,
            };
            n.to_wrapped_value(range)
        }
        n => n.to_value(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PX: Unit = Unit::Length("px");

    fn px(v: f64) -> Numeric {
        Numeric::Unit(v, PX)
    }

    #[test]
    fn percent_hint_unifies_length_and_percent() {
        let (length, percent) = (NumericType::of_unit(PX), NumericType::of_unit(Unit::Percent));
        let sum = length.checked_add(percent).expect("длина и процент складываются");
        assert_eq!(sum.exponent(BaseType::Length), 1);
        assert_eq!(sum.exponent(BaseType::Percent), 0);
        assert_eq!(sum.percent_hint(), Some(BaseType::Length));
        assert!(sum.matches_base_or_percentage(BaseType::Length));
        assert!(!sum.matches_base(BaseType::Length));
        assert_eq!(length.checked_add(NumericType::of_unit(Unit::Time("s"))), None);
    }

    #[test]
    fn to_unit_goes_through_canonical_units() {
        assert_eq!(Numeric::Unit(1.0, Unit::Length("in")).to_unit(PX), Some(96.0));
        assert_eq!(px(1.0).to_unit(Unit::Time("s")), None);
        let em = Numeric::Unit(2.0, Unit::Length("em"));
        assert_eq!(em.to_unit(Unit::Length("em")), Some(2.0));
        assert_eq!(em.to_unit(PX), None);
        // px * px / px — снова длина.
        let v = Numeric::Product(vec![px(6.0), px(2.0), Numeric::Invert(Box::new(px(3.0)))]);
        assert_eq!(v.to_unit(PX), Some(4.0));
    }

    #[test]
    fn to_sum_sorts_and_reports_leftovers() {
        let v = Numeric::Sum(vec![px(1.0), Numeric::Unit(5.0, Unit::Percent), px(2.0)]);
        assert_eq!(v.to_sum(&[]), Ok(vec![(5.0, Unit::Percent), (3.0, PX)]));
        assert_eq!(v.to_sum(&[PX]), Err(SumError::Leftover));
        assert_eq!(v.to_sum(&[PX, Unit::Percent]), Ok(vec![(3.0, PX), (5.0, Unit::Percent)]));
    }

    #[test]
    fn text_nests_parentheses() {
        let sum = Numeric::Sum(vec![px(1.0), Numeric::Negate(Box::new(px(2.0)))]);
        assert_eq!(sum.css_text(), "calc(1px - 2px)");
        assert_eq!(Numeric::Min(vec![sum.clone(), px(3.0)]).css_text(), "min(1px - 2px, 3px)");
        let half = Numeric::Invert(Box::new(Numeric::Unit(2.0, Unit::Number)));
        assert_eq!(Numeric::Product(vec![sum, half.clone()]).css_text(), "calc((1px - 2px) / 2)");
        assert_eq!(half.css_text(), "calc(1 / 2)");
    }

    #[test]
    fn unparsed_text_splits_into_segments() {
        let text = |s: &str| Segment::Text(s.to_string());
        assert_eq!(
            unparsed_segments("calc(var(--a, 1px) + 2px)"),
            vec![
                text("calc("),
                Segment::Var("--a".into(), Some(vec![text(" 1px")])),
                text(" + 2px)"),
            ]
        );
        assert_eq!(unparsed_segments("var(--a,)"), vec![Segment::Var("--a".into(), None)]);
        assert_eq!(unparsed_segments("a var(b) c"), vec![text("a ")]);
        assert_eq!(unparsed_segments("((a)"), vec![text("((a)")]);
    }

    #[test]
    fn unparsed_comments_only_where_tokens_would_merge() {
        assert_eq!(serialize_unparsed("a/**/b"), "a/**/b");
        assert_eq!(serialize_unparsed("a/**/ /**/b"), "a b");
        assert_eq!(serialize_unparsed("var(--a)/**/1px"), "var(--a)1px");
    }

    #[test]
    fn parse_takes_one_number_or_math() {
        assert_eq!(Numeric::parse(" 1.5px "), Some(px(1.5)));
        assert_eq!(Numeric::parse("5%"), Some(Numeric::Unit(5.0, Unit::Percent)));
        assert_eq!(Numeric::parse("1px 2px"), None);
        assert_eq!(Numeric::parse("auto"), None);
        assert_eq!(Numeric::parse("1nope"), None);
        assert_eq!(Numeric::parse("hypot(1px, 2px)"), None);
        assert_eq!(Numeric::parse("min(1px, 2%)").map(|n| n.css_text()).as_deref(), Some("min(1px, 2%)"));
    }

    #[test]
    fn declared_number_wraps_values_out_of_range() {
        let text = |prop, n: Numeric| declared_number(prop, &n).map(|v| v.css_text());
        assert_eq!(text(PropertyId::Width, px(-1.0)).as_deref(), Some("calc(-1px)"));
        assert_eq!(text(PropertyId::Width, px(1.0)).as_deref(), Some("1px"));
        assert_eq!(text(PropertyId::MarginTop, px(-1.0)).as_deref(), Some("-1px"));
    }

    #[test]
    fn non_finite_numbers_are_written_as_calc_constants() {
        let text = |t: &str| Numeric::parse(t).map(|n| n.css_text());
        assert_eq!(text("calc(NaN)").as_deref(), Some("calc(NaN)"));
        assert_eq!(text("calc(1px * NaN)").as_deref(), Some("calc(NaN * 1px)"));
        assert_eq!(text("calc(-infinity)").as_deref(), Some("calc(-infinity)"));
        // Число токена ограничено `float`, результат `calc()` — нет.
        assert_eq!(text("1e400").as_deref(), Some("3.40282e+38"));
    }

    #[test]
    fn declared_takes_the_shape_of_the_property_parser() {
        let enabled = |_: &str| false;
        let ctx = Context { enabled: &enabled, ua_sheet: false, quirks: false };
        // Число не округляется сериализацией, форма — как у разобранного текста.
        let precise = 1.0 / 3.0;
        assert_eq!(declared(PropertyId::Width, Value::Numeric(precise, PX), &ctx), Value::Numeric(precise, PX));
        let parsed = parse_single(PropertyId::BackgroundSize, "10px", &ctx).expect("background-size");
        assert_eq!(declared(PropertyId::BackgroundSize, Value::Numeric(10.0, PX), &ctx), parsed);
    }
}
