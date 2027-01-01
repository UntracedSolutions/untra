//! `./x show-score [страница…] [--fresh] [--shoot] [--check] [--stored] [--jobs N]` — насколько картинка окна `--show` похожа на Chrome (№156 A1): сайты `./x sites`
//! из архивов и свои страницы `harness/pages/show-score/`, два вида каждой (начало и прокрутка на экран), одна и та же
//! запись обеим сторонам. Выход: доля совпавшей площади по страницам и причины расхождений по числу затронутых сайтов.
//! Измеритель, не ворота: расхождение — находка; код 1 — только когда страницу не удалось снять.
//!
//! Совпадение считается по плиткам 8×8, правила — в [`Pair::off`]. Плитки, которые у самого Chrome изменились между двумя
//! снимками подряд, в счёт не идут. Снимки Chrome хранятся в `BASE/chrome-…` под хешем архива и скриптов; `--fresh` — снять заново.
//!
//! Третий вид — вся страница и счётчик «не нарисовано» — в [`full`]; в числа первых двух он не входит.

mod full;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::collect;
use crate::geom::{self, BOX_JS, Elem};
use crate::geom_why::page_causes;
use crate::sites::{Site, load_sites, show};
use crate::{Out, root};

const PAINT_JS: &str = include_str!("../collect/show_score.js");
const STYLE_JS: &str = include_str!("../collect/geom_style.js");
const BASE: &str = "/Volumes/Untra/tmp/show-score";
const PAGES: &str = "harness/pages/show-score";
/// Имя вида и шаг перед ним.
const VIEWS: [(&str, &str); 2] = [("top", ""), ("scroll", "scrollTo(0, innerHeight)")];
/// Страниц untra сразу.
const JOBS: usize = 1;

/// Сторона плитки, px.
const TILE: usize = 8;
/// Плитка одноцветна, если разброс канала не больше (округление смешивания цветов).
const FLAT: u8 = 2;
/// Допуск на сглаживание, уровней канала после размытия 3×3. Край, сдвинутый на четверть пикселя (шаг подпиксельных
/// позиций Skia), меняет один столбец на 255/4, после размытия — на 255/4/3 ≈ 21,3. Пропавшая линия в 1 px даёт 85.
const EDGE: u16 = 22;
/// С такого разброса на плитке что-то нарисовано.
const INK: u8 = 8;
/// Столько плиток одной причины на странице, чтобы страница считалась затронутой (4 плитки — 16×16 px).
const TOUCHED: usize = 4;
/// Причин в таблице и строк на экране.
const TOP: usize = 15;

// ---------- картинки ----------

pub(crate) struct Picture {
    pub(crate) w: usize,
    pub(crate) h: usize,
    pub(crate) rgb: Vec<[u8; 3]>,
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (x, y, z) = (i16::from(a), i16::from(b), i16::from(c));
    let p = x + y - z;
    let (pa, pb, pc) = ((p - x).abs(), (p - y).abs(), (p - z).abs());
    if pa <= pb && pa <= pc { a } else if pb <= pc { b } else { c }
}

impl Picture {
    /// PNG в 8 бит на канал, RGB или RGBA, без чересстрочности: другого не пишут ни Chrome, ни окно untra.
    pub(crate) fn decode(png: &[u8]) -> Result<Picture, String> {
        let mut at = png.strip_prefix(b"\x89PNG\r\n\x1a\n").ok_or("не PNG")?;
        let (mut size, mut bpp, mut idat) = ((0, 0), 0, Vec::new());
        while let Some((head, rest)) = at.split_first_chunk::<8>() {
            let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
            let body = rest.get(..len).ok_or("PNG оборван")?;
            match &head[4..] {
                b"IHDR" if len == 13 => {
                    let side = |i: usize| u32::from_be_bytes([body[i], body[i + 1], body[i + 2], body[i + 3]]) as usize;
                    size = (side(0), side(4));
                    bpp = match (body[8], body[9], body[12]) {
                        (8, 2, 0) => 3,
                        (8, 6, 0) => 4,
                        k => return Err(format!("PNG вида {k:?} не поддержан")),
                    };
                }
                b"IDAT" => idat.extend_from_slice(body),
                _ => {}
            }
            at = rest.get(len + 4..).unwrap_or_default();
        }
        let (w, h) = size;
        let row = w * bpp;
        let mut raw = Vec::new();
        flate2::read::ZlibDecoder::new(&idat[..]).read_to_end(&mut raw).map_err(|e| format!("PNG: {e}"))?;
        if row == 0 || raw.len() != h * (row + 1) {
            return Err("PNG: размер данных не тот".into());
        }
        let (mut prev, mut rgb) = (vec![0u8; row], Vec::with_capacity(w * h));
        for line in raw.chunks_exact(row + 1) {
            let mut cur = line[1..].to_vec();
            for i in 0..row {
                let (a, c) = if i >= bpp { (cur[i - bpp], prev[i - bpp]) } else { (0, 0) };
                let b = prev[i];
                let add = match line[0] {
                    0 => 0,
                    1 => a,
                    2 => b,
                    3 => u16::midpoint(u16::from(a), u16::from(b)) as u8,
                    4 => paeth(a, b, c),
                    k => return Err(format!("PNG: фильтр {k}")),
                };
                cur[i] = cur[i].wrapping_add(add);
            }
            rgb.extend(cur.chunks_exact(bpp).map(|p| [p[0], p[1], p[2]]));
            prev = cur;
        }
        Ok(Picture { w, h, rgb })
    }

    /// Прямоугольник, обрезанный по картинке.
    fn cut(&self, x: usize, y: usize, w: usize, h: usize) -> impl Iterator<Item = &[u8; 3]> {
        let (r, b) = ((x + w).min(self.w), (y + h).min(self.h));
        (y..b).flat_map(move |j| &self.rgb[j * self.w + x..j * self.w + r])
    }

    /// Наибольший разброс канала.
    fn range(&self, x: usize, y: usize, w: usize, h: usize) -> u8 {
        let (mut lo, mut hi) = ([255u8; 3], [0u8; 3]);
        for p in self.cut(x, y, w, h) {
            for c in 0..3 {
                lo[c] = lo[c].min(p[c]);
                hi[c] = hi[c].max(p[c]);
            }
        }
        (0..3).map(|c| hi[c].saturating_sub(lo[c])).max().unwrap_or(0)
    }

    /// Плитка вместе с каймой в 1 px.
    fn range_around(&self, x: usize, y: usize) -> u8 {
        let (l, t) = (x.saturating_sub(1), y.saturating_sub(1));
        self.range(l, t, x + TILE + 1 - l, y + TILE + 1 - t)
    }

    /// Суммы 3×3; край повторяется.
    fn sums(&self) -> Vec<[u16; 3]> {
        let pass = |src: &[[u16; 3]], step: usize, n: usize, pos: &dyn Fn(usize) -> usize| -> Vec<[u16; 3]> {
            (0..src.len())
                .map(|i| {
                    let k = pos(i);
                    let (p, q) = (src[if k > 0 { i - step } else { i }], src[if k + 1 < n { i + step } else { i }]);
                    [0, 1, 2].map(|c| p[c] + src[i][c] + q[c])
                })
                .collect()
        };
        let wide: Vec<[u16; 3]> = self.rgb.iter().map(|p| p.map(u16::from)).collect();
        let w = self.w;
        pass(&pass(&wide, 1, w, &|i| i % w), w, self.h, &|i| i / w)
    }
}

/// Картинка Chrome (`a`) и untra (`b`) одного размера.
struct Pair<'a> {
    a: &'a Picture,
    b: &'a Picture,
    sa: Vec<[u16; 3]>,
    sb: Vec<[u16; 3]>,
}

impl<'a> Pair<'a> {
    fn new(a: &'a Picture, b: &'a Picture) -> Result<Pair<'a>, String> {
        if (a.w, a.h) != (b.w, b.h) {
            return Err(format!("размеры картинок разные: Chrome {}×{}, untra {}×{}", a.w, a.h, b.w, b.h));
        }
        Ok(Pair { a, b, sa: a.sums(), sb: b.sums() })
    }

    fn tiles(&self) -> impl Iterator<Item = (usize, usize)> + use<> {
        let (w, h) = (self.a.w, self.a.h);
        (0..h).step_by(TILE).flat_map(move |y| (0..w).step_by(TILE).map(move |x| (x, y)))
    }

    /// Размытые картинки совпали в пределах `EDGE`; untra смещена на (dx, dy).
    fn near(&self, x: usize, y: usize, dx: isize, dy: isize) -> bool {
        let (w, h) = (self.a.w, self.a.h);
        (y..(y + TILE).min(h)).all(|j| {
            (x..(x + TILE).min(w)).all(|i| {
                let (Some(p), Some(q)) = (i.checked_add_signed(dx).filter(|p| *p < w), j.checked_add_signed(dy).filter(|q| *q < h)) else { return true };
                let (s, t) = (self.sa[j * w + i], self.sb[q * w + p]);
                (0..3).all(|c| s[c].abs_diff(t[c]) <= EDGE * 9)
            })
        })
    }

    /// То же для яркости: каналы сложены, цветная кайма ClearType взаимно гасится.
    fn gray(&self, x: usize, y: usize) -> bool {
        let sum = |s: &[[u16; 3]], i: usize| s[i].iter().sum::<u16>();
        (y..(y + TILE).min(self.a.h)).all(|j| (x..(x + TILE).min(self.a.w)).all(|i| sum(&self.sa, j * self.a.w + i).abs_diff(sum(&self.sb, j * self.a.w + i)) <= EDGE * 9 * 3))
    }

    /// Плитка не совпала: у обеих сплошной цвет, и он разный; одна сплошная вместе с каймой, а на другой что-то
    /// нарисовано хотя бы в сторону плитки длиной; иначе — отличие больше допуска на сглаживание.
    fn off(&self, x: usize, y: usize) -> bool {
        let (fa, fb) = (self.a.range(x, y, TILE, TILE), self.b.range(x, y, TILE, TILE));
        let far = |by: u8| self.a.cut(x, y, TILE, TILE).zip(self.b.cut(x, y, TILE, TILE)).filter(|(p, q)| (0..3).any(|c| p[c].abs_diff(q[c]) > by)).count();
        if fa <= FLAT && fb <= FLAT {
            return far(2 * FLAT) > 0;
        }
        let lone = (fa <= FLAT && fb >= INK && self.a.range_around(x, y) <= FLAT) || (fb <= FLAT && fa >= INK && self.b.range_around(x, y) <= FLAT);
        (lone && far(INK - 1) >= TILE) || !self.near(x, y, 0, 0)
    }
}

// ---------- причины ----------

/// Видимый элемент: признаки отрисовки из `show_score.js`.
struct Node<'a>(&'a Value);

type Rect = [f64; 4];

fn rect(v: &Value) -> Rect {
    [0, 1, 2, 3].map(|i| v[i].as_f64().unwrap_or(0.0))
}

/// Плитка задевает прямоугольник, расширенный на `by`.
fn hits(r: Rect, x: usize, y: usize, by: f64) -> bool {
    let (x, y, t) = (x as f64, y as f64, TILE as f64);
    x < r[0] + r[2] + by && x + t > r[0] - by && y < r[1] + r[3] + by && y + t > r[1] - by
}

impl Node<'_> {
    fn s(&self, k: &str) -> &str {
        self.0[k].as_str().unwrap_or("")
    }
    fn has(&self, k: &str) -> bool {
        !self.0[k].is_null()
    }
    fn rect(&self) -> Rect {
        rect(&self.0["r"])
    }
    fn fx(&self, name: &str) -> bool {
        self.0["fx"].as_array().is_some_and(|a| a.iter().any(|v| v == name))
    }
    /// Место маркера: слева от первой строки пункта, у `inside` — в её начале.
    fn marker(&self) -> Rect {
        let r = self.rect();
        [if self.s("mark") == "inside" { r[0] } else { r[0] - 48.0 }, r[1], 48.0, r[3].min(40.0)]
    }
    fn replaced(&self) -> bool {
        matches!(self.s("t"), "img" | "video" | "canvas" | "iframe" | "svg")
    }
    /// Элемент сам рисует в этой плитке.
    fn ink(&self, x: usize, y: usize) -> bool {
        let boxed = self.replaced() || self.has("bg") || self.has("im") || self.has("scroll");
        (boxed && hits(self.rect(), x, y, 0.0))
            || self.border(x, y)
            || self.lines().iter().any(|r| hits(*r, x, y, 0.0))
            || self.pseudos().any(|p| hits(if p["box"].is_array() { rect(&p["box"]) } else { self.rect() }, x, y, 0.0))
    }
    /// Строки собственного текста.
    fn lines(&self) -> Vec<Rect> {
        self.0["text"].as_array().into_iter().flatten().map(rect).collect()
    }
    fn pseudos(&self) -> impl Iterator<Item = &Value> {
        self.0["ps"].as_array().into_iter().flatten()
    }
    /// Плитка задевает прямоугольник скруглённого угла.
    fn corner(&self, x: usize, y: usize) -> bool {
        let r = self.rect();
        self.0["rad"].as_array().is_some_and(|a| {
            a.iter().enumerate().any(|(i, v)| {
                let (w, h) = (v[0].as_f64().unwrap_or(0.0), v[1].as_f64().unwrap_or(0.0));
                let (right, low) = (i == 1 || i == 2, i >= 2);
                let c = [if right { r[0] + r[2] - w } else { r[0] }, if low { r[1] + r[3] - h } else { r[1] }, w, h];
                w > 0.0 && h > 0.0 && hits(c, x, y, 0.0)
            })
        })
    }
    fn border(&self, x: usize, y: usize) -> bool {
        let r = self.rect();
        self.0["bw"].as_array().is_some_and(|a| {
            a.iter().enumerate().any(|(i, v)| {
                let d = v.as_f64().unwrap_or(0.0);
                let side = match i {
                    0 => [r[0], r[1], r[2], d],
                    1 => [r[0] + r[2] - d, r[1], d, r[3]],
                    2 => [r[0], r[1] + r[3] - d, r[2], d],
                    _ => [r[0], r[1], d, r[3]],
                };
                d > 0.0 && hits(side, x, y, 0.0)
            })
        })
    }
}

/// Причина одной плитки: строка таблицы, подробность и элемент.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Why {
    what: String,
    detail: String,
    node: String,
}

fn why(what: &str, detail: impl Into<String>, node: &str) -> Why {
    Why { what: what.into(), detail: detail.into(), node: node.into() }
}

fn pseudo_why(n: &Node, p: &Value, state: &str) -> Why {
    let paint: Vec<&str> = p["paint"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let what = if paint.is_empty() { "псевдоэлемент: текст" } else { "псевдоэлемент: фон, рамка, картинка" };
    why(what, format!("{} {} {state}", p["w"].as_str().unwrap_or(""), paint.join("+")), n.s("n"))
}

const UNKNOWN: &str = "неизвестно";

struct Judge<'a> {
    pair: &'a Pair<'a>,
    chrome: &'a Value,
    /// Элементы Chrome и untra по пути.
    nodes: HashMap<&'a str, Node<'a>>,
    ours: HashMap<&'a str, Node<'a>>,
    /// Путь элемента с расхождением геометрии → его первопричина (`./x geom why`).
    moved: HashMap<String, (String, String)>,
    /// В окне один цвет, а в Chrome — нет.
    blank: bool,
    /// Chrome показывает страницу по тёмной схеме из `color-scheme`, а у untra вычисленное значение другое.
    dark: bool,
    /// Страница прокручена не туда же: сдвинуто всё, причины по элементам смысла не имеют.
    scrolled: Option<String>,
    /// Ширина полос прокрутки страницы: Chrome, untra.
    bars: [[f64; 2]; 2],
}

fn index(v: &Value) -> HashMap<&str, Node<'_>> {
    v["els"].as_array().into_iter().flatten().filter_map(|e| Some((e["p"].as_str()?, Node(e)))).collect()
}

/// Семейство, размер и жирность первым словом: «Arial 16px 400».
fn font(n: &Node) -> String {
    let p: Vec<&str> = n.s("font").split(" | ").collect();
    let fam = p.first().and_then(|f| f.split(',').next()).unwrap_or("").trim_matches(['"', ' ']);
    format!("{fam} {} {}", p.get(1).unwrap_or(&""), p.get(2).unwrap_or(&""))
}

impl<'a> Judge<'a> {
    fn new(pair: &'a Pair<'a>, chrome: &'a Value, untra: &'a Value, moved: HashMap<String, (String, String)>) -> Judge<'a> {
        let one = |p: &Picture| p.rgb.iter().all(|c| *c == p.rgb[0]);
        let scheme = |v: &Value| v["paint"]["scheme"][1].as_str().unwrap_or("").to_string();
        let dark = chrome["paint"]["scheme"][0] == true && scheme(chrome).contains("dark") && scheme(chrome) != scheme(untra);
        let blank = one(pair.b) && !one(pair.a);
        let at = |v: &Value| [0, 1].map(|i| v["paint"]["scroll"][i].as_f64().unwrap_or(0.0));
        let (c, u) = (at(chrome), at(untra));
        let bars = [chrome, untra].map(|v| [0, 1].map(|i| v["paint"]["bar"][i].as_f64().unwrap_or(0.0)));
        let scrolled = (0..2).any(|i| (c[i] - u[i]).abs() >= 1.0).then(|| format!("Chrome {c:?}, untra {u:?}"));
        Judge { pair, chrome: &chrome["paint"], nodes: index(&chrome["paint"]), ours: index(&untra["paint"]), moved, blank, dark, scrolled, bars }
    }

    /// Элемент сверху и его предки.
    fn chain(&self, x: usize, y: usize) -> Vec<&Node<'a>> {
        let wide = self.pair.a.w.div_ceil(TILE);
        let top = self.chrome["at"][y / TILE * wide + x / TILE].as_u64().and_then(|i| self.chrome["els"][usize::try_from(i).ok()?]["p"].as_str());
        top.map(|p| self.line_up(p)).unwrap_or_default()
    }

    fn line_up(&self, path: &str) -> Vec<&Node<'a>> {
        let (mut v, mut p) = (Vec::new(), Some(path));
        while let Some(q) = p {
            v.extend(self.nodes.get(q));
            p = q.rsplit_once('/').map(|(a, _)| a);
        }
        v
    }

    /// Рисунок под прозрачным элементом: верхние элементы цепочки сами не рисуют, а у ближайшего рисующего предка есть
    /// другой потомок, который рисует в этой плитке (видео под кнопкой, хвост строки за краем её коробки).
    fn under(&self, x: usize, y: usize, chain: &[&Node<'a>]) -> Option<Vec<&Node<'a>>> {
        let base = chain.iter().find(|n| n.ink(x, y)).map_or("", |n| n.s("p"));
        let below = |n: &&Node| base.is_empty() || n.s("p").strip_prefix(base).is_some_and(|r| r.starts_with('/'));
        let other = |n: &&Node| !chain.iter().any(|c| c.s("p") == n.s("p"));
        let n = self.nodes.values().filter(|n| n.ink(x, y)).filter(below).filter(other).max_by_key(|n| (n.s("p").matches('/').count(), n.s("p")))?;
        Some(self.line_up(n.s("p")))
    }

    fn cause(&self, x: usize, y: usize) -> Why {
        // Крайние плитки неполные; в режиме совместимости высота у html — всей страницы, полоса выходит отрицательной.
        let on_bar = |at: usize, side: usize, bar: f64| (at + TILE).min(side) as f64 > side as f64 - bar;
        if on_bar(x, self.pair.a.w, self.bars[0][0]) || on_bar(y, self.pair.a.h, self.bars[0][1]) {
            return why("полоса прокрутки страницы", format!("Chrome {:?}, untra {:?}", self.bars[0], self.bars[1]), "html");
        }
        if self.blank {
            return why("картинка окна пуста", "", "");
        }
        if let Some(d) = &self.scrolled {
            return why("прокрутка страницы другая", d.clone(), "html");
        }
        let chain = self.chain(x, y);
        let Some(top) = chain.first() else { return why(UNKNOWN, "элемент не найден", "") };
        // Плитка стоит не на своём месте: рисовать её правильно бесполезно, пока не сойдётся геометрия.
        let look = |c: &[&Node<'a>]| self.placed(x, y, c).or_else(|| self.styled(x, y, c)).or_else(|| self.painted(x, y, c, c.first()?));
        if let Some(w) = look(&chain) {
            return w;
        }
        if let Some(w) = self.under(x, y, &chain).and_then(|c| look(&c)) {
            return w;
        }
        // Середина плитки — за краем элемента, рисунок которого в неё заходит.
        for (i, j) in self.around(x, y) {
            let near = self.chain(i, j);
            if near.first().is_some_and(|t| t.s("p") != top.s("p") && t.ink(x, y))
                && let Some(w) = look(&near)
            {
                return w;
            }
        }
        self.loose(x, y, &chain, top).unwrap_or_else(|| self.ground(x, y, &chain, top))
    }

    /// Цвет фона или текста, которые видны в плитке, уже в стилях другой: рисование ни при чём.
    fn styled(&self, x: usize, y: usize, chain: &[&Node<'a>]) -> Option<Why> {
        let text = chain.iter().find(|n| n.lines().iter().any(|r| hits(*r, x, y, 0.0))).map(|n| (n, "color"));
        let ground = chain.iter().find(|n| n.has("bg") || n.has("im") || n.replaced()).filter(|n| !n.replaced()).map(|n| (n, "bg"));
        let (n, k, ours) = [text, ground].into_iter().flatten().find_map(|(n, k)| {
            let o = self.ours.get(n.s("p"))?;
            (o.s(k) != n.s(k)).then(|| (n, k, o.s(k)))
        })?;
        let detail = format!("{k}: {} → {ours}", n.s(k));
        let what = if self.dark { "тёмная схема: color-scheme и light-dark() не действуют" } else { "цвет в стилях другой" };
        Some(why(what, detail, n.s("n")))
    }

    fn around(&self, x: usize, y: usize) -> impl Iterator<Item = (usize, usize)> + use<> {
        let (w, h) = (self.pair.a.w, self.pair.a.h);
        [(x + TILE, y), (x.wrapping_sub(TILE), y), (x, y + TILE), (x, y.wrapping_sub(TILE))].into_iter().filter(move |(i, j)| *i < w && *j < h)
    }

    fn state(&self, x: usize, y: usize) -> &'static str {
        let (fa, fb) = (self.pair.a.range(x, y, TILE, TILE), self.pair.b.range(x, y, TILE, TILE));
        if fb <= FLAT && fa >= INK {
            "у untra пусто"
        } else if fa <= FLAT && fb >= INK {
            "у Chrome пусто"
        } else {
            "иначе"
        }
    }

    /// Геометрия элементов, которые рисуют в плитке. Предок, у которого разошлась только высота, картинку внутри себя
    /// не меняет: сдвиг засчитывается целиком, размер — лишь там, где коробки не накладываются.
    fn placed(&self, x: usize, y: usize, chain: &[&Node<'a>]) -> Option<Why> {
        for n in chain {
            let ours = self.ours.get(n.s("p"));
            if let Some((key, root)) = self.moved.get(n.s("p")) {
                let off = ours.is_none_or(|o| {
                    let (c, u) = (n.rect(), o.rect());
                    (0..2).any(|i| (c[i] - u[i]).abs() > geom::BOX_TOL_PX) || n.replaced() || hits(c, x, y, 0.0) != hits(u, x, y, 0.0)
                });
                if off {
                    return Some(self.moved_why(key, root));
                }
            }
            if n.ink(x, y) {
                if ours.is_none() {
                    return Some(why("элемент виден только в Chrome", n.s("t"), n.s("n")));
                }
                break;
            }
        }
        // То, что untra нарисовал здесь, а Chrome — в другом месте или нигде.
        let guest = self.ours.values().filter(|o| o.ink(x, y) && !chain.iter().any(|n| n.s("p") == o.s("p")));
        let deep = guest.max_by_key(|o| (o.s("p").matches('/').count(), o.s("p")))?;
        if let Some((key, root)) = self.moved.get(deep.s("p")) {
            let there = self.nodes.get(deep.s("p")).is_some_and(|c| c.ink(x, y));
            return (!there).then(|| self.moved_why(key, root));
        }
        (!self.nodes.contains_key(deep.s("p"))).then(|| why("элемент виден только у untra", deep.s("t"), deep.s("n")))
    }

    fn moved_why(&self, key: &str, root: &str) -> Why {
        let what = if key.contains(" у untra") { "разметка другая (элемента нет или он лишний)" } else { "геометрия: элемент сдвинут или другого размера" };
        why(what, key, self.nodes.get(root).map_or("", |r| r.s("n")))
    }

    /// Элемент на месте: что в нём нарисовано не так. От частного к общему.
    fn painted(&self, x: usize, y: usize, chain: &[&Node<'a>], top: &Node<'a>) -> Option<Why> {
        let state = self.state(x, y);
        let opacity = |n: &Node| n.0["op"].as_str().unwrap_or("1").to_string();
        if let Some((n, o)) = chain.iter().filter_map(|n| Some((n, self.ours.get(n.s("p"))?))).find(|(n, o)| opacity(n) != opacity(o)) {
            return Some(why("opacity другая (переход, анимация, показ по прокрутке)", format!("{} → {}", opacity(n), opacity(o)), n.s("n")));
        }
        if let Some(n) = self.clipped(x, y, chain, top) {
            return Some(why("clip-path", state, n.s("n")));
        }
        if let Some(w) = self.replaced(top, chain, state) {
            return Some(w);
        }
        if let Some(w) = self.pseudo(x, y, chain, state) {
            return Some(w);
        }
        for n in chain {
            for f in ["filter", "backdrop-filter", "mask", "mix-blend-mode"] {
                if n.fx(f) {
                    return Some(why("эффекты слоя (filter, mask, blend)", f, n.s("n")));
                }
            }
        }
        let outside = || self.nodes.values().filter(|n| n.corner(x, y) && Self::cut(n, x, y, top.s("p"))).min_by_key(|n| n.s("p"));
        if let Some(n) = chain.iter().copied().find(|n| n.corner(x, y)).or_else(outside) {
            return Some(why("скругление углов", format!("{} {state}", n.0["rad"]), n.s("n")));
        }
        if let Some(n) = chain.iter().find(|n| n.fx("background-clip: text") && hits(n.rect(), x, y, 0.0)) {
            return Some(why("background-clip: text", state, n.s("n")));
        }
        if let Some(w) = self.text(x, y, chain, state) {
            return Some(w);
        }
        if let Some(n) = chain.iter().take(3).find(|n| n.border(x, y)) {
            return Some(why("рамка", format!("{} {state}", n.0["bw"]), n.s("n")));
        }
        None
    }

    /// Признаки, у которых место на странице известно лишь примерно.
    fn loose(&self, x: usize, y: usize, chain: &[&Node<'a>], top: &Node<'a>) -> Option<Why> {
        let state = self.state(x, y);
        if let Some(n) = self.nodes.values().filter(|n| n.has("mark")).find(|n| hits(n.marker(), x, y, 0.0)) {
            return Some(why("маркер списка", state, n.s("n")));
        }
        if let Some(n) = self.nodes.values().filter(|n| (n.has("shadow") || n.has("outline")) && !n.has("text")).find(|n| hits(n.rect(), x, y, 40.0)) {
            return Some(why("тень или outline", n.s("shadow"), n.s("n")));
        }
        if matches!(top.s("t"), "input" | "select" | "textarea" | "button" | "progress" | "meter" | "option") {
            return Some(why("элемент формы", top.s("t"), top.s("n")));
        }
        // Коробка псевдоэлемента неизвестна (строчный или в потоке flex): он где-то в пределах своего элемента.
        for n in chain.iter().take(2).filter(|n| hits(n.rect(), x, y, 0.0)) {
            if let Some(p) = n.pseudos().find(|p| p["box"].is_null()) {
                return Some(pseudo_why(n, p, state));
            }
        }
        None
    }

    /// Ничего своего у элемента в этой плитке нет: остаётся фон под ней.
    fn ground(&self, x: usize, y: usize, chain: &[&Node<'a>], top: &Node<'a>) -> Why {
        let state = self.state(x, y);
        let flat = |p: &Picture| p.range(x, y, TILE, TILE) <= FLAT;
        // Сквозь прозрачные элементы виден фон ближайшего предка.
        for n in chain {
            if n.has("im") {
                let im = n.s("im");
                return if im == "gradient" { why("градиент фона", state, n.s("n")) } else { why("картинка фона", format!("{state}: {im}"), n.s("n")) };
            }
            if n.has("scroll") {
                return why("прокручиваемый блок", format!("{} {state}", n.0["scroll"]), n.s("n"));
            }
            if n.has("bg") {
                let ours = self.ours.get(n.s("p")).map_or("", |o| o.s("bg"));
                let kind = if ours == n.s("bg") { "цвет в стилях тот же" } else { "цвет в стилях другой" };
                let what = if flat(self.pair.a) && flat(self.pair.b) { "цвет фона или порядок слоёв" } else { UNKNOWN };
                return why(what, format!("{kind}, {state}"), n.s("n"));
            }
        }
        why(UNKNOWN, state, top.s("n"))
    }

    /// Коробка элемента здесь есть, а сверху — его предок: элемент в этом месте отрезан.
    fn cut(n: &Node, x: usize, y: usize, top: &str) -> bool {
        hits(n.rect(), x, y, 0.0) && n.s("p").strip_prefix(top).is_some_and(|r| r.starts_with('/'))
    }

    /// Плитка у края `clip-path`. В отрезанной части Chrome отдаёт элемент позади, поэтому она — внутри коробки
    /// элемента, но сверху его предок; край — где сосед уже отрезан. Внутри вырезанного рисунок от обрезки не зависит.
    fn clipped(&self, x: usize, y: usize, chain: &[&Node<'a>], top: &Node<'a>) -> Option<&Node<'a>> {
        if let Some(n) = chain.iter().find(|n| n.fx("clip-path")) {
            let edge = self.around(x, y).any(|(i, j)| self.chain(i, j).first().is_some_and(|t| Self::cut(n, i, j, t.s("p"))));
            if edge {
                return self.nodes.get(n.s("p"));
            }
        }
        self.nodes.values().filter(|n| n.fx("clip-path") && Self::cut(n, x, y, top.s("p"))).min_by_key(|n| n.s("p"))
    }

    /// Псевдоэлемент с известной коробкой: она задевает плитку. Под текстом — только когда через плитку проходит её край:
    /// сплошная подложка под буквами причиной не считается.
    fn pseudo(&self, x: usize, y: usize, chain: &[&Node<'a>], state: &str) -> Option<Why> {
        let text = chain.iter().any(|n| n.lines().iter().any(|r| hits(*r, x, y, 0.0)));
        let covers = |r: Rect| r[0] <= x as f64 && r[1] <= y as f64 && r[0] + r[2] >= (x + TILE) as f64 && r[1] + r[3] >= (y + TILE) as f64;
        chain.iter().find_map(|n| {
            let p = n.pseudos().find(|p| p["box"].is_array() && hits(rect(&p["box"]), x, y, 0.0) && !(text && covers(rect(&p["box"]))))?;
            Some(pseudo_why(n, p, state))
        })
    }

    fn replaced(&self, top: &Node<'a>, chain: &[&Node<'a>], state: &str) -> Option<Why> {
        let ours = self.ours.get(top.s("p"));
        let name = top.s("n");
        Some(match top.s("t") {
            "img" | "picture" => {
                let (c, u) = (&top.0["res"], ours.map_or(&Value::Null, |o| &o.0["res"]));
                let loaded = |v: &Value| v[0] == true && v[1].as_f64().is_some_and(|w| w > 0.0);
                let ext = c[2].as_str().unwrap_or("");
                match (loaded(c), loaded(u)) {
                    (true, false) => why("картинка не загружена у untra", ext, name),
                    (false, true) => why("картинка не загружена у Chrome", ext, name),
                    _ if state == "у untra пусто" => why("картинка загружена, но не нарисована", ext, name),
                    _ => why("картинка нарисована иначе", format!("{ext} {state}"), name),
                }
            }
            "video" => why("видео", format!("{} {state}", top.0["res"]), name),
            "iframe" => why("iframe", state, name),
            "canvas" => why("canvas", state, name),
            _ => {
                let svg = chain.iter().find(|n| n.s("t") == "svg")?;
                why("SVG в разметке", format!("{} {state}", top.s("t")), svg.s("n"))
            }
        })
    }

    fn text(&self, x: usize, y: usize, chain: &[&Node<'a>], state: &str) -> Option<Why> {
        // Хвосты букв и подчёркивание выходят за коробку строки.
        let n = chain.iter().find(|n| n.lines().iter().any(|r| hits(*r, x, y, 2.0)))?;
        let name = n.s("n");
        let ours = self.ours.get(n.s("p"));
        if let Some(o) = ours {
            if o.s("font") != n.s("font") {
                return Some(why("шрифт в стилях другой", format!("{} → {}", n.s("font"), o.s("font")), name));
            }
            let (c, u) = (n.lines(), o.lines());
            if c.len() != u.len() || c.iter().zip(&u).any(|(p, q)| (0..4).any(|i| (p[i] - q[i]).abs() > 1.0)) {
                return Some(why("строки текста: перенос или ширина", font(n), name));
            }
        }
        if chain.iter().any(|n| n.has("line")) && self.line(x, y) {
            return Some(why("подчёркивание", chain.iter().find(|n| n.has("line")).map_or("", |n| n.s("line")), name));
        }
        Some(match state {
            "у untra пусто" => why("текст не нарисован", font(n), name),
            "у Chrome пусто" => why("текст там, где у Chrome его нет", font(n), name),
            _ if self.pair.gray(x, y) => why("сглаживание текста: ClearType у Chrome, серое у untra", font(n), name),
            _ => {
                let shift = (-1..=1).flat_map(|dy| (-1..=1).map(move |dx| (dx, dy))).find(|&(dx, dy)| (dx, dy) != (0, 0) && self.pair.near(x, y, dx, dy));
                match shift {
                    Some((dx, dy)) => why("текст сдвинут на 1 px", format!("({dx}, {dy}) {}", font(n)), name),
                    None => why("начертание букв", font(n), name),
                }
            }
        })
    }

    /// У одной стороны через плитку идёт сплошная строка своего цвета, у другой на её месте такой нет.
    fn line(&self, x: usize, y: usize) -> bool {
        let row = |p: &Picture, j: usize| j < p.h && p.range(x, j, TILE, 1) <= INK && y > 0 && {
            let far = |k: usize| (0..3).any(|c| p.rgb[j * p.w + x][c].abs_diff(p.rgb[k * p.w + x][c]) >= 30);
            far(j - 1) || (j + 1 < p.h && far(j + 1))
        };
        (y..y + TILE).any(|j| row(self.pair.a, j) != row(self.pair.b, j))
    }
}

/// Первопричины геометрии по пути: и сами промахи, и всё, что `geom why` свёл к ним.
fn moved(chrome: &Value, untra: &Value) -> Result<HashMap<String, (String, String)>, String> {
    let (want, got) = (geom::parse_elems(&chrome["box"]["elements"], "Chrome")?, geom::parse_elems(&untra["box"]["elements"], "untra")?);
    let props: Vec<String> = chrome["style"]["props"].as_array().into_iter().flatten().filter_map(|p| p.as_str().map(str::to_string)).collect();
    let styles = |v: &Value| -> HashMap<String, Vec<String>> {
        let text = |a: &Value| a.as_array().into_iter().flatten().map(|x| x.as_str().unwrap_or("").to_string()).collect();
        v["style"]["elements"].as_array().into_iter().flatten().filter_map(|e| Some((e[0].as_str()?.to_string(), text(&e[2])))).collect()
    };
    // Строчный элемент без своей коробки и нулевые размеры на картинке не видны.
    let seen = |e: &Elem| e.rect[2] > 0.0 && e.rect[3] > 0.0;
    let misses: Vec<_> = geom::compare(&want, &got).miss.into_iter().filter(|m| m.want.is_some()).collect();
    let causes = page_causes(&want, &got, &props, &styles(chrome), &styles(untra), &misses);
    let visible: BTreeSet<&str> = want.iter().filter(|e| seen(e)).map(|e| e.path.as_str()).collect();
    Ok(misses.iter().zip(causes).filter(|(m, _)| visible.contains(m.path.as_str())).map(|(m, c)| (m.path.clone(), (c.key, c.root))).collect())
}

// ---------- страница ----------

/// Плитки одной причины: сколько, самая большая связная область, подробности и элементы.
#[derive(Default)]
struct Found {
    tiles: BTreeSet<(usize, usize)>,
    details: BTreeMap<String, usize>,
    nodes: BTreeMap<String, usize>,
}

fn often(m: &BTreeMap<String, usize>) -> String {
    m.iter().max_by_key(|(_, n)| **n).map_or(String::new(), |(k, _)| k.clone())
}

/// Прямоугольник самой большой связной группы плиток: x, y, ширина, высота в px.
fn largest(tiles: &BTreeSet<(usize, usize)>) -> [usize; 4] {
    let (mut left, mut best) = (tiles.clone(), Vec::new());
    while let Some(first) = left.pop_first() {
        let (mut group, mut i) = (vec![first], 0);
        while let Some(&(x, y)) = group.get(i) {
            for (nx, ny) in [(x + TILE, y), (x.wrapping_sub(TILE), y), (x, y + TILE), (x, y.wrapping_sub(TILE))] {
                if left.remove(&(nx, ny)) {
                    group.push((nx, ny));
                }
            }
            i += 1;
        }
        if group.len() > best.len() {
            best = group;
        }
    }
    let side = |f: fn(&(usize, usize)) -> usize| (best.iter().map(f).min().unwrap_or(0), best.iter().map(f).max().map_or(0, |m| m + TILE));
    let ((l, r), (t, b)) = (side(|p| p.0), side(|p| p.1));
    [l, t, r - l, b - t]
}

#[derive(Default)]
struct ViewScore {
    total: usize,
    same: usize,
    exact: usize,
    /// Плитки, которые движутся в самом Chrome.
    alive: usize,
    found: BTreeMap<String, Found>,
}

fn score(shots: [&Picture; 2], ours: &Picture, chrome: &Value, untra: &Value) -> Result<ViewScore, String> {
    let (pair, still) = (Pair::new(shots[0], ours)?, Pair::new(shots[0], shots[1])?);
    let judge = Judge::new(&pair, chrome, untra, moved(chrome, untra)?);
    let mut s = ViewScore::default();
    for (x, y) in pair.tiles() {
        if still.off(x, y) {
            s.alive += 1;
            continue;
        }
        s.total += 1;
        if !pair.off(x, y) {
            s.same += 1;
            s.exact += usize::from(pair.a.cut(x, y, TILE, TILE).eq(pair.b.cut(x, y, TILE, TILE)));
            continue;
        }
        let w = judge.cause(x, y);
        let f = s.found.entry(w.what).or_default();
        f.tiles.insert((x, y));
        *f.details.entry(w.detail).or_default() += 1;
        *f.nodes.entry(w.node).or_default() += 1;
    }
    Ok(s)
}

struct Page {
    site: Site,
    dir: PathBuf,
    own: bool,
}

struct Shot {
    settle: u64,
    views: Vec<([Vec<u8>; 2], Value)>,
}

fn probe(hits: bool) -> String {
    format!("{{box: JSON.parse({BOX_JS}), style: JSON.parse({STYLE_JS}), paint: ({PAINT_JS})({hits})}}")
}

/// Условия снимка: архив, скрипты, шаги, платформа.
fn key(dir: &Path) -> Result<String, String> {
    let mut all = std::fs::read(dir.join("archive.json")).map_err(|e| format!("{}: {e}", dir.display()))?;
    // Тело главной страницы своей записи меняется без следа в archive.json.
    all.extend(std::fs::read(dir.join("b/0")).unwrap_or_default());
    all.extend(format!("{}{VIEWS:?}{}", probe(true), collect::gate_platform()).bytes());
    Ok(collect::sha_hex(&all))
}

fn chrome_dir(p: &Page) -> Result<PathBuf, String> {
    Ok(Path::new(BASE).join(format!("chrome-{}-{}", collect::cfg()?.version, collect::gate_platform())).join(&p.site.name))
}

/// Снимка Chrome в хранилище нет, а снимать не велено (`--stored`).
const ABSENT: &str = "нет снимка Chrome";

/// Съёмщик: поменялся — прежнее снятое не годится.
const SHOOTER: &str = include_str!("sites/show.rs");

/// Условия снимка untra: бинарник, профиль, шрифты, съёмщик и то же, что у Chrome.
fn ours_key(p: &Page, what: &str) -> Result<String, String> {
    static BIN: std::sync::OnceLock<Result<String, String>> = std::sync::OnceLock::new();
    let bin = BIN.get_or_init(|| {
        let mut all = String::new();
        for f in [crate::untra_bin(), collect::ref_profile()] {
            all += &collect::sha_hex(&std::fs::read(&f).map_err(|e| format!("{}: {e}", f.display()))?);
        }
        Ok(all + &std::env::var("UNTRA_FONTS_DIR").unwrap_or_default())
    });
    Ok(collect::sha_hex(format!("{}{}{what}{SHOOTER}", bin.clone()?, key(&p.dir)?).as_bytes()))
}

/// Снятое раньше при тех же условиях `key` или новый съём. Метка пишется последней, с отпечатками файлов: оборванный съём и
/// файлы, переписанные чужим прогоном, не засчитываются.
fn keep(dir: &Path, mark: &str, key: &str, fresh: bool, shoot: impl FnOnce() -> Result<Vec<(String, Vec<u8>)>, String>) -> Result<Vec<Vec<u8>>, String> {
    let at = dir.join(mark);
    let old: Value = std::fs::read(&at).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    if !fresh && old["key"] == key {
        let load = |f: &Value| std::fs::read(dir.join(f[0].as_str()?)).ok().filter(|b| f[1] == collect::sha_hex(b));
        if let Some(all) = old["files"].as_array().and_then(|v| v.iter().map(load).collect::<Option<Vec<_>>>()) {
            return Ok(all);
        }
    }
    let files = shoot()?;
    let fail = |f: &Path, e: std::io::Error| format!("{}: {e}", f.display());
    std::fs::create_dir_all(dir).map_err(|e| fail(dir, e))?;
    if at.exists() {
        std::fs::remove_file(&at).map_err(|e| fail(&at, e))?;
    }
    for (name, b) in &files {
        std::fs::write(dir.join(name), b).map_err(|e| fail(&dir.join(name), e))?;
    }
    let list: Vec<Value> = files.iter().map(|(n, b)| serde_json::json!([n, collect::sha_hex(b)])).collect();
    std::fs::write(&at, serde_json::json!({"key": key, "files": list}).to_string()).map_err(|e| fail(&at, e))?;
    Ok(files.into_iter().map(|f| f.1).collect())
}

fn chrome(p: &Page, fresh: bool, stored: bool) -> Result<Shot, String> {
    let dir = chrome_dir(p)?;
    let key = key(&p.dir)?;
    let file = |v: &str, k: &str| dir.join(format!("{v}{k}"));
    let read = |f: PathBuf| std::fs::read(&f).map_err(|e| format!("{}: {e}", f.display()));
    let write = |f: PathBuf, b: &[u8]| std::fs::write(&f, b).map_err(|e| format!("{}: {e}", f.display()));
    if fresh || std::fs::read_to_string(dir.join("key")).ok().as_deref() != Some(&key) {
        if stored {
            return Err(ABSENT.into());
        }
        let _ = std::fs::remove_file(dir.join("key"));
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let (settle, views) = show::chrome_views(&p.site, &p.dir, &VIEWS.map(|v| v.1), &probe(true))?;
        for ((name, _), v) in VIEWS.iter().zip(&views) {
            write(file(name, ".png"), &v.shots[0])?;
            write(file(name, "-2.png"), &v.shots[1])?;
            write(file(name, ".json"), v.probe.to_string().as_bytes())?;
        }
        write(dir.join("settle"), settle.to_string().as_bytes())?;
        write(dir.join("key"), key.as_bytes())?;
    }
    let mut views = Vec::new();
    for (name, _) in VIEWS {
        let probe = serde_json::from_slice(&read(file(name, ".json"))?).map_err(|e| format!("{name}: {e}"))?;
        views.push(([read(file(name, ".png"))?, read(file(name, "-2.png"))?], probe));
    }
    let settle = String::from_utf8_lossy(&read(dir.join("settle"))?).parse().map_err(|e| format!("settle: {e}"))?;
    Ok(Shot { settle, views })
}

fn page(p: &Page, shot: &Shot, fresh: bool) -> Result<Vec<ViewScore>, String> {
    let dir = Path::new(BASE).join("untra").join(&p.site.name);
    let view = geom::box_view()?;
    VIEWS
        .iter()
        .zip(&shot.views)
        .map(|((name, step), (png, chrome))| {
            let key = ours_key(p, &format!("{name}|{step}|{}|{}", shot.settle, probe(false)))?;
            let files = keep(&dir, &format!("{name}-key"), &key, fresh, || {
                let (untra, ours) = show::untra_view(&p.site, &p.dir, shot.settle, step, &probe(false))?;
                Ok(vec![(format!("{name}.png"), ours), (format!("{name}.json"), untra.to_string().into_bytes())])
            });
            let files = files.map_err(|e| format!("{name}: {e}"))?;
            let (ours, untra): (_, Value) = (&files[0], serde_json::from_slice(&files[1]).map_err(|e| format!("{name}: {e}"))?);
            for (who, v) in [("Chrome", chrome), ("untra", &untra)] {
                geom::parse_box(&v["box"].to_string(), view, who)?;
            }
            let pic = |b: &[u8]| Picture::decode(b).map_err(|e| format!("{name}: {e}"));
            score([&pic(&png[0])?, &pic(&png[1])?], &pic(ours)?, chrome, &untra).map_err(|e| format!("{name}: {e}"))
        })
        .collect()
}

// ---------- отчёт ----------

struct Done {
    name: String,
    own: bool,
    views: Result<Vec<ViewScore>, String>,
    /// Вся страница; `None` — не снималась.
    full: Option<Result<full::Full, String>>,
}

fn pct(n: usize, of: usize) -> f64 {
    if of == 0 { 0.0 } else { n as f64 * 100.0 / of as f64 }
}

struct Row {
    what: String,
    sites: BTreeSet<String>,
    own: BTreeSet<String>,
    tiles: usize,
    details: BTreeMap<String, usize>,
    /// Плиток, страница, вид, область, элемент.
    spots: Vec<(usize, String, [usize; 4], String)>,
    /// Причина вида «вся страница»: её плитки в доли первых двух видов не входят.
    full: bool,
}

impl Row {
    fn new(what: &str, full: bool) -> Row {
        Row { what: what.into(), sites: BTreeSet::new(), own: BTreeSet::new(), tiles: 0, details: BTreeMap::new(), spots: Vec::new(), full }
    }
}

/// Причины по числу затронутых сайтов, затем по площади.
fn rank(done: &[Done]) -> Vec<Row> {
    let mut rows: BTreeMap<String, Row> = BTreeMap::new();
    for d in done {
        let mut on_page: BTreeMap<String, usize> = BTreeMap::new();
        for ((view, _), v) in VIEWS.iter().zip(d.views.iter().flatten()) {
            for (what, f) in &v.found {
                *on_page.entry(what.clone()).or_default() += f.tiles.len();
                let r = rows.entry(what.clone()).or_insert_with(|| Row::new(what, false));
                r.tiles += f.tiles.len();
                for (k, n) in &f.details {
                    *r.details.entry(k.clone()).or_default() += n;
                }
                r.spots.push((f.tiles.len(), format!("{} {view}", d.name), largest(&f.tiles), often(&f.nodes)));
            }
        }
        if let Some(Ok(f)) = &d.full {
            let theme = f.count.theme.iter().map(|m| (full::THEME.to_string(), m));
            for (what, m) in f.count.miss.iter().map(|m| (full::cause(m), m)).chain(theme) {
                *on_page.entry(what.clone()).or_default() += m.tiles.len();
                let r = rows.entry(what.clone()).or_insert_with(|| Row::new(&what, true));
                r.tiles += m.tiles.len();
                *r.details.entry(m.label.clone()).or_default() += m.tiles.len();
                r.spots.push((m.tiles.len(), format!("{} вся", d.name), m.at, m.node.clone()));
            }
            if f.beyond > 0 {
                let sizes = format!("Chrome {}, untra {}", f.size[0][1], f.size[1][1]);
                *on_page.entry(full::BEYOND.into()).or_default() += f.beyond;
                let r = rows.entry(full::BEYOND.into()).or_insert_with(|| Row::new(full::BEYOND, true));
                r.tiles += f.beyond;
                *r.details.entry(sizes.clone()).or_default() += f.beyond;
                r.spots.push((f.beyond, format!("{} вся", d.name), [0; 4], sizes));
            }
        }
        for (what, _) in on_page.into_iter().filter(|(_, n)| *n >= TOUCHED) {
            if let Some(r) = rows.get_mut(&what) {
                if d.own { &mut r.own } else { &mut r.sites }.insert(d.name.clone());
            }
        }
    }
    let mut v: Vec<Row> = rows.into_values().collect();
    v.sort_by_key(|r| std::cmp::Reverse((r.sites.len(), r.own.len(), r.tiles)));
    for r in &mut v {
        r.spots.sort_by_key(|s| std::cmp::Reverse(s.0));
    }
    v
}

fn details(r: &Row, n: usize) -> String {
    let mut d: Vec<_> = r.details.iter().filter(|(k, _)| !k.is_empty()).collect();
    d.sort_by_key(|(_, n)| std::cmp::Reverse(**n));
    d.iter().take(n).map(|(k, c)| format!("{} — {c}", geom::short(k, 90))).collect::<Vec<_>>().join("; ")
}

fn sum(d: &Done, f: fn(&ViewScore) -> usize) -> usize {
    d.views.iter().flatten().map(f).sum()
}

fn report(done: &[Done]) -> (String, Vec<Row>) {
    let rows = rank(done);
    let off: usize = rows.iter().filter(|r| !r.full).map(|r| r.tiles).sum();
    let sites = done.iter().filter(|d| !d.own && d.views.is_ok()).count();
    let mut t = format!("# show-score: окно untra против Chrome\n\nСайтов {sites}, своих страниц {}. Причины — по числу сайтов, где их не меньше {TOUCHED} плиток {TILE}×{TILE}.\n\n", done.iter().filter(|d| d.own && d.views.is_ok()).count());
    t += "| # | причина | сайтов | своих | доля расхождения | подробности (плиток) | примеры: страница вид x,y ш×в элемент |\n|---|---|---|---|---|---|---|\n";
    for (i, r) in rows.iter().enumerate() {
        let spots = r.spots.iter().take(4).map(|(_, p, a, n)| format!("{p} {},{} {}×{} `{n}`", a[0], a[1], a[2], a[3])).collect::<Vec<_>>().join("; ");
        t += &format!("| {} | {} | {} | {} | {} | {} | {} |\n", i + 1, r.what, r.sites.len(), r.own.len(), if r.full { format!("вся страница, плиток {}", r.tiles) } else { format!("{:.1} %", pct(r.tiles, off)) }, details(r, 3).replace('|', "/"), spots.replace('|', "/"));
    }
    t += "\n| страница | совпало | из них точно | движется в Chrome | главная причина |\n|---|---|---|---|---|\n";
    let mut order: Vec<&Done> = done.iter().collect();
    order.sort_by(|a, b| {
        let f = |d: &Done| pct(sum(d, |v| v.same), sum(d, |v| v.total));
        f(a).total_cmp(&f(b))
    });
    for d in order {
        match &d.views {
            Err(e) => t += &format!("| {} | не снята: {} | | | |\n", d.name, e.replace('|', "/")),
            Ok(v) => {
                let total = sum(d, |v| v.total);
                let mut by: BTreeMap<&str, usize> = BTreeMap::new();
                for (k, f) in v.iter().flat_map(|v| &v.found) {
                    *by.entry(k).or_default() += f.tiles.len();
                }
                let main = by.iter().max_by_key(|(_, n)| **n).map_or(String::new(), |(k, n)| format!("{k} {:.1} %", pct(*n, total)));
                t += &format!("| {} | {:.1} % | {:.1} % | {:.1} % | {main} |\n", d.name, pct(sum(d, |v| v.same), total), pct(sum(d, |v| v.exact), total), pct(sum(d, |v| v.alive), total + sum(d, |v| v.alive)));
            }
        }
    }
    t += &full::report(done);
    (t, rows)
}

// ---------- запуск ----------

struct Args {
    names: Vec<String>,
    fresh: bool,
    /// Только снять Chrome, без untra.
    shoot: bool,
    /// Поверка счётчика «не нарисовано» на Chrome, без untra.
    check: bool,
    /// Счёт по тому, что уже снято в Chrome; сам он не запускается.
    stored: bool,
    jobs: usize,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut a = Args { names: Vec::new(), fresh: false, shoot: false, check: false, stored: false, jobs: JOBS };
    let mut it = args.iter();
    while let Some(x) = it.next() {
        match x.as_str() {
            "--fresh" => a.fresh = true,
            "--shoot" => a.shoot = true,
            "--check" => a.check = true,
            "--stored" => a.stored = true,
            "--jobs" => a.jobs = it.next().and_then(|n| n.parse().ok()).filter(|n| *n > 0).ok_or("--jobs без числа")?,
            f if f.starts_with('-') => return Err(format!("неизвестный аргумент {f}; ./x show-score [страница…] [--fresh] [--shoot] [--check] [--stored] [--jobs N]")),
            n => a.names.push(n.into()),
        }
    }
    Ok(a)
}

fn pages(names: &[String]) -> Result<Vec<Page>, String> {
    let mut v = Vec::new();
    for site in load_sites()?.into_iter().filter(|s| s.skip.is_none()) {
        v.push(Page { dir: show::archive_dir(&site), site, own: false });
    }
    let dir = root().join(PAGES);
    let mut own: Vec<PathBuf> = std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "html")).collect();
    own.sort();
    for f in own {
        let name = f.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let html = std::fs::read(&f).map_err(|e| format!("{}: {e}", f.display()))?;
        let dir = Path::new(BASE).join("own").join(&name);
        v.push(Page { site: show::own_site(&name, &html, &dir)?, dir, own: true });
    }
    if let Some(n) = names.iter().find(|n| !v.iter().any(|p| p.site.name == **n)) {
        return Err(format!("нет страницы {n}"));
    }
    Ok(v)
}

/// `None` — снимка Chrome нет, а снимать не велено.
fn measure(p: &Page, a: &Args, one: &std::sync::Mutex<()>) -> Option<Done> {
    // Chrome — по одному: под нагрузкой он отвечает десятки секунд.
    let shot = {
        let _turn = one.lock();
        (chrome(p, a.fresh, a.stored), full::chrome(p, a.fresh, a.stored))
    };
    if [shot.0.as_ref().err(), shot.1.as_ref().err()].into_iter().flatten().any(|e| e == ABSENT) {
        return None;
    }
    let of = |e: String| format!("Chrome: {e}");
    let (shot, whole) = (shot.0.map_err(of), shot.1.map_err(of));
    let views = shot.and_then(|s| if a.shoot { Ok(Vec::new()) } else { page(p, &s, a.fresh) });
    let full = match whole {
        Ok(_) if a.shoot => None,
        w => Some(w.and_then(|(settle, v)| full::page(p, settle, &v, a.fresh))),
    };
    let line = match &views {
        Ok(_) if a.shoot => "снята".into(),
        Ok(v) => format!("{:.1} %", pct(v.iter().map(|v| v.same).sum(), v.iter().map(|v| v.total).sum())),
        Err(e) => e.clone(),
    };
    let whole = match &full {
        None => String::new(),
        Some(Ok(f)) => format!("; вся страница {:.1} %, не нарисовано {}", pct(f.same, f.total), f.count.miss.len()),
        Some(Err(e)) => format!("; вся страница: {e}"),
    };
    eprintln!("show-score: {} {line}{whole}", p.site.name);
    Some(Done { name: p.site.name.clone(), own: p.own, views, full })
}

/// Чего в прогоне нет: не названо или не снято в Chrome.
fn missing(all: &[String], done: &[Done]) -> String {
    let left: Vec<&str> = all.iter().map(String::as_str).filter(|n| !done.iter().any(|d| d.name == *n)).collect();
    if left.is_empty() { String::new() } else { format!("не измерено страниц {} из {}: {}", left.len(), all.len(), left.join(", ")) }
}

pub fn gate(out: &mut Out, args: &[String]) -> bool {
    let list = parse(args).and_then(|a| Ok((pages(&a.names)?, a)));
    let (list, a) = match list {
        Ok(x) => x,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    let all: Vec<String> = list.iter().map(|p| p.site.name.clone()).collect();
    let list: Vec<Page> = list.into_iter().filter(|p| a.names.is_empty() || a.names.contains(&p.site.name)).collect();
    if a.check {
        // Без имён — только страница поверки: полный набор снимался бы второй раз.
        let list = if a.names.is_empty() && !a.stored { Vec::new() } else { list };
        return match full::check(&list, a.stored) {
            Ok((lines, ok)) => {
                lines.into_iter().for_each(|l| out.line(l));
                ok
            }
            Err(e) => {
                out.line(format!("поверка: {e}"));
                false
            }
        };
    }
    let (next, one, done) = (std::sync::atomic::AtomicUsize::new(0), std::sync::Mutex::new(()), std::sync::Mutex::new(Vec::new()));
    let file = Path::new(BASE).join("report.md");
    std::thread::scope(|t| {
        for _ in 0..a.jobs {
            t.spawn(|| {
                while let Some(p) = list.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    let Some(d) = measure(p, &a, &one) else { continue };
                    // Отчёт пишется после каждой страницы: оборванный прогон не теряет снятого.
                    if let Ok(mut done) = done.lock() {
                        done.push(d);
                        if a.shoot {
                            continue;
                        }
                        let _ = std::fs::write(&file, format!("{}\n{}\n", report(&done).0, missing(&all, &done)));
                    }
                }
            });
        }
    });
    let done = done.into_inner().unwrap_or_default();
    let failed: Vec<&Done> = done.iter().filter(|d| d.views.is_err()).collect();
    for d in failed.iter().take(15) {
        out.line(format!("{}: не снята: {}", d.name, geom::short(d.views.as_ref().err().map_or("", |e| e), 200)));
    }
    let half: Vec<(&str, &String)> = done.iter().filter_map(|d| Some((d.name.as_str(), d.full.as_ref()?.as_ref().err()?))).collect();
    for (name, e) in half.iter().take(15) {
        out.line(format!("{name}: вся страница не снята: {}", geom::short(e, 200)));
    }
    let ok = failed.is_empty() && half.is_empty() && done.len() == list.len() && !full::silent(&done);
    if a.shoot {
        out.line(format!("show-score: Chrome снят, страниц {}", done.len() - failed.len()));
        return ok;
    }
    let (_, rows) = report(&done);
    let (same, total) = done.iter().fold((0, 0), |s, d| (s.0 + sum(d, |v| v.same), s.1 + sum(d, |v| v.total)));
    out.line(format!("show-score: страниц {}, совпало {:.1} % площади; {}", done.len(), pct(same, total), file.display()));
    if let Some(l) = full::summary(&done) {
        out.line(l);
    }
    let left = missing(&all, &done);
    if !left.is_empty() {
        out.line(left);
    }
    for (i, r) in rows.iter().take(TOP).enumerate() {
        out.line(format!("{}. {} — сайтов {}, своих {}, плиток {}: {}", i + 1, r.what, r.sites.len(), r.own.len(), r.tiles, geom::short(&details(r, 1), 90)));
    }
    ok
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use serde_json::json;

    use super::*;

    const S: usize = 24;

    fn paint(f: impl Fn(usize, usize) -> [u8; 3]) -> Picture {
        Picture { w: S, h: S, rgb: (0..S * S).map(|i| f(i % S, i / S)).collect() }
    }

    #[test]
    fn only_whole_and_untouched_shots_are_reused() {
        let dir = std::env::temp_dir().join(format!("untra-show-score-keep-{}", std::process::id()));
        let count = std::cell::Cell::new(0);
        let shoot = |b: &'static [u8]| {
            let count = &count;
            move || {
                count.set(count.get() + 1);
                Ok(vec![("a.png".to_string(), b.to_vec()), ("b.json".to_string(), b"{}".to_vec())])
            }
        };
        let take = |key: &str, fresh: bool, b: &'static [u8]| keep(&dir, "mark", key, fresh, shoot(b)).unwrap()[0].clone();
        assert_eq!((take("1", false, b"x"), take("1", false, b"y"), count.get()), (b"x".to_vec(), b"x".to_vec(), 1), "снятое не переснимается");
        assert_eq!((take("2", false, b"y"), count.get()), (b"y".to_vec(), 2), "другой бинарник или съёмщик");
        std::fs::write(dir.join("a.png"), b"z").unwrap();
        assert_eq!((take("2", false, b"y"), count.get()), (b"y".to_vec(), 3), "файл переписан чужим прогоном");
        std::fs::remove_file(dir.join("b.json")).unwrap();
        assert_eq!((take("2", false, b"y"), count.get()), (b"y".to_vec(), 4), "недоснятое");
        assert_eq!((take("2", true, b"y"), count.get()), (b"y".to_vec(), 5), "--fresh");
        assert!(keep(&dir, "mark", "3", false, || Err("сбой".into())).is_err());
        assert_eq!((take("2", false, b"y"), count.get()), (b"y".to_vec(), 5), "сбой другого съёма снятое не портит");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn white() -> Picture {
        paint(|_, _| [255; 3])
    }

    /// PNG, где строка `j` закодирована фильтром `j % 5`.
    pub(super) fn encode(p: &Picture, bpp: usize) -> Vec<u8> {
        let bytes: Vec<Vec<u8>> = p.rgb.chunks(p.w).map(|r| r.iter().flat_map(|c| [c[0], c[1], c[2], 255].into_iter().take(bpp).collect::<Vec<_>>()).collect()).collect();
        let mut raw = Vec::new();
        for (j, row) in bytes.iter().enumerate() {
            raw.push((j % 5) as u8);
            for i in 0..row.len() {
                let a = if i >= bpp { row[i - bpp] } else { 0 };
                let b = if j > 0 { bytes[j - 1][i] } else { 0 };
                let c = if i >= bpp && j > 0 { bytes[j - 1][i - bpp] } else { 0 };
                let base = match j % 5 {
                    0 => 0,
                    1 => a,
                    2 => b,
                    3 => u16::midpoint(u16::from(a), u16::from(b)) as u8,
                    _ => paeth(a, b, c),
                };
                raw.push(row[i].wrapping_sub(base));
            }
        }
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        z.write_all(&raw).unwrap();
        let mut head = Vec::new();
        head.extend((p.w as u32).to_be_bytes());
        head.extend((p.h as u32).to_be_bytes());
        head.extend([8, if bpp == 3 { 2 } else { 6 }, 0, 0, 0]);
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        for (name, body) in [(b"IHDR", head), (b"IDAT", z.finish().unwrap()), (b"IEND", Vec::new())] {
            png.extend((body.len() as u32).to_be_bytes());
            png.extend(name);
            png.extend(body);
            png.extend([0; 4]);
        }
        png
    }

    #[test]
    fn png_with_every_filter_decodes_and_a_cut_one_does_not() {
        let p = paint(|x, y| [(x * 11 + y * 3) as u8, (x * y) as u8, (y * 7) as u8]);
        for bpp in [3, 4] {
            let png = encode(&p, bpp);
            let got = Picture::decode(&png).unwrap();
            assert_eq!((got.w, got.h), (S, S));
            assert!(got.rgb == p.rgb, "bpp {bpp}");
            assert_eq!(Picture::decode(&png[..png.len() - 40]).err().as_deref(), Some("PNG оборван"));
        }
        assert!(Picture::decode(b"GIF89a").is_err());
    }

    fn off(a: &Picture, b: &Picture) -> usize {
        let p = Pair::new(a, b).unwrap();
        p.tiles().filter(|(x, y)| p.off(*x, *y)).count()
    }

    #[test]
    fn tolerance_passes_antialiasing_and_catches_real_differences() {
        // Вертикальный край на доле пикселя `part` столбца 12.
        let edge = |part: f64| paint(move |x, _| [if x < 12 { 0 } else if x == 12 { (255.0 * part) as u8 } else { 255 }; 3]);
        assert_eq!(off(&edge(0.5), &edge(0.5)), 0);
        assert_eq!(off(&edge(0.5), &edge(0.75)), 0, "четверть пикселя — сглаживание");
        assert!(off(&edge(0.0), &edge(1.0)) > 0, "целый пиксель — уже нет");
        // Линия в 1 px, в том числе бледная.
        let line = |v: u8| paint(move |_, y| if y == 12 { [v; 3] } else { [255; 3] });
        assert_eq!(off(&white(), &line(0)), 3);
        assert_eq!(off(&white(), &line(235)), 3, "бледная линия на пустом месте");
        // Сплошной цвет: разница видна с пяти уровней.
        let flat = |v: u8| paint(move |_, _| [v; 3]);
        assert_eq!(off(&white(), &flat(252)), 0);
        assert_eq!(off(&white(), &flat(250)), 9);
        assert!(Pair::new(&white(), &Picture { w: 8, h: 8, rgb: vec![[0; 3]; 64] }).is_err());
    }

    /// Страница 24×24 из одного элемента под всеми плитками.
    fn side(el: &Value) -> Value {
        let mut el = el.clone();
        el["p"] = json!("0");
        el["n"] = json!("x");
        json!({"paint": {"els": [el], "at": vec![0; 9], "bar": [0, 0], "scroll": [0, 0]}})
    }

    fn cause(a: &Picture, b: &Picture, chrome: &Value, untra: &Value, moved: &[(&str, &str)]) -> String {
        let pair = Pair::new(a, b).unwrap();
        let moved = moved.iter().map(|(p, k)| ((*p).to_string(), ((*k).to_string(), (*p).to_string()))).collect();
        Judge::new(&pair, chrome, untra, moved).cause(8, 8).what
    }

    #[test]
    fn cause_follows_what_the_element_paints() {
        let r = json!([0, 0, 24, 24]);
        // Половина плиток занята рисунком: «пустым окном» это не считается.
        let ink = paint(|x, y| if y >= 8 && (x + y) % 3 == 0 { [0; 3] } else { [255; 3] });
        let (w, i) = (white(), ink);
        let bar = paint(|x, _| if x < 4 { [9; 3] } else { [255; 3] });
        let of = |el: Value| cause(&i, &bar, &side(&el), &side(&el), &[]);
        assert_eq!(of(json!({"t": "canvas", "r": r})), "canvas");
        assert_eq!(of(json!({"t": "div", "r": r, "fx": ["filter"]})), "эффекты слоя (filter, mask, blend)");
        assert_eq!(of(json!({"t": "div", "r": r, "rad": [[12, 12], [0, 0], [0, 0], [0, 0]]})), "скругление углов");
        // За скруглением Chrome отдаёт предка; дуга до плитки не достаёт — причина другая.
        let behind = |rad: Value| {
            let v = json!({"paint": {"els": [{"p": "0", "t": "body", "n": "b", "r": r}, {"p": "0/0", "t": "div", "n": "d", "r": r, "rad": [rad, [0, 0], [0, 0], [0, 0]]}], "at": vec![0; 9], "bar": [0, 0], "scroll": [0, 0]}});
            cause(&i, &bar, &v, &v, &[])
        };
        assert_eq!(behind(json!([12, 12])), "скругление углов");
        assert_eq!(behind(json!([4, 12])), UNKNOWN);
        assert_eq!(of(json!({"t": "div", "r": r, "bw": [9, 0, 0, 0]})), "рамка");
        assert_eq!(of(json!({"t": "div", "r": r, "bw": [2, 0, 0, 0], "im": "gradient"})), "градиент фона", "рамка в 2 px до плитки не достаёт");
        assert_eq!(of(json!({"t": "div", "r": r, "im": "url a.png"})), "картинка фона");
        assert_eq!(of(json!({"t": "div", "r": r})), UNKNOWN);
        assert_eq!(of(json!({"t": "h1", "r": r, "im": "gradient", "fx": ["background-clip: text"], "text": [[0, 0, 24, 24]], "font": "Arial"})), "background-clip: text");
        // Полоса — только там, где она есть: крайняя неполная плитка сама по себе ею не считается.
        let edge = |wide: Value| {
            let short = |p: &Picture| Picture { w: S, h: S - 3, rgb: p.rgb[..S * (S - 3)].to_vec() };
            let (a, b, mut v) = (short(&i), short(&bar), side(&json!({"t": "div", "r": r})));
            v["paint"]["bar"] = wide;
            Judge::new(&Pair::new(&a, &b).unwrap(), &v, &v, HashMap::new()).cause(8, 16).what
        };
        assert_eq!([edge(json!([0, 0])), edge(json!([0, -356]))], [UNKNOWN, UNKNOWN]);
        assert_eq!([edge(json!([0, 5])), edge(json!([12, 0]))], ["полоса прокрутки страницы", "полоса прокрутки страницы"]);
        let text = json!({"t": "p", "r": r, "text": [[0, 0, 24, 24]], "font": "Arial | 16px | 400 | normal"});
        assert_eq!(of(text.clone()), "текст не нарисован");
        let mut other = text.clone();
        other["font"] = json!("Times | 16px | 400 | normal");
        assert_eq!(cause(&i, &bar, &side(&text), &side(&other), &[]), "шрифт в стилях другой");
        // Геометрия важнее отрисовки, прокрутка важнее геометрии, пустое окно важнее всего.
        let mut aside = text.clone();
        aside["r"] = json!([3, 0, 24, 24]);
        assert_eq!(cause(&i, &bar, &side(&text), &side(&aside), &[("0", "ширина")]), "геометрия: элемент сдвинут или другого размера");
        let mut away = side(&text);
        away["paint"]["scroll"] = json!([0, 700]);
        assert_eq!(cause(&i, &bar, &side(&text), &away, &[("0", "ширина")]), "прокрутка страницы другая");
        assert_eq!(cause(&i, &w, &side(&text), &away, &[]), "картинка окна пуста");
        let img = |ok: bool| side(&json!({"t": "img", "r": r, "res": [ok, if ok { 10 } else { 0 }, "webp"]}));
        assert_eq!(cause(&i, &bar, &img(true), &img(false), &[]), "картинка не загружена у untra");
        assert_eq!(cause(&i, &bar, &img(true), &img(true), &[]), "картинка загружена, но не нарисована");
        assert_eq!(cause(&i, &paint(|x, y| [if (x + y) % 2 == 0 { 0 } else { 255 }; 3]), &img(true), &img(true), &[]), "картинка нарисована иначе");
        // Цвет: общая причина — тёмная схема — называется, только когда Chrome её действительно применил.
        let scheme = |bg: &str, name: &str| {
            let mut v = side(&json!({"t": "div", "r": r, "bg": bg}));
            v["paint"]["scheme"] = json!([true, name]);
            v
        };
        assert_eq!(cause(&i, &bar, &scheme("black", "light dark"), &scheme("white", "none"), &[]), "тёмная схема: color-scheme и light-dark() не действуют");
        assert_eq!(cause(&i, &bar, &scheme("black", "normal"), &scheme("white", "normal"), &[]), "цвет в стилях другой");
    }

    #[test]
    fn pseudo_element_and_clip_path_are_named_apart() {
        let r = json!([0, 0, 24, 24]);
        let ink = paint(|x, y| if y >= 8 && (x + y) % 3 == 0 { [0; 3] } else { [255; 3] });
        let bar = paint(|x, _| if x < 4 { [9; 3] } else { [255; 3] });
        let of = |el: Value| cause(&ink, &bar, &side(&el), &side(&el), &[]);
        let ps = |paint: Value, at: Value, text: Value| of(json!({"t": "p", "r": r, "text": text, "font": "a", "bg": "red", "ps": [{"w": "::before", "paint": paint, "box": at}]}));
        let painted = "псевдоэлемент: фон, рамка, картинка";
        assert_eq!(ps(json!(["рамка"]), json!([10, 10, 3, 3]), json!([])), painted);
        assert_eq!(ps(json!(["фон"]), Value::Null, json!([])), painted);
        assert_eq!(ps(json!([]), Value::Null, json!([])), "псевдоэлемент: текст");
        assert_eq!(ps(json!(["фон"]), json!([0, 0, 4, 4]), json!([])), UNKNOWN, "коробка в стороне от плитки");
        assert_eq!(ps(json!(["фон"]), json!([0, 14, 24, 2]), json!([[0, 0, 24, 24]])), painted, "черта под текстом");
        assert_eq!(ps(json!(["фон"]), json!([0, 0, 24, 24]), json!([[0, 0, 24, 24]])), "текст не нарисован", "подложка под текстом");
        // Элемент 0/0 обрезан: в середине Chrome отдаёт его предка, слева — сам элемент.
        let page = |at: [u8; 9], fx: Value| json!({"paint": {"els": [{"p": "0", "t": "body", "n": "b", "r": r}, {"p": "0/0", "t": "div", "n": "d", "r": r, "fx": fx}], "at": at, "bar": [0, 0], "scroll": [0, 0]}});
        let of = |v: &Value| cause(&ink, &bar, v, v, &[]);
        assert_eq!(of(&page([1, 0, 0, 1, 0, 0, 1, 0, 0], json!(["clip-path"]))), "clip-path", "отрезанная часть");
        assert_eq!(of(&page([1, 1, 0, 1, 1, 0, 1, 1, 0], json!(["clip-path"]))), "clip-path", "край");
        assert_eq!(of(&page([1; 9], json!(["clip-path"]))), UNKNOWN, "внутри вырезанного");
        assert_eq!(of(&page([1, 0, 0, 1, 0, 0, 1, 0, 0], Value::Null)), UNKNOWN);
    }

    #[test]
    fn geometry_counts_only_where_it_changes_the_picture() {
        let ink = paint(|x, y| if y >= 8 && (x + y) % 3 == 0 { [0; 3] } else { [255; 3] });
        let bar = paint(|x, _| if x < 4 { [9; 3] } else { [255; 3] });
        let page = |body: Value, div: Option<Value>, bg: &str| {
            let mut els = vec![json!({"p": "0", "t": "body", "n": "b", "r": body, "bg": "red"})];
            els.extend(div.map(|r| json!({"p": "0/0", "t": "div", "n": "d", "r": r, "bg": bg})));
            json!({"paint": {"els": els, "at": vec![0; 9], "bar": [0, 0], "scroll": [0, 0]}})
        };
        let of = |c: &Value, u: &Value, m: &[&str]| cause(&ink, &bar, c, u, &m.iter().map(|p| (*p, "ключ")).collect::<Vec<_>>());
        let geometry = "геометрия: элемент сдвинут или другого размера";
        let (low, tall, right) = (page(json!([0, 0, 24, 24]), None, ""), page(json!([0, 0, 24, 90]), None, ""), page(json!([5, 0, 24, 24]), None, ""));
        assert_eq!(of(&low, &tall, &["0"]), UNKNOWN, "другая высота страницы плитку в её середине не меняет");
        assert_eq!(of(&low, &right, &["0"]), geometry);
        // Гость: у Chrome элемент в стороне, у untra — на этой плитке.
        let (away, here) = (page(json!([0, 0, 24, 24]), Some(json!([0, 0, 4, 4])), "blue"), page(json!([0, 0, 24, 24]), Some(json!([8, 8, 4, 4])), "blue"));
        assert_eq!(of(&away, &here, &["0/0"]), geometry);
        assert_eq!(of(&low, &here, &[]), "элемент виден только у untra");
    }

    #[test]
    fn drawing_under_a_transparent_element_and_markers_are_found() {
        let ink = paint(|x, y| if y >= 8 && (x + y) % 3 == 0 { [0; 3] } else { [255; 3] });
        let bar = paint(|x, _| if x < 4 { [9; 3] } else { [255; 3] });
        let r = json!([0, 0, 24, 24]);
        // Сверху прозрачная ссылка 0/1, под ней видео 0/0.
        let page = |cover: Value| json!({"paint": {"els": [{"p": "0", "t": "body", "n": "b", "r": r, "bg": "red"}, {"p": "0/0", "t": "video", "n": "v", "r": r}, {"p": "0/1", "t": "a", "n": "a", "r": r, "bg": cover}], "at": vec![2; 9], "bar": [0, 0], "scroll": [0, 0]}});
        let of = |v: &Value| cause(&ink, &bar, v, v, &[]);
        assert_eq!(of(&page(Value::Null)), "видео");
        assert_eq!(of(&page(json!("blue"))), UNKNOWN, "под сплошным фоном видео не видно");
        let item = |x: i32, mark: &str| side(&json!({"t": "li", "r": [x, 8, 90, 16], "mark": mark}));
        assert_eq!(of(&item(30, "outside")), "маркер списка");
        assert_eq!(of(&item(-90, "outside")), UNKNOWN, "середина пункта — не маркер");
        assert_eq!(of(&item(0, "inside")), "маркер списка");
    }

    #[test]
    fn color_fringe_of_text_is_named_antialiasing() {
        let el = side(&json!({"t": "p", "r": [0, 0, 24, 24], "text": [[0, 0, 24, 24]], "font": "Arial | 16px | 400 | normal"}));
        // Одна и та же вертикальная черта: у Chrome с цветной каймой, у untra серая.
        let fringe = paint(|x, _| match x { 11 => [255, 219, 140], 12 => [41, 0, 41], 13 => [140, 219, 255], _ => [255; 3] });
        let gray = paint(|x, _| match x { 11 | 13 => [204; 3], 12 => [27; 3], _ => [255; 3] });
        assert_eq!(cause(&fringe, &gray, &el, &el, &[]), "сглаживание текста: ClearType у Chrome, серое у untra");
        let bold = paint(|x, _| if (10..14).contains(&x) { [27; 3] } else { [255; 3] });
        assert_eq!(cause(&fringe, &bold, &el, &el, &[]), "начертание букв");
    }

    fn done(name: &str, own: bool, what: &str, tiles: usize) -> Done {
        let f = Found { tiles: (0..tiles).map(|i| (i * TILE, 0)).collect(), ..Found::default() };
        let v = ViewScore { total: 100, same: 100 - tiles, found: BTreeMap::from([(what.to_string(), f)]), ..ViewScore::default() };
        Done { name: name.into(), own, views: Ok(vec![v]), full: None }
    }

    #[test]
    fn causes_are_ranked_by_sites_not_by_area() {
        let all = [done("a", false, "мелкая", 4), done("b", false, "мелкая", 5), done("c", false, "крупная", 90), done("d", false, "крупная", 3), done("e", true, "крупная", 50)];
        let rows = rank(&all);
        assert_eq!(rows.iter().map(|r| (r.what.as_str(), r.sites.len(), r.own.len())).collect::<Vec<_>>(), [("мелкая", 2, 0), ("крупная", 1, 1)]);
        assert_eq!(rows[1].spots[0].2, [0, 0, 720, 8]);
        let (text, _) = report(&all);
        assert!(text.contains("| c | 10.0 % |"), "{text}");
    }

    #[test]
    fn largest_group_is_connected() {
        let t = BTreeSet::from([(0, 0), (8, 0), (8, 8), (40, 40)]);
        assert_eq!(largest(&t), [0, 0, 16, 16]);
    }

    #[test]
    fn arguments_are_checked() {
        let v = |a: &[&str]| parse(&a.iter().map(|s| (*s).to_string()).collect::<Vec<_>>());
        assert!(v(&["--jobs", "0"]).is_err() && v(&["--что"]).is_err());
        let a = v(&["wiki", "--fresh", "--jobs", "2"]).unwrap();
        assert_eq!((a.names, a.fresh, a.jobs), (vec!["wiki".to_string()], true, 2));
    }
}
