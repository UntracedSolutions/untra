//! Своя полоса заголовка — для композиторов, которые рамку окнам не рисуют. Чистая отрисовка и разметка: размеры
//! снаружи логические, `scale` — в 1/120.

use crate::place::MAX_SIDE;

/// Высота полосы.
pub(crate) const HEIGHT: u32 = 32;
const BUTTON: u32 = 32;
/// Отступ текста слева и зазор до кнопок.
const PAD: u32 = 12;
/// Полоса вдоль края окна, за которую его тянут, и длина угла.
const EDGE: f64 = 6.0;
const CORNER: f64 = 16.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Button {
    Minimize,
    Maximize,
    Close,
}

/// Что под указателем.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Spot {
    /// Край или угол: верх 1, низ 2, лево 4, право 8 — как в `xdg_toplevel.resize`.
    Edge(u32),
    Button(Button),
    Bar,
    Picture,
}

/// Готовая картинка текста: степень покрытия каждой точки, строки сверху вниз без отступов.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Text {
    pub size: (u32, u32),
    pub coverage: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Look {
    pub width: u32,
    pub scale: u32,
    pub active: bool,
    /// Развёрнуто: вместо «развернуть» — «вернуть», за края не тянут.
    pub large: bool,
    pub minimize: bool,
    pub maximize: bool,
    /// Кнопка под указателем.
    pub hot: Option<Button>,
}

/// Логический размер в точках экрана.
pub(crate) fn pixels(v: u32, scale: u32) -> u32 {
    u32::try_from((u64::from(v) * u64::from(scale) + 60) / 120).unwrap_or(u32::MAX)
}

/// Сколько точек экрана между краями отрезка: композитор округляет каждый край сам по себе.
pub(crate) fn span(at: u32, size: u32, scale: u32) -> u32 {
    pixels(at.saturating_add(size), scale) - pixels(at, scale)
}

impl Look {
    /// Кнопки справа налево и левый край каждой.
    fn buttons(&self) -> impl Iterator<Item = (Button, u32)> {
        let all = [(Button::Close, true), (Button::Maximize, self.maximize), (Button::Minimize, self.minimize)];
        let width = self.width;
        let shown = all.into_iter().filter(|b| b.1).enumerate();
        shown.filter_map(move |(i, (button, _))| Some((button, width.checked_sub(BUTTON * (i as u32 + 1))?)))
    }

    /// Что в точке `at` окна высотой `height` вместе с полосой.
    pub(crate) fn spot(&self, at: (f64, f64), height: u32) -> Spot {
        let (w, h) = (f64::from(self.width), f64::from(height));
        if !self.large {
            let near = |reach: f64| {
                let vertical = if at.1 < reach { 1 } else { 2 * u32::from(at.1 >= h - reach) };
                let horizontal = if at.0 < reach { 4 } else { 8 * u32::from(at.0 >= w - reach) };
                (vertical, horizontal)
            };
            let (close, wide) = (near(EDGE), near(CORNER));
            if close != (0, 0) {
                let corner = wide.0 != 0 && wide.1 != 0;
                return Spot::Edge(if corner { wide.0 | wide.1 } else { close.0 | close.1 });
            }
        }
        if at.1 >= f64::from(HEIGHT) {
            return Spot::Picture;
        }
        let under = |left: u32| (f64::from(left)..f64::from(left + BUTTON)).contains(&at.0);
        self.buttons().find(|b| under(b.1)).map_or(Spot::Bar, |b| Spot::Button(b.0))
    }

    /// Ширина полосы в точках экрана: не больше, чем бывает у поверхности, и кратная целому масштабу — иначе
    /// композитор рвёт соединение.
    fn wide(&self) -> u32 {
        let whole = (self.scale / 120).max(1);
        pixels(self.width, self.scale).clamp(1, MAX_SIDE / whole * whole)
    }

    /// Место под текст в точках экрана.
    pub(crate) fn room(&self) -> (u32, u32) {
        let right = self.buttons().last().map_or(self.width, |b| b.1);
        (pixels(right.saturating_sub(2 * PAD), self.scale).min(self.wide()), pixels(HEIGHT, self.scale))
    }

    /// Полоса BGRA и её размер в точках экрана.
    pub(crate) fn draw(&self, text: Option<&Text>) -> ((u32, u32), Vec<u8>) {
        let size = (self.wide(), pixels(HEIGHT, self.scale).max(1));
        let (back, ink) = if self.active { (0x2b, 0xf0) } else { (0x38, 0xa0) };
        let mut canvas = Canvas { size, bgra: [back, back, back, 255].repeat(size.0 as usize * size.1 as usize) };
        for (button, left) in self.buttons() {
            canvas.button(button, self, pixels(left, self.scale), ink);
        }
        if let Some(text) = text {
            let (room, left) = (self.room(), pixels(PAD, self.scale));
            let top = size.1.saturating_sub(text.size.1) / 2;
            let (columns, rows) = (text.size.0.min(room.0), text.size.1.min(size.1));
            for (y, row) in text.coverage.chunks_exact(text.size.0.max(1) as usize).take(rows as usize).enumerate() {
                for (x, &share) in row.iter().take(columns as usize).enumerate() {
                    canvas.mix(left + x as u32, top + y as u32, [ink; 3], f32::from(share) / 255.0);
                }
            }
        }
        (size, canvas.bgra)
    }
}

struct Canvas {
    size: (u32, u32),
    bgra: Vec<u8>,
}

impl Canvas {
    fn mix(&mut self, x: u32, y: u32, color: [u8; 3], share: f32) {
        if x < self.size.0 && y < self.size.1 && share > 0.0 {
            let at = (y as usize * self.size.0 as usize + x as usize) * 4;
            for (old, new) in self.bgra[at..at + 3].iter_mut().zip(color) {
                *old = (f32::from(*old) + (f32::from(new) - f32::from(*old)) * share.min(1.0)).round() as u8;
            }
        }
    }

    fn button(&mut self, button: Button, look: &Look, left: u32, ink: u8) {
        let unit = look.scale as f32 / 120.0;
        let (wide, high) = (pixels(BUTTON, look.scale), self.size.1);
        let hot = look.hot == Some(button);
        let back = if button == Button::Close { [0x1c, 0x2b, 0xc4] } else { [0x55; 3] };
        let lines = glyph(button, look.large);
        let middle = (left as f32 + wide as f32 / 2.0, high as f32 / 2.0);
        for y in 0..high {
            for x in left..left.saturating_add(wide) {
                if hot {
                    self.mix(x, y, back, 1.0);
                }
                let at = ((x as f32 + 0.5 - middle.0) / unit, (y as f32 + 0.5 - middle.1) / unit);
                let far = lines.iter().map(|&line| distance(at, line)).fold(f32::MAX, f32::min);
                // Линия в одну логическую точку со сглаженными краями.
                self.mix(x, y, [ink; 3], ((0.5 - far) * unit + 0.5).clamp(0.0, 1.0));
            }
        }
    }
}

type Line = [f32; 4];

/// Значок кнопки отрезками, начало — в её середине.
fn glyph(button: Button, large: bool) -> Vec<Line> {
    let frame = |l: f32, t: f32, r: f32, b: f32| [[l, t, r, t], [r, t, r, b], [r, b, l, b], [l, b, l, t]];
    match button {
        Button::Minimize => vec![[-4.5, 0.5, 4.5, 0.5]],
        Button::Maximize if large => {
            let mut lines = frame(-4.5, -2.5, 2.5, 4.5).to_vec();
            lines.extend([[-2.5, -4.5, 4.5, -4.5], [4.5, -4.5, 4.5, 2.5]]);
            lines
        }
        Button::Maximize => frame(-4.5, -4.5, 4.5, 4.5).to_vec(),
        Button::Close => vec![[-4.5, -4.5, 4.5, 4.5], [-4.5, 4.5, 4.5, -4.5]],
    }
}

fn distance((x, y): (f32, f32), [x0, y0, x1, y1]: Line) -> f32 {
    let (dx, dy) = (x1 - x0, y1 - y0);
    let along = (((x - x0) * dx + (y - y0) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    (x - x0 - dx * along).hypot(y - y0 - dy * along)
}

#[cfg(test)]
mod tests {
    use super::{Button, HEIGHT, Look, Spot, Text, pixels};

    fn look() -> Look {
        Look { width: 400, scale: 120, active: true, large: false, minimize: true, maximize: true, hot: None }
    }

    #[test]
    fn spots() {
        let look = look();
        let spot = |x: f64, y: f64| look.spot((x, y), 300);
        assert_eq!(spot(380.0, 16.0), Spot::Button(Button::Close));
        assert_eq!(spot(350.0, 16.0), Spot::Button(Button::Maximize));
        assert_eq!(spot(310.0, 16.0), Spot::Button(Button::Minimize));
        assert_eq!(spot(200.0, 16.0), Spot::Bar);
        assert_eq!(spot(200.0, 100.0), Spot::Picture);
        assert_eq!(spot(200.0, 2.0), Spot::Edge(1));
        assert_eq!(spot(200.0, 299.0), Spot::Edge(2));
        assert_eq!(spot(1.0, 150.0), Spot::Edge(4));
        assert_eq!(spot(399.0, 150.0), Spot::Edge(8));
        assert_eq!(spot(1.0, 12.0), Spot::Edge(5));
        assert_eq!(spot(390.0, 299.0), Spot::Edge(10));
        let large = Look { large: true, ..look };
        assert_eq!(large.spot((399.0, 1.0), 300), Spot::Button(Button::Close));
        assert_eq!(large.spot((1.0, 1.0), 300), Spot::Bar);
    }

    #[test]
    fn missing_buttons_leave_their_place() {
        let look = Look { minimize: false, maximize: false, ..look() };
        assert_eq!(look.spot((350.0, 16.0), 300), Spot::Bar);
        assert!(look.room().0 > self::look().room().0);
    }

    #[test]
    fn draws_every_width_and_scale() {
        for width in [1, 20, 120, 1280] {
            for scale in [120, 150, 180, 240, 360] {
                let look = Look { width, scale, hot: Some(Button::Close), ..look() };
                let text = Text { size: (5000, 90), coverage: vec![255; 5000 * 90] };
                let ((w, h), bgra) = look.draw(Some(&text));
                assert_eq!((w, h), (pixels(width, scale), pixels(HEIGHT, scale)));
                assert_eq!(bgra.len(), w as usize * h as usize * 4);
            }
        }
    }

    #[test]
    fn absurd_width_is_cut_to_whole_scale() {
        for (scale, widest) in [(120, 32_767), (150, 32_767), (240, 32_766), (360, 32_766), (480, 32_764)] {
            let look = Look { width: u32::MAX, scale, ..look() };
            assert_eq!((look.draw(None).0.0, look.room().0), (widest, widest));
        }
    }

    #[test]
    fn text_stays_in_its_place() {
        let look = look();
        let (room, plain) = (look.room(), look.draw(None).1);
        let drawn = look.draw(Some(&Text { size: (1000, 10), coverage: vec![255; 10_000] })).1;
        let changed: Vec<usize> = (0..plain.len() / 4).filter(|&i| plain[i * 4] != drawn[i * 4]).collect();
        assert_eq!(changed.len(), room.0 as usize * 10);
        assert!(
            changed.iter().all(|i| (12..12 + room.0 as usize).contains(&(i % 400)) && (11..21).contains(&(i / 400)))
        );
    }
}
