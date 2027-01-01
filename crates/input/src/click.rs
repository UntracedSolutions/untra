use crate::bounds::{CLICK_DWELL_MS, CLICK_HOLD_FAST_MS, CLICK_HOLD_MS};
use crate::geom::{Point, Rect};
use crate::persona::{Mode, Persona};
use crate::pointer::plan_move;
use crate::rng::Rng;
use crate::schedule::{Button, RawKind, Schedule, button_mask};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClickKind {
    Single,
    Double,
    Triple,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClickOptions {
    pub button: Button,
    pub kind: ClickKind,
    pub mode: Mode,
}

impl Default for ClickOptions {
    fn default() -> Self {
        ClickOptions {
            button: Button::Left,
            kind: ClickKind::Single,
            mode: Mode::Human,
        }
    }
}

/// Целочисленная точка клика внутри `visible` (видимая часть цели): нормальное распределение
/// вокруг смещённого центра, не центр. Для `w, h >= 1` результат всегда в `visible`.
pub fn click_point(persona: &Persona, rng: &mut Rng, visible: Rect) -> Point {
    let c = visible.center();
    let fx =
        c.x + persona.click_bias.0 * visible.w + rng.normal() * persona.click_spread * visible.w;
    let fy =
        c.y + persona.click_bias.1 * visible.h + rng.normal() * persona.click_spread * visible.h;
    let (x0, x1) = (visible.x.ceil(), (visible.x + visible.w).ceil() - 1.0);
    let (y0, y1) = (visible.y.ceil(), (visible.y + visible.h).ceil() - 1.0);
    let x = if x0 <= x1 {
        fx.round().clamp(x0, x1)
    } else {
        c.x.round()
    };
    let y = if y0 <= y1 {
        fy.round().clamp(y0, y1)
    } else {
        c.y.round()
    };
    Point::new(x, y)
}

/// Подвод к цели, пауза, нажатие и отпускание (при `Double` — второе нажатие в пределах
/// интервала двойного клика ОС). Все события нажатия — в одной точке внутри `visible`
/// (возможный сдвиг на пиксель во время удержания остаётся внутри).
pub fn plan_click(
    persona: &Persona,
    rng: &mut Rng,
    from: Point,
    visible: Rect,
    opts: ClickOptions,
) -> Schedule {
    let p = crate::pointer::clamp_point(click_point(persona, rng, visible));
    let mut out = plan_move(persona, rng, from, p, visible.size(), opts.mode);
    let (px, py) = (p.x as i32, p.y as i32);
    let human = opts.mode == Mode::Human;
    let (hold_b, dwell) = if human {
        (
            CLICK_HOLD_MS,
            rng.lognormal(
                persona.dwell_median_ms,
                0.35,
                CLICK_DWELL_MS.0,
                CLICK_DWELL_MS.1,
            ),
        )
    } else {
        (CLICK_HOLD_FAST_MS, rng.range(8.0, 25.0))
    };
    let mut t = out.duration_ms() + dwell;
    let presses = match opts.kind {
        ClickKind::Single => 1,
        ClickKind::Double => 2,
        ClickKind::Triple => 3,
    };
    for n in 1..=presses {
        let limit = persona.env.double_click_interval_ms * 0.8;
        let hold_hi = if presses >= 2 {
            hold_b.1.min((limit - 20.0).max(hold_b.0))
        } else {
            hold_b.1
        };
        let hold = if human {
            rng.lognormal(persona.hold_median_ms, 0.25, hold_b.0, hold_hi)
        } else {
            rng.range(hold_b.0, hold_hi)
        };
        out.push(
            t,
            RawKind::MouseDown {
                x: px,
                y: py,
                button: opts.button,
                click_count: n,
            },
        );
        let (mut ux, mut uy) = (px, py);
        if human && hold > 60.0 && rng.chance(0.25) {
            let (dx, dy) = if rng.chance(0.5) {
                (if rng.chance(0.5) { 1 } else { -1 }, 0)
            } else {
                (0, if rng.chance(0.5) { 1 } else { -1 })
            };
            if visible.contains(Point::new(
                f64::from(px) + f64::from(dx),
                f64::from(py) + f64::from(dy),
            )) {
                (ux, uy) = (px.saturating_add(dx), py.saturating_add(dy));
                out.push(
                    t + hold * rng.range(0.3, 0.7),
                    RawKind::MouseMove {
                        x: ux,
                        y: uy,
                        buttons: button_mask(opts.button),
                    },
                );
            }
        }
        out.push(
            t + hold,
            RawKind::MouseUp {
                x: ux,
                y: uy,
                button: opts.button,
                click_count: n,
            },
        );
        // Второе нажатие — внутри интервала ОС (от первого `down` до второго `down`).
        let gap = if human {
            rng.lognormal(hold + 70.0, 0.25, hold + 10.0, limit.max(hold + 11.0))
        } else {
            (hold + rng.range(10.0, 30.0)).min(limit.max(hold + 11.0))
        };
        t += gap;
        if n < presses {
            // Вторая точка — та же (двойной клик в радиусе ОС).
            if (ux, uy) != (px, py) {
                out.push(
                    t - 5.0_f64.min(gap / 2.0),
                    RawKind::MouseMove {
                        x: px,
                        y: py,
                        buttons: 0,
                    },
                );
            }
        }
    }
    out.sort();
    out
}
