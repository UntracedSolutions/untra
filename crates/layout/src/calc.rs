//! Длины, зависящие от базы процента: процент и `calc()`/`min()`/`max()`/`clamp()` с процентом.
//! В стиле Taffy — непрозрачная ручка `calc`: процент хранится в ней самой, выражение — по номеру
//! в таблице потока. Значение — в `LayoutUnit` с отбрасыванием (Blink `length_functions.cc`,
//! `MinimumValueForLengthInternal`).

use std::cell::RefCell;

use taffy::{Dimension, LengthPercentageAuto};
use untra_css::{Math, Unit, Value};

use crate::LayoutUnit;

/// Выражение по номеру.
#[derive(Clone)]
pub(crate) enum Expr {
    Math(Math),
    /// Значение ручки минус длина, не меньше нуля.
    Minus(usize, f32),
}

/// Младшие 3 бита ручки — метка Taffy; вид — в следующих.
const PERCENT: usize = 0x08;
const EXPR: usize = 0x10;
const KIND: usize = 0xff;

thread_local! {
    /// Выражения текущей раскладки (`reset`): стили Taffy дольше неё не живут.
    static EXPRS: RefCell<Vec<Expr>> = const { RefCell::new(Vec::new()) };
}

/// Начало раскладки: ручки выражений прошлой недействительны.
pub(crate) fn reset() {
    EXPRS.with_borrow_mut(Vec::clear);
}

/// Выражения раскладки — вместе с её деревом боксов (`boxes::Retained`): ручки в его стилях.
pub(crate) fn snapshot() -> Vec<Expr> {
    EXPRS.with_borrow(Vec::clone)
}

/// Продолжение раскладки сохранённого дерева: его выражения снова текущие.
pub(crate) fn restore(exprs: Vec<Expr>) {
    EXPRS.set(exprs);
}

/// Сколько выражений в таблице.
pub(crate) fn len() -> usize {
    EXPRS.with_borrow(Vec::len)
}

fn push(e: Expr) -> usize {
    EXPRS.with_borrow_mut(|v| {
        v.push(e);
        (v.len() - 1) << 8 | EXPR
    })
}

/// Длина или процентное выражение вычисленного значения.
#[derive(Clone, Copy)]
pub(crate) enum Lp {
    Px(f32),
    /// Ручка для `taffy` (`calc`).
    Calc(*const ()),
}

/// `LayoutUnit(float)` Blink: к нулю до 1/64 (`length_functions.h`, `MinimumValueForLength`).
fn snap(v: f32) -> f32 {
    LayoutUnit::from_f32(v).to_f32()
}

fn percent(p: f32) -> Lp {
    Lp::Calc(handle((p.to_bits() as usize) << 8 | PERCENT))
}

fn handle(v: usize) -> *const () {
    std::ptr::without_provenance(v)
}

/// Длина в `px`, процент или математическая функция; иные единицы `style` в `px` не переводит.
pub(crate) fn lp(v: &Value) -> Option<Lp> {
    match v {
        Value::Numeric(n, Unit::Length("px")) => Some(Lp::Px(snap(*n as f32))),
        Value::Numeric(n, Unit::Percent) => Some(percent(*n as f32)),
        Value::Math(m) => match m.evaluate(&|_, _| None, None) {
            Some(px) => Some(Lp::Px(snap(px as f32))),
            // Размерность с процентом; прочее (`em`…) не разрешается и с базой.
            None => {
                m.evaluate(&|_, _| None, Some(0.0))?;
                Some(Lp::Calc(handle(push(Expr::Math((**m).clone())))))
            }
        },
        _ => None,
    }
}

/// Значение ручки при базе `basis` (`taffy::LayoutPartialTree::resolve_calc_value`).
pub(crate) fn resolve(ptr: *const (), basis: f32) -> f32 {
    value(ptr.addr(), LayoutUnit::from_f32(basis)).to_f32()
}

fn value(h: usize, basis: LayoutUnit) -> LayoutUnit {
    if h & KIND == PERCENT {
        let p = f32::from_bits((h >> 8) as u32);
        return LayoutUnit::from_f32(basis.to_f32() * p / 100.0);
    }
    let minus = EXPRS.with_borrow(|v| match v.get(h >> 8) {
        Some(Expr::Math(m)) => Err(m
            .evaluate(&|_, _| None, Some(f64::from(basis.to_f32())))
            .map_or(LayoutUnit::ZERO, |v| LayoutUnit::from_f32(v as f32))),
        Some(Expr::Minus(h, px)) => Ok((*h, *px)),
        None => Err(LayoutUnit::ZERO),
    });
    match minus {
        Ok((h, px)) => (value(h, basis) - LayoutUnit::from_f32(px)).clamp_negative_to_zero(),
        Err(v) => v,
    }
}

/// Сдвига нет при любой базе: нулевой процент.
pub(crate) fn is_zero_percent(ptr: *const ()) -> bool {
    ptr.addr() & KIND == PERCENT && f32::from_bits((ptr.addr() >> 8) as u32) == 0.0
}

/// `d` минус `px`, не меньше нуля; ключевые слова — без изменений.
pub(crate) fn minus(d: Dimension, px: f32) -> Dimension {
    let raw = d.into_raw();
    if raw.is_plain_calc() {
        Dimension::calc(handle(push(Expr::Minus(raw.calc_value().addr(), px))))
    } else if raw.tag() == taffy::CompactLength::LENGTH_TAG {
        Dimension::length((raw.value() - px).max(0.0))
    } else {
        d
    }
}

/// То же для `min-*`/`max-*`.
pub(crate) fn minus_auto(d: LengthPercentageAuto, px: f32) -> LengthPercentageAuto {
    let raw = d.into_raw();
    if raw.is_plain_calc() {
        LengthPercentageAuto::calc(handle(push(Expr::Minus(raw.calc_value().addr(), px))))
    } else if raw.tag() == taffy::CompactLength::LENGTH_TAG {
        LengthPercentageAuto::length((raw.value() - px).max(0.0))
    } else {
        d
    }
}
