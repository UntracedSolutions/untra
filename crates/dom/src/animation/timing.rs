// Copyright 2013-2024 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из эталонной версии Chromium (`versions.toml`):
//   third_party/blink/renderer/core/animation/timing_calculations.cc
//   third_party/blink/renderer/core/animation/timing.cc (CalculateTimings, ResolvedFillMode)
//   third_party/blink/renderer/core/animation/animation_effect.cc (EnsureNormalizedTiming)
//   ui/gfx/geometry/cubic_bezier.cc
//   ui/gfx/animation/keyframe/timing_function.cc (GetValue)

//! Тайминг эффекта (Web Animations §4.5-4.10): фаза, активное время, итерация, направление, доля
//! после функции времени. Время — секунды `f64`, как `AnimationTimeDelta` Blink.

use untra_css::{StepPosition, TimingFunction};

/// `TimingCalculationEpsilon`.
const EPSILON: f64 = 2.0 * f64::EPSILON;
/// `TimeTolerance`: микросекунда.
const TIME_TOLERANCE: f64 = 0.000_001;

/// `Timing::FillMode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fill {
    Auto,
    None,
    Forwards,
    Backwards,
    Both,
}

impl Fill {
    /// `ResolvedFillMode` эффекта с кадрами: `auto` — `none`.
    pub(crate) fn resolved(self) -> Fill {
        if self == Fill::Auto { Fill::None } else { self }
    }
    fn forwards(self) -> bool {
        matches!(self, Fill::Forwards | Fill::Both)
    }
    fn backwards(self) -> bool {
        matches!(self, Fill::Backwards | Fill::Both)
    }
}

/// `Timing::PlaybackDirection`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Direction {
    Normal,
    Reverse,
    Alternate,
    AlternateReverse,
}

/// `Timing::Phase`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Before,
    Active,
    After,
    None,
}

/// Заданный тайминг (`Timing`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Timing {
    pub(crate) delay: f64,
    pub(crate) end_delay: f64,
    pub(crate) fill: Fill,
    pub(crate) iteration_start: f64,
    pub(crate) iterations: f64,
    /// `None` — `auto`.
    pub(crate) duration: Option<f64>,
    pub(crate) direction: Direction,
    pub(crate) easing: TimingFunction,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            delay: 0.0,
            end_delay: 0.0,
            fill: Fill::Auto,
            iteration_start: 0.0,
            iterations: 1.0,
            duration: None,
            direction: Direction::Normal,
            easing: TimingFunction::linear(),
        }
    }
}

/// `Timing::CalculatedTiming`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Calculated {
    pub(crate) phase: Phase,
    pub(crate) progress: Option<f64>,
    pub(crate) current_iteration: Option<f64>,
    /// `LimitDirection::LEFT` (`LimitDirectionForPhase`) для функций времени кадров.
    pub(crate) left: bool,
    /// Эффект действует (`is_in_effect`).
    pub(crate) in_effect: bool,
    /// Эффект текущий (`is_current`).
    pub(crate) current: bool,
}

fn same_time(a: f64, b: f64) -> bool {
    if a.is_infinite() || b.is_infinite() { a == b } else { (a - b).abs() <= TIME_TOLERANCE }
}

pub(super) fn near(a: f64, b: f64) -> bool {
    (a - b).abs() <= EPSILON
}

/// `GreaterThanOrEqualToWithinTimeTolerance`.
pub(super) fn reached(a: f64, b: f64) -> bool {
    a > b || same_time(a, b)
}

impl Timing {
    /// Длительность итерации (`auto` — 0).
    pub(crate) fn iteration_duration(&self) -> f64 {
        self.duration.unwrap_or(0.0)
    }

    /// `MultiplyZeroAlwaysGivesZero(длительность, число итераций)`.
    pub(crate) fn active_duration(&self) -> f64 {
        let d = self.iteration_duration();
        if d == 0.0 || self.iterations == 0.0 { 0.0 } else { d * self.iterations }
    }

    pub(crate) fn end_time(&self) -> f64 {
        (self.delay + self.active_duration() + self.end_delay).max(0.0)
    }

    /// `CalculatePhase`: у границы местное время подтягивается к ней.
    fn phase(&self, local: &mut Option<f64>, backwards: bool, inclusive: bool) -> Phase {
        let Some(t) = local else { return Phase::None };
        let end = self.end_time();
        let before = self.delay.min(end).max(0.0);
        if same_time(*t, before) {
            *t = before;
        }
        if *t < before || (backwards && *t == before && !inclusive) {
            return Phase::Before;
        }
        let after = (self.delay + self.active_duration()).min(end).max(0.0);
        if same_time(*t, after) {
            *t = after;
        }
        if *t > after || (!backwards && *t == after && !inclusive) {
            return Phase::After;
        }
        Phase::Active
    }

    /// `CalculateTimings` в местное время `local`; `rate` — скорость анимации; `inclusive` —
    /// граница активного промежутка входит в него (`is_endpoint_inclusive`).
    pub(crate) fn calculate(&self, mut local: Option<f64>, rate: f64, inclusive: bool) -> Calculated {
        let phase = self.phase(&mut local, rate < 0.0, inclusive);
        let active = self.active_duration();
        let fill = self.fill.resolved();
        let active_time = local.and_then(|t| match phase {
            Phase::Before => fill.backwards().then(|| (t - self.delay).max(0.0)),
            Phase::Active => Some(t - self.delay),
            Phase::After => fill.forwards().then(|| active.min(t - self.delay).max(0.0)),
            Phase::None => None,
        });
        let duration = self.iteration_duration();
        let timing = active_time.map(|at| {
            // `CalculateOverallProgress`.
            let overall = self.iteration_start
                + if same_time(duration, 0.0) {
                    if phase == Phase::Before { 0.0 } else { self.iterations }
                } else {
                    at / duration
                };
            // `CalculateSimpleIterationProgress`.
            let mut simple = if overall.is_infinite() { self.iteration_start % 1.0 } else { overall % 1.0 };
            if near(simple, 0.0)
                && matches!(phase, Phase::Active | Phase::After)
                && same_time(at, active)
                && !near(self.iterations, 0.0)
            {
                simple = 1.0;
            }
            // `CalculateCurrentIteration`.
            let iteration = if phase == Phase::After && self.iterations.is_infinite() {
                f64::INFINITY
            } else if simple == 1.0 {
                (overall.floor() - 1.0).max(0.0)
            } else {
                overall.floor()
            };
            // `IsCurrentDirectionForwards`.
            let even = iteration.is_infinite() || near(iteration % 2.0, 0.0);
            let forwards = match self.direction {
                Direction::Normal => true,
                Direction::Reverse => false,
                Direction::Alternate => even,
                Direction::AlternateReverse => !even,
            };
            let mut directed = if forwards { simple } else { 1.0 - simple };
            // `CalculateTransformedProgress`, `LimitDirectionForPhase`.
            let left = phase == if forwards { Phase::Before } else { Phase::After };
            if phase == Phase::After {
                if forwards && near(directed, 1.0) {
                    directed = 1.0;
                } else if !forwards && near(directed, 0.0) {
                    directed = 0.0;
                }
            }
            (evaluate(&self.easing, directed, left), iteration, left)
        });
        Calculated {
            phase,
            progress: timing.map(|t| t.0),
            current_iteration: timing.map(|t| t.1),
            left: timing.is_some_and(|t| t.2),
            in_effect: active_time.is_some(),
            current: phase == Phase::Active
                || (rate > 0.0 && phase == Phase::Before)
                || (rate < 0.0 && phase == Phase::After),
        }
    }
}

/// `TimingFunction::Evaluate`; `left` — предел слева у разрыва ступени (`LimitDirection::LEFT`).
pub(crate) fn evaluate(f: &TimingFunction, x: f64, left: bool) -> f64 {
    match f {
        TimingFunction::Linear(points) => {
            if points.len() < 2 {
                return points.first().map_or(x, |p| p.output);
            }
            // Первая точка с входом больше `x`; отрезок — перед ней, в границах списка.
            let i = points.partition_point(|p| p.input <= 100.0 * x).clamp(1, points.len() - 1);
            let (a, b) = (points[i - 1], points[i]);
            if a.input == b.input {
                return b.output;
            }
            let between = (x - a.input / 100.0) / ((b.input - a.input) / 100.0);
            a.output + between * (b.output - a.output)
        }
        TimingFunction::CubicBezier { x1, y1, x2, y2, .. } => CubicBezier::new(*x1, *y1, *x2, *y2).solve(x),
        TimingFunction::Steps { steps, position } => {
            let n = f64::from(*steps);
            let start = matches!(position, StepPosition::JumpBoth | StepPosition::JumpStart | StepPosition::Start);
            let mut step = (n * x + if start { 1.0 } else { 0.0 }).floor();
            if left && n * x - (n * x).floor() == 0.0 {
                step -= 1.0;
            }
            let jumps = match position {
                StepPosition::JumpBoth => f64::from(steps.saturating_add(1)),
                StepPosition::JumpNone => n - 1.0,
                _ => n,
            };
            if x >= 0.0 && step < 0.0 {
                step = 0.0;
            }
            if x <= 1.0 && step > jumps {
                step = jumps;
            }
            step / jumps
        }
    }
}

/// `CubicBezier::ToFinite`.
fn finite(v: f64) -> f64 {
    if v.is_infinite() { f64::MAX.copysign(v) } else { v }
}

const BEZIER_EPSILON: f64 = 1e-7;
const SPLINE_SAMPLES: usize = 11;

/// `gfx::CubicBezier`.
struct CubicBezier {
    x: [f64; 3],
    y: [f64; 3],
    start_gradient: f64,
    end_gradient: f64,
    samples: [f64; SPLINE_SAMPLES],
}

impl CubicBezier {
    fn new(x1: f64, y1: f64, x2: f64, y2: f64) -> Self {
        let cx = 3.0 * x1;
        let bx = 3.0 * (x2 - x1) - cx;
        let ax = 1.0 - cx - bx;
        let cy = finite(3.0 * y1);
        let by = finite(3.0 * (y2 - y1) - cy);
        let ay = finite(1.0 - cy - by);
        let start_gradient = if x1 > 0.0 {
            y1 / x1
        } else if y1 == 0.0 && x2 > 0.0 {
            y2 / x2
        } else if y1 == 0.0 && y2 == 0.0 {
            1.0
        } else {
            0.0
        };
        let end_gradient = if x2 < 1.0 {
            (y2 - 1.0) / (x2 - 1.0)
        } else if y2 == 1.0 && x1 < 1.0 {
            (y1 - 1.0) / (x1 - 1.0)
        } else if y2 == 1.0 && y1 == 1.0 {
            1.0
        } else {
            0.0
        };
        let mut c = CubicBezier {
            x: [ax, bx, cx],
            y: [ay, by, cy],
            start_gradient,
            end_gradient,
            samples: [0.0; SPLINE_SAMPLES],
        };
        let step = 1.0 / (SPLINE_SAMPLES - 1) as f64;
        for i in 0..SPLINE_SAMPLES {
            c.samples[i] = c.curve_x(i as f64 * step);
        }
        c
    }

    fn curve_x(&self, t: f64) -> f64 {
        ((self.x[0] * t + self.x[1]) * t + self.x[2]) * t
    }

    /// `SolveCurveX`: параметр кривой для `x` из [0, 1].
    fn parameter(&self, x: f64) -> f64 {
        let (mut t0, mut t1, mut t2) = (0.0, 0.0, x);
        let step = 1.0 / (SPLINE_SAMPLES - 1) as f64;
        for i in 1..SPLINE_SAMPLES {
            if x <= self.samples[i] {
                t1 = step * i as f64;
                t0 = t1 - step;
                t2 = t0 + (t1 - t0) * (x - self.samples[i - 1]) / (self.samples[i] - self.samples[i - 1]);
                break;
            }
        }
        // Метод Ньютона, не больше четырёх шагов.
        let mut error = 0.0;
        for _ in 0..4 {
            error = self.curve_x(t2) - x;
            if error.abs() < BEZIER_EPSILON {
                return t2;
            }
            let slope = (3.0 * self.x[0] * t2 + 2.0 * self.x[1]) * t2 + self.x[2];
            if slope.abs() < BEZIER_EPSILON {
                break;
            }
            t2 -= error / slope;
        }
        if error.abs() < BEZIER_EPSILON {
            return t2;
        }
        // Деление пополам.
        while t0 < t1 {
            let at = self.curve_x(t2);
            if (at - x).abs() < BEZIER_EPSILON {
                return t2;
            }
            if x > at {
                t0 = t2;
            } else {
                t1 = t2;
            }
            let mid = (t1 + t0) * 0.5;
            // Соседние числа: середина совпала с концом, точнее не станет.
            if mid == t2 {
                break;
            }
            t2 = mid;
        }
        t2
    }

    fn solve(&self, x: f64) -> f64 {
        if x < 0.0 {
            return finite(self.start_gradient * x);
        }
        if x > 1.0 {
            return finite(1.0 + self.end_gradient * (x - 1.0));
        }
        let t = self.parameter(x);
        finite(((self.y[0] * t + self.y[1]) * t + self.y[2]) * t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use untra_css::{EaseType, LinearPoint};

    /// Числа — замер Chrome for Testing эталонной версии (`getComputedTiming().progress`).
    fn check(f: &TimingFunction, want: [f64; 3]) {
        for (x, w) in [0.1, 0.4, 0.9].into_iter().zip(want) {
            assert_eq!(evaluate(f, x, false), w, "{f:?} в {x}");
        }
    }

    #[test]
    fn easing_values_match_chrome() {
        check(&TimingFunction::linear(), [0.1, 0.4, 0.9]);
        check(
            &TimingFunction::CubicBezier { ease: EaseType::Custom, x1: 0.0, y1: 1.5, x2: 1.0, y2: 1.5 },
            [0.7160874313642089, 1.1859018944839088, 1.2286871143677485],
        );
        check(
            &TimingFunction::preset(EaseType::Ease),
            [0.09479630571576989, 0.6825405059782211, 0.9943164774961483],
        );
        check(&TimingFunction::Steps { steps: 3, position: StepPosition::JumpNone }, [0.0, 0.5, 1.0]);
        let points = [(0.0, 0.0), (30.0, 0.2), (100.0, 1.0)].map(|(input, output)| LinearPoint { input, output });
        check(&TimingFunction::Linear(points.to_vec()), [0.06666666666666668, 0.31428571428571433, 0.8857142857142859]);
    }

    /// `delay: 10, endDelay: 20, fill: both, iterations: 2.5, iterationStart: 0.5, duration: 100,
    /// direction: alternate, easing: ease-in` — замер там же: время, доля, итерация.
    #[test]
    fn computed_timing_matches_chrome() {
        let t = Timing {
            delay: 0.01,
            end_delay: 0.02,
            fill: Fill::Both,
            iteration_start: 0.5,
            iterations: 2.5,
            duration: Some(0.1),
            direction: Direction::Alternate,
            easing: TimingFunction::preset(EaseType::EaseIn),
        };
        assert!((t.end_time() - 0.28).abs() < 1e-12 && (t.active_duration() - 0.25).abs() < 1e-12);
        for (ms, progress, iteration) in [
            (0.0, 0.31535673426536154, 0.0),
            (10.0, 0.31535673426536154, 0.0),
            (60.0, 1.0, 1.0),
            (110.0, 0.31535673426536154, 1.0),
            (259.0, 0.9830902920063463, 2.0),
            (260.0, 1.0, 2.0),
            (280.0, 1.0, 2.0),
        ] {
            let c = t.calculate(Some(ms / 1000.0), 1.0, false);
            assert_eq!(c.current_iteration, Some(iteration), "{ms}");
            assert!((c.progress.expect("действует") - progress).abs() < 1e-9, "{ms}: {:?}", c.progress);
        }
    }

    #[test]
    fn fill_and_phase() {
        let t = Timing { duration: Some(1.0), delay: 0.5, ..Timing::default() };
        let before = t.calculate(Some(0.0), 1.0, false);
        assert_eq!((before.phase, before.in_effect, before.current), (Phase::Before, false, true));
        assert_eq!(t.calculate(Some(1.0), 1.0, false).progress, Some(0.5));
        let after = t.calculate(Some(1.5), 1.0, false);
        assert_eq!((after.phase, after.in_effect, after.current), (Phase::After, false, false));
        let held = Timing { fill: Fill::Forwards, ..t.clone() }.calculate(Some(9.0), 1.0, false);
        assert_eq!((held.progress, held.current), (Some(1.0), false));
        assert_eq!(t.calculate(None, 1.0, false).phase, Phase::None);
    }
}
