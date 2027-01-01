use crate::bounds::{MAX_POINTER_SPEED, MOVE_DURATION_MS, OVERSHOOT_MIN_DISTANCE};
use crate::geom::Point;
use crate::math;
use crate::persona::{Mode, Persona};
use crate::rng::Rng;
use crate::schedule::{RawKind, Schedule};

/// Время корреляции дрожания указателя, мс (0.8 на шаг при 125 Гц).
const NOISE_TAU_MS: f64 = 35.8;

/// Предел модуля координаты указателя, px.
const COORD_LIMIT: f64 = 16384.0;

/// Срез точки до `±COORD_LIMIT`: единственное место, общее для движения, клика и перетаскивания.
pub(crate) fn clamp_point(p: Point) -> Point {
    Point::new(
        p.x.clamp(-COORD_LIMIT, COORD_LIMIT),
        p.y.clamp(-COORD_LIMIT, COORD_LIMIT),
    )
}

struct Seg {
    t0: f64,
    dur: f64,
    a: Point,
    b: Point,
    bow: f64,
}

fn min_jerk(t: f64) -> f64 {
    t * t * t * (10.0 - 15.0 * t + 6.0 * t * t)
}

/// Точка сегмента в момент `t` (мс от начала сегмента).
fn eval(seg: &Seg, t: f64, skew: f64) -> (Point, f64) {
    let u = (t / seg.dur).clamp(0.0, 1.0);
    let s = min_jerk(math::powf(u, skew));
    let (dx, dy) = (seg.b.x - seg.a.x, seg.b.y - seg.a.y);
    let d = (dx * dx + dy * dy).sqrt().max(1e-9);
    let (nx, ny) = (-dy / d, dx / d);
    let off = seg.bow * 4.0 * s * (1.0 - s);
    (
        Point::new(seg.a.x + dx * s + nx * off, seg.a.y + dy * s + ny * off),
        s,
    )
}

/// Расписание перемещения указателя из `from` в `to` (оба — координаты окна).
/// `target_size` — размер цели (px) для закона Фиттса. Последнее событие — ровно `to`
/// (с округлением до пикселя); если округлённые точки совпадают, расписание пусто.
pub fn plan_move(
    persona: &Persona,
    rng: &mut Rng,
    from: Point,
    to: Point,
    target_size: f64,
    mode: Mode,
) -> Schedule {
    let mut out = Schedule::default();
    if !(from.x.is_finite() && from.y.is_finite() && to.x.is_finite() && to.y.is_finite()) {
        return out;
    }
    // Координаты за пределами любого экрана срезаются: иначе дистанция (и длительность) без границ.
    let (from, to) = (clamp_point(from), clamp_point(to));
    let (fx, fy) = (from.x.round() as i32, from.y.round() as i32);
    let (tx, ty) = (to.x.round() as i32, to.y.round() as i32);
    if (fx, fy) == (tx, ty) {
        return out;
    }
    let dist = from.dist(to);
    let period = 1000.0 / persona.env.poll_hz.clamp(60.0, 1000.0);
    let phase = rng.range(0.0, period);

    let mut segs = Vec::new();
    match mode {
        Mode::Fast => {
            let dur = rng
                .lognormal(period * 3.0 + dist * 0.03, 0.15, period * 2.0, 220.0)
                .max(
                    dist * 2.4 / (MAX_POINTER_SPEED * 0.8)
                        * 1000.0
                        * rng.lognormal(1.15, 0.1, 1.0, 1.6),
                );
            segs.push(Seg {
                t0: 0.0,
                dur,
                a: from,
                b: to,
                bow: 0.0,
            });
        }
        Mode::Human => {
            let fitts = persona.fitts_a_ms
                + persona.fitts_b_ms * math::log2(dist / target_size.max(1.0) + 1.0);
            let mut mt = fitts * rng.lognormal(1.0, 0.12, 0.7, 1.5);
            // Предел скорости: пик минимального рывка ~1.9 средней, с запасом на асимметрию и дрожание.
            let min_mt = dist * 2.4 / (MAX_POINTER_SPEED * 0.8)
                * 1000.0
                * rng.lognormal(1.15, 0.1, 1.0, 1.6);
            mt = mt.clamp(MOVE_DURATION_MS.0, MOVE_DURATION_MS.1).max(min_mt);
            let sign = if rng.chance(0.5) { 1.0 } else { -1.0 };
            let bow = sign * dist * persona.curvature * rng.lognormal(1.0, 0.4, 0.3, 2.5);
            let overshoot = dist > OVERSHOOT_MIN_DISTANCE
                && rng.chance(persona.overshoot_prob * (dist / 1200.0).min(1.0));
            if overshoot {
                let over = (dist * rng.range(0.02, 0.06)).min(40.0);
                let (ux, uy) = ((to.x - from.x) / dist, (to.y - from.y) / dist);
                let peak = Point::new(to.x + ux * over, to.y + uy * over);
                let d1 = mt * 0.88;
                segs.push(Seg {
                    t0: 0.0,
                    dur: d1,
                    a: from,
                    b: peak,
                    bow,
                });
                let pause = rng.range(25.0, 90.0);
                let d2 = rng.lognormal(130.0, 0.25, 70.0, 300.0);
                segs.push(Seg {
                    t0: d1 + pause,
                    dur: d2,
                    a: peak,
                    b: to,
                    bow: 0.0,
                });
            } else {
                segs.push(Seg {
                    t0: 0.0,
                    dur: mt,
                    a: from,
                    b: to,
                    bow,
                });
            }
        }
    }
    let end = segs.last().map_or(0.0, |s| s.t0 + s.dur);
    let tremor = if mode == Mode::Human {
        persona.tremor_px
    } else {
        0.0
    };

    let (mut last_x, mut last_y) = (fx, fy);
    let (mut nx, mut ny) = (0.0f64, 0.0f64);
    // AR(1) со временем корреляции `NOISE_TAU_MS`: коэффициент зависит от шага опроса.
    let ar = math::exp(-period / NOISE_TAU_MS);
    let ar_gain = (1.0 - ar * ar).sqrt();
    let mut k = 1u32;
    loop {
        let jitter = rng.range(-0.15, 0.15) * period;
        let t = (phase + f64::from(k) * period + jitter).max(f64::from(k - 1) * period + phase);
        k += 1;
        let last = t >= end;
        let (p, s) = if last {
            (to, 1.0)
        } else {
            let seg = segs.iter().rev().find(|g| t >= g.t0).unwrap_or(&segs[0]);
            eval(seg, t - seg.t0, persona.skew)
        };
        // Сглаженный шум (AR(1)), затухающий к цели.
        nx = ar * nx + ar_gain * rng.normal();
        ny = ar * ny + ar_gain * rng.normal();
        let fade = if last { 0.0 } else { (1.0 - s) * (1.0 - s) };
        let (x, y) = if last {
            (tx, ty)
        } else {
            (
                (p.x + nx * tremor * fade).round() as i32,
                (p.y + ny * tremor * fade).round() as i32,
            )
        };
        if (x, y) != (last_x, last_y) {
            out.push(t, RawKind::MouseMove { x, y, buttons: 0 });
            (last_x, last_y) = (x, y);
        }
        if last {
            break;
        }
    }
    out
}
