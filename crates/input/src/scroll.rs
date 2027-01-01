use crate::bounds::{WHEEL_PAUSE_MS, WHEEL_TICK_FAST_MS, WHEEL_TICK_MS};
use crate::geom::Point;
use crate::math;
use crate::persona::{Device, Mode, Persona};
use crate::rng::Rng;
use crate::schedule::{RawKind, Schedule};

/// Предел числа тиков одного расписания.
const MAX_WHEEL_TICKS: f64 = 5000.0;

/// Прокрутка на `dy` px (положительное — вниз) с курсором в `at`.
/// Мышь: целое число тиков колеса (не меньше одного при `dy != 0`) сериями с паузами на
/// чтение; сумма отличается от `dy` не более чем на полшага. Трекпад: поток малых дельт —
/// разгон и инерция; сумма равна округлённому `dy`.
pub fn plan_scroll(persona: &Persona, rng: &mut Rng, at: Point, dy: f64, mode: Mode) -> Schedule {
    let mut out = Schedule::default();
    if !(dy.is_finite() && at.x.is_finite() && at.y.is_finite()) {
        return out;
    }
    let (x, y) = (at.x.round() as i32, at.y.round() as i32);
    match persona.env.device {
        Device::Mouse => {
            let step = persona.env.wheel_step_px.max(1.0);
            let ticks = (dy.abs() / step)
                .round()
                .max(if dy == 0.0 { 0.0 } else { 1.0 })
                .min(MAX_WHEEL_TICKS) as usize;
            let sign = dy.signum();
            let mut t = 0.0;
            let mut left_in_burst = 0;
            for n in 0..ticks {
                if n > 0 {
                    t += match mode {
                        Mode::Fast => rng.range(WHEEL_TICK_FAST_MS.0, WHEEL_TICK_FAST_MS.1),
                        Mode::Human if left_in_burst == 0 => rng.lognormal(
                            persona.read_pause_median_ms,
                            0.4,
                            WHEEL_PAUSE_MS.0,
                            WHEEL_PAUSE_MS.1,
                        ),
                        Mode::Human => rng.lognormal(
                            persona.wheel_tick_median_ms,
                            0.3,
                            WHEEL_TICK_MS.0,
                            WHEEL_TICK_MS.1,
                        ),
                    };
                }
                if left_in_burst == 0 {
                    let (lo, hi) = persona.wheel_burst;
                    left_in_burst = lo + rng.below(hi.saturating_sub(lo) + 1);
                }
                left_in_burst -= 1;
                out.push(
                    t,
                    RawKind::Wheel {
                        x,
                        y,
                        dx: 0.0,
                        dy: sign * step,
                    },
                );
            }
        }
        Device::Trackpad => {
            let total = dy.round();
            if total == 0.0 {
                return out;
            }
            let period = 1000.0 / persona.env.poll_hz.clamp(60.0, 1000.0);
            let (t1, tau) = match mode {
                Mode::Human => (
                    rng.lognormal(160.0, 0.3, 80.0, 500.0),
                    persona.inertia_tau_ms,
                ),
                Mode::Fast => (period * 2.0, 30.0),
            };
            let v = total.abs() / (0.5 * t1 + tau); // px/мс на пике
            // Накопленный путь: разгон sin² (интеграл — t/2 - T/(2π) sin(πt/T)), затем затухание.
            let cum = |t: f64| -> f64 {
                if t <= t1 {
                    v * (t / 2.0
                        - t1 / (2.0 * std::f64::consts::PI)
                            * math::sin(std::f64::consts::PI * t / t1))
                } else {
                    let c1 = v * t1 / 2.0;
                    c1 + v * tau * (1.0 - math::exp(-(t - t1) / tau))
                }
            };
            let sign = total.signum();
            let mut emitted = 0.0;
            let mut t = 0.0;
            let mut k = 0.0;
            loop {
                // Дрожание фазы отсчёта, не обгоняющее предыдущий.
                k += 1.0;
                let tj = (k * period + rng.range(-0.15, 0.15) * period).max(t + 1.0);
                t = tj;
                let c = cum(t);
                let done = total.abs() - c < 0.5 || t > 6000.0;
                let target = if done { total.abs() } else { c.round() };
                if target > emitted {
                    out.push(
                        t,
                        RawKind::Wheel {
                            x,
                            y,
                            dx: 0.0,
                            dy: sign * (target - emitted),
                        },
                    );
                    emitted = target;
                }
                if done {
                    break;
                }
            }
        }
    }
    out
}
