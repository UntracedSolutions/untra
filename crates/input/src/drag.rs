use crate::bounds::CLICK_DWELL_MS;
use crate::geom::Point;
use crate::persona::{Mode, Persona};
use crate::pointer::{clamp_point, plan_move};
use crate::rng::Rng;
use crate::schedule::{Button, RawKind, Schedule, button_mask};

/// Перетаскивание: подвод к `start`, пауза, нажатие, захват (пауза до первого сдвига), движение
/// с нажатой кнопкой (`buttons` у каждого `MouseMove`), остановка над целью и отпускание в `end`.
/// `click_count` у нажатия и отпускания — 1 (сессия переносит счёт сама).
pub fn plan_drag(
    persona: &Persona,
    rng: &mut Rng,
    from: Point,
    start: Point,
    end: Point,
    button: Button,
    mode: Mode,
) -> Schedule {
    let (start, end) = (clamp_point(start), clamp_point(end));
    let mut out = plan_move(persona, rng, from, start, 8.0, mode);
    let human = mode == Mode::Human;
    let (sx, sy) = (start.x.round() as i32, start.y.round() as i32);
    let (ex, ey) = (end.x.round() as i32, end.y.round() as i32);
    let dwell = if human {
        rng.lognormal(
            persona.dwell_median_ms,
            0.35,
            CLICK_DWELL_MS.0,
            CLICK_DWELL_MS.1,
        )
    } else {
        rng.range(8.0, 25.0)
    };
    let t_down = out.duration_ms() + dwell;
    out.push(
        t_down,
        RawKind::MouseDown {
            x: sx,
            y: sy,
            button,
            click_count: 1,
        },
    );
    let grab = if human {
        rng.lognormal(130.0, 0.4, 60.0, 450.0)
    } else {
        rng.range(10.0, 30.0)
    };
    let mut t = t_down + grab;
    let mut leg = plan_move(persona, rng, start, end, 8.0, mode);
    let mask = button_mask(button);
    for e in &mut leg.events {
        e.t_ms += t;
        if let RawKind::MouseMove { buttons, .. } = &mut e.kind {
            *buttons = mask;
        }
    }
    t = t.max(leg.duration_ms());
    out.events.extend(leg.events);
    let settle = if human {
        rng.lognormal(90.0, 0.4, 30.0, 300.0)
    } else {
        rng.range(8.0, 25.0)
    };
    out.push(
        t + settle,
        RawKind::MouseUp {
            x: ex,
            y: ey,
            button,
            click_count: 1,
        },
    );
    out
}
