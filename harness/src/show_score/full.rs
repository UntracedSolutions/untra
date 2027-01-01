//! Вид «вся страница» для `./x show-score`: счётчик «не нарисовано» — что из текста, картинок и фонов есть на снимке всей
//! страницы Chrome, а на снимке untra на этом месте ровный фон.
//!
//! Решение принимается по предмету, а не по плитке: предмет (слово, картинка, фон из `show_full.js`) ищется у untra — там,
//! где он стоит по её собственной раскладке, а если там пусто, то и рядом на самой картинке ([`Look::search`]). Нашёлся —
//! он нарисован, пусть и сдвинут. Поэтому сдвиг текста на строку или другая высота страницы счётчик не поднимают.
//! Плитки считаются на картинке Chrome; у плитки один хозяин — самый мелкий предмет на ней.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use serde_json::{Value, json};

use super::{BASE, Done, Page, Pair, Picture, Rect, TILE, TOUCHED, pct, rect};
use crate::collect;
use crate::geom;
use crate::root;
use crate::sites::show::{self, FullView};

const FULL_JS: &str = include_str!("../../collect/show_full.js");

/// Перепад соседних пикселей, с которого у Chrome что-то нарисовано.
const DRAWN: u8 = 16;
/// Перепад, с которого место у untra уже не считается ровным. Меньше `DRAWN`: бледнее нарисованное — не пустое.
const SMOOTH: u8 = 8;
/// Разница сплошных цветов, которую видно (округление смешивания — до 4 уровней).
const COLOR: u8 = 4;
/// Меньше перепадов на предмете — сглаженный хвост соседа, а не рисунок.
const TRACE: u32 = 3;
/// Сходство (нормированная корреляция) в том же месте и при поиске рядом.
const ALIKE: f32 = 0.5;
const FOUND: f32 = 0.6;
/// Обратное сходство у другой темы: рисунок тот же, поэтому оно почти полное.
const TURNED: f32 = 0.7;
/// То же, когда сама untra ставит предмет на прежнее место.
const SURE: f32 = 0.85;
/// Насколько далеко ищется сдвинутое: по горизонтали и по вертикали, px.
const REACH: (i32, i32) = (40, 400);
/// Запас вокруг плитки большой картинки: край рисунка мог уйти на соседний пиксель.
const SLACK: f64 = 4.0;
/// Рисунок двойника стоит на своём месте с такой точностью, px.
const EXACT: f64 = 2.0;
/// Фон тоньше — черта: контраста внутри и снаружи у неё не измерить.
const THIN: f64 = 10.0;
/// Мест по краю коробки, без которых её нельзя искать рядом.
const EDGES: usize = 8;

fn cross(a: Rect, b: Rect) -> Rect {
    let (l, t) = (a[0].max(b[0]), a[1].max(b[1]));
    [l, t, ((a[0] + a[2]).min(b[0] + b[2]) - l).max(0.0), ((a[1] + a[3]).min(b[1] + b[3]) - t).max(0.0)]
}

fn grow(r: Rect, by: f64) -> Rect {
    [r[0] - by, r[1] - by, r[2] + 2.0 * by, r[3] + 2.0 * by]
}

fn area(r: Rect) -> f64 {
    r[2] * r[3]
}

/// То же место предмета, чья коробка у другой стороны — `to`.
fn carry(r: Rect, from: Rect, to: Rect) -> Rect {
    let k = |i: usize| if from[i] > 0.0 { to[i] / from[i] } else { 1.0 };
    let (kx, ky) = (k(2), k(3));
    [to[0] + (r[0] - from[0]) * kx, to[1] + (r[1] - from[1]) * ky, r[2] * kx, r[3] * ky]
}

/// Середина черты поперёк, `f` — место вдоль неё, 0..1.
fn middle(v: Rect, tall: bool, f: f64) -> [f64; 2] {
    if tall { [v[0].round() + (v[2] / 2.0).floor(), v[1] + v[3] * f] } else { [v[0] + v[2] * f, v[1].round() + (v[3] / 2.0).floor()] }
}

/// Точки по 9 на сторону: внутри коробки и снаружи, в 3 px от края.
fn sides(r: Rect) -> Vec<([f64; 2], [f64; 2])> {
    let at = |n: u32, by: f64| {
        let f = 0.1 + f64::from(n % 9) * 0.1;
        match n / 9 {
            0 => [r[0] + r[2] * f, r[1] - by],
            1 => [r[0] + r[2] * f, r[1] + r[3] + by - 1.0],
            2 => [r[0] - by, r[1] + r[3] * f],
            _ => [r[0] + r[2] + by - 1.0, r[1] + r[3] * f],
        }
    };
    (0..36).map(|n| (at(n, -3.0), at(n, 3.0))).collect()
}

// ---------- картинка ----------

/// Картинка с суммами перепадов: сколько краёв в прямоугольнике — за одно действие.
pub(crate) struct Look {
    pub(crate) pic: Picture,
    edges: Vec<u32>,
    gray: Vec<f32>,
}

/// Целые границы прямоугольника внутри картинки.
type Cells = (usize, usize, usize, usize);
/// Цвета по обе стороны края.
type Edge = ([u8; 3], [u8; 3]);

impl Look {
    pub(crate) fn new(pic: Picture, step: u8) -> Look {
        let (w, h) = (pic.w, pic.h);
        let far = |a: [u8; 3], b: [u8; 3]| (0..3).any(|c| a[c].abs_diff(b[c]) >= step);
        let mut edges = vec![0u32; (w + 1) * (h + 1)];
        for y in 0..h {
            let mut row = 0;
            for x in 0..w {
                let p = pic.rgb[y * w + x];
                row += u32::from((x + 1 < w && far(p, pic.rgb[y * w + x + 1])) || (y + 1 < h && far(p, pic.rgb[(y + 1) * w + x])));
                edges[(y + 1) * (w + 1) + x + 1] = edges[y * (w + 1) + x + 1] + row;
            }
        }
        // Среднее 3×3: сдвиг на долю пикселя и цветная кайма ClearType сходство не портят.
        let at = |x: usize, y: usize| pic.rgb[y * w + x].iter().map(|v| f32::from(*v)).sum::<f32>();
        let flat: Vec<f32> = (0..w * h).map(|i| at(i % w, i / w)).collect();
        let gray = (0..w * h)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                let (l, r, t, b) = (x.saturating_sub(1), (x + 1).min(w - 1), y.saturating_sub(1), (y + 1).min(h - 1));
                [t, y, b].iter().map(|j| flat[j * w + l] + flat[j * w + x] + flat[j * w + r]).sum::<f32>() / 27.0
            })
            .collect();
        Look { pic, edges, gray }
    }

    fn cells(&self, r: Rect) -> Option<Cells> {
        let edge = |v: f64, max: usize| (v.round().max(0.0) as usize).min(max);
        let (l, t, w, h) = (edge(r[0], self.pic.w), edge(r[1], self.pic.h), edge(r[0] + r[2], self.pic.w), edge(r[1] + r[3], self.pic.h));
        (w > l && h > t).then_some((l, t, w, h))
    }

    /// Перепады, обе стороны которых — внутри прямоугольника.
    fn count(&self, r: Rect) -> u32 {
        self.cells(r).map_or(0, |c| self.sum((c.0, c.1, c.2 - 1, c.3 - 1)))
    }

    fn sum(&self, (l, t, r, b): Cells) -> u32 {
        let w = self.pic.w + 1;
        if r <= l || b <= t { 0 } else { self.edges[b * w + r] + self.edges[t * w + l] - self.edges[t * w + r] - self.edges[b * w + l] }
    }

    fn color(&self, x: f64, y: f64) -> Option<[u8; 3]> {
        let (x, y) = (x.floor(), y.floor());
        (x >= 0.0 && y >= 0.0 && x < self.pic.w as f64 && y < self.pic.h as f64).then(|| self.pic.rgb[y as usize * self.pic.w + x as usize])
    }

    /// Цвет ровного места 3×3 вокруг точки.
    fn plain(&self, x: f64, y: f64) -> Option<[u8; 3]> {
        let c = self.color(x, y)?;
        (-1..=1).all(|j| (-1..=1).all(|i| self.color(x + f64::from(i), y + f64::from(j)).is_none_or(|q| near(q, c)))).then_some(c)
    }

    /// Цвет вокруг прямоугольника; `None` — вокруг неровно.
    fn around(&self, r: Rect) -> Option<[u8; 3]> {
        let g = grow(r, 3.0);
        let ring = (0..40).map(|i| f64::from(i % 10) / 9.0).zip((0..40).map(|i| i / 10)).map(|(f, side)| match side {
            0 => (g[0] + g[2] * f, g[1]),
            1 => (g[0] + g[2] * f, g[1] + g[3]),
            2 => (g[0], g[1] + g[3] * f),
            _ => (g[0] + g[2], g[1] + g[3] * f),
        });
        let seen: Vec<[u8; 3]> = ring.map(|(x, y)| self.color(x, y)).collect::<Option<_>>()?;
        seen.iter().all(|c| near(*c, seen[0])).then_some(seen[0])
    }

    /// Черта поперёк: не дальше `slack` px от коробки `r` есть цвет, которого нет по её бокам. `f` — место вдоль черты, 0..1,
    /// `by` — сдвиг вдоль неё, px. Второе — цвет не промежуточный: край двух фонов таким не бывает.
    fn streak(&self, r: Rect, tall: bool, at: (f64, i32), slack: i32, step: u8) -> (bool, bool) {
        // Бока берутся на каждом расстоянии: на дальнем может стоять соседняя черта того же цвета.
        (0..=slack).map(|by| self.across(r, tall, at, by, step)).fold((false, false), |a, b| (a.0 || b.0, a.1 || b.1))
    }

    fn across(&self, r: Rect, tall: bool, (f, by): (f64, i32), slack: i32, step: u8) -> (bool, bool) {
        let (at, from, thick) = if tall { (r[1] + r[3] * f, r[0], r[2]) } else { (r[0] + r[2] * f, r[1], r[3]) };
        let (at, from, thick) = (at + f64::from(by), from.round() as i32, thick.round().max(1.0) as i32);
        let pix = |d: i32| if tall { self.color(f64::from(d), at) } else { self.color(at, f64::from(d)) };
        // За краем картинки сравнивать не с чем: хватает другого бока.
        let ends: Vec<[u8; 3]> = [from - slack - 1, from + thick + slack].into_iter().filter_map(pix).collect();
        if ends.is_empty() {
            return (false, false);
        }
        let apart = |q: &[u8; 3]| ends.iter().all(|e| (0..3).any(|c| q[c].abs_diff(e[c]) >= step));
        let beyond = |q: &[u8; 3]| (0..3).any(|c| ends.iter().all(|e| q[c].saturating_sub(e[c]) >= step) || ends.iter().all(|e| e[c].saturating_sub(q[c]) >= step));
        (from - slack..from + thick + slack).filter_map(pix).fold((false, false), |s, q| (s.0 || apart(&q), s.1 || beyond(&q)))
    }

    /// Пиксель самой черты у Chrome: сдвиг от её коробки (дробное место округляется в любую сторону) и цвет.
    fn own(&self, r: Rect, tall: bool, f: f64) -> Option<(i32, [u8; 3])> {
        let (at, from, thick) = if tall { (r[1] + r[3] * f, r[0], r[2]) } else { (r[0] + r[2] * f, r[1], r[3]) };
        let (from, thick) = (from.round() as i32, thick.round().max(1.0) as i32);
        let pix = |d: i32| if tall { self.color(f64::from(d), at) } else { self.color(at, f64::from(d)) };
        [0, -1, 1].into_iter().find_map(|o| {
            let q = pix(from + thick / 2 + o)?;
            let apart = |by: i32| [from - by - 1, from + thick + by].into_iter().filter_map(pix).all(|e| (0..3).any(|c| q[c].abs_diff(e[c]) >= DRAWN));
            (i32::from(o != 0)..=1).any(apart).then_some((o, q))
        })
    }

    /// Пиксели цвета `c` поперёк черты, не дальше `reach` px от её коробки: сдвиги от начала коробки.
    fn stripes(&self, r: Rect, tall: bool, (f, by): (f64, i32), c: [u8; 3], reach: i32) -> Vec<i32> {
        let (at, from, thick) = if tall { (r[1] + r[3] * f, r[0], r[2]) } else { (r[0] + r[2] * f, r[1], r[3]) };
        let (at, from, thick) = (at + f64::from(by), from.round() as i32, thick.round().max(1.0) as i32);
        let pix = |d: i32| if tall { self.color(f64::from(from + d), at) } else { self.color(at, f64::from(from + d)) };
        (-reach..thick + reach).filter(|d| pix(*d).is_some_and(|q| near(q, c))).collect()
    }

    /// Места, где черта видна: доля длины и промежуточный ли у неё цвет.
    fn streaks(&self, r: Rect, step: u8) -> Vec<(f64, bool)> {
        let n = r[2].max(r[3]).round().min(40.0) as u32;
        let at = (0..n).map(|i| (f64::from(i) + 0.5) / f64::from(n));
        at.filter_map(|f| Some((f, self.streak(r, r[3] > r[2], (f, 0), 1, step))).filter(|s| s.1.0)).map(|(f, s)| (f, s.1)).collect()
    }

    /// Доля пикселей прямоугольника не этого цвета.
    fn unlike(&self, r: Rect, c: [u8; 3]) -> f64 {
        let Some((l, t, r, b)) = self.cells(r) else { return 0.0 };
        let n = (t..b).flat_map(|y| &self.pic.rgb[y * self.pic.w + l..y * self.pic.w + r]).filter(|p| (0..3).any(|i| p[i].abs_diff(c[i]) >= DRAWN)).count();
        n as f64 / ((r - l) * (b - t)) as f64
    }

    /// Черта через слово (подчёркивание, зачёркивание): строка нижней части, больше всех занятая не фоном, и занятая доля.
    /// `None` — фон под словом неровный, судить нельзя.
    fn line(&self, r: Rect, step: u8) -> Option<(usize, f64)> {
        let (l, t, r, b) = self.cells([r[0], r[1], r[2], r[3] + 2.0])?;
        let at = |x: usize, y: usize| self.pic.rgb[y * self.pic.w + x];
        let mut seen: HashMap<[u8; 3], usize> = HashMap::new();
        (t..b).for_each(|y| (l..r).for_each(|x| *seen.entry(at(x, y)).or_default() += 1));
        let (ground, n) = seen.into_iter().max_by_key(|(c, n)| (*n, *c))?;
        if n * 10 < (r - l) * (b - t) * 4 {
            return None;
        }
        let full = |y: usize| (l..r).filter(|x| (0..3).any(|c| at(*x, y)[c].abs_diff(ground[c]) >= step)).count() as f64 / (r - l) as f64;
        (t + (b - t) * 2 / 5..b).map(|y| (y, full(y))).max_by(|a, b| a.1.total_cmp(&b.1))
    }

    /// Пиксели прямоугольника не цвета фона под ним; `None` — фон неровный.
    fn ink(&self, c: Cells, step: u8) -> Option<Vec<bool>> {
        let at = |x: usize, y: usize| self.pic.rgb[y * self.pic.w + x];
        let cells = || (c.1..c.3).flat_map(|y| (c.0..c.2).map(move |x| (x, y)));
        let mut seen: HashMap<[u8; 3], usize> = HashMap::new();
        cells().for_each(|(x, y)| *seen.entry(at(x, y)).or_default() += 1);
        let (ground, n) = seen.into_iter().max_by_key(|(c, n)| (*n, *c))?;
        (n * 10 >= (c.2 - c.0) * (c.3 - c.1) * 4).then(|| cells().map(|(x, y)| (0..3).any(|k| at(x, y)[k].abs_diff(ground[k]) >= step)).collect())
    }

    /// Яркость фона (самая частая) и насколько рисунок в среднем светлее его; `None` — рисунка нет.
    fn tone(&self, c: Cells) -> Option<(f32, f32)> {
        if c.2 > self.pic.w || c.3 > self.pic.h {
            return None;
        }
        let cells = || (c.1..c.3).flat_map(|y| (c.0..c.2).map(move |x| self.gray[y * self.pic.w + x]));
        let mut seen = [0usize; 256];
        cells().for_each(|v| seen[v as u8 as usize] += 1);
        let ground = (0..256).max_by_key(|v| seen[*v])? as f32;
        let (sum, n) = cells().map(|v| v - ground).filter(|d| d.abs() >= f32::from(DRAWN)).fold((0.0, 0), |(s, n), d| (s + d, n + 1));
        (n > 0).then(|| (ground, sum / n as f32))
    }

    /// Разброс цвета в прямоугольнике по каждому `step`-му пикселю.
    fn spread(&self, r: Rect) -> u8 {
        let Some((l, t, w, h)) = self.cells(r) else { return 0 };
        let (mut lo, mut hi) = ([255u8; 3], [0u8; 3]);
        for y in (t..h).step_by(2) {
            for x in (l..w).step_by(2) {
                let p = self.pic.rgb[y * self.pic.w + x];
                for c in 0..3 {
                    (lo[c], hi[c]) = (lo[c].min(p[c]), hi[c].max(p[c]));
                }
            }
        }
        (0..3).map(|c| hi[c].saturating_sub(lo[c])).max().unwrap_or(0)
    }

    /// Сходство прямоугольника `c` этой картинки с тем же прямоугольником `other`, сдвинутым на (dx, dy); -1 — за краем.
    fn alike(&self, c: Cells, other: &Look, dx: i32, dy: i32, step: usize) -> f32 {
        let (x, y) = (c.0 as i64 + i64::from(dx), c.1 as i64 + i64::from(dy));
        if x < 0 || y < 0 || x + (c.2 - c.0) as i64 > other.pic.w as i64 || y + (c.3 - c.1) as i64 > other.pic.h as i64 {
            return -1.0;
        }
        let (x, y) = (x as usize, y as usize);
        let (mut n, mut a, mut b, mut aa, mut bb, mut ab) = (0f32, 0f32, 0f32, 0f32, 0f32, 0f32);
        for j in (0..c.3 - c.1).step_by(step) {
            for i in (0..c.2 - c.0).step_by(step) {
                // 128 вычтено, чтобы суммы квадратов не теряли точности.
                let (p, q) = (self.gray[(c.1 + j) * self.pic.w + c.0 + i] - 128.0, other.gray[(y + j) * other.pic.w + x + i] - 128.0);
                (n, a, b, aa, bb, ab) = (n + 1.0, a + p, b + q, aa + p * p, bb + q * q, ab + p * q);
            }
        }
        let (va, vb) = (aa - a * a / n, bb - b * b / n);
        if va < n || vb < n { 0.0 } else { (ab - a * b / n) / (va * vb).sqrt() }
    }
}

/// Какие из мест `a` нашлись среди `b` не дальше `reach`: порядок сохраняется, пар — как можно больше, сдвиги — меньше.
fn paired(a: &[i32], b: &[i32], reach: i32) -> Vec<bool> {
    // Ненайденных и сумма сдвигов для хвостов `a[i..]`, `b[j..]`.
    let mut cost = vec![vec![(0usize, 0i32); b.len() + 1]; a.len() + 1];
    let pair = |i: usize, j: usize, rest: (usize, i32)| ((a[i] - b[j]).abs() <= reach).then(|| (rest.0, rest.1 + (a[i] - b[j]).abs()));
    for i in (0..a.len()).rev() {
        cost[i][b.len()] = (a.len() - i, 0);
        for j in (0..b.len()).rev() {
            let skip = cost[i][j + 1].min((cost[i + 1][j].0 + 1, cost[i + 1][j].1));
            cost[i][j] = pair(i, j, cost[i + 1][j + 1]).map_or(skip, |p| p.min(skip));
        }
    }
    let (mut out, mut i, mut j) = (vec![false; a.len()], 0, 0);
    while i < a.len() && j < b.len() {
        if pair(i, j, cost[i + 1][j + 1]) == Some(cost[i][j]) {
            out[i] = true;
            (i, j) = (i + 1, j + 1);
        } else if cost[i][j] == cost[i][j + 1] {
            j += 1;
        } else {
            i += 1;
        }
    }
    out
}

fn near(a: [u8; 3], b: [u8; 3]) -> bool {
    (0..3).all(|c| a[c].abs_diff(b[c]) <= COLOR)
}

// ---------- предметы ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    Text,
    Image,
    Ground,
    Other,
}

impl Kind {
    pub(crate) const ALL: [Kind; 4] = [Kind::Text, Kind::Image, Kind::Ground, Kind::Other];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Kind::Text => "текст",
            Kind::Image => "картинка",
            Kind::Ground => "фон",
            Kind::Other => "прочее",
        }
    }
}

struct Item<'a> {
    raw: &'a Value,
    k: &'a str,
    label: &'a str,
    /// Слово: номер текстового узла и слова; у остальных — вид и псевдоэлемент.
    id: String,
    path: &'a str,
    /// Коробка и её видимая часть; у слова без места — нулевые.
    r: Rect,
    v: Rect,
    /// То же в раскладке до съёма, если снимали в другой: `r` и `v`.
    was: Option<(Rect, Rect)>,
}

impl<'a> Item<'a> {
    fn kind(&self) -> Kind {
        match self.k {
            "text" | "ptext" | "form" => Kind::Text,
            "img" => Kind::Image,
            "bgimg" | "grad" | "color" => Kind::Ground,
            _ => Kind::Other,
        }
    }
    fn s(&self, k: &str) -> &'a str {
        self.raw[k].as_str().unwrap_or("")
    }
    fn hidden(&self) -> &'a str {
        self.s("h")
    }
    /// Место предмета известно точно (коробка строчного псевдоэлемента — нет, у него дана коробка элемента).
    fn exact(&self) -> bool {
        self.raw["near"].is_null()
    }
    fn wordy(&self) -> bool {
        self.k == "text"
    }
    /// Слово с чертой по стилям Chrome.
    fn lined(&self) -> bool {
        self.wordy() && self.raw["u"] == 1
    }
}

fn items(probe: &Value) -> Vec<Item<'_>> {
    let mut out = Vec::new();
    for raw in probe["items"].as_array().into_iter().flatten() {
        let (k, path) = (raw["k"].as_str().unwrap_or(""), raw["p"].as_str().unwrap_or(""));
        let within = |r: Rect, v: &Value| if v.is_array() { cross(r, rect(v)) } else { r };
        let clip = |r: Rect| within(r, &raw["v"]);
        let old = &raw["was"];
        let was = |r: Rect| old.is_object().then(|| (r, within(r, &old["v"])));
        if k == "text" {
            for (n, w) in raw["w"].as_array().into_iter().flatten().enumerate() {
                let four = |w: &Value| [1, 2, 3, 4].map(|i| w[i].as_f64().unwrap_or(0.0));
                let r = four(w);
                out.push(Item { raw, k, label: w[0].as_str().unwrap_or(""), id: format!("{path}:{}:{n}", raw["i"]), path, r, v: clip(r), was: was(four(&old["w"][n])) });
            }
        } else if k == "rule" {
            // Рамка — четыре черты: рисунок внутри неё ей не принадлежит.
            let bw = rect(&raw["bw"]);
            let four = |r: Rect| [[r[0], r[1], r[2], bw[0]], [r[0] + r[2] - bw[1], r[1], bw[1], r[3]], [r[0], r[1] + r[3] - bw[2], r[2], bw[2]], [r[0], r[1], bw[3], r[3]]];
            let before = four(rect(&old["r"]));
            for (n, s) in four(rect(&raw["r"])).into_iter().enumerate().filter(|(_, s)| s[2] >= 1.0 && s[3] >= 1.0) {
                out.push(Item { raw, k, label: raw["l"].as_str().unwrap_or(""), id: format!("{path}:rule:{n}"), path, r: s, v: clip(s), was: was(before[n]) });
            }
        } else {
            let r = rect(&raw["r"]);
            out.push(Item { raw, k, label: raw["l"].as_str().unwrap_or(""), id: format!("{path}:{k}:{}", raw["w"].as_str().unwrap_or("")), path, r, v: clip(r), was: was(rect(&old["r"])) });
        }
    }
    out
}

/// Сторона untra: предметы по номеру и по надписи, коробки элементов.
struct Ours<'a> {
    items: Vec<Item<'a>>,
    by_id: HashMap<String, usize>,
    by_label: HashMap<(&'a str, &'a str), Vec<usize>>,
    boxes: HashMap<&'a str, (Rect, &'a str)>,
    none: BTreeSet<&'a str>,
    /// Семейства, которые ещё грузятся: текст ими не рисуется. Остальные незагруженные начертания («unloaded») просто не нужны.
    loading: BTreeSet<&'a str>,
}

impl<'a> Ours<'a> {
    fn new(probe: &'a Value, theirs: &[Item]) -> Ours<'a> {
        let list = items(probe);
        let by_id: HashMap<String, usize> = list.iter().enumerate().map(|(i, x)| (x.id.clone(), i)).collect();
        // По надписи ищут только то, что не нашло пары по номеру: у untra лишний или пропавший сосед сдвигает номера.
        let paired: BTreeSet<usize> = theirs.iter().filter_map(|t| by_id.get(&t.id).copied().filter(|i| list[*i].label == t.label)).collect();
        let mut by_label: HashMap<(&str, &str), Vec<usize>> = HashMap::new();
        for (i, x) in list.iter().enumerate().filter(|(i, x)| !paired.contains(i) && x.hidden().is_empty() && area(x.v) > 0.0) {
            by_label.entry((x.k, x.label)).or_default().push(i);
        }
        let boxes = probe["boxes"].as_array().into_iter().flatten().filter_map(|b| Some((b[0].as_str()?, ([1, 2, 3, 4].map(|i| b[i].as_f64().unwrap_or(0.0)), b[5].as_str().unwrap_or(""))))).collect();
        let none = probe["none"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        let loading = probe["fonts"].as_array().into_iter().flatten().filter(|f| f[1] == "loading").filter_map(|f| f[0].as_str()).collect();
        Ours { items: list, by_id, by_label, boxes, none, loading }
    }

    /// Тот же предмет: по номеру с той же надписью, иначе ближайший по высоте с такой же надписью, иначе по одному номеру.
    fn find(&self, t: &Item) -> Option<&Item<'a>> {
        let same = self.by_id.get(&t.id).map(|i| &self.items[*i]);
        if let Some(o) = same.filter(|o| o.label == t.label) {
            return Some(o);
        }
        let far = |i: &&usize| (self.items[**i].r[1] - t.r[1]).abs() as i64;
        self.by_label.get(&(t.k, t.label)).and_then(|v| v.iter().min_by_key(far)).map(|i| &self.items[*i]).or(same.filter(|_| !t.wordy()))
    }

    /// Скрытый предок с `display: none`.
    fn gone(&self, path: &str) -> bool {
        let mut p = Some(path);
        while let Some(q) = p {
            if self.none.contains(q) {
                return true;
            }
            p = q.rsplit_once('/').map(|x| x.0);
        }
        false
    }
}

// ---------- счёт ----------

/// Не нарисованный предмет: сколько плиток, где, что и почему.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Miss {
    pub(crate) kind: Kind,
    pub(crate) why: String,
    pub(crate) label: String,
    pub(crate) node: String,
    pub(crate) at: [usize; 4],
    pub(crate) tiles: BTreeSet<(usize, usize)>,
}

#[derive(Default)]
pub(crate) struct Count {
    pub(crate) miss: Vec<Miss>,
    /// Предметов: нашлись не на своём месте; на месте нарисовано другое — решить нельзя, в счёт не идут.
    pub(crate) moved: usize,
    pub(crate) other: Vec<Miss>,
    /// Нарисованы на своём месте, но в обратных цветах: тема у untra не та. Не пропуск, но отдельная причина.
    pub(crate) theme: Vec<Miss>,
    /// Предметов, видимых на картинке Chrome.
    pub(crate) seen: usize,
    /// Предметы без приговора: счётчик за них не взялся. Номер предмета и «это черта его текста» — чтобы сличать два счёта.
    pub(crate) skip: Vec<((usize, bool), Miss)>,
    /// Всего предметов у Chrome, по видам; черта слова — отдельный предмет.
    pub(crate) all: [usize; 4],
    /// Предметы без приговора и без записи — ошибка счётчика.
    pub(crate) silent: Vec<String>,
    /// Ненарисованных из `seen`: в `miss` слова одной строки и стороны рамки — одна запись.
    pub(crate) gone: usize,
    /// Приговор каждому видимому предмету по порядку пробы.
    fate: Vec<Fate>,
}

impl Count {
    pub(crate) fn tiles(&self, k: Kind) -> usize {
        self.miss.iter().filter(|m| m.kind == k).map(|m| m.tiles.len()).sum()
    }

    fn pass(&mut self, key: (usize, bool), t: &Item, why: &str) {
        let kind = if key.1 { Kind::Other } else { t.kind() };
        self.skip.push((key, Miss { kind, why: why.into(), label: t.label.into(), node: t.s("n").into(), at: t.v.map(|v| v.max(0.0).round() as usize), tiles: BTreeSet::new() }));
    }

    fn skipped(&self, n: usize) -> bool {
        self.skip.iter().any(|(k, _)| *k == (n, false))
    }

    /// Судились в `before` на той же странице, а здесь остались без приговора: порча на это влиять не может. Черта — другое
    /// дело: пропало или сдвинулось само слово — сверять её не с чем.
    fn fled(&self, before: &BTreeSet<(usize, bool)>) -> Vec<String> {
        let own = |k: &(usize, bool)| k.1 && matches!(self.fate.get(k.0), Some(Fate::Moved | Fate::Doubt | Fate::Missing));
        self.skip.iter().filter(|(k, _)| !before.contains(k) && !own(k)).map(|(_, m)| m.label.clone()).collect()
    }

    fn keys(&self) -> BTreeSet<(usize, bool)> {
        self.skip.iter().map(|(k, _)| *k).collect()
    }
}

/// Чем кончился суд над предметом.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fate {
    Unknown,
    Drawn,
    /// Нарисован рядом.
    Moved,
    Doubt,
    Missing,
}

/// Чем предмет виден у Chrome — по тому и судится.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// Сплошной фон: край коробки.
    Solid,
    /// Рисунок внутри коробки.
    Inked,
    /// Тонкая одноцветная полоса (рамка, линия): внутри коробки перепадов нет, видна только против окружения.
    Thin,
    /// Картинка одного цвета: то же.
    Plate,
}

enum Verdict {
    Drawn,
    /// На месте предмета что-то есть, но не похожее.
    Other,
    /// Не нарисованы эти плитки.
    Missing(Vec<usize>),
}

struct Judge<'a> {
    chrome: &'a Look,
    untra: &'a Look,
    ours: Ours<'a>,
    /// Плитка движется у самого Chrome.
    alive: &'a dyn Fn(usize, usize) -> bool,
    wide: usize,
    /// По номеру предмета Chrome: место untra — до съёма (а не в раскладке снимка) и поправка к нему.
    source: HashMap<String, (bool, [f64; 2])>,
}

impl<'a> Judge<'a> {
    fn new(chrome: &'a Look, untra: &'a Look, got: &'a Value, list: &[Item], alive: &'a dyn Fn(usize, usize) -> bool) -> Judge<'a> {
        Judge { chrome, untra, ours: Ours::new(got, list), alive, wide: chrome.pic.w.div_ceil(TILE), source: HashMap::new() }
    }

    /// `None` — у Chrome предмет не виден: прозрачный, того же цвета, что вокруг, или место его неизвестно.
    fn shape(&self, t: &Item, list: &[Item]) -> Option<Shape> {
        let thin = t.v[2].min(t.v[3]) < THIN;
        if matches!(t.k, "color" | "grad") && !thin {
            return Some(Shape::Solid);
        }
        if self.chrome.count(t.v) >= TRACE {
            return Some(Shape::Inked);
        }
        if !t.exact() || !matches!(t.k, "rule" | "color" | "grad" | "img" | "bgimg") {
            return None;
        }
        if thin {
            return (self.chrome.streaks(t.v, DRAWN).len() >= TRACE as usize).then_some(Shape::Thin);
        }
        // Прозрачная картинка вровень с цветной коробкой: край виден, но он не её.
        let holds = |g: &&Item| matches!(g.k, "color" | "grad") && area(cross(g.v, t.v)) >= area(t.v) - 1.0;
        let under = list.iter().filter(holds).min_by(|a, b| area(a.v).total_cmp(&area(b.v))).and_then(|g| opaque(g.s("s")));
        let inner = self.chrome.color(t.v[0] + t.v[2] / 2.0, t.v[1] + t.v[3] / 2.0)?;
        (self.edged(t.v, |_| true) >= TRACE as usize && !under.is_some_and(|c| near(c, inner))).then_some(Shape::Plate)
    }

    /// Черта у Chrome есть, но бледнее порога `DRAWN`: её не судят.
    fn pale(&self, t: &Item) -> bool {
        let thin = t.v[2].min(t.v[3]) < THIN && area(t.v) > 0.0;
        thin && t.exact() && matches!(t.k, "rule" | "color" | "grad") && self.chrome.streaks(t.v, COLOR + 1).len() >= TRACE as usize
    }

    /// Цвет подложки — ближайшего фона, на котором лежит предмет: по стилям Chrome и untra. Полупрозрачный цвета не называет.
    fn beneath(&self, t: &Item, list: &[Item]) -> Vec<[u8; 3]> {
        let Some(n) = list.iter().position(|o| std::ptr::eq(o, t)) else { return Vec::new() };
        // Свой цвет фона проба называет после своей же картинки фона.
        let own = list.get(n + 1).filter(|o| matches!(t.k, "bgimg" | "grad") && o.k == "color" && o.path == t.path && o.s("w") == t.s("w"));
        let holds = |o: &&Item| matches!(o.k, "color" | "grad" | "bgimg") && area(cross(o.v, t.v)) >= area(t.v) - 1.0;
        let Some(under) = own.or_else(|| list[..n].iter().rev().find(holds)).filter(|o| o.k == "color" && o.raw["op"].is_null()) else { return Vec::new() };
        [Some(under), self.ours.find(under)].into_iter().flatten().filter_map(|o| opaque(o.s("s"))).collect()
    }

    /// Рисунок накрытого предмета виден и мимо того, что лежит на нём (`over`), и у untra он там же: сходство — его, а не слова.
    fn peeks(&self, t: &Item, over: &[Rect]) -> bool {
        let Some((l, top, r, b)) = self.chrome.cells(t.v) else { return false };
        let u = self.place(t).unwrap_or(t.v);
        let (dx, dy) = ((u[0] - t.v[0]).round(), (u[1] - t.v[1]).round());
        let free = |x: usize, y: usize| !over.iter().any(|o| area(cross(*o, [x as f64, y as f64, 1.0, 1.0])) > 0.0);
        let far = |x: usize, y: usize| {
            let at = |x: usize, y: usize| self.chrome.pic.rgb[y * self.chrome.pic.w + x];
            (0..3).any(|c| at(x, y)[c].abs_diff(at(x + 1, y)[c]) >= DRAWN)
        };
        let ink = (top..b).flat_map(|y| (l..r - 1).map(move |x| (x, y))).filter(|(x, y)| far(*x, *y) && free(*x, *y) && free(x + 1, *y));
        let (hit, all) = ink.fold((0, 0), |(hit, all), (x, y)| (hit + u32::from(self.untra.count([x as f64 + dx - 1.0, y as f64 + dy - 1.0, 4.0, 3.0]) > 0), all + 1));
        all >= TRACE && hit * 2 >= all
    }

    /// Мест по краю коробки, где у Chrome меняется цвет; `like` — какой он внутри.
    fn edged(&self, v: Rect, like: impl Fn([u8; 3]) -> bool) -> usize {
        let edge = |(a, b): &([f64; 2], [f64; 2])| self.chrome.plain(a[0], a[1]).zip(self.chrome.plain(b[0], b[1])).is_some_and(|(a, b)| !near(a, b) && like(a));
        sides(v).iter().filter(|p| edge(p)).count()
    }

    /// Плитки коробки, чьи бы они ни были; движущихся нет.
    fn under(&self, v: Rect) -> Vec<usize> {
        let Some((l, t, r, b)) = self.chrome.cells(v) else { return Vec::new() };
        let all = (t / TILE..b.div_ceil(TILE)).flat_map(|y| (l / TILE..r.div_ceil(TILE)).map(move |x| (x, y)));
        all.filter(|(x, y)| !(self.alive)(x * TILE, y * TILE)).map(|(x, y)| y * self.wide + x).collect()
    }

    /// Тонкая полоса: в местах, где она видна у Chrome, у untra до 2 px от её места нет ничего, кроме цвета по бокам.
    fn thin(&self, t: &Item, tiles: &[usize], list: &[Item]) -> Verdict {
        let host = || self.ours.boxes.get(t.path).filter(|b| b.1.is_empty() && area(b.0) > 0.0).map(|b| carry(t.v, rect(&t.raw["r"]), b.0));
        let u = self.place(t).or_else(host).unwrap_or(t.v);
        let seen = self.chrome.streaks(t.v, DRAWN);
        let tall = t.v[3] > t.v[2];
        // Снимок бывает не в той раскладке, что проба: та же черта на месте самого Chrome — нарисована.
        let kept = |f: f64, beyond: bool| {
            let s = self.untra.streak(t.v, tall, (f, 0), 1, SMOOTH);
            let at = middle(t.v, tall, f);
            // Дробное место черты округляется в любую сторону: её пиксель — тот, что не цвета боков.
            let pix = |p: &Look, d: f64| if tall { p.color(at[0] + d, at[1]) } else { p.color(at[0], at[1] + d) };
            let half = (t.v[2].min(t.v[3]) / 2.0).ceil() + 2.0;
            let side = [-half, half].map(|d| pix(self.chrome, d));
            let same = |d: f64| pix(self.chrome, d).zip(pix(self.untra, d)).is_some_and(|(a, b)| near(a, b) && !side.iter().flatten().any(|c| near(*c, a)));
            (if beyond { s.1 } else { s.0 }) && [-1.0, 0.0, 1.0].into_iter().any(same)
        };
        let drawn = |f: f64, beyond: bool| {
            kept(f, beyond) || (-2..=2).any(|by| {
                let s = self.untra.streak(u, tall, (f, by), 2, SMOOTH);
                if beyond { s.1 } else { s.0 }
            })
        };
        // Соседняя черта того же цвета сходит за эту: тогда черты обеих сторон сличаются по порядку.
        let beside: Vec<Rect> = list.iter().filter(|o| !std::ptr::eq(*o, t) && !o.wordy() && area(cross(o.v, grow(t.v, 5.0))) > 0.0).map(|o| o.v).collect();
        let thick = t.v[2].min(t.v[3]).round().max(1.0) as i32;
        // `None` — соседей нет, иначе: нарисована ли, и `Err` — у untra тут другой цвет, чья черта, не видно.
        let sorted = |f: f64| -> Option<Result<bool, ()>> {
            let (o, c) = self.chrome.own(t.v, tall, f)?;
            let want = self.chrome.stripes(t.v, tall, (f, 0), c, 4);
            let mine = |d: i32| (o..o + thick).contains(&d);
            let at = middle(t.v, tall, f);
            let spot = |d: i32| if tall { [t.v[0].round() + f64::from(d), at[1], 1.0, 1.0] } else { [at[0], t.v[1].round() + f64::from(d), 1.0, 1.0] };
            let foreign = |d: i32| beside.iter().any(|b| area(cross(*b, spot(d))) > 0.5 && area(cross(*b, spot(o))) < 0.5);
            if !want.iter().any(|d| !mine(*d) && foreign(*d)) {
                return None;
            }
            let ours: Vec<(Vec<i32>, i32)> = (-2..=2).map(|by| (self.untra.stripes(u, tall, (f, by), c, 6), 2)).chain([(self.untra.stripes(t.v, tall, (f, 0), c, 5), 1)]).collect();
            if ours.iter().all(|x| x.0.is_empty()) {
                return Some(Err(()));
            }
            let whole = want.iter().filter(|d| mine(**d)).count();
            let full = |(q, reach): &(Vec<i32>, i32)| want.iter().zip(paired(&want, q, *reach)).filter(|(d, hit)| mine(**d) && *hit).count() * 2 >= whole.max(1);
            Some(Ok(ours.iter().any(full)))
        };
        let (mut lost, mut unsure) = (0, 0);
        for (f, beyond) in &seen {
            match sorted(*f) {
                Some(Ok(true)) => {}
                Some(Ok(false)) => lost += 1,
                Some(Err(())) if drawn(*f, *beyond) => unsure += 1,
                None if drawn(*f, *beyond) => {}
                _ => lost += 1,
            }
        }
        if lost * 10 >= seen.len() * 8 {
            Verdict::Missing(tiles.to_vec())
        } else if (lost + unsure) * 2 >= seen.len() {
            Verdict::Other
        } else {
            Verdict::Drawn
        }
    }

    /// Та же полоса рядом: того же цвета, видна против окружения, а у Chrome в том месте её нет. Сходство тут не годится: на
    /// полосу похож и простой край двух фонов. `Some(false)` — на том месте у untra стоит предмет с другой надписью.
    fn thin_near(&self, t: &Item, twins: &[[f64; 2]]) -> Option<bool> {
        let v = t.v;
        let tall = v[3] > v[2];
        let seen: Vec<(f64, bool, [f64; 2], [u8; 3])> = self.chrome.streaks(v, DRAWN).into_iter().filter_map(|(f, beyond)| {
            let at = middle(v, tall, f);
            Some((f, beyond, at, self.chrome.color(at[0], at[1])?))
        }).collect();
        let like = |p: &Look, dx: f64, dy: f64, step: u8| {
            let mut bad = 0;
            seen.iter().all(|(f, beyond, at, c)| {
                let same = p.color(at[0] + dx, at[1] + dy).is_some_and(|q| near(q, *c));
                let s = if same { p.streak([v[0] + dx, v[1] + dy, v[2], v[3]], tall, (*f, 0), 1, step) } else { (false, false) };
                bad += usize::from(!if *beyond { s.1 } else { s.0 });
                bad * 10 <= seen.len() * 2
            })
        };
        let taken = |dx: f64, dy: f64| twins.iter().any(|t| (t[0] - dx).abs() <= EXACT && (t[1] - dy).abs() <= EXACT);
        // Чужая черта: на месте находки, с половину длины и больше.
        let foreign = |dx: f64, dy: f64| {
            let at = [v[0] + dx, v[1] + dy, v[2], v[3]];
            let over = |r: Rect| {
                let (across, along) = if tall { ((r[0] - at[0]).abs(), cross(r, grow(at, EXACT))[3]) } else { ((r[1] - at[1]).abs(), cross(r, grow(at, EXACT))[2]) };
                across <= EXACT && r[2].min(r[3]) < THIN && along * 2.0 >= v[2].max(v[3])
            };
            self.ours.items.iter().any(|o| o.label != t.label && !o.wordy() && o.hidden().is_empty() && (over(o.v) || o.was.is_some_and(|w| over(w.1))))
        };
        if seen.is_empty() {
            return None;
        }
        let all = (-REACH.1..=REACH.1).flat_map(|dy| (-REACH.0..=REACH.0).map(move |dx| (f64::from(dx), f64::from(dy))));
        let mut found = all.filter(|(dx, dy)| like(self.untra, *dx, *dy, SMOOTH) && !like(self.chrome, *dx, *dy, SMOOTH) && !taken(*dx, *dy)).map(|(dx, dy)| !foreign(dx, dy)).peekable();
        found.peek().is_some().then(|| found.any(|own| own))
    }

    fn tile(&self, i: usize) -> Rect {
        [(i % self.wide * TILE) as f64, (i / self.wide * TILE) as f64, TILE as f64, TILE as f64]
    }

    fn inked(&self, i: usize, v: Rect) -> bool {
        self.chrome.count(cross(self.tile(i), v)) > 0
    }

    /// Хозяева плиток: крупные предметы кладутся первыми, мелкие — поверх, слова — последними и с запасом на хвосты букв.
    fn owners(&self, list: &[Item]) -> Vec<Option<usize>> {
        let high = self.chrome.pic.h.div_ceil(TILE);
        let mut own = vec![None; self.wide * high];
        // Цвет фона проба называет после картинки фона того же элемента, а лежит он под ней.
        let layer = |i: usize| {
            let below = i > 0 && list[i].k == "color" && matches!(list[i - 1].k, "bgimg" | "grad") && list[i - 1].path == list[i].path && list[i - 1].s("w") == list[i].s("w");
            if below { (i - 1, 0) } else { (i, 1) }
        };
        let mut order: Vec<usize> = (0..list.len()).filter(|i| area(list[*i].v) > 0.0).collect();
        order.sort_by(|a, b| (list[*a].wordy().cmp(&list[*b].wordy())).then(area(list[*b].v).total_cmp(&area(list[*a].v))).then(layer(*a).cmp(&layer(*b))));
        for i in order {
            let v = if list[i].wordy() { grow(list[i].v, 2.0) } else { list[i].v };
            let Some((l, t, r, b)) = self.chrome.cells(v) else { continue };
            for y in t / TILE..b.div_ceil(TILE) {
                own[y * self.wide + l / TILE..y * self.wide + r.div_ceil(TILE)].fill(Some(i));
            }
        }
        own
    }

    /// Самая насыщенная часть прямоугольника: образец для поиска.
    fn sample(&self, v: Rect) -> Option<Cells> {
        let (l, t, r, b) = self.chrome.cells(v)?;
        let (w, h) = ((r - l).min(200), (b - t).min(60));
        let steps = |from: usize, to: usize, by: usize| (from..=to).step_by(by.max(1));
        let all = steps(t, b - h, h / 2).flat_map(|y| steps(l, r - w, w / 2).map(move |x| (x, y, x + w, y + h)));
        all.max_by_key(|c| self.chrome.sum(*c))
    }

    /// Рисунок Chrome из `v` стоит у untra рядом: похоже на него, а у самого Chrome в том месте другое. Место, где такой же
    /// предмет untra нарисован сам, не подходит: `twins` — сдвиги от коробки искомого до коробок таких же.
    fn search(&self, v: Rect, hints: &[(i32, i32)], twins: &[[f64; 2]], floor: f32) -> bool {
        let Some(c) = self.sample(v) else { return false };
        let want = self.chrome.sum(c);
        if want < TRACE {
            return false;
        }
        let step = if (c.2 - c.0) * (c.3 - c.1) > 1500 { 3 } else { 2 };
        let full = |x: i32| usize::try_from(x).ok();
        let fits = |dx: i32, dy: i32| {
            let (Some(l), Some(t)) = (full(c.0 as i32 + dx), full(c.1 as i32 + dy)) else { return false };
            let m = (l, t, l + c.2 - c.0, t + c.3 - c.1);
            m.2 <= self.untra.pic.w && m.3 <= self.untra.pic.h && (want / 3..=want * 12).contains(&self.untra.sum(m))
        };
        let taken = |dx: i32, dy: i32| twins.iter().any(|t| (t[0] - f64::from(dx)).abs() <= EXACT && (t[1] - f64::from(dy)).abs() <= EXACT);
        let good = |dx: i32, dy: i32| {
            fits(dx, dy)
                && self.fresh((c.0 as i32 + dx) as usize, (c.1 as i32 + dy) as usize, c.2 - c.0, c.3 - c.1)
                && self.chrome.alike(c, self.untra, dx, dy, 2) >= 0.4
                && (-1..=1).any(|j| {
                    (-1..=1).any(|i| {
                        let (x, y) = (dx + i, dy + j);
                        // Ряд одинаковых картинок похож сам на себя: у untra тут должно быть заметно ближе, чем у самого Chrome.
                        let (ours, own) = (self.chrome.alike(c, self.untra, x, y, 1), self.chrome.alike(c, self.chrome, x, y, 1));
                        ours >= FOUND.max(floor) && (own < FOUND || ours >= own + 0.1) && !taken(x, y)
                    })
                })
        };
        if hints.iter().any(|(x, y)| (*x, *y) != (0, 0) && good(*x, *y)) {
            return true;
        }
        let rough = |dx: i32, dy: i32| fits(dx, dy) && self.chrome.alike(c, self.untra, dx, dy, step) >= 0.4;
        (-REACH.1..=REACH.1).step_by(2).any(|dy| (-REACH.0..=REACH.0).step_by(2).any(|dx| rough(dx, dy) && good(dx, dy)))
    }

    /// В этом месте у untra нарисовано то, чего там нет у Chrome. Иначе похожее — это сам Chrome на своём месте, где рядом дыра.
    /// Рисунок каждой стороны — против её же фона: фоны в этом месте могут быть разными.
    fn fresh(&self, x: usize, y: usize, w: usize, h: usize) -> bool {
        let at = |p: &Look, i: usize, j: usize| (i < p.pic.w && j < p.pic.h).then(|| p.gray[j * p.pic.w + i]);
        let cells = || (y..y + h).flat_map(|j| (x..x + w).map(move |i| (i, j)));
        let ground = |p: &Look| {
            let mut seen: HashMap<u8, usize> = HashMap::new();
            cells().filter_map(|(i, j)| at(p, i, j)).for_each(|v| *seen.entry(v as u8).or_default() += 1);
            seen.into_iter().max_by_key(|(v, n)| (*n, *v)).map(|x| f32::from(x.0))
        };
        let Some(ours) = ground(self.untra) else { return false };
        let theirs = ground(self.chrome).unwrap_or(0.0);
        let count = |far: u8, ink: u8| {
            let pairs = cells().filter_map(|(i, j)| Some((at(self.untra, i, j)? - ours, at(self.chrome, i, j).map(|c| c - theirs))));
            pairs.filter(|(u, c)| c.is_none_or(|c| (c - u).abs() >= f32::from(far))).fold((0, 0), |(new, off), (u, _)| (new + usize::from(u.abs() >= f32::from(ink)), off + 1))
        };
        // Бледный рисунок (граница двух тёмных фонов, зелёное на тёмном) весь ниже обычного порога.
        [(DRAWN, SMOOTH), (COLOR, COLOR)].into_iter().map(|(far, ink)| count(far, ink)).any(|(new, off)| new * 5 >= off.max(1))
    }

    /// Сплошная коробка целиком рядом: цвет внутри и снаружи по всем сторонам тот же, а у Chrome там его нет.
    fn box_near(&self, v: Rect, twins: &[[f64; 2]]) -> bool {
        let points = sides(v);
        let two = |p: &Look, dx: f64, dy: f64, n: usize| -> Option<Edge> {
            let ([a, b], [c, d]) = points[n];
            Some((p.plain(a + dx, b + dy)?, p.plain(c + dx, d + dy)?))
        };
        let want: Vec<(usize, Edge)> = (0..points.len()).filter_map(|n| Some((n, two(self.chrome, 0.0, 0.0, n).filter(|(a, b)| !near(*a, *b))?))).collect();
        if want.len() < EDGES {
            return false;
        }
        // Пропавшая коробка меняет край соседней такой же: её место — не сдвиг.
        let taken = |dx: i32, dy: i32| twins.iter().any(|t| (t[0] - f64::from(dx)).abs() <= EXACT && (t[1] - f64::from(dy)).abs() <= EXACT);
        let like = |p: &Look, dx: f64, dy: f64| {
            let mut bad = 0;
            want.iter().all(|(n, (a, b))| {
                bad += usize::from(!two(p, dx, dy, *n).is_some_and(|(c, d)| near(*a, c) && near(*b, d)));
                bad * 10 <= want.len() * 2
            })
        };
        !like(self.untra, 0.0, 0.0) && (-REACH.1..=REACH.1).any(|dy| (-REACH.0..=REACH.0).any(|dx| (dx, dy) != (0, 0) && !taken(dx, dy) && like(self.untra, f64::from(dx), f64::from(dy)) && !like(self.chrome, f64::from(dx), f64::from(dy))))
    }

    /// Коробка у untra пуста: её ровные плитки (`flat`) — того же цвета, что всё вокруг неё, и по сторонам он не меняется.
    /// Для того, у чего и в Chrome резкого края нет: обрезанный или размытый фон, картинка одного цвета.
    fn hollow(&self, spot: Rect, tiles: &[usize], flat: &[usize]) -> bool {
        let points = sides(spot);
        let out: Vec<[u8; 3]> = points.iter().filter_map(|p| self.untra.plain(p.1[0], p.1[1])).collect();
        let Some(ground) = out.iter().copied().max_by_key(|c| out.iter().filter(|d| near(*c, **d)).count()) else { return false };
        let pairs: Vec<bool> = points.iter().filter_map(|(a, b)| Some(near(self.untra.plain(a[0], a[1])?, self.untra.plain(b[0], b[1])?))).collect();
        let whole = pairs.len() >= 8 && pairs.iter().filter(|p| **p).count() * 10 >= pairs.len() * 8;
        whole && flat.len() * 3 >= tiles.len() && self.share(flat, |c| near(c, ground)) >= 0.9
    }

    /// Другая тема: у одной стороны тёмное на светлом, у другой светлое на тёмном. Без этого обратное сходство ничего не
    /// значит: у двух коротких слов оно бывает случайно.
    fn flipped(&self, c: Cells, dx: i32, dy: i32) -> bool {
        // Точка и одна буква похожи на что угодно.
        if c.2 - c.0 < 12 {
            return false;
        }
        let side = |v: i32, d: i32| usize::try_from(v + d).ok();
        let Some((l, t)) = side(c.0 as i32, dx).zip(side(c.1 as i32, dy)) else { return false };
        let ours = self.untra.tone((l, t, l + c.2 - c.0, t + c.3 - c.1));
        self.chrome.tone(c).zip(ours).is_some_and(|((a, da), (b, db))| da * db < 0.0 && (a < 128.0) != (b < 128.0))
    }

    /// Сходство со сдвигом (dx, dy); у другой темы (`flip`) — и в обратных цветах.
    fn like(&self, c: Cells, dx: i32, dy: i32, flip: bool) -> f32 {
        let k = self.chrome.alike(c, self.untra, dx, dy, 1);
        if flip && k <= -TURNED { -k } else { k }
    }

    /// Похоже при сдвиге (dx, dy) или до 2 px от него.
    fn near_by(&self, c: Cells, dx: i32, dy: i32, flip: bool) -> bool {
        [0, 1, -1, 2, -2].iter().any(|j| [0, 1, -1, 2, -2].iter().any(|i| self.like(c, dx + i, dy + j, flip) >= ALIKE))
    }

    /// Сходство на своём месте с точностью до пикселя.
    fn in_place(&self, v: Rect, u: Rect) -> bool {
        let Some(c) = self.chrome.cells(v) else { return false };
        let (dx, dy) = ((u[0] - v[0]).round() as i32, (u[1] - v[1]).round() as i32);
        self.near_by(c, dx, dy, false) || self.flipped(c, dx, dy) && self.near_by(c, dx, dy, true)
    }

    /// Край коробки у untra пропал потому, что другим (таким же, как она) стал цвет вокруг: сама коробка нарисована.
    fn swallowed(&self, t: &Item) -> bool {
        let pairs = sides(t.v).into_iter().zip(sides(self.place(t).unwrap_or(t.v))).filter_map(|((a, b), (c, d))| {
            let (inner, outer) = (self.chrome.plain(a[0], a[1])?, self.chrome.plain(b[0], b[1])?);
            let (ours_in, ours_out) = (self.untra.plain(c[0], c[1])?, self.untra.plain(d[0], d[1])?);
            (!near(inner, outer)).then(|| near(ours_in, inner) && near(ours_in, ours_out))
        });
        let (yes, all) = pairs.fold((0, 0), |(y, n), p| (y + usize::from(p), n + 1));
        all > 0 && yes * 10 >= all * 8
    }

    /// Наибольшее сходство участка со своим местом у untra, со сдвигом до 2 px.
    fn best(&self, r: Rect, shift: [f64; 2]) -> f32 {
        let Some(c) = self.sample(r) else { return 0.0 };
        let (dx, dy) = (shift[0].round() as i32, shift[1].round() as i32);
        let flip = self.flipped(c, dx, dy);
        (-2..=2).flat_map(|j| (-2..=2).map(move |i| (i, j))).map(|(i, j)| self.like(c, dx + i, dy + j, flip)).fold(0.0, f32::max)
    }

    /// Светлое на тёмном вместо тёмного на светлом: похоже только с обратным знаком.
    fn inverse(&self, t: &Item) -> bool {
        let Some(c) = self.chrome.cells(t.v) else { return false };
        let u = self.place(t).unwrap_or(t.v);
        let (dx, dy) = ((u[0] - t.v[0]).round() as i32, (u[1] - t.v[1]).round() as i32);
        self.flipped(c, dx, dy) && !self.near_by(c, dx, dy, false) && self.near_by(c, dx, dy, true)
    }

    /// Черта, которая не идёт сплошной строкой через слово: волнистая, точечная, отодвинутая, с разрывами у хвостов букв.
    /// Пиксели, где у Chrome вокруг слова чернила, а у untra рядом фон, — если они занимают большую часть ширины слова, а
    /// лишнего у самой untra почти нет (иначе черта нарисована, но иначе). `other` — пиксель чужого слова. `None` — фон неровный
    /// или место за краем снимка: сверить нельзя.
    fn unlined(&self, v: Rect, u: Rect, other: impl Fn(usize, usize) -> bool) -> Option<Vec<(usize, usize)>> {
        let low = |p: &Look| p.cells([v[0], v[1], v[2], v[3] * 1.35 + 2.0]);
        let (c, word) = low(self.chrome).zip(self.chrome.cells(v))?;
        let (dx, dy) = ((u[0] - v[0]).round() as i32, (u[1] - v[1]).round() as i32);
        let flip = self.flipped(word, dx, dy);
        let spots = (-2..=2).flat_map(|j| (-2..=2).map(move |i| (dx + i, dy + j)));
        let ((dx, dy), _) = spots.map(|(x, y)| ((x, y), self.like(word, x, y, flip))).max_by(|a, b| a.1.total_cmp(&b.1))?;
        let moved = |v: usize, d: i32| usize::try_from(v as i64 + i64::from(d)).ok();
        let (l, t) = moved(c.0, dx).zip(moved(c.1, dy))?;
        let (w, h) = (c.2 - c.0, c.3 - c.1);
        if l + w > self.untra.pic.w || t + h > self.untra.pic.h {
            return None;
        }
        let spot = (l, t, l + w, t + h);
        let ink = |p: &Look, c: Cells| p.ink(c, DRAWN).zip(p.ink(c, SMOOTH));
        let ((theirs, theirs_faint), (ours, ours_faint)) = ink(self.chrome, c).zip(ink(self.untra, spot))?;
        // Чернила одной стороны, вокруг которых у другой — фон.
        let only = |a: &[bool], b: &[bool]| -> Vec<(usize, usize)> {
            let bare = |x: usize, y: usize| (y.saturating_sub(1)..(y + 2).min(h)).all(|j| (x.saturating_sub(1)..(x + 2).min(w)).all(|i| !b[j * w + i]));
            (0..w * h).map(|i| (i % w, i / w)).filter(|(x, y)| a[y * w + x] && !other(c.0 + x, c.1 + y) && bare(*x, *y)).collect()
        };
        let wide = |s: &[(usize, usize)]| {
            let hit: BTreeSet<usize> = s.iter().flat_map(|p| p.0.saturating_sub(1)..(p.0 + 2).min(w)).collect();
            hit.len() as f64 / w as f64
        };
        let gone = only(&theirs, &ours_faint);
        let bare = wide(&gone) >= 0.6 && wide(&only(&ours, &theirs_faint)) < 0.3;
        Some(if bare { gone.into_iter().map(|(x, y)| (c.0 + x, c.1 + y)).collect() } else { Vec::new() })
    }

    /// Место предмета у untra: `None` — там его не должно быть видно.
    fn place(&self, t: &Item) -> Option<Rect> {
        let (before, by) = self.source.get(&t.id).copied().unwrap_or_default();
        self.claims(t)[usize::from(before)].map(|u| [u[0] + by[0], u[1] + by[1], u[2], u[3]])
    }

    /// Где предмет по словам самой untra: в раскладке снимка и до него.
    fn claims(&self, t: &Item) -> [Option<Rect>; 2] {
        let Some(o) = self.ours.find(t).filter(|o| o.hidden().is_empty()) else { return [None, None] };
        let at = |(r, v): (Rect, Rect)| (area(v) >= 1.0).then(|| cross(carry(t.v, t.r, r), v));
        [at((o.r, o.v)), o.was.and_then(at)]
    }

    /// Проба untra отвечает из двух раскладок, а снимок бывает ни в одной из них (полоса прокрутки, `vh`). Верно то место,
    /// которое подтвердил снимок; неподтверждённому предмету — выбор ближайшего подтверждённого соседа.
    fn settle(&mut self, list: &[Item]) {
        let proven: Vec<(usize, (bool, [f64; 2]))> = list.iter().enumerate().filter_map(|(n, t)| Some((n, self.proof(t)?))).collect();
        for (n, t) in list.iter().enumerate() {
            let at = proven.partition_point(|p| p.0 < n);
            let near = proven[at.saturating_sub(1)..(at + 1).min(proven.len())].iter().min_by_key(|p| p.0.abs_diff(n));
            if let Some((_, source)) = near {
                self.source.insert(t.id.clone(), *source);
            }
        }
    }

    fn proof(&self, t: &Item) -> Option<(bool, [f64; 2])> {
        let solid = matches!(t.k, "color" | "grad") && t.v[2].min(t.v[3]) >= THIN;
        if solid || !t.exact() || self.chrome.count(t.v) < TRACE {
            return None;
        }
        let claims = self.claims(t);
        let far = |u: Rect| [t.v[0] - u[0], t.v[1] - u[1]];
        let score = |u: Rect| self.best(t.v, far(u).map(|d| -d));
        let [now, before] = claims.map(|c| c.map_or(0.0, score));
        let before_wins = before > now;
        let (best, claim) = (now.max(before), claims[usize::from(before_wins)].or(claims[0])?);
        let by = far(claim);
        // Ровно на месте Chrome: так бывает, только если там не такой же сосед.
        if by[0].abs().max(by[1].abs()) > EXACT && best < SURE {
            let twin = |r: Rect| (r[0] - t.r[0]).abs().max((r[1] - t.r[1]).abs()) <= EXACT;
            let taken = self.ours.items.iter().any(|o| o.k == t.k && o.label == t.label && o.id != t.id && o.hidden().is_empty() && (twin(o.r) || o.was.is_some_and(|w| twin(w.0))));
            if !taken && self.best(t.v, [0.0; 2]) >= SURE.max(best + 0.05) {
                return Some((before_wins, by));
            }
        }
        // Узкое слово похоже на многие: само оно годится, только если почти совпало.
        (best >= if t.v[2] < 12.0 { SURE } else { ALIKE }).then_some((before_wins, [0.0; 2]))
    }

    /// Слово: на его месте у untra нет краёв — пусто.
    fn word(&self, t: &Item, tiles: &[usize]) -> Verdict {
        let want = self.chrome.count(t.v);
        let spot = self.place(t);
        let got = spot.map_or(0, |u| self.untra.count(u));
        if got * 10 >= want.max(1) && spot.is_some_and(|u| self.in_place(t.v, u)) {
            return Verdict::Drawn;
        }
        // Без пары у untra проверяется то же место: разметка другая, а слово то же.
        if spot.is_none() && self.in_place(t.v, t.v) {
            return Verdict::Drawn;
        }
        let here = spot.map_or_else(|| self.untra.count(t.v), |_| got);
        if here * 10 >= want.max(1) && spot.is_some() { Verdict::Other } else { Verdict::Missing(tiles.to_vec()) }
    }

    /// Содержимое поля формы без его рамки: рамка на месте (или другая) не значит, что нарисованы текст, ползунок, образец цвета.
    fn field(&self, t: &Item, spot: Rect, tiles: &[usize]) -> Option<Vec<usize>> {
        let core = grow(t.v, -3.0);
        if t.k != "form" || t.v[2].min(t.v[3]) < 16.0 {
            return None;
        }
        let (mut gone, mut good, mut rest) = (Vec::new(), 0, 0);
        for &i in tiles {
            let own = cross(self.tile(i), core);
            if area(own) < 1.0 || self.chrome.count(own) == 0 {
                continue;
            }
            let around = cross(grow(own, SLACK), core);
            if self.untra.count(carry(around, t.v, spot)) == 0 {
                gone.push(i);
            } else {
                rest += 1;
                good += usize::from(self.in_place(around, carry(around, t.v, spot)));
            }
        }
        (gone.len() >= TOUCHED.min((gone.len() + rest).max(1)) && good * 2 >= rest).then_some(gone)
    }

    /// Картинка, картинка фона, рамка, маркер: по плиткам, которые принадлежат только ей.
    fn image(&self, t: &Item, tiles: &[usize]) -> Verdict {
        let spot = self.place(t);
        if let Some(gone) = spot.and_then(|u| self.field(t, u, tiles)) {
            return Verdict::Missing(gone);
        }
        let inked: Vec<usize> = tiles.iter().copied().filter(|i| self.inked(*i, t.v)).collect();
        if inked.is_empty() {
            // Внутри картинки краёв нет: она одного цвета или плавная.
            let flat: Vec<usize> = tiles.iter().copied().filter(|i| self.differs(*i) && self.untra.count(self.tile(*i)) == 0).collect();
            return if !flat.is_empty() && self.hollow(spot.unwrap_or(t.v), tiles, &flat) { Verdict::Missing(flat) } else { Verdict::Drawn };
        }
        let (mut gone, mut edge, mut good, mut rest) = (Vec::new(), Vec::new(), 0, 0);
        for &i in &inked {
            let own = cross(self.tile(i), t.v);
            let around = cross(grow(own, SLACK), t.v);
            let u = spot.map_or(around, |s| if t.exact() { carry(around, t.v, s) } else { around });
            if self.untra.count(u) == 0 {
                // Край подложки, сдвинутый на пиксель, вышел из коробки картинки: участок с запасом почти совпадает. Одной рамки
                // рядом мало: у неё самой могло пропасть то, что внутри.
                let to = spot.unwrap_or(t.v);
                let same = || self.best(grow(own, SLACK), [to[0] - t.v[0], to[1] - t.v[1]]) >= SURE;
                if t.k == "img" && self.untra.count(grow(u, EXACT)) > 0 && same() { edge.push(i) } else { gone.push(i) }
            } else {
                rest += 1;
                good += usize::from(self.in_place(grow(own, SLACK), carry(grow(own, SLACK), t.v, spot.unwrap_or(t.v))));
            }
        }
        if rest == 0 {
            gone.append(&mut edge);
        }
        if gone.is_empty() {
            return if rest > 0 && good * 2 < rest { Verdict::Other } else { Verdict::Drawn };
        }
        // Нарисована часть: остальное не нарисовано, только если эта часть — на своём месте.
        if rest * 10 > inked.len() {
            if good * 2 < rest {
                return Verdict::Other;
            }
            if gone.len() < TOUCHED.min(inked.len()) {
                return Verdict::Drawn;
            }
            return Verdict::Missing(gone);
        }
        let empty = |i: &usize| self.untra.count(self.tile(*i)) == 0 && self.differs(*i);
        Verdict::Missing(tiles.iter().copied().filter(|i| gone.contains(i) || (!inked.contains(i) && empty(i))).collect())
    }

    fn differs(&self, i: usize) -> bool {
        let r = self.tile(i);
        let (Some(a), Some(b)) = (self.chrome.cells(r), self.untra.cells(r)) else { return true };
        (a.1..a.3.min(b.3)).any(|y| (a.0..a.2.min(b.2)).any(|x| !near(self.chrome.pic.rgb[y * self.chrome.pic.w + x], self.untra.pic.rgb[y * self.untra.pic.w + x])))
    }

    /// Доля плиток, середина которых у untra такого цвета.
    fn share(&self, tiles: &[usize], like: impl Fn([u8; 3]) -> bool) -> f64 {
        let mid = |i: &usize| self.untra.color(self.tile(*i)[0] + 4.0, self.tile(*i)[1] + 4.0);
        tiles.iter().filter_map(mid).filter(|c| like(*c)).count() as f64 / tiles.len().max(1) as f64
    }

    /// Сплошной фон и одноцветная картинка: нарисованы, если у края коробки внутри тот же цвет, что у Chrome. Одно отличие
    /// от цвета снаружи ничего не доказывает: видна может быть подложка.
    fn ground(&self, t: &Item, tiles: &[usize], list: &[Item]) -> Verdict {
        let other: Vec<usize> = tiles.iter().copied().filter(|i| self.differs(*i)).collect();
        let flat: Vec<usize> = other.iter().copied().filter(|i| self.untra.count(self.tile(*i)) == 0).collect();
        if other.is_empty() || flat.is_empty() && t.raw["root"] == 1 {
            return Verdict::Drawn;
        }
        let ours = self.ours.find(t).filter(|o| o.hidden().is_empty());
        // Цвет из стилей untra на месте — фон нарисован, просто он другой.
        let style = ours.filter(|o| matches!(t.k, "color" | "grad") && o.raw["op"].is_null()).and_then(|o| opaque(o.s("s")));
        if t.raw["root"] == 1 {
            // Фон холста: под ним белое окно. Белые плитки бывают и у сдвинутых белых блоков, поэтому решает большинство.
            let painted = self.share(tiles, |c| style.is_some_and(|s| near(s, c)));
            let white: Vec<usize> = flat.into_iter().filter(|i| self.share(&[*i], |c| c == [255; 3]) > 0.0).collect();
            return if painted < 0.1 && white.len() * 2 >= tiles.len() { Verdict::Missing(white) } else { Verdict::Drawn };
        }
        // Коробка элемента — целая: у стороны рамки своя `r` — лишь полоса от неё.
        let spot = self.place(t).or_else(|| self.ours.boxes.get(t.path).filter(|b| b.1.is_empty() && area(b.0) > 0.0).map(|b| carry(t.v, rect(&t.raw["r"]), b.0))).unwrap_or(t.v);
        if t.k == "grad" && self.chrome.spread(t.v) >= DRAWN && !flat.iter().any(|i| self.untra.spread(carry(self.tile(*i), t.v, spot)) > COLOR) {
            // На этих плитках у Chrome цвет меняется, а у untra один: крайние плитки плавного градиента бывают одинаковы.
            let one = |p: &Look| {
                let seen: Vec<[u8; 3]> = flat.iter().map(|i| self.tile(*i)).filter_map(|r| p.color(r[0] + 4.0, r[1] + 4.0)).collect();
                seen.iter().all(|c| near(*c, seen[0]))
            };
            let same = one(self.untra) && !one(self.chrome);
            if same {
                return Verdict::Missing(flat);
            }
        }
        // Углы рамки общие у двух сторон: о своей стороне они не говорят.
        let corners: Vec<Rect> = list.iter().filter(|o| std::ptr::eq(o.raw, t.raw) && !std::ptr::eq(*o, t) && !t.wordy()).map(|o| o.v).collect();
        let lone = |a: [f64; 2]| !corners.iter().any(|c| area(cross(*c, [a[0].floor(), a[1].floor(), 1.0, 1.0])) > 0.5);
        let points: Vec<(Edge, [f64; 2], [f64; 2])> = sides(t.v).into_iter().zip(sides(spot)).filter(|p| lone(p.0.0)).filter_map(|((a, b), (c, d))| {
            Some(((self.chrome.plain(a[0], a[1])?, self.chrome.plain(b[0], b[1])?), c, d))
        }).filter(|((a, b), ..)| !near(*a, *b)).collect();
        // У untra свой цвет не тот, что у Chrome, и какой — неизвестно (полупрозрачный белый на белом): подложка там не улика.
        let known = style.is_some() || ours.is_none_or(|o| o.label == t.label && o.s("s") == t.s("s"));
        let mut bare = if known { self.beneath(t, list) } else { Vec::new() };
        bare.extend(points.iter().map(|p| p.0.1));
        let (mut all, mut gone, mut kept, mut styled) = (0, 0, 0, 0);
        for ((a, _), inner, outer) in &points {
            let Some(c) = self.untra.plain(inner[0], inner[1]) else { continue };
            all += 1;
            if near(c, *a) {
                kept += 1;
            } else if self.untra.plain(outer[0], outer[1]).is_some_and(|d| near(c, d)) || bare.iter().any(|b| near(c, *b)) {
                gone += 1;
            }
            styled += usize::from(style.is_some_and(|s| near(s, c)));
        }
        if all == 0 {
            // У непрозрачного края на картинке нет: сравнить не с чем, если фон не совпал и со своим стилем.
            let painted = self.share(tiles, |c| style.is_some_and(|s| near(s, c))) > 0.1;
            return if painted {
                Verdict::Drawn
            } else if self.hollow(spot, tiles, &flat) {
                Verdict::Missing(flat)
            } else {
                Verdict::Other
            };
        }
        if styled * 2 >= all {
            Verdict::Drawn
        } else if gone * 10 >= all * 8 {
            Verdict::Missing(if flat.is_empty() { other } else { flat })
        } else if (all - kept) * 2 >= all {
            Verdict::Other
        } else {
            Verdict::Drawn
        }
    }

    fn reason(&self, t: &Item) -> String {
        let named = self.ours.find(t);
        let Some(o) = named else {
            return if self.ours.gone(t.path) {
                "у untra display: none"
            } else {
                match self.ours.boxes.get(t.path) {
                    None => "элемента нет в разметке untra",
                    Some((_, h)) if !h.is_empty() => return format!("у untra элемент скрыт: {h}"),
                    Some((r, _)) if area(*r) <= 0.0 => "у untra коробка нулевая",
                    Some(_) if t.wordy() => "текста нет в разметке untra",
                    Some(_) => "в стилях untra его нет",
                }
            }
            .into();
        };
        if !o.hidden().is_empty() {
            return format!("у untra элемент скрыт: {}", o.hidden());
        }
        if area(o.r) <= 0.0 {
            return "у untra коробка нулевая".into();
        }
        if area(o.v) < 1.0 {
            return "у untra обрезан предком (overflow)".into();
        }
        if t.k != "color" && o.label != t.label && t.kind() != Kind::Text && t.kind() != Kind::Other {
            return "у untra другой адрес картинки".into();
        }
        if t.kind() == Kind::Text {
            if self.ours.loading.contains(o.s("f")) {
                return "веб-шрифт untra ещё грузится".into();
            }
            if o.s("c") != t.s("c") {
                return "цвет текста в стилях untra другой".into();
            }
        }
        if t.k == "img" && o.raw["res"].is_array() && !(o.raw["res"][0] == true && o.raw["res"][1].as_f64().is_some_and(|w| w > 0.0)) {
            return if o.raw["res"][2] == true { "ленивая, untra не загрузила" } else { "untra не загрузила" }.into();
        }
        match t.k {
            "img" if t.s("t") != "img" => format!("{}: коробка на месте, не нарисован", t.s("t")),
            "img" => format!("загружена, не нарисована ({})", ext(t.label)),
            "bgimg" => format!("картинка фона в стилях есть, не нарисована ({})", ext(t.label)),
            "grad" => "градиент в стилях есть, не нарисован".into(),
            "color" if o.s("s") != t.s("s") => "цвет фона в стилях untra другой".into(),
            _ if t.k == "form" => "значение поля не нарисовано".into(),
            _ if !t.s("w").is_empty() => "псевдоэлемент: стили верны, не нарисован".into(),
            _ => "стили и место верны, не нарисован".into(),
        }
    }
}

/// Цвет без прозрачности: `rgb(r, g, b)`.
fn opaque(s: &str) -> Option<[u8; 3]> {
    let mut v = s.strip_prefix("rgb(")?.strip_suffix(')')?.split(',').map(|x| x.trim().parse().ok());
    Some([v.next()??, v.next()??, v.next()??])
}

fn ext(url: &str) -> String {
    if let Some(d) = url.strip_prefix("data:") {
        return format!("data: {}", d.split([';', ',']).next().unwrap_or(""));
    }
    let path = url.split(['?', '#']).next().unwrap_or("");
    path.rsplit_once('.').map(|x| x.1).filter(|e| e.len() <= 5 && e.chars().all(|c| c.is_ascii_alphanumeric())).unwrap_or("без расширения").to_ascii_lowercase()
}

/// Соседние плитки — одна группа.
fn groups(tiles: &BTreeSet<(usize, usize)>) -> Vec<BTreeSet<(usize, usize)>> {
    let (mut left, mut out) = (tiles.clone(), Vec::new());
    while let Some(first) = left.pop_first() {
        let (mut g, mut stack) = (BTreeSet::from([first]), vec![first]);
        while let Some((x, y)) = stack.pop() {
            for q in [(x + TILE, y), (x.wrapping_sub(TILE), y), (x, y + TILE), (x, y.wrapping_sub(TILE))] {
                if left.remove(&q) {
                    g.insert(q);
                    stack.push(q);
                }
            }
        }
        out.push(g);
    }
    out
}

fn bounds(tiles: &BTreeSet<(usize, usize)>) -> [usize; 4] {
    let (l, r) = tiles.iter().fold((usize::MAX, 0), |a, t| (a.0.min(t.0), a.1.max(t.0 + TILE)));
    let (t, b) = tiles.iter().fold((usize::MAX, 0), |a, t| (a.0.min(t.1), a.1.max(t.1 + TILE)));
    if tiles.is_empty() { [0; 4] } else { [l, t, r - l, b - t] }
}

/// Что из нарисованного Chrome не нарисовано у untra. `alive` — плитки, которые движутся в самом Chrome.
pub(crate) fn count(chrome: &Look, want: &Value, untra: &Look, got: &Value, alive: &dyn Fn(usize, usize) -> bool) -> Count {
    let (list, hidden): (Vec<Item>, Vec<Item>) = items(want).into_iter().partition(|t| t.hidden().is_empty());
    let mut j = Judge::new(chrome, untra, got, &list, alive);
    j.settle(&list);
    let own = j.owners(&list);
    let hosts: BTreeSet<usize> = own.iter().flatten().copied().collect();
    let mut tiles: Vec<Vec<usize>> = vec![Vec::new(); list.len()];
    for (i, o) in own.iter().enumerate().filter(|(i, _)| !(j.alive)(i % j.wide * TILE, i / j.wide * TILE)) {
        if let Some(o) = o {
            tiles[*o].push(i);
        }
    }
    let spot = |i: usize| (i % j.wide * TILE, i / j.wide * TILE);
    let mut out = Count { fate: vec![Fate::Unknown; list.len()], ..Count::default() };
    // Счёт предметов — до суда и независимо от него: иначе пропуск не отличить от отсутствия.
    for t in list.iter().chain(&hidden) {
        out.all[t.kind() as usize] += 1;
        out.all[Kind::Other as usize] += usize::from(t.lined());
    }
    for (n, t) in hidden.iter().enumerate() {
        for line in [false, true].into_iter().take(1 + usize::from(t.lined())) {
            out.pass((list.len() + n, line), t, &format!("скрыт стилями у Chrome: {}", t.hidden()));
        }
    }
    // Сдвиг ближайшего по высоте предмета, который есть у обеих сторон, — первая догадка поиска.
    let mut shifts: Vec<(f64, (i32, i32))> = list.iter().filter_map(|t| Some((t, j.place(t)?))).map(|(t, u)| (t.v[1], ((u[0] - t.v[0]).round() as i32, (u[1] - t.v[1]).round() as i32))).collect();
    shifts.sort_by(|a, b| a.0.total_cmp(&b.0));
    let hints = |y: f64| -> Vec<(i32, i32)> {
        let at = shifts.partition_point(|s| s.0 < y);
        let set: BTreeSet<(i32, i32)> = shifts[at.saturating_sub(4)..(at + 4).min(shifts.len())].iter().map(|s| s.1).collect();
        set.into_iter().collect()
    };
    let mut twins: HashMap<(&str, &str), Vec<(&str, Rect)>> = HashMap::new();
    for o in j.ours.items.iter().filter(|o| o.hidden().is_empty()) {
        twins.entry((o.k, o.label)).or_default().push((&o.id, o.r));
    }
    // Сдвиги от предмета до таких же у untra; `sized` — только того же размера.
    let double = |t: &Item, sized: bool| -> Vec<[f64; 2]> {
        let own = j.ours.find(t).map_or("", |o| o.id.as_str());
        let like = |o: &&(&str, Rect)| o.0 != own && (!sized || (o.1[2] - t.r[2]).abs().max((o.1[3] - t.r[3]).abs()) <= 2.0);
        twins.get(&(t.k, t.label)).into_iter().flatten().filter(like).map(|(_, r)| [r[0] - t.r[0], r[1] - t.r[1]]).collect()
    };
    // Плитки сплошного фона с рисунком, у которого нет своего предмета: тени, скругления.
    let mut loose: BTreeSet<(usize, usize)> = own.iter().enumerate().filter(|(i, o)| o.is_none() && !(j.alive)(spot(*i).0, spot(*i).1)).map(|(i, _)| spot(i)).collect();
    let mut lost: Vec<(usize, Vec<usize>, Shape, bool)> = Vec::new();
    let mut lined: Vec<(usize, &Item)> = Vec::new();
    for (n, t) in list.iter().enumerate() {
        // Все плитки предмета записаны за другими: что его нет, по ним не доказать, но и терять его нельзя.
        let covered = !hosts.contains(&n) && area(t.v) > 0.0;
        let spots = if covered { j.under(t.v) } else { tiles[n].clone() };
        if spots.is_empty() {
            let off = area(t.v) <= 0.0 || chrome.cells(t.v).is_none();
            out.pass((n, false), t, if off { "на снимке его нет: обрезан, нулевой или за краем" } else { "место движется у самого Chrome" });
            continue;
        }
        let Some(shape) = j.shape(t, &list) else {
            let why = if j.pale(t) { "черта у Chrome бледнее порога" } else if t.exact() { "на снимке Chrome рисунка на его месте не видно" } else { "места псевдоэлемента проба не знает" };
            out.pass((n, false), t, why);
            continue;
        };
        let solid = shape == Shape::Solid;
        // Накрытый фон виден, только если на картинке его цвет.
        if covered && solid && j.edged(t.v, |c| opaque(t.s("s")).is_none_or(|s| near(s, c))) < TRACE as usize {
            out.pass((n, false), t, "накрыт другим предметом, края у Chrome не найти");
            continue;
        }
        out.seen += 1;
        let verdict = match shape {
            Shape::Solid | Shape::Plate => j.ground(t, &spots, &list),
            Shape::Thin => j.thin(t, &spots, &list),
            Shape::Inked if t.kind() == Kind::Text && t.k != "form" && t.exact() => j.word(t, &spots),
            Shape::Inked => j.image(t, &spots),
        };
        out.fate[n] = match verdict {
            Verdict::Drawn => Fate::Drawn,
            Verdict::Other => Fate::Doubt,
            // Приговор вынесет поиск рядом.
            Verdict::Missing(_) => Fate::Unknown,
        };
        let doubt = |why: &str| {
            let set: BTreeSet<(usize, usize)> = spots.iter().map(|i| spot(*i)).collect();
            Miss { kind: t.kind(), why: why.into(), label: t.label.into(), node: t.s("n").into(), at: bounds(&set), tiles: set }
        };
        if covered && matches!(verdict, Verdict::Drawn) {
            let over = || spots.iter().filter_map(|i| own[*i]).collect::<BTreeSet<_>>().into_iter().map(|n| grow(list[n].v, 2.0)).collect::<Vec<_>>();
            if shape == Shape::Inked && !t.wordy() && !j.peeks(t, &over()) {
                out.other.push(doubt("целиком накрыт: похожим его место мог сделать тот, кто сверху"));
                out.fate[n] = Fate::Doubt;
            }
            if t.lined() {
                out.pass((n, true), t, "черта слова, целиком накрытого другим предметом");
            }
            continue;
        }
        if !solid && matches!(verdict, Verdict::Drawn) && j.inverse(t) {
            out.theme.push(doubt(""));
        }
        match verdict {
            Verdict::Drawn if solid && j.swallowed(t) => {}
            Verdict::Drawn if solid => loose.extend(tiles[n].iter().map(|i| spot(*i))),
            Verdict::Drawn if t.lined() => lined.push((n, t)),
            Verdict::Drawn => {}
            Verdict::Other if matches!(shape, Shape::Solid | Shape::Plate) => {
                if j.box_near(t.v, &double(t, false)) {
                    out.fate[n] = Fate::Moved;
                    out.moved += 1;
                } else {
                    out.other.push(doubt("на месте другой цвет"));
                }
            }
            Verdict::Other => out.other.push(doubt("на месте нарисовано другое")),
            // Черта в чужих плитках, но ничем не закрытая, судится по своим пикселям: это не «накрыт».
            Verdict::Missing(m) => lost.push((n, m, shape, covered && !(shape == Shape::Thin && !spots.iter().filter_map(|i| own[*i]).any(|o| area(cross(list[o].v, t.v)) > 0.0)))),
        }
    }
    // Черта под словом, которое у untra нарисовано; слова одной строки — одним предметом.
    let mut last: Option<(usize, f64)> = None;
    let mut judged: BTreeSet<usize> = BTreeSet::new();
    // Короткое слово само не судится: в нём черту не отличить от штриха буквы.
    let (lined, short): (Vec<_>, Vec<_>) = lined.into_iter().partition(|(_, t)| t.v[2] >= 12.0);
    let rows: Vec<(*const Value, f64)> = lined.iter().map(|(_, t)| (std::ptr::from_ref(t.raw), t.r[1])).collect();
    for (n, t) in lined {
        let through = chrome.line(t.v, DRAWN).filter(|l| l.1 >= 0.85);
        let Some(u) = j.place(t).filter(|u| u[2] >= t.v[2] / 2.0) else {
            out.pass((n, true), t, "черта слова, места которого у untra не найти");
            continue;
        };
        let row = through.filter(|(_, share)| untra.line(u, SMOOTH).is_some_and(|l| l.1 < share * 0.9)).map(|l| l.0);
        let inside = |r: Rect, x: usize, y: usize| (r[0]..r[0] + r[2]).contains(&(x as f64)) && (r[1]..r[1] + r[3]).contains(&(y as f64));
        let host = |x: usize, y: usize| own[y / TILE * j.wide + x / TILE].filter(|o| *o != n && list[*o].wordy());
        let bits = if row.is_some() { None } else { j.unlined(t.v, u, |x, y| !inside(t.v, x, y) && host(x, y).is_some_and(|o| inside(list[o].v, x, y))) };
        let blind = bits.is_none();
        let bits = bits.unwrap_or_default();
        if row.is_none() && bits.is_empty() {
            let why = match through {
                Some(_) if blind && untra.line(u, SMOOTH).is_none() => "у untra фон под словом неровный: черту не сверить",
                None if blind => "фон под словом неровный: черту не сверить",
                None => "сплошной черты под словом у Chrome не видно, пропажи не найдено",
                Some(_) => {
                    judged.insert(n);
                    continue;
                }
            };
            out.pass((n, true), t, why);
            continue;
        }
        judged.insert(n);
        // Слово с чертой рядом: похожее на своём месте — другое слово.
        // Искомое похоже больше, чем то, что на своём месте: такое же слово без черты в стороне — не сдвиг.
        let (area, here) = ([t.v[0], t.v[1], t.v[2], t.v[3] + 2.0], [u[0] - t.v[0], u[1] - t.v[1]]);
        if j.search(area, &hints(t.v[1]), &[here], j.best(area, here) + 0.1) {
            out.moved += 1;
            continue;
        }
        let mut set: BTreeSet<(usize, usize)> = tiles[n].iter().map(|i| spot(*i)).filter(|s| row.is_some_and(|y| s.1 == y / TILE * TILE)).collect();
        set.extend(bits.into_iter().filter(|(x, y)| host(*x, *y).is_none()).map(|(x, y)| (x / TILE * TILE, y / TILE * TILE)));
        if set.is_empty() {
            out.other.push(Miss { kind: Kind::Other, why: "черты слова нет, но её плитки — чужие".into(), label: t.label.into(), node: t.s("n").into(), at: t.v.map(|v| v.max(0.0) as usize), tiles: set });
            continue;
        }
        out.gone += 1;
        let joins = last.filter(|(p, top)| std::ptr::eq(list[*p].raw, t.raw) && (top - t.r[1]).abs() < 2.0);
        last = Some((n, t.r[1]));
        if let Some((m, (p, _))) = out.miss.last_mut().zip(joins) {
            // Слово из одной-двух букв само не судится: между двумя словами без черты её нет и у него.
            for q in (p + 1..n).filter(|q| list[*q].v[2] < 12.0) {
                out.gone += usize::from(short.iter().any(|s| s.0 == q) && judged.insert(q));
                m.tiles.extend(tiles[q].iter().map(|i| spot(*i)).filter(|s| set.iter().any(|o| o.1 == s.1)));
                m.label = format!("{} {}", m.label, list[q].label);
            }
            m.tiles.extend(set);
            m.at = bounds(&m.tiles);
            m.label = format!("{} {}", m.label, t.label);
            continue;
        }
        let styled = j.ours.find(t).is_some_and(|o| o.raw["u"] == 1);
        let why = if styled { "черта текста (подчёркивание): в стилях есть, не нарисована" } else { "черты текста (подчёркивания) нет в стилях untra" };
        out.miss.push(Miss { kind: Kind::Other, why: why.into(), label: t.label.into(), node: t.s("n").into(), at: bounds(&set), tiles: set });
    }
    for (n, t) in short.into_iter().filter(|s| !judged.contains(&s.0)) {
        let near = rows.iter().any(|(raw, top)| std::ptr::eq(*raw, t.raw) && (top - t.r[1]).abs() < 2.0);
        out.pass((n, true), t, if near { "слово уже 12 px: о черте говорят соседние слова" } else { "слово уже 12 px, соседей с чертой у него нет" });
    }
    // Слова одной строки ищутся и считаются вместе: отдельное короткое слово похоже на многие.
    let mut i = 0;
    let mut frame: Option<&Value> = None;
    while i < lost.len() {
        let t = &list[lost[i].0];
        let mut end = i + 1;
        while t.wordy() && end < lost.len() && lost[end].3 == lost[i].3 && lost[end].0 == lost[end - 1].0 + 1 && std::ptr::eq(list[lost[end].0].raw, t.raw) && (list[lost[end].0].r[1] - t.r[1]).abs() < 2.0 {
            end += 1;
        }
        let part = &lost[i..end];
        i = end;
        let last = &list[part[part.len() - 1].0];
        let whole = [t.v[0], t.v[1], last.v[0] + last.v[2] - t.v[0], t.v[3].max(last.v[3])];
        let twin = if part.len() == 1 { double(t, t.wordy() || part[0].2 == Shape::Thin) } else { Vec::new() };
        // У сплошного фона искать можно только угол коробки: остальное одинаково везде.
        let (solid, thin) = (matches!(part[0].2, Shape::Solid | Shape::Plate), part[0].2 == Shape::Thin);
        let area = if solid { cross(grow(t.v, 6.0), [t.v[0] - 6.0, t.v[1] - 6.0, 46.0, 46.0]) } else { whole };
        // У черты весь рисунок — её край: без него образец ровный.
        let area = if solid && chrome.count(area) < TRACE { grow(t.v, 6.0) } else if t.k == "rule" { grow(area, 2.0) } else { area };
        let root = t.raw["root"] == 1;
        // Часть картинки на своём месте: ищется только пропавшая часть.
        let lost_tiles: BTreeSet<(usize, usize)> = part[0].1.iter().map(|i| spot(*i)).collect();
        let partial = !solid && !t.wordy() && part[0].1.len() < tiles[part[0].0].len() / 2;
        let area = if partial { cross(grow(bounds(&lost_tiles).map(|v| v as f64), SLACK), grow(t.v, SLACK)) } else { area };
        // Untra сама называет место такого же размера, а там пусто: в стороне сходство нужно почти полное, иначе это чужой рисунок.
        let known = t.exact() && t.k != "marker" && j.ours.find(t).is_some_and(|o| o.hidden().is_empty() && (o.r[2] - t.r[2]).abs().max((o.r[3] - t.r[3]).abs()) <= 2.0);
        let floor = if known { SURE } else { 0.0 };
        let line = if thin && !root { j.thin_near(t, &twin) } else { None };
        let aside = || if thin { line == Some(true) } else { j.search(area, &hints(t.v[1]), &twin, floor) || solid && j.box_near(t.v, &twin) };
        let fate = |out: &mut Count, f: Fate| part.iter().for_each(|p| out.fate[p.0] = f);
        if !root && aside() {
            fate(&mut out, Fate::Moved);
            out.moved += part.len();
            continue;
        }
        let set: BTreeSet<(usize, usize)> = part.iter().flat_map(|p| &p.1).filter(|i| solid || t.kind() != Kind::Text || j.inked(**i, grow(whole, 2.0))).map(|i| spot(*i)).collect();
        if set.is_empty() {
            fate(&mut out, Fate::Doubt);
            let label = part.iter().map(|p| list[p.0].label).collect::<Vec<_>>().join(" ");
            out.other.push(Miss { kind: t.kind(), why: "на месте пусто, но рисунка в своих плитках мало и у Chrome".into(), label, node: t.s("n").into(), at: whole.map(|v| v.max(0.0) as usize), tiles: set });
            continue;
        }
        let blurred = part[0].2 == Shape::Plate && j.edged(t.v, |_| true) < EDGES;
        if part[0].3 || blurred || line.is_some() {
            let label = part.iter().map(|p| list[p.0].label).collect::<Vec<_>>().join(" ");
            let why = if line.is_some() { "такая же черта рядом — у другого предмета" } else if blurred { "края картинки почти не видно: сдвинута или нет, не решить" } else { "целиком накрыт другим предметом, у untra не найден" };
            fate(&mut out, Fate::Doubt);
            out.other.push(Miss { kind: t.kind(), why: why.into(), label, node: t.s("n").into(), at: bounds(&set), tiles: set });
            continue;
        }
        fate(&mut out, Fate::Missing);
        out.gone += part.len();
        // Стороны одной рамки — один предмет.
        let joins = t.k == "rule" && frame.is_some_and(|f| std::ptr::eq(f, t.raw));
        if let Some(m) = out.miss.last_mut().filter(|_| joins) {
            m.tiles.extend(set);
            m.at = bounds(&m.tiles);
            continue;
        }
        frame = Some(t.raw);
        let label = part.iter().map(|p| list[p.0].label).collect::<Vec<_>>().join(" ");
        out.miss.push(Miss { kind: t.kind(), why: j.reason(t), label, node: t.s("n").into(), at: bounds(&set), tiles: set });
    }
    let bare = |&(x, y): &(usize, usize)| {
        let r = [x as f64, y as f64, TILE as f64, TILE as f64];
        chrome.count(r) >= TRACE && untra.count(grow(r, SLACK)) == 0
    };
    for g in groups(&loose.into_iter().filter(bare).collect()) {
        let b = bounds(&g);
        let r = b.map(|v| v as f64);
        let host = own[b[1] / TILE * j.wide + b[0] / TILE].map(|o| &list[o]);
        if j.search(grow(r, 2.0), &hints(r[1]), &[], 0.0) || host.is_some_and(|t| matches!(t.k, "color" | "grad") && j.box_near(t.v, &[])) {
            out.moved += 1;
            continue;
        }
        let node = host.map_or("", |t| t.s("n"));
        out.miss.push(Miss { kind: Kind::Other, why: "рисунок без своего предмета (тень, скругление)".into(), label: String::new(), node: node.into(), at: b, tiles: g });
    }
    let passed = out.keys();
    for (n, t) in list.iter().enumerate().filter(|(n, t)| t.lined() && !judged.contains(n) && !passed.contains(&(*n, true))) {
        let why = match out.fate[n] {
            Fate::Missing => "черта слова, которого у untra нет: сверять не с чем",
            Fate::Moved => "черта слова, которое у untra не на месте",
            Fate::Doubt => "черта слова, на месте которого у untra другое",
            Fate::Unknown if passed.contains(&(n, false)) => "черта слова, которое само не судилось",
            // Слово на месте, а о черте ни слова: ошибка счётчика.
            Fate::Unknown | Fate::Drawn => continue,
        };
        out.pass((n, true), t, why);
    }
    out.seen += judged.len();
    let passed = out.keys();
    out.silent = list.iter().enumerate().filter(|(n, _)| out.fate[*n] == Fate::Unknown && !passed.contains(&(*n, false))).map(|(_, t)| t.label.to_string()).collect();
    out.silent.extend(list.iter().enumerate().filter(|(n, t)| t.lined() && !judged.contains(n) && !passed.contains(&(*n, true))).map(|(_, t)| format!("черта слова {}", t.label)));
    if out.all.iter().sum::<usize>() != out.seen + out.skip.len() {
        out.silent.push(format!("счёт не сходится: предметов {}, судилось {}, не судилось {}", out.all.iter().sum::<usize>(), out.seen, out.skip.len()));
    }
    out
}

// ---------- вся страница ----------

pub(crate) struct Full {
    pub(crate) total: usize,
    pub(crate) same: usize,
    pub(crate) alive: usize,
    /// Плитки там, где у другой стороны страница уже кончилась.
    pub(crate) beyond: usize,
    /// Chrome и untra: ширина и высота.
    pub(crate) size: [[u64; 2]; 2],
    /// Высота документа в раскладке снимка, если она не та, что до него: Chrome, untra.
    pub(crate) laid: [Option<u64>; 2],
    pub(crate) count: Count,
}

impl Picture {
    /// Левый верхний угол картинки.
    fn head(&self, w: usize, h: usize) -> Picture {
        Picture { w, h, rgb: self.rgb.chunks_exact(self.w).take(h).flat_map(|r| &r[..w]).copied().collect() }
    }
}

fn stitch(strips: Vec<Picture>) -> Picture {
    let w = strips.first().map_or(0, |p| p.w);
    let rgb: Vec<[u8; 3]> = strips.into_iter().flat_map(|p| p.rgb).collect();
    Picture { w, h: rgb.len().checked_div(w).unwrap_or(0), rgb }
}

fn decode(who: &str, strips: &[Vec<u8>], [w, h]: [u64; 2]) -> Result<Vec<Picture>, String> {
    let pics: Vec<Picture> = strips.iter().map(|b| Picture::decode(b)).collect::<Result<_, _>>().map_err(|e| format!("{who}: {e}"))?;
    let want: Vec<(usize, usize)> = show::strips(h).map(|(_, h)| (w as usize, h as usize)).collect();
    let got: Vec<(usize, usize)> = pics.iter().map(|p| (p.w, p.h)).collect();
    if want == got { Ok(pics) } else { Err(format!("{who}: полосы снимка {got:?}, ожидались {want:?}")) }
}

fn laid(v: &FullView, probe: &Value) -> Option<u64> {
    probe["page"][1].as_f64().map(|h| h.ceil() as u64).filter(|h| h.abs_diff(v.size[1]) >= TILE as u64)
}

/// Сравнение снимков всей страницы. `geometry` — проба untra в раскладке снимка.
pub(crate) fn compare(chrome: &FullView, untra: &FullView, geometry: &Value) -> Result<Full, String> {
    let (a, again, b) = (decode("Chrome", &chrome.strips, chrome.size)?, decode("Chrome", &chrome.again, chrome.size)?, decode("untra", &untra.strips, untra.size)?);
    let mut f = Full { total: 0, same: 0, alive: 0, beyond: 0, size: [chrome.size, untra.size], laid: [laid(chrome, &chrome.probe), laid(untra, geometry)], count: Count::default() };
    let mut alive = HashSet::new();
    // Плитки считаются по полосам: полоса кратна плитке, а суммы на всю страницу заняли бы гигабайты.
    for (k, (y, _)) in show::strips(chrome.size[1].max(untra.size[1])).enumerate() {
        if let (Some(p), Some(q)) = (a.get(k), again.get(k)) {
            let still = Pair::new(p, q)?;
            alive.extend(still.tiles().filter(|t| still.off(t.0, t.1)).map(|t| (t.0, t.1 + y as usize)));
        }
        let empty = Picture { w: 0, h: 0, rgb: Vec::new() };
        let (p, q) = (a.get(k).unwrap_or(&empty), b.get(k).unwrap_or(&empty));
        let (w, h) = (p.w.min(q.w), p.h.min(q.h));
        let (p2, q2) = (p.head(w, h), q.head(w, h));
        let pair = Pair::new(&p2, &q2)?;
        for j in (0..p.h.max(q.h)).step_by(TILE) {
            for i in (0..p.w.max(q.w)).step_by(TILE) {
                if alive.contains(&(i, j + y as usize)) {
                    f.alive += 1;
                    continue;
                }
                f.total += 1;
                if i >= w || j >= h {
                    f.beyond += 1;
                } else if !pair.off(i, j) {
                    f.same += 1;
                }
            }
        }
    }
    drop(again);
    let (a, b) = (Look::new(stitch(a), DRAWN), Look::new(stitch(b), SMOOTH));
    f.count = count(&a, &chrome.probe, &b, &merge(&untra.probe, geometry), &|x, y| alive.contains(&(x, y)));
    Ok(f)
}

/// Проба `state` (загрузка, стили, видимость до съёма) с местами из пробы `laid`, снятой в раскладке снимка: окно во всю
/// высоту само запускает подгрузку и показ по прокрутке, и её стилям верить нельзя.
fn merge(state: &Value, laid: &Value) -> Value {
    let id = |o: &Value| format!("{}|{}|{}|{}", o["k"], o["p"], o["i"], o["w"].as_str().unwrap_or(""));
    let places: HashMap<String, &Value> = laid["items"].as_array().into_iter().flatten().map(|o| (id(o), o)).collect();
    let boxes: HashMap<&str, &Value> = laid["boxes"].as_array().into_iter().flatten().filter_map(|b| Some((b[0].as_str()?, b))).collect();
    let mut out = state.clone();
    for o in out["items"].as_array_mut().into_iter().flatten() {
        let Some(l) = places.get(&id(o)) else { continue };
        let was = json!({"w": o["w"], "r": o["r"], "v": o["v"]});
        if o["k"] == "text" {
            let words = |v: &Value| -> Vec<Value> { v["w"].as_array().into_iter().flatten().map(|w| w[0].clone()).collect() };
            if words(o) != words(l) {
                continue;
            }
            o["w"] = l["w"].clone();
        } else {
            o["r"] = l["r"].clone();
        }
        o["v"] = l["v"].clone();
        if was["w"] != o["w"] || was["r"] != o["r"] || was["v"] != o["v"] {
            o["was"] = was;
        }
    }
    for b in out["boxes"].as_array_mut().into_iter().flatten() {
        if let Some(l) = b[0].as_str().and_then(|p| boxes.get(p)) {
            for i in 1..5 {
                b[i] = l[i].clone();
            }
        }
    }
    out
}

fn probe() -> String {
    format!("({FULL_JS})(true)")
}

fn key(dir: &Path) -> Result<String, String> {
    let mut all = std::fs::read(dir.join("archive.json")).map_err(|e| format!("{}: {e}", dir.display()))?;
    all.extend(std::fs::read(dir.join("b/0")).unwrap_or_default());
    all.extend(format!("вся страница, {}{}{}", super::SHOOTER, probe(), collect::gate_platform()).bytes());
    Ok(collect::sha_hex(&all))
}

fn read(f: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(f).map_err(|e| format!("{}: {e}", f.display()))
}

/// Снимок Chrome из хранилища рядом с прежними видами, под своим ключом: их ключ и снимки не меняются.
pub(super) fn chrome(p: &Page, fresh: bool, stored: bool) -> Result<(u64, FullView), String> {
    let files = super::keep(&super::chrome_dir(p)?, "full-key", &key(&p.dir)?, fresh, || {
        if stored {
            return Err(super::ABSENT.into());
        }
        let (settle, mut views) = show::chrome_full(&p.site, &p.dir, &[""], &probe())?;
        let v = views.pop().ok_or("снимка нет")?;
        let mut files = vec![("full.json".to_string(), json!({"size": v.size, "settle": settle, "probe": v.probe}).to_string().into_bytes())];
        files.extend(named(v.size[1], v.strips, ""));
        files.extend(named(v.size[1], v.again, "-2"));
        Ok(files)
    })?;
    let (about, mut strips) = opened(files)?;
    let again = strips.split_off(strips.len() / 2);
    Ok((about["settle"].as_u64().ok_or("full.json без паузы")?, FullView { size: size(&about)?, strips, again, probe: about["probe"].clone() }))
}

fn named(height: u64, strips: Vec<Vec<u8>>, tail: &str) -> Vec<(String, Vec<u8>)> {
    show::strips(height).zip(strips).map(|((y, _), b)| (format!("full-{y}{tail}.png"), b)).collect()
}

/// `full.json` и полосы.
fn opened(mut files: Vec<Vec<u8>>) -> Result<(Value, Vec<Vec<u8>>), String> {
    let strips = files.split_off(1);
    Ok((serde_json::from_slice(&files[0]).map_err(|e| format!("full.json: {e}"))?, strips))
}

fn size(about: &Value) -> Result<[u64; 2], String> {
    let num = |i: usize| about["size"][i].as_u64().ok_or("full.json без размера");
    Ok([num(0)?, num(1)?])
}

pub(super) fn page(p: &Page, settle: u64, shot: &FullView, fresh: bool) -> Result<Full, String> {
    let dir = Path::new(BASE).join("untra").join(&p.site.name);
    let key = super::ours_key(p, &format!("вся страница|{settle}|{}", probe()))?;
    let files = super::keep(&dir, "full-key", &key, fresh, || {
        let (v, laid) = show::untra_full(&p.site, &p.dir, settle, &probe())?;
        let mut files = vec![("full.json".to_string(), json!({"size": v.size, "probe": v.probe, "laid": laid}).to_string().into_bytes())];
        files.extend(named(v.size[1], v.strips, ""));
        Ok(files)
    })?;
    let (about, strips) = opened(files)?;
    let (ours, geometry) = (FullView { size: size(&about)?, strips, again: Vec::new(), probe: about["probe"].clone() }, &about["laid"]);
    if shot.probe["view"] != ours.probe["view"] {
        return Err(format!("окна разные: Chrome {}, untra {}", shot.probe["view"], ours.probe["view"]));
    }
    compare(shot, &ours, geometry)
}

// ---------- отчёт ----------

/// Строка общего списка причин для ненарисованного предмета.
pub(super) fn cause(m: &Miss) -> String {
    format!("не нарисовано: {} — {}", m.kind.name(), m.why)
}

/// Содержимое нарисовано, но тема страницы другая: в «не нарисовано» не входит.
pub(super) const THEME: &str = "тема не та: нарисовано в обратных цветах";

pub(super) const BEYOND: &str = "высота документа другая";

/// Ненарисованных предметов в отчёте на страницу; остальные — числом.
const LISTED: usize = 40;

pub(super) fn report(done: &[Done]) -> String {
    let mut t = String::from("\n## Вся страница\n\nПлитки снимка всей страницы; «не нарисовано» — плитки предметов, которые у Chrome есть, а у untra на их месте и рядом пусто.\n\n| страница | совпало | высота Chrome | высота untra | за концом страницы | движется в Chrome | текст | картинка | фон | прочее | записей | предметов | сдвинуто | спорно | тема не та | не судилось |\n|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|\n");
    let mut list: Vec<(&str, &Full)> = Vec::new();
    for d in done {
        match &d.full {
            None => {}
            Some(Err(e)) => t += &format!("| {} | не снята: {} ||||||||||||||| \n", d.name, e.replace('|', "/")),
            Some(Ok(f)) => list.push((&d.name, f)),
        }
    }
    let lost = |f: &Full| Kind::ALL.iter().map(|k| f.count.tiles(*k)).sum::<usize>();
    list.sort_by_key(|(_, f)| std::cmp::Reverse(lost(f)));
    let height = |f: &Full, i: usize| f.laid[i].map_or(f.size[i][1].to_string(), |h| format!("{} (на снимке {h})", f.size[i][1]));
    for (name, f) in &list {
        let kinds = Kind::ALL.map(|k| f.count.tiles(k).to_string()).join(" | ");
        t += &format!("| {name} | {:.1} % | {} | {} | {} | {} | {kinds} | {} | {} из {} | {} | {} | {} | {} |\n", pct(f.same, f.total), height(f, 0), height(f, 1), f.beyond, f.alive, f.count.miss.len(), f.count.gone, f.count.seen, f.count.moved, f.count.other.len(), f.count.theme.len(), unjudged(&[*f]));
    }
    t += "\n### Что не нарисовано\n\n| страница | вид | плиток | x,y ш×в | что | элемент | почему |\n|---|---|---|---|---|---|---|\n";
    for (name, f) in &list {
        let mut miss: Vec<&Miss> = f.count.miss.iter().collect();
        miss.sort_by_key(|m| std::cmp::Reverse(m.tiles.len()));
        for m in miss.iter().take(LISTED) {
            let [x, y, w, h] = m.at;
            t += &format!("| {name} | {} | {} | {x},{y} {w}×{h} | {} | `{}` | {} |\n", m.kind.name(), m.tiles.len(), geom::short(&m.label, 120).replace('|', "/"), m.node.replace('|', "/"), m.why);
        }
        if miss.len() > LISTED {
            t += &format!("| {name} | ещё {} | {} | | | | |\n", miss.len() - LISTED, miss[LISTED..].iter().map(|m| m.tiles.len()).sum::<usize>());
        }
    }
    t += "\n### Спорно\n\nВ «не нарисовано» не входит: решить по картинке нельзя.\n\n| страница | вид | x,y ш×в | что | элемент | почему |\n|---|---|---|---|---|---|\n";
    for (name, f) in &list {
        for m in &f.count.other {
            let [x, y, w, h] = m.at;
            t += &format!("| {name} | {} | {x},{y} {w}×{h} | {} | `{}` | {} |\n", m.kind.name(), geom::short(&m.label, 120).replace('|', "/"), m.node.replace('|', "/"), m.why);
        }
    }
    t += "\n### Не судилось\n\nПриговора нет: ни в «не нарисовано», ни в «спорно» не входит.\n\n| почему | текст | картинка | фон | прочее | всего |\n|---|---|---|---|---|---|\n";
    let mut whys: BTreeMap<&str, [usize; 4]> = BTreeMap::new();
    list.iter().flat_map(|(_, f)| &f.count.skip).for_each(|(_, m)| whys.entry(&m.why).or_default()[m.kind as usize] += 1);
    whys.iter().for_each(|(why, n)| t += &format!("| {why} | {} | {} |\n", n.map(|n| n.to_string()).join(" | "), n.iter().sum::<usize>()));
    t += "\n| страница | вид | x,y ш×в | что | элемент | почему |\n|---|---|---|---|---|---|\n";
    for (name, f) in &list {
        for (_, m) in &f.count.skip {
            let [x, y, w, h] = m.at;
            t += &format!("| {name} | {} | {x},{y} {w}×{h} | {} | `{}` | {} |\n", m.kind.name(), geom::short(&m.label, 120).replace('|', "/"), m.node.replace('|', "/"), m.why);
        }
        f.count.silent.iter().for_each(|s| t += &format!("| {name} | | | {} | | БЕЗ ЗАПИСИ: ошибка счётчика |\n", geom::short(s, 120).replace('|', "/")));
    }
    t
}

/// Есть предметы без приговора и без записи: счёту верить нельзя.
pub(super) fn silent(done: &[Done]) -> bool {
    done.iter().filter_map(|d| d.full.as_ref()?.as_ref().ok()).any(|f| !f.count.silent.is_empty())
}

/// Доля предметов без приговора: общая и по видам.
fn unjudged(of: &[&Full]) -> String {
    let part = |k: Option<Kind>| {
        let skip: usize = of.iter().map(|f| f.count.skip.iter().filter(|(_, m)| k.is_none_or(|k| m.kind == k)).count()).sum();
        let all: usize = of.iter().map(|f| k.map_or(f.count.all.iter().sum(), |k| f.count.all[k as usize])).sum();
        format!("{skip} из {all} ({:.1} %)", pct(skip, all))
    };
    let silent: usize = of.iter().map(|f| f.count.silent.len()).sum();
    let lost = if silent > 0 { format!("; БЕЗ ЗАПИСИ {silent}") } else { String::new() };
    format!("{}: {}{lost}", part(None), Kind::ALL.map(|k| format!("{} {}", k.name(), part(Some(k)))).join(", "))
}

pub(super) fn summary(done: &[Done]) -> Option<String> {
    let all: Vec<&Full> = done.iter().filter_map(|d| d.full.as_ref()?.as_ref().ok()).collect();
    let sum = |g: fn(&Full) -> usize| all.iter().map(|f| g(f)).sum::<usize>();
    let kinds = Kind::ALL.map(|k| format!("{} {}", k.name(), all.iter().map(|f| f.count.tiles(k)).sum::<usize>())).join(", ");
    let failed = done.iter().filter(|d| matches!(d.full, Some(Err(_)))).count();
    (!all.is_empty() || failed > 0).then(|| {
        format!(
            "вся страница: совпало {:.1} % площади; не нарисовано {} (предметов по отдельности {} из {}), плиток: {kinds}; спорно {}, сдвинуто {}; не судилось {}; тема не та: страниц {}, предметов {}; страниц не снято {failed} из {}",
            pct(sum(|f| f.same), sum(|f| f.total)),
            sum(|f| f.count.miss.len()),
            sum(|f| f.count.gone),
            sum(|f| f.count.seen),
            sum(|f| f.count.other.len()),
            sum(|f| f.count.moved),
            unjudged(&all),
            sum(|f| usize::from(!f.count.theme.is_empty())),
            sum(|f| f.count.theme.len()),
            all.len() + failed,
        )
    })
}

// ---------- поверка ----------

const CHECK: &str = "harness/pages/show-score-check/hidden.html";

/// Класс корня страницы поверки и надписи предметов, которые он прячет; у остальных сдвигов — пусто.
const STEPS: [(&str, &[(Kind, &str)]); 19] = [
    ("", &[]),
    ("no-picture", &[(Kind::Image, "#picture")]),
    ("no-text", &[(Kind::Text, "Спрятанный текст поверки")]),
    ("no-ground", &[(Kind::Ground, "div#ground")]),
    ("no-picture no-text no-ground", &[(Kind::Image, "#picture"), (Kind::Text, "Спрятанный текст поверки"), (Kind::Ground, "div#ground")]),
    ("no-canvas", &[(Kind::Ground, "body")]),
    ("no-line", &[(Kind::Other, "Подчёркнутая ссылка"), (Kind::Other, "Волнистая черта"), (Kind::Other, "Точечная черта"), (Kind::Other, "Черта с отступом"), (Kind::Other, "Зачёркнутые слова")]),
    ("no-rule", &[(Kind::Other, "div.card")]),
    ("no-hair", &[(Kind::Ground, "div#hair")]),
    ("no-plain", &[(Kind::Image, "#plain")]),
    ("no-inlay", &[(Kind::Image, "#inlay")]),
    ("no-tile", &[(Kind::Ground, "#tile")]),
    ("no-side", &[(Kind::Other, "div#frame")]),
    ("no-frame", &[(Kind::Other, "div#frame")]),
    ("no-twin", &[(Kind::Ground, "div#upper")]),
    ("low", &[]),
    ("aside", &[]),
    ("narrow", &[]),
    ("drawn-low", &[]),
];

/// Страница поверки в Chrome после каждого шага; снятое хранится, как у прочих страниц.
fn shown(stored: bool) -> Result<Vec<FullView>, String> {
    let html = read(&root().join(CHECK))?;
    let dir = Path::new(BASE).join("own").join("check");
    let site = show::own_site("check", &html, &dir)?;
    let set: Vec<String> = STEPS.iter().map(|s| format!("document.documentElement.className = '{}'", s.0)).collect();
    let mark = collect::sha_hex(format!("{}{set:?}{}", key(&dir)?, collect::cfg()?.version).as_bytes());
    let files = super::keep(&dir.join("shots"), "full-key", &mark, false, || {
        if stored {
            return Err(super::ABSENT.into());
        }
        let (_, views) = show::chrome_full(&site, &dir, &set.iter().map(String::as_str).collect::<Vec<_>>(), &probe())?;
        let about: Vec<Value> = views.iter().map(|v| json!({"size": v.size, "probe": v.probe})).collect();
        let mut files = vec![("full.json".to_string(), json!(about).to_string().into_bytes())];
        for (n, v) in views.into_iter().enumerate() {
            files.extend(named(v.size[1], v.strips, &format!("-{n}")));
            files.extend(named(v.size[1], v.again, &format!("-{n}-2")));
        }
        Ok(files)
    })?;
    let (about, shots) = opened(files)?;
    let mut shots = shots.into_iter();
    let mut views = Vec::new();
    for a in about.as_array().into_iter().flatten() {
        let size = size(a)?;
        let mut take = || shots.by_ref().take(show::strips(size[1]).count()).collect::<Vec<_>>();
        views.push(FullView { size, strips: take(), again: take(), probe: a["probe"].clone() });
    }
    if views.len() == STEPS.len() { Ok(views) } else { Err(format!("страница поверки: снимков {}, шагов {}", views.len(), STEPS.len())) }
}

fn matches(got: &[Miss], want: &[(Kind, &str)]) -> bool {
    got.len() == want.len() && want.iter().all(|(k, l)| got.iter().any(|m| m.kind == *k && (m.label == *l || m.label.ends_with(l) || m.node == *l)))
}

/// Вид порчи: черта и одноцветная картинка судятся не так, как рисунок и фон.
#[derive(Clone, Copy)]
enum Harm {
    Of(Kind),
    Thin,
    Plate,
}

/// Черта на ровном месте: на 4 px в обе стороны от неё ничего нет.
fn lonely(p: &Look, r: Rect) -> bool {
    let tall = r[3] > r[2];
    let (from, thick, long, start) = if tall { (r[0], r[2], r[3], r[1]) } else { (r[1], r[3], r[2], r[0]) };
    let side = |d: f64, at: f64| if tall { p.color(d, at) } else { p.color(at, d) };
    let (from, to) = (from.round(), from.round() + thick.round().max(1.0));
    let even = |at: f64, d: [f64; 4]| d.map(|d| side(d, at)).windows(2).all(|w| w[0].zip(w[1]).is_some_and(|(a, b)| near(a, b)));
    (0..40).map(|i| start + long * (f64::from(i) + 0.5) / 40.0).all(|at| even(at, [1.0, 2.0, 3.0, 4.0].map(|d| from - d)) && even(at, [0.0, 1.0, 2.0, 3.0].map(|d| to + d)))
}

/// Порча снятой картинки: несколько предметов каждого вида закрашены цветом вокруг них. Находки обязаны назвать каждый и не
/// выйти за закрашенное; та же картинка, сдвинутая вниз целиком, не обязана дать ничего.
fn harm(name: &str, shot: &FullView) -> Result<(String, bool, Vec<String>, usize), String> {
    let pic = stitch(decode("Chrome", &shot.strips, shot.size)?);
    let list: Vec<Item> = items(&shot.probe).into_iter().filter(|t| t.hidden().is_empty()).collect();
    let mut bad = Picture { w: pic.w, h: pic.h, rgb: pic.rgb.clone() };
    let whole = Look::new(pic, DRAWN);
    let still = |_: usize, _: usize| false;
    let judge = Judge::new(&whole, &whole, &shot.probe, &list, &still);
    let hosts: BTreeSet<usize> = judge.owners(&list).into_iter().flatten().collect();
    let mut hit: Vec<(&Item, bool)> = Vec::new();
    for what in [Harm::Of(Kind::Text), Harm::Of(Kind::Image), Harm::Of(Kind::Ground), Harm::Thin, Harm::Plate] {
        let fit = |(n, t): &(usize, &Item)| {
            let v = t.v;
            let shape = |s: Shape| hosts.contains(n) && judge.shape(t, &list) == Some(s);
            let kind = match what {
                Harm::Of(k) => k,
                Harm::Thin => return t.raw["op"].is_null() && v[2].max(v[3]) >= 24.0 && shape(Shape::Thin) && whole.streaks(v, DRAWN).len() >= 36.min(v[2].max(v[3]) as usize) && lonely(&whole, v),
                Harm::Plate => return t.raw["op"].is_null() && shape(Shape::Plate) && whole.around(v).is_some(),
            };
            let big = match kind {
                Kind::Text => t.wordy() && v[2] >= 30.0,
                Kind::Image => v[2].min(v[3]) >= 24.0,
                _ => (t.k == "grad" || t.k == "color" && opaque(t.s("s")).is_some()) && t.raw["root"] != 1 && v[2].min(v[3]) >= 24.0 && v[3] <= 400.0,
            };
            // Фон цвета окружения не виден: закрасить его нечем.
            let shown = kind != Kind::Ground || t.k == "grad" || whole.around(v).zip(opaque(t.s("s"))).is_some_and(|(a, b)| !near(a, b));
            shown && t.kind() == kind && big && t.exact() && t.raw["op"].is_null() && whole.around(v).is_some_and(|c| whole.unlike(v, c) >= 0.05)
        };
        let all: Vec<&Item> = list.iter().enumerate().filter(fit).map(|x| x.1).collect();
        for t in all.iter().step_by((all.len() / 3).max(1)).take(3) {
            if !hit.iter().any(|h| area(cross(grow(h.0.v, 16.0), t.v)) > 0.0) {
                hit.push((t, matches!(what, Harm::Thin)));
            }
        }
    }
    for (item, thin) in &hit {
        let v = item.v;
        let Some((l, t, r, b)) = whole.cells(grow(v, 1.0)) else { continue };
        if *thin {
            // Черта закрашена тем, что с одного её бока: по другому может быть другой фон.
            let tall = v[3] > v[2];
            for (x, y) in (t..b).flat_map(|y| (l..r).map(move |x| (x, y))) {
                let from = if tall { y * bad.w + l - 1 } else { (t - 1) * bad.w + x };
                bad.rgb[y * bad.w + x] = whole.pic.rgb[from];
            }
        } else if let Some(c) = whole.around(v) {
            (t..b).for_each(|y| bad.rgb[y * bad.w + l..y * bad.w + r].fill(c));
        }
    }
    const DOWN: usize = 37;
    let low = Picture { w: bad.w, h: bad.h + DOWN, rgb: vec![[255; 3]; bad.w * DOWN].into_iter().chain(whole.pic.rgb.iter().copied()).collect() };
    let count = |p: Picture| count(&whole, &shot.probe, &Look::new(p, SMOOTH), &shot.probe, &|_, _| false);
    let before = count(Picture { w: whole.pic.w, h: whole.pic.h, rgb: whole.pic.rgb.clone() });
    let (got, moved) = (count(bad), count(low));
    let at = |m: &Miss| m.at.map(|v| v as f64);
    // Накрытому целиком место в спорных: большего о нём счётчик не обещает.
    let covered = |t: &Item| !hosts.iter().any(|n| std::ptr::eq(&list[*n], t));
    // О предмете, который и на целой картинке не судился (а накрытый — был спорным), порча ничего не говорит: он назван отдельно.
    let index = |t: &Item| list.iter().position(|x| std::ptr::eq(x, t)).unwrap_or(usize::MAX);
    let vain = |t: &Item| before.skipped(index(t)) || covered(t) && before.fate.get(index(t)) != Some(&Fate::Drawn);
    let outside: Vec<String> = hit.iter().filter(|h| vain(h.0)).map(|h| h.0.label.to_string()).collect();
    let proven = |t: &Item| match got.fate.get(index(t)) {
        Some(Fate::Missing) => true,
        Some(Fate::Doubt) => covered(t),
        _ => false,
    };
    let blind: Vec<&str> = hit.iter().filter(|h| !vain(h.0) && !proven(h.0)).map(|h| h.0.label).collect();
    let known = before.keys();
    let fled: Vec<String> = got.fled(&known);
    let silent: Vec<String> = [&before, &got, &moved].into_iter().flat_map(|c| c.silent.clone()).collect();
    let more: Vec<&Miss> = got.miss.iter().filter(|m| !hit.iter().any(|h| area(cross(at(m), grow(h.0.v, 1.0))) > 0.0)).collect();
    // Спорное, которого порча не объясняет.
    let vague: Vec<&Miss> = got.other.iter().filter(|m| !hit.iter().any(|h| area(cross(at(m), grow(h.0.v, 1.0))) > 0.0)).collect();
    let (thin, plate) = (hit.iter().filter(|h| h.1).count(), hit.iter().filter(|h| judge.shape(h.0, &list) == Some(Shape::Plate)).count());
    let under = hit.iter().filter(|h| !vain(h.0) && proven(h.0) && got.fate[index(h.0)] == Fate::Doubt).count();
    // Там, куда сдвинулось, у самого Chrome такой же рисунок (скобка сноски двумя строками ниже): от пропажи неотличимо.
    let same = |m: &&Miss| whole.cells(at(m)).is_some_and(|c| whole.alike(c, &whole, 0, DOWN as i32, 1) >= 0.8);
    let (twice, stray): (Vec<&Miss>, Vec<&Miss>) = moved.miss.iter().partition(same);
    let show = |v: Vec<String>| v.iter().take(6).map(|s| geom::short(s, 60)).collect::<Vec<_>>().join("; ");
    let list = |v: &[&Miss]| show(v.iter().map(|m| format!("{} «{}» {:?}", m.kind.name(), geom::short(&m.label, 24), m.at)).collect());
    let good = blind.is_empty() && fled.is_empty() && silent.is_empty() && more.is_empty() && stray.is_empty() && got.theme.is_empty() && moved.theme.is_empty();
    let line = format!(
        "{} {name}: закрашено {} (черт {thin}, одноцветных картинок {plate}), пойманы как спорные {under}, вне суда {} [{}], пропущено [{}], перестало судиться [{}], без записи [{}], лишнее [{}], лишнее спорное {} [{}]; сдвинуто всё: найдено {} [{}], неотличимо {}, тема не та {} [{}], спорно {}",
        if good { "верно" } else { "НЕВЕРНО" },
        hit.len(),
        outside.len(),
        show(outside.clone()),
        show(blind.iter().map(|s| (*s).to_string()).collect()),
        show(fled),
        show(silent),
        list(&more),
        vague.len(),
        list(&vague),
        stray.len(),
        list(&stray),
        twice.len(),
        got.theme.len() + moved.theme.len(),
        list(&got.theme.iter().chain(&moved.theme).collect::<Vec<_>>()),
        moved.other.len(),
    );
    Ok((line, good, outside, under))
}

/// Поверка счётчика без untra: Chrome против себя — та же страница со спрятанными и со сдвинутыми предметами, затем
/// названные страницы в двух отдельных загрузках. Возвращает строки и общий итог.
/// `stored` — порчи на уже снятых картинках, без Chrome.
pub(super) fn check(list: &[Page], stored: bool) -> Result<(Vec<String>, bool), String> {
    let (mut lines, mut ok) = (Vec::new(), true);
    let mut say = |name: &str, f: &Full, want: &[(Kind, &str)], fled: &[String]| {
        let good = matches(&f.count.miss, want) && f.count.theme.is_empty() && fled.is_empty() && f.count.silent.is_empty();
        ok &= good;
        let got = f.count.miss.iter().map(|m| format!("{} «{}» {} пл. {:?}", m.kind.name(), geom::short(&m.label, 40), m.tiles.len(), m.at)).collect::<Vec<_>>().join(", ");
        lines.push(format!("{} {name}: спрятано {}, найдено {} [{got}], сдвинуто {}, спорно {}, не судилось {}, перестало судиться {fled:?}, без записи {:?}", if good { "верно" } else { "НЕВЕРНО" }, want.len(), f.count.miss.len(), f.count.moved, f.count.other.len(), f.count.skip.len(), f.count.silent));
    };
    let mut absent = false;
    match shown(stored) {
        // Поверка без своей страницы ничего не доказала: это ошибка, а не пропуск.
        Err(e) if e == super::ABSENT => absent = true,
        views => {
            let views = views?;
            let known = compare(&views[0], &views[0], &views[0].probe)?.count.keys();
            for ((name, want), v) in STEPS.iter().zip(&views) {
                let f = compare(&views[0], v, &v.probe)?;
                say(if name.is_empty() { "без изменений" } else { name }, &f, want, &f.count.fled(&known));
            }
        }
    }
    if !stored {
        for p in list {
            let (_, first) = chrome(p, false, false)?;
            let (_, second) = show::chrome_full(&p.site, &p.dir, &[""], &probe())?;
            say(&p.site.name, &compare(&first, &second[0], &second[0].probe)?, &[], &[]);
        }
        return Ok((lines, ok));
    }
    if absent {
        ok = false;
        lines.push(format!("НЕВЕРНО страница поверки: не снята, шагов не проверено {} (снять — --check без --stored)", STEPS.len()));
    }
    let (mut outside, mut doubtful): (Vec<(String, Vec<String>)>, usize) = (Vec::new(), 0);
    for p in list {
        let (line, good, out, under) = match chrome(p, false, true) {
            Err(e) if e == super::ABSENT => {
                lines.push(format!("не снята {}: порчи не проверены", p.site.name));
                continue;
            }
            got => harm(&p.site.name, &got?.1)?,
        };
        ok &= good;
        doubtful += under;
        lines.push(line);
        if !out.is_empty() {
            outside.push((p.site.name.clone(), out));
        }
    }
    let names = outside.iter().map(|(name, v)| format!("{name} {} [{}]", v.len(), v.iter().map(|s| geom::short(s, 40)).collect::<Vec<_>>().join("; "))).collect::<Vec<_>>().join(", ");
    lines.push(format!("пойманы как спорные (накрыты целиком): {doubtful}; вне суда (и на целой картинке без приговора «нарисован»): {} — {names}", outside.iter().map(|o| o.1.len()).sum::<usize>()));
    ok &= lines.iter().any(|l| l.starts_with("верно"));
    Ok((lines, ok))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::show_score::tests::encode;

    const W: usize = 320;
    const H: usize = 240;
    type Paint<'a> = &'a dyn Fn(usize, usize) -> Option<[u8; 3]>;

    fn picture(layers: &[Paint]) -> Picture {
        let at = |x, y| layers.iter().rev().find_map(|l| l(x, y)).unwrap_or([255; 3]);
        Picture { w: W, h: H, rgb: (0..W * H).map(|i| at(i % W, i / W)).collect() }
    }

    /// Узор в прямоугольнике; у разных `seed` — разный: буквы и картинки.
    fn ink([x, y, w, h]: [usize; 4], seed: usize) -> impl Fn(usize, usize) -> Option<[u8; 3]> {
        move |i, j| {
            let inside = i >= x && i < x + w && j >= y && j < y + h;
            let (a, b) = (i.wrapping_sub(x) / 3, j.wrapping_sub(y) / 3);
            (inside && (a * a * (seed + 3) + b * (seed * 5 + 7) + a * b * seed) % 7 < 3).then_some([20, 40, 60])
        }
    }

    fn flat([x, y, w, h]: [usize; 4], c: [u8; 3]) -> impl Fn(usize, usize) -> Option<[u8; 3]> {
        move |i, j| (i >= x && i < x + w && j >= y && j < y + h).then_some(c)
    }

    fn word(path: &str, text: &str, r: [usize; 4]) -> Value {
        json!({"k": "text", "p": path, "i": 0, "n": "p", "w": [[text, r[0], r[1], r[2], r[3]]], "v": null, "c": "rgb(0, 0, 0)", "f": "Arial"})
    }

    fn img(path: &str, url: &str, r: [usize; 4]) -> Value {
        json!({"k": "img", "p": path, "n": "img", "l": url, "r": r, "v": null, "t": "img", "res": [true, 80, false]})
    }

    fn ground(path: &str, r: [usize; 4], c: &str) -> Value {
        json!({"k": "color", "p": path, "n": "div#g", "l": "div#g", "r": r, "v": null, "s": c})
    }

    fn page(items: &[Value]) -> Value {
        json!({"page": [W, H], "view": [W, H], "items": items, "boxes": [], "none": [], "fonts": []})
    }

    fn run(a: &[Paint], want: &Value, b: &[Paint], got: &Value) -> Count {
        count(&Look::new(picture(a), DRAWN), want, &Look::new(picture(b), SMOOTH), got, &|_, _| false)
    }

    fn found(c: &Count) -> Vec<(Kind, &str)> {
        c.miss.iter().map(|m| (m.kind, m.label.as_str())).collect()
    }

    const T: [usize; 4] = [16, 16, 72, 15];
    const P: [usize; 4] = [16, 64, 80, 60];
    const G: [usize; 4] = [160, 64, 96, 64];
    const PINK: [u8; 3] = [250, 210, 220];

    fn all() -> Value {
        page(&[word("0/0", "слово", T), img("0/1", "a.png", P), ground("0/2", G, "rgb(250, 210, 220)")])
    }

    #[test]
    fn what_is_missing_is_named_and_nothing_else() {
        let (t, p, g) = (ink(T, 1), ink(P, 4), flat(G, PINK));
        let full: [Paint; 3] = [&t, &p, &g];
        assert_eq!(found(&run(&full, &all(), &full, &all())), []);
        assert_eq!(found(&run(&full, &all(), &[&p, &g], &all())), [(Kind::Text, "слово")]);
        assert_eq!(found(&run(&full, &all(), &[&t, &g], &all())), [(Kind::Image, "a.png")]);
        assert_eq!(found(&run(&full, &all(), &[&t, &p], &all())), [(Kind::Ground, "div#g")]);
        assert_eq!(run(&full, &all(), &[], &all()).miss.len(), 3);
        // Чего нет у Chrome, не пропущено: лишнее у untra — не этот счёт.
        assert_eq!(found(&run(&[&t], &all(), &full, &all())), []);
    }

    #[test]
    fn moved_but_drawn_is_not_missing() {
        let (t, p, g) = (ink(T, 1), ink(P, 4), flat(G, PINK));
        let full: [Paint; 3] = [&t, &p, &g];
        let low = |r: [usize; 4]| [r[0] + 5, r[1] + 90, r[2], r[3]];
        let (t2, p2, g2) = (ink(low(T), 1), ink(low(P), 4), flat(low(G), PINK));
        let there = page(&[word("0/0", "слово", low(T)), img("0/1", "a.png", low(P)), ground("0/2", low(G), "rgb(250, 210, 220)")]);
        assert_eq!(found(&run(&full, &all(), &[&t2, &p2, &g2], &there)), [], "раскладка другая");
        // Раскладка у untra та же, а рисунок не на месте.
        let t3 = ink([T[0] + 5, T[1] + 28, T[2], T[3]], 1);
        for shifted in [[&t3 as Paint, &p, &g], [&t, &p2, &g]] {
            let c = run(&full, &all(), &shifted, &all());
            assert_eq!((found(&c), c.moved), (vec![], 1), "сдвинут рисунок");
        }
    }

    #[test]
    fn a_moved_row_of_lookalikes_and_a_faint_edge_are_not_missing() {
        // Два ряда похожих кружков через 40 px, всё ниже на 37: ряд стоит почти там, где у Chrome следующий.
        let disc = |x: usize, y: usize, seed: usize| {
            move |i: usize, j: usize| {
                let (dx, dy) = (i as f64 - x as f64 - 15.0, j as f64 - y as f64 - 15.0);
                (dx * dx + dy * dy <= 225.0).then(|| if (i - x) / 6 * 7 % 5 == (j - y) / 6 * seed % 5 { [40; 3] } else { [110; 3] })
            }
        };
        let (a, b) = (disc(40, 40, 1), disc(40, 80, 3));
        let (c, d) = (disc(40, 77, 1), disc(40, 117, 3));
        let v = page(&[img("0/1", "a.png", [40, 40, 30, 30]), img("0/2", "b.png", [40, 80, 30, 30])]);
        assert_eq!(found(&run(&[&a, &b], &v, &[&c, &d], &v)), vec![]);
        // Второго ряда нет вовсе — он и назван.
        assert_eq!(found(&run(&[&a, &b], &v, &[&a], &v)), vec![(Kind::Image, "b.png")]);
        // Граница двух почти одинаковых тёмных фонов ниже обычного порога, но видна.
        let night = |edge: usize| move |_: usize, j: usize| Some(if j < edge { [22, 24, 29] } else if j == edge { [58, 61, 68] } else { [29, 32, 39] });
        let v = page(&[ground("0/1", [0, 80, 200, 80], "rgb(29, 32, 39)")]);
        assert_eq!(found(&run(&[&night(80)], &v, &[&night(117)], &v)), vec![]);
    }

    #[test]
    fn a_field_with_only_its_frame_has_lost_its_text() {
        let f = [40, 40, 96, 22];
        let field = |path: &str, r: [usize; 4]| json!({"k": "form", "p": path, "n": "input", "l": "2026", "r": r, "v": null});
        let frame = |w: usize| move |i: usize, j: usize| flat(f, [90; 3])(i, j).filter(|_| i < f[0] + w || j < f[1] + w || i >= f[0] + f[2] - w || j >= f[1] + f[3] - w);
        let (thin, thick, text) = (frame(1), frame(2), ink([46, 45, 60, 12], 1));
        let v = page(&[field("0/1", f)]);
        assert_eq!(found(&run(&[&thin, &text], &v, &[&thick], &v)), [(Kind::Text, "2026")], "рамка другая, текста нет");
        assert_eq!(found(&run(&[&thin, &text], &v, &[&thick, &text], &v)), [], "рамка другая, текст есть");
        // Ползунок не нарисован, а рядом у untra лишняя черта: это не он.
        let s = [40, 120, 128, 16];
        let (rail, knob, other) = (flat([40, 126, 128, 4], [0, 117, 255]), flat([80, 120, 16, 16], [0, 117, 255]), flat([60, 150, 180, 2], [60; 3]));
        let v = page(&[field("0/2", s)]);
        assert_eq!(found(&run(&[&rail, &knob], &v, &[&other], &v)), [(Kind::Text, "2026")]);
    }

    #[test]
    fn the_place_is_the_one_the_picture_confirms() {
        let words = [("a", "слово", [16, 16, 72, 15]), ("b", "другое", [16, 60, 72, 15]), ("c", "третье", [16, 120, 72, 15])];
        let at = |dy: usize, dx: usize| page(&words.map(|(p, t, [x, y, w, h])| word(p, t, [x + dx, y + dy, w, h])));
        let (a, b, c) = (ink(words[0].2, 1), ink(words[1].2, 2), ink(words[2].2, 3));
        let want = at(0, 0);
        // До съёма место верное, в раскладке снимка — нет; и обе мимо на полполосы прокрутки.
        for got in [merge(&at(0, 0), &at(44, 0)), merge(&at(44, 0), &at(0, 0)), merge(&at(0, 7), &at(44, 7))] {
            assert_eq!(found(&run(&[&a, &b, &c], &want, &[&a, &b, &c], &got)), []);
            // Непоказанное слово не прячется за рисунком соседа, на который указывает неверное место.
            assert_eq!(found(&run(&[&a, &b, &c], &want, &[&b, &c], &got)), [(Kind::Text, "слово")]);
        }
    }

    #[test]
    fn a_smooth_gradient_is_drawn_and_a_flat_one_is_not() {
        // Плавный: перепад внутри плитки не виден, у крайних плиток цвет один.
        let bow = |by: usize| move |x: usize, y: usize| ((160..288).contains(&x) && (64..128).contains(&y)).then(|| [40 + (((x - 160).min(287 - x) + by) / 3) as u8; 3]);
        let night = flat([0, 0, W, H], [20, 20, 20]);
        let mut grad = ground("g", [160, 64, 128, 64], "linear-gradient(a, b)");
        grad["k"] = json!("grad");
        let want = page(&[grad]);
        assert_eq!(found(&run(&[&night, &bow(0)], &want, &[&night, &bow(24)], &want)), []);
        let plain = flat([160, 64, 128, 64], [40, 40, 40]);
        assert_eq!(found(&run(&[&night, &bow(0)], &want, &[&night, &plain], &want)), [(Kind::Ground, "div#g")]);
    }

    #[test]
    fn a_frame_beside_does_not_stand_for_what_is_lost_inside() {
        let night = flat([0, 0, W, H], [250, 250, 250]);
        let (frame, inner) = (flat([158, 62, 84, 64], [120, 120, 120]), flat([160, 64, 80, 60], [250, 250, 250]));
        let (body, bar) = (ink([160, 64, 60, 60], 5), flat([229, 66, 9, 56], [120, 120, 120]));
        let want = page(&[img("i", "рамка", [160, 64, 80, 60])]);
        assert_eq!(found(&run(&[&night, &frame, &inner, &body, &bar], &want, &[&night, &frame, &inner, &body], &want)), [(Kind::Image, "рамка")]);
        // Рамка, сдвинутая на пиксель, — не пропажа.
        let (frame, inner) = (flat([157, 61, 84, 64], [120, 120, 120]), flat([159, 63, 80, 60], [250, 250, 250]));
        let near = (flat([160, 64, 80, 60], [120, 120, 120]), flat([162, 66, 76, 56], [250, 250, 250]));
        let body = ink([170, 74, 50, 40], 5);
        assert_eq!(found(&run(&[&night, &near.0, &near.1, &body], &want, &[&night, &frame, &inner, &body], &want)), []);
    }

    /// Черты рамки `r` толщиной `w`.
    fn border([x, y, w, h]: [usize; 4], by: usize, c: [u8; 3]) -> impl Fn(usize, usize) -> Option<[u8; 3]> {
        move |i, j| flat([x, y, w, h], c)(i, j).filter(|_| i < x + by || j < y + by || i >= x + w - by || j >= y + h - by)
    }

    fn rule(path: &str, r: [usize; 4], bw: [usize; 4]) -> Value {
        json!({"k": "rule", "p": path, "n": "div.card", "l": "div.card", "r": r, "v": null, "bw": bw})
    }

    #[test]
    fn a_plain_frame_is_judged_against_what_is_around_it() {
        const F: [usize; 4] = [40, 40, 120, 64];
        const LINE: [u8; 3] = [136, 136, 170];
        let card = flat(F, [238, 243, 255]);
        for by in [1, 2, 4] {
            let (edge, thick, v) = (border(F, by, LINE), border(F, by + 1, LINE), page(&[rule("0/1", F, [by; 4])]));
            let one = [(Kind::Other, "div.card")];
            assert_eq!(found(&run(&[&edge], &v, &[&edge], &v)), [], "{by}: нарисована");
            assert_eq!(found(&run(&[&edge], &v, &[], &v)), one, "{by}: нет ни одной стороны");
            assert_eq!(found(&run(&[&card, &edge], &v, &[&card, &edge], &v)), [], "{by}: нарисована на карточке");
            assert_eq!(found(&run(&[&card, &edge], &v, &[&card], &v)), one, "{by}: карточка есть, рамки нет");
            assert_eq!(found(&run(&[&card, &edge], &v, &[&card], &page(&[]))), one, "{by}: рамки нет и в стилях");
            assert_eq!(found(&run(&[&card, &edge], &v, &[&card, &thick], &v)), [], "{by}: рамка толще — нарисована");
            let red = border(F, by, [200, 30, 30]);
            assert_eq!(found(&run(&[&card, &edge], &v, &[&card, &red], &v)), [], "{by}: цвет другой — нарисована");
            assert_eq!(run(&[&card], &v, &[], &v).seen, 0, "{by}: рамка цвета карточки не видна и у Chrome");
        }
        // Вторая черта через 2 px того же цвета: ни одна не пропала; пропала одна — названа она.
        let (a, b) = ([24, 100, 200, 1], [24, 103, 200, 1]);
        let (one, two, v) = (flat(a, LINE), flat(b, LINE), page(&[ground("0/1", a, "rgb(136, 136, 170)"), ground("0/2", b, "rgb(136, 136, 170)")]));
        assert_eq!(found(&run(&[&one, &two], &v, &[&one, &two], &v)), []);
        let c = run(&[&one, &two], &v, &[&two], &v);
        assert_eq!((found(&c), c.miss[0].at[1]), (vec![(Kind::Ground, "div#g")], 96));
        // Нет одной стороны.
        let (edge, v) = (border(F, 1, LINE), page(&[rule("0/1", F, [1; 4])]));
        let c = run(&[&card, &edge], &v, &[&card, &edge, &flat([40, 40, 120, 1], [255; 3])], &v);
        assert_eq!((found(&c), c.miss[0].at), (vec![(Kind::Other, "div.card")], [48, 40, 104, 8]), "угловые плитки — у боковых сторон");
        // Проба untra из другой раскладки, а на снимке рамка там же, где у Chrome.
        let off = page(&[rule("0/1", [40, 300, 105, 64], [1; 4])]);
        assert_eq!(found(&run(&[&card, &edge], &v, &[&card, &edge], &off)), []);
        assert_eq!(found(&run(&[&card, &edge], &v, &[&card], &off)), [(Kind::Other, "div.card")]);
        // Слитая рамка двух ячеек на дробном месте: черта на пиксель правее края левой, у untra вдвое шире.
        let (mut left, mut right) = (rule("0/1", F, [0, 1, 0, 0]), rule("0/2", F, [0, 0, 0, 1]));
        left["r"] = json!([40, 40, 120.3, 64]);
        right["r"] = json!([160.3, 40, 100, 64]);
        let cells = page(&[left, right]);
        let (thin, wide) = (flat([160, 40, 1, 64], LINE), flat([159, 40, 2, 64], LINE));
        assert_eq!(found(&run(&[&thin], &cells, &[&wide], &off)), []);
        assert_eq!(found(&run(&[&thin], &cells, &[], &off)), [(Kind::Other, "div.card"); 2]);
        // Вся рамка ниже — сдвинута.
        let low = border([40, 100, 120, 64], 1, LINE);
        let c = run(&[&edge], &v, &[&low], &v);
        assert_eq!((found(&c), c.moved > 0), (vec![], true));
    }

    #[test]
    fn a_hairline_is_judged_against_what_is_around_it() {
        for r in [[24, 100, 200, 1], [24, 100, 200, 2], [100, 24, 1, 200], [100, 24, 6, 200]] {
            let (line, v) = (flat(r, [120, 130, 150]), page(&[ground("0/1", r, "rgb(120, 130, 150)")]));
            assert_eq!(found(&run(&[&line], &v, &[&line], &v)), [], "{r:?}");
            assert_eq!(found(&run(&[&line], &v, &[], &v)), [(Kind::Ground, "div#g")], "{r:?}");
            // Край двух фонов на месте черты — не черта, даже размытый.
            let below = |i: usize, j: usize| (if r[2] > r[3] { j } else { i } >= 100).then_some([200; 3]);
            let blur = |i: usize, j: usize| (if r[2] > r[3] { j } else { i } == 100).then_some([228; 3]);
            assert_eq!(found(&run(&[&below, &line], &v, &[&below, &blur], &v)), [(Kind::Ground, "div#g")], "{r:?}: край фонов");
            assert_eq!(found(&run(&[&below, &line], &v, &[&below, &line], &v)), [], "{r:?}: на краю фонов");
        }
    }

    #[test]
    fn a_picture_of_one_color_is_judged_against_what_is_around_it() {
        let (fill, blue, v) = (flat(P, [40, 90, 200]), flat(P, [90; 3]), page(&[img("0/1", "a.png", P)]));
        assert_eq!(found(&run(&[&fill], &v, &[&fill], &v)), []);
        assert_eq!(found(&run(&[&fill], &v, &[], &v)), [(Kind::Image, "a.png")]);
        let c = run(&[&fill], &v, &[&blue], &v);
        assert_eq!((found(&c), doubted(&c)), (vec![], vec!["a.png"]), "цвет другой — спорно");
        assert_eq!(run(&[], &v, &[], &v).seen, 0, "прозрачная не видна и у Chrome");
        let low = flat([P[0], P[1] + 90, P[2], P[3]], [40, 90, 200]);
        let c = run(&[&fill], &v, &[&low], &v);
        assert_eq!((found(&c), c.moved), (vec![], 1), "сдвинута");
        // Прозрачная картинка вровень с цветной коробкой: пропала коробка, а не она.
        let v = page(&[ground("0", P, "rgb(40, 90, 200)"), img("0/1", "a.png", [P[0], P[1], P[2], P[3]])]);
        assert_eq!(run(&[&fill], &v, &[&fill], &v).other.len(), 0);
        assert!(!found(&run(&[&fill], &v, &[], &v)).contains(&(Kind::Image, "a.png")));
    }

    fn doubted(c: &Count) -> Vec<&str> {
        c.other.iter().map(|m| m.label.as_str()).collect()
    }

    #[test]
    fn a_picture_gone_from_its_own_underlay_is_missing() {
        const EEE: [u8; 3] = [238; 3];
        let (under, fill) = (flat(P, EEE), flat(P, [40, 90, 200]));
        for (kind, named) in [("img", Kind::Image), ("bgimg", Kind::Ground)] {
            let mut top = img("0/1/0", "a.png", P);
            top["k"] = json!(kind);
            let v = page(&[ground("0/1", P, "rgb(238, 238, 238)"), top]);
            let ok = run(&[&under, &fill], &v, &[&under, &fill], &v);
            assert_eq!((found(&ok), doubted(&ok)), (vec![], vec![]), "{kind}: нарисована");
            assert_eq!(found(&run(&[&under, &fill], &v, &[&under], &v)), [(named, "a.png")], "{kind}: видна подложка");
            let red = run(&[&under, &fill], &v, &[&under, &flat(P, [200, 40, 40])], &v);
            assert_eq!((found(&red), doubted(&red)), (vec![], vec!["a.png"]), "{kind}: цвет ничей");
        }
    }

    #[test]
    fn a_ground_gone_from_another_ground_is_missing() {
        let (under, pink) = (flat(G, [90, 120, 200]), flat(G, PINK));
        let mut v = page(&[ground("0/1", G, "rgb(90, 120, 200)"), ground("0/1/0", G, "rgb(250, 210, 220)")]);
        v["items"][1]["l"] = json!("div#top");
        // Нижнего у Chrome не видно вовсе, верхний нарисован.
        let ok = run(&[&under, &pink], &v, &[&under, &pink], &v);
        assert_eq!((found(&ok), doubted(&ok)), (vec![], vec![]));
        assert_eq!(found(&run(&[&under, &pink], &v, &[&under], &v)), [(Kind::Ground, "div#top")]);
    }

    #[test]
    fn a_wide_frame_on_a_card_is_judged_by_its_color() {
        const F: [usize; 4] = [44, 40, 160, 120];
        const LINE: [u8; 3] = [136, 136, 170];
        for by in [10, 12, 20] {
            let (card, edge) = (flat(F, [238, 243, 255]), border(F, by, LINE));
            let v = page(&[ground("0/1", F, "rgb(238, 243, 255)"), rule("0/1", F, [by; 4])]);
            let one = [(Kind::Other, "div.card")];
            let ok = run(&[&card, &edge], &v, &[&card, &edge], &v);
            assert_eq!((found(&ok), doubted(&ok)), (vec![], vec![]), "{by}: нарисована");
            assert_eq!(found(&run(&[&card, &edge], &v, &[&card], &v)), one, "{by}: нет всех сторон");
            let left = |x: usize, y: usize| edge(x, y).filter(|_| x >= F[0] + by || y < F[1] + by || y >= F[1] + F[3] - by);
            let c = run(&[&card, &edge], &v, &[&card, &left], &v);
            assert_eq!(found(&c), one, "{by}: нет левой");
            assert!(c.miss[0].at[0] + c.miss[0].at[2] <= F[0] + by + TILE, "{by}: названа левая, а не {:?}", c.miss[0].at);
            // Стороны нет и в стилях untra: место берётся по коробке элемента.
            let mut bare = page(&[ground("0/1", F, "rgb(238, 243, 255)"), rule("0/1", F, [by, by, by, 0])]);
            bare["boxes"] = json!([["0/1", F[0], F[1], F[2], F[3], ""]]);
            assert_eq!(found(&run(&[&card, &edge], &v, &[&card, &left], &bare)), one, "{by}: левой нет и в стилях");
            let red = border(F, by, [200, 30, 30]);
            let c = run(&[&card, &edge], &v, &[&card, &red], &v);
            assert!(found(&c).is_empty() && !doubted(&c).is_empty(), "{by}: другой цвет — спорно");
        }
    }

    #[test]
    fn a_line_gone_next_to_another_line_is_named() {
        const LINE: [u8; 3] = [136, 136, 170];
        // Просвет до соседней черты: стык ячеек, 1, 2 и 3 px.
        for gap in [0, 1, 2, 3] {
            let (a, b) = ([24, 100, 200, 1], [24, 101 + gap, 200, 1]);
            let (one, two) = (flat(a, LINE), flat(b, LINE));
            let mut v = page(&[ground("0/1", a, "rgb(136, 136, 170)"), ground("0/2", b, "rgb(136, 136, 170)")]);
            v["items"][1]["l"] = json!("div#b");
            let ok = run(&[&one, &two], &v, &[&one, &two], &v);
            assert_eq!((found(&ok), doubted(&ok)), (vec![], vec![]), "{gap}: обе на месте");
            assert_eq!(found(&run(&[&one, &two], &v, &[&two], &v)), [(Kind::Ground, "div#g")], "{gap}: нет первой");
            assert_eq!(found(&run(&[&one, &two], &v, &[&one], &v)), [(Kind::Ground, "div#b")], "{gap}: нет второй");
            assert_eq!(found(&run(&[&one, &two], &v, &[], &v)).len(), 2, "{gap}: нет обеих");
            // Обе ниже на пиксель — округление, а не пропажа.
            let (low, lower) = (flat([24, 101, 200, 1], LINE), flat([24, 102 + gap, 200, 1], LINE));
            let c = run(&[&one, &two], &v, &[&low, &lower], &v);
            assert_eq!((found(&c), doubted(&c)), (vec![], vec![]), "{gap}: обе ниже на 1 px");
        }
    }

    #[test]
    fn a_line_of_another_item_is_not_the_lost_one_moved() {
        let (a, b) = ([24, 60, 200, 1], [24, 150, 200, 1]);
        let line = |r| flat(r, [120, 130, 150]);
        let want = page(&[ground("0/1", a, "rgb(120, 130, 150)")]);
        // У untra первой нет, а ниже стоит чужая.
        let mut got = page(&[ground("0/2", b, "rgb(120, 130, 150)")]);
        got["items"][0]["l"] = json!("div#b");
        let c = run(&[&line(a)], &want, &[&line(b)], &got);
        assert_eq!((found(&c), c.moved, doubted(&c)), (vec![], 0, vec!["div#g"]));
        // Та же самая ниже — на месте по раскладке самой untra.
        let own = page(&[ground("0/1", b, "rgb(120, 130, 150)")]);
        let c = run(&[&line(a)], &want, &[&line(b)], &own);
        assert_eq!((found(&c), doubted(&c)), (vec![], vec![]));
    }

    #[test]
    fn a_covered_picture_is_not_proved_by_the_word_above_it() {
        // Под словом картинка с точками по углам; у untra от всей коробки осталось слово.
        let (t, v) = (ink(T, 1), page(&[img("0/1", "a.png", T), word("0/0", "слово", T)]));
        let c = run(&[&t], &v, &[&t], &v);
        assert_eq!((found(&c), doubted(&c)), (vec![], vec!["a.png"]));
        // Картинка видна и мимо слова: нарисована или нет, решает эта часть.
        let (wide, dots) = ([16, 16, 72, 24], ink([16, 34, 72, 6], 3));
        let v = page(&[img("0/1", "a.png", wide), word("0/0", "слово", T), word("0/2", "ниже", [16, 40, 72, 15])]);
        let under = ink([16, 40, 72, 15], 2);
        let c = run(&[&t, &dots, &under], &v, &[&t, &dots, &under], &v);
        assert_eq!((found(&c), doubted(&c)), (vec![], vec![]));
        let c = run(&[&t, &dots, &under], &v, &[&t, &under], &v);
        assert_eq!((found(&c), doubted(&c)), (vec![], vec!["a.png"]));
    }

    #[test]
    fn a_white_veil_on_a_white_page_is_not_proved_missing() {
        // Тема у untra светлая: полупрозрачный белый на белом не виден, пропал он или нет, не решить.
        let (page_dark, bar) = (flat([0, 0, W, H], [20; 3]), flat(G, [60; 3]));
        let of = |body: &str, veil: &str| page(&[ground("0", [0, 0, W, H], body), ground("0/1", G, veil)]);
        let want = of("rgb(20, 20, 20)", "oklch(0.3 0 0 / 0.8)");
        let below = |_: usize, j: usize| Some(if j >= G[1] + G[3] || j < G[1] { [180; 3] } else { [255; 3] });
        let side = flat([0, G[1], W, G[3]], [255; 3]);
        let c = run(&[&page_dark, &bar], &want, &[&below, &side], &of("rgb(255, 255, 255)", "oklch(1 0 0 / 0.8)"));
        assert!(!found(&c).contains(&(Kind::Ground, "div#g")), "{:?}", found(&c));
        let same = run(&[&page_dark, &bar], &want, &[&page_dark], &want);
        assert_eq!(found(&same), [(Kind::Ground, "div#g")]);
    }

    #[test]
    fn a_picture_above_its_own_ground_color_owns_its_tiles() {
        // Проба называет картинку фона раньше цвета того же элемента, а лежит цвет под ней.
        let (under, fill) = (flat(P, [238; 3]), flat(P, [40, 90, 200]));
        let mut top = img("0/1", "a.png", P);
        top["k"] = json!("bgimg");
        let v = page(&[top, ground("0/1", P, "rgb(238, 238, 238)")]);
        assert_eq!(found(&run(&[&under, &fill], &v, &[&under], &v)), [(Kind::Ground, "a.png")]);
        let c = run(&[&under, &fill], &v, &[&under, &fill], &v);
        assert_eq!((found(&c), doubted(&c)), (vec![], vec![]));
    }

    /// Кнопка, от градиента которой из-под белого слоя видно кольцо в 1 px.
    fn ring() -> (Value, impl Fn(usize, usize) -> Option<[u8; 3]>) {
        let (out, inner) = ([40, 80, 120, 40], [41, 81, 118, 38]);
        let grad = json!({"k": "grad", "p": "0/1", "n": "a", "l": "linear-gradient(red, blue)", "r": out, "v": null, "s": "rgba(0, 0, 0, 0)"});
        let mut top = ground("0/1", inner, "rgb(255, 255, 255)");
        (top["w"], top["l"]) = (json!("::after"), json!("a::after"));
        let (edge, fill) = (flat(out, [230, 60, 20]), flat(inner, [255; 3]));
        (page(&[grad, top, word("0/2", "слово", T)]), move |x, y| fill(x, y).or_else(|| edge(x, y)))
    }

    #[test]
    fn nothing_is_passed_over_in_silence() {
        let (mut v, button) = ring();
        let mut hid = word("0/3", "скрыто", [16, 120, 72, 15]);
        hid["h"] = json!("visibility");
        let more = [hid, word("0/4", "снаружи", [16, 900, 72, 15]), img("0/5", "clear.png", [200, 120, 40, 40]), ground("0/6", [24, 200, 200, 1], "rgb(243, 243, 243)")];
        v["items"].as_array_mut().unwrap().extend(more);
        let (text, pale) = (ink(T, 1), flat([24, 200, 200, 1], [243; 3]));
        let c = run(&[&button, &text, &pale], &v, &[&button, &text, &pale], &v);
        let names: BTreeSet<&str> = c.skip.iter().map(|(_, m)| m.label.as_str()).collect();
        assert_eq!(names, BTreeSet::from(["linear-gradient(red, blue)", "скрыто", "снаружи", "clear.png", "div#g"]));
        assert!(c.skip.iter().all(|(_, m)| !m.why.is_empty()));
        assert_eq!((c.all, c.seen, c.silent), ([3, 1, 3, 0], 2, vec![]));
    }

    #[test]
    fn the_judged_cannot_become_unjudged() {
        let (r, black) = ([24, 100, 200, 1], [0; 3]);
        let v = page(&[ground("0/1", r, "rgb(0, 0, 0)")]);
        let (dark, light) = (flat(r, black), flat(r, [243; 3]));
        let (judged, not) = (run(&[&dark], &v, &[&dark], &v), run(&[&light], &v, &[&light], &v));
        assert_eq!(not.fled(&judged.keys()), ["div#g"]);
        assert!(not.fled(&not.keys()).is_empty() && judged.fled(&not.keys()).is_empty());
    }

    #[test]
    fn painting_over_the_unjudged_is_told_apart() {
        let ((v, button), text) = (ring(), ink(T, 1));
        let shot = picture(&[&button, &text]);
        let (line, good, ..) = harm("ring", &view(&shot, &shot, &v)).unwrap();
        assert!(good && line.contains("вне суда 1 [linear-gradient(red, blue)]"), "{line}");
    }

    #[test]
    fn a_pale_line_is_counted_apart() {
        let r = [24, 100, 200, 1];
        let v = page(&[ground("0/1", r, "rgb(245, 245, 245)")]);
        for (level, pale, seen) in [(243, true, 0), (251, false, 0), (200, false, 1)] {
            let line = flat(r, [level; 3]);
            let c = run(&[&line], &v, &[&line], &v);
            assert_eq!((c.skip.iter().any(|(_, m)| m.why.contains("бледнее")), c.seen, c.skip.len(), found(&c)), (pale, seen, 1 - seen, vec![]), "{level}");
        }
    }

    #[test]
    fn places_are_paired_in_order() {
        assert_eq!(paired(&[0, 1], &[1], 2), [false, true]);
        assert_eq!(paired(&[0, 1], &[1, 2], 2), [true, true]);
        assert_eq!(paired(&[0, 3], &[0], 2), [true, false]);
        assert_eq!(paired(&[0, 3], &[], 2), [false, false]);
    }

    #[test]
    fn a_box_gone_from_a_row_does_not_hide_behind_its_neighbour() {
        // Ряд коробок через 4 px: без одной край соседней виден дальше, чем у Chrome, но сама она не сдвинулась.
        let at = |n: usize| [20 + n * 84, 80, 80, 60];
        let (a, b, c) = (flat(at(0), PINK), flat(at(1), PINK), flat(at(2), PINK));
        let v = page(&[0, 1, 2].map(|n| ground(&format!("0/{n}"), at(n), "rgb(250, 210, 220)")));
        for lost in [[&a as Paint, &c], [&b, &c], [&a, &b]] {
            assert_eq!(found(&run(&[&a, &b, &c], &v, &lost, &v)), [(Kind::Ground, "div#g")]);
        }
    }

    #[test]
    fn a_covered_item_is_not_lost() {
        // Слово целиком лежит на картинке той же коробки: плитки за словом, картинка — в «спорно», если её не видно.
        let (t, v) = (ink(T, 1), page(&[img("0/1", "a.png", T), word("0/0", "слово", T)]));
        let c = run(&[&t], &v, &[], &v);
        assert_eq!((found(&c), c.other.iter().map(|m| m.label.as_str()).collect::<Vec<_>>()), (vec![(Kind::Text, "слово")], vec!["a.png"]));
    }

    #[test]
    fn a_word_moved_onto_another_ground_is_not_missing() {
        // Светлое слово на тёмной полосе уехало вместе с ней вниз, где у Chrome серое поле.
        let low = [16, 76, 72, 15];
        let (a, b) = (ink(T, 1), ink(low, 1));
        let (one, two) = (|i, j| a(i, j).filter(|_| i % 3 > 0).map(|_| [230; 3]), |i, j| b(i, j).filter(|_| i % 3 > 0).map(|_| [230; 3]));
        let (bar, gray, moved) = (flat([0, 0, W, 50], [36; 3]), flat([0, 50, W, 190], [90; 3]), flat([0, 60, W, 50], [36; 3]));
        let v = page(&[word("0/0", "слово", T)]);
        assert_eq!(found(&run(&[&gray, &bar, &one], &v, &[&moved, &two], &v)), []);
        assert_eq!(found(&run(&[&gray, &bar, &one], &v, &[&moved], &v)), [(Kind::Text, "слово")]);
    }

    #[test]
    fn a_drawn_twin_does_not_hide_the_missing_one() {
        let low = [T[0], T[1] + 40, T[2], T[3]];
        let (t, u) = (ink(T, 1), ink(low, 1));
        let both = page(&[word("0/0", "слово", T), word("0/1", "слово", low)]);
        let c = run(&[&t, &u], &both, &[&u], &both);
        assert_eq!(found(&c), [(Kind::Text, "слово")]);
        assert_eq!(c.miss[0].at[1], T[1] / TILE * TILE);
    }

    #[test]
    fn different_drawing_is_not_an_empty_place() {
        let (t, p) = (ink(T, 1), ink(P, 4));
        let (t2, p2) = (ink(T, 6), ink(P, 9));
        assert_eq!(found(&run(&[&t, &p], &all(), &[&t2, &p2], &all())), []);
    }

    #[test]
    fn another_ground_color_is_drawn_only_by_its_own_style() {
        let (g, blue) = (flat(G, PINK), flat(G, [30, 60, 200]));
        let c = run(&[&g], &all(), &[&blue], &all());
        assert_eq!((found(&c), doubted(&c)), (vec![], vec!["div#g"]), "по стилям untra он розовый");
        let own = page(&[ground("0/2", G, "rgb(30, 60, 200)")]);
        let c = run(&[&g], &all(), &[&blue], &own);
        assert_eq!((found(&c), doubted(&c)), (vec![], vec![]), "синий и по стилям");
    }

    #[test]
    fn a_missing_canvas_shows_the_white_window() {
        let green = |_, _| Some([225, 240, 220]);
        let (t, card) = (ink(T, 1), flat(G, [255; 3]));
        let mut root = ground("0", [0, 0, W, H], "rgb(225, 240, 220)");
        root["root"] = json!(1);
        let v = page(&[root, word("0/0", "слово", T)]);
        assert_eq!(found(&run(&[&green, &t], &v, &[&t], &v)), [(Kind::Ground, "div#g")]);
        assert_eq!(found(&run(&[&green, &t], &v, &[&green, &t, &card], &v)), [], "белый блок — не пропавший холст");
    }

    #[test]
    fn a_missing_canvas_does_not_blame_the_boxes_on_it() {
        // Белый блок на пропавшем цветном холсте сливается с окном: пропал холст, а не край блока.
        let (tint, white) = (flat([0, 0, W, H], PINK), flat(G, [255; 3]));
        let canvas = |c: &str| json!({"k": "color", "p": "0", "n": "body", "l": "body", "r": [0, 0, W, H], "v": null, "s": c, "root": 1});
        let (a, b) = (page(&[canvas("rgb(250, 210, 220)"), ground("0/2", G, "rgb(255, 255, 255)")]), page(&[ground("0/2", G, "rgb(255, 255, 255)")]));
        assert_eq!(found(&run(&[&tint, &white], &a, &[&white], &b)), [(Kind::Ground, "body")]);
    }

    #[test]
    fn the_same_word_elsewhere_does_not_hide_a_missing_underline() {
        // Слово без черты стоит на месте; такое же без черты — ниже. Черта не сдвинулась, её нет.
        let below = [16, 40, 72, 15];
        let (a, b, line) = (ink(T, 1), ink(below, 1), flat([16, 29, 72, 1], [20, 40, 60]));
        let (one, two) = (|i, j| a(i, j).filter(|_| i % 3 > 0), |i, j| b(i, j).filter(|_| i % 3 > 0));
        let mut w = word("0/0", "черта", T);
        w["u"] = json!(1);
        let v = page(&[w, word("0/1", "Черта", below)]);
        let c = run(&[&one, &two, &line], &v, &[&one, &two], &v);
        assert_eq!((found(&c), c.moved), (vec![(Kind::Other, "черта")], 0));
    }

    #[test]
    fn inverted_colors_are_drawn() {
        // Тёмная тема у Chrome, светлая у untra: слово на месте, но цвета обратные; пустое место остаётся пропуском.
        let (dark, t) = (flat([0, 0, W, H], [20, 20, 24]), ink(T, 1));
        let light = |i, j| t(i, j).map(|_| [230, 230, 230]);
        let v = page(&[word("0/0", "слово", T)]);
        let c = run(&[&dark, &light], &v, &[&t], &v);
        assert_eq!((found(&c), c.other.len(), c.theme.len()), (vec![], 0, 1));
        assert!(run(&[&t], &v, &[&t], &v).theme.is_empty());
        // Полосы в промежутках чужих полос: сходство обратное, но обе стороны — тёмное на светлом. Это другой рисунок.
        let bars = |from: usize| move |i: usize, j: usize| flat(T, [20, 40, 60])(i, j).filter(|_| (i + from) % 14 < 6);
        let c = run(&[&bars(0)], &v, &[&bars(7)], &v);
        assert_eq!((found(&c), c.other.len(), c.theme.len()), (vec![], 1, 0));
        let c = run(&[&dark, &light], &v, &[], &v);
        assert_eq!((found(&c), c.theme.len()), (vec![(Kind::Text, "слово")], 0));
    }

    #[test]
    fn a_missing_underline_is_named() {
        // У букв чернил меньше, чем фона.
        let dense = ink(T, 1);
        let (t, line) = (|i, j| dense(i, j).filter(|_| i % 3 > 0), flat([T[0], T[1] + 13, T[2], 1], [20, 40, 60]));
        let mut w = word("0/0", "слово", T);
        w["u"] = json!(1);
        let v = page(&[w]);
        assert_eq!(found(&run(&[&t, &line], &v, &[&t], &v)), [(Kind::Other, "слово")]);
        assert_eq!(found(&run(&[&t, &line], &v, &[&t, &line], &v)), []);
        let lower = flat([T[0], T[1] + 15, T[2], 1], [20, 40, 60]);
        assert_eq!(found(&run(&[&t, &line], &v, &[&t, &lower], &v)), [], "черта ниже — нарисована");
        assert_eq!(found(&run(&[&t], &v, &[&t], &v)), [], "у Chrome черты нет");
        // Точечная черта ниже букв: сплошной строки нет, а под словом у untra пусто.
        let dots = |i, j| flat([T[0], T[1] + T[3] + 2, T[2], 1], [20, 40, 60])(i, j).filter(|_| i % 4 < 2);
        assert_eq!(found(&run(&[&t, &dots], &v, &[&t], &v)), [(Kind::Other, "слово")]);
        assert_eq!(found(&run(&[&t, &dots], &v, &[&t, &dots], &v)), []);
        let under = flat([T[0], T[1] + T[3] + 4, T[2], 1], [20, 40, 60]);
        assert_eq!(found(&run(&[&t, &dots], &v, &[&t, &under], &v)), [], "черта другая — нарисована");
    }

    #[test]
    fn the_line_of_every_word_is_recorded() {
        let dense = ink(T, 1);
        let (t, line) = (|i, j| dense(i, j).filter(|_| i % 3 > 0), flat([T[0], T[1] + 13, T[2], 1], [20, 40, 60]));
        let lined = |text: &str, r: [usize; 4]| {
            let mut w = word("0/0", text, r);
            w["u"] = json!(1);
            page(&[w])
        };
        let notes = |c: &Count| c.skip.iter().map(|(k, m)| (k.1, m.why.clone())).collect::<Vec<_>>();
        let v = lined("слово", T);
        let gone = run(&[&t, &line], &v, &[], &v);
        assert_eq!((gone.all, found(&gone)), ([1, 0, 0, 1], vec![(Kind::Text, "слово")]), "слова нет");
        assert_eq!(notes(&gone), [(true, "черта слова, которого у untra нет: сверять не с чем".to_string())]);
        let mut hid = v.clone();
        hid["items"][0]["h"] = json!("visibility");
        let c = run(&[], &hid, &[], &hid);
        assert_eq!((c.all, c.skip.len(), c.silent.len()), ([1, 0, 0, 1], 2, 0), "слово скрыто");
        // Фон untra под словом неровный: глазу одинаков, а самого частого цвета у него нет.
        let rough = |i: usize, j: usize| Some([[255, 254, 253, 252][(i + j) % 4]; 3]);
        let c = run(&[&t, &line], &v, &[&rough, &t], &v);
        assert_eq!((found(&c), c.all, c.seen), (vec![], [1, 0, 0, 1], 1));
        assert_eq!(notes(&c), [(true, "у untra фон под словом неровный: черту не сверить".to_string())]);
        let short = [T[0], T[1], 10, 15];
        let (t, line) = (ink(short, 1), flat([T[0], T[1] + 13, 10, 1], [20, 40, 60]));
        let v = lined("я", short);
        let c = run(&[&t, &line], &v, &[&t], &v);
        assert_eq!(notes(&c), [(true, "слово уже 12 px, соседей с чертой у него нет".to_string())]);
    }

    #[test]
    fn what_was_disputed_before_is_not_caught_by_painting() {
        let mut top = ground("0/1", P, "rgba(0, 0, 0, 0)");
        (top["k"], top["l"]) = (json!("grad"), json!("linear-gradient(red, blue)"));
        let v = page(&[img("0/0", "a.png", P), top, word("0/2", "слово", [200, 200, 72, 15])]);
        let (p, t) = (ink(P, 4), ink([200, 200, 72, 15], 1));
        let shot = picture(&[&p, &t]);
        assert_eq!(doubted(&run(&[&p, &t], &v, &[&p, &t], &v)), ["a.png"]);
        let (line, good, ..) = harm("над картинкой", &view(&shot, &shot, &v)).unwrap();
        assert!(good && line.contains("пойманы как спорные 0") && line.contains("вне суда 1 [a.png]"), "{line}");
    }

    #[test]
    fn the_reason_comes_from_the_untra_side() {
        let (t, p) = (ink(T, 1), ink(P, 4));
        let why = |got: &[Value]| run(&[&t, &p], &all(), &[], &page(got)).miss.iter().map(|m| m.why.clone()).collect::<Vec<_>>();
        let lazy = |ok: bool, late: bool| {
            let mut v = img("0/1", "a.png", P);
            v["res"] = json!([ok, if ok { 80 } else { 0 }, late]);
            v
        };
        let hidden = |h: &str| {
            let mut v = word("0/0", "слово", T);
            v["h"] = json!(h);
            v
        };
        assert_eq!(why(&[hidden("opacity: 0"), lazy(false, true)]), ["у untra элемент скрыт: opacity: 0", "ленивая, untra не загрузила"]);
        assert_eq!(why(&[word("0/0", "слово", T), lazy(true, false)]), ["стили и место верны, не нарисован", "загружена, не нарисована (png)"]);
        assert_eq!(why(&[lazy(false, false)])[1], "untra не загрузила");
        assert_eq!(why(&[])[0], "элемента нет в разметке untra");
    }

    fn view(p: &Picture, again: &Picture, probe: &Value) -> FullView {
        FullView { size: [p.w as u64, p.h as u64], strips: vec![encode(p, 3)], again: vec![encode(again, 3)], probe: probe.clone() }
    }

    #[test]
    fn height_and_own_motion_are_counted_apart() {
        let (t, p, g) = (ink(T, 1), ink(P, 4), flat(G, PINK));
        let a = picture(&[&t, &p, &g]);
        let short = a.head(W, H - 80);
        let v = all();
        let f = compare(&view(&a, &a, &v), &view(&short, &short, &v), &v).unwrap();
        assert_eq!((f.beyond, f.total - f.same, f.count.miss.len()), (W / TILE * 10, W / TILE * 10, 0));
        let back = compare(&view(&short, &short, &v), &view(&a, &a, &v), &v).unwrap();
        assert_eq!((back.beyond, back.total), (f.beyond, f.total), "лишний низ виден и с другой стороны");
        // Картинка мигает у самого Chrome: её нет ни в площади, ни среди пропусков.
        let blink = picture(&[&t, &g]);
        let f = compare(&view(&a, &blink, &v), &view(&blink, &blink, &v), &v).unwrap();
        assert!(f.alive > 20 && f.same == f.total && f.count.miss.is_empty(), "{} {}", f.alive, f.count.miss.len());
        let mut torn = view(&a, &a, &v);
        torn.strips.clear();
        assert!(compare(&torn, &view(&a, &a, &v), &v).is_err(), "потерянная полоса — ошибка съёма");
    }

    #[test]
    fn strips_cover_the_page_without_gaps() {
        let h = show::STRIP;
        let s: Vec<_> = show::strips(2 * h + 808).collect();
        assert_eq!(s, [(0, h), (h, h), (2 * h, 808)]);
        assert_eq!(show::STRIP % TILE as u64, 0);
    }

    #[test]
    fn places_come_from_the_layout_of_the_shot_and_state_from_before_it() {
        let state = page(&[img("0/1", "a.png", P), word("0/0", "слово", T)]);
        let mut late = img("0/1", "a.png", [1, 2, 3, 4]);
        late["res"] = json!([false, 0, true]);
        let m = merge(&state, &page(&[late, word("0/0", "иное", [9, 9, 9, 9])]));
        assert_eq!((&m["items"][0]["r"], &m["items"][0]["res"][0]), (&json!([1, 2, 3, 4]), &json!(true)));
        assert_eq!(m["items"][1]["w"][0], json!(["слово", 16, 16, 72, 15]), "другое слово места не даёт");
    }
}
