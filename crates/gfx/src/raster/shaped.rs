//! Одно формование на линию `text-decoration` и глифы под ней: пересечения `skip-ink` считаются по
//! прогонам отрезка, и они же рисуются его командой `Item::Text` (в Blink оба берут готовый
//! `ShapeResult`). Живёт в пределах одного списка команд; без линий пусто.

use std::borrow::Cow;
use std::ops::Range;
use std::rc::Rc;

use skia_safe as sk;
use sk::shaper::run_handler::{Buffer, RunHandler, RunInfo};
use sk::{GlyphId, Point, TextBlobBuilder};

use super::{Ink, Map};
use crate::spacing::{self, Shifts};
use crate::{Font, Spacing};

/// Прогон одного шрифта: глифы, их места на холсте и байты текста отрезка, из которых они вышли.
pub(super) struct Run {
    pub font: sk::Font,
    pub glyphs: Vec<GlyphId>,
    pub positions: Vec<Point>,
    pub clusters: Vec<u32>,
    range: Range<usize>,
}

impl Run {
    /// Глифы, чей знак — первый в кластере — проходит `skips`, и их места (Blink
    /// `IsSkipInkException`, shape_result_bloberizer.cc:234).
    pub fn skipping(&self, text: &str, skips: fn(char) -> bool) -> (Cow<'_, [GlyphId]>, Cow<'_, [Point]>) {
        let test = |c: &u32| text.get(*c as usize..).and_then(|t| t.chars().next()).is_none_or(skips);
        if self.clusters.iter().all(test) {
            return (Cow::Borrowed(&self.glyphs), Cow::Borrowed(&self.positions));
        }
        let kept = || self.clusters.iter().enumerate().filter(|(_, c)| test(c)).map(|(i, _)| i);
        (kept().map(|i| self.glyphs[i]).collect(), kept().map(|i| self.positions[i]).collect())
    }
}

/// Отрезок в пикселях устройства.
fn shape(ink: &Ink<'_>, map: Map) -> Vec<Run> {
    if ink.text.is_empty() {
        return Vec::new();
    }
    let _t = crate::stages::span(crate::stages::Stage::Shape);
    #[cfg(test)]
    super::tests::SHAPED.set(super::tests::SHAPED.get() + 1);
    let mut f = ink.font.font.clone();
    f.set_size(ink.font.font.size() * map.s);
    let (x, y) = map.pt(ink.x, ink.baseline);
    let mut out = Collect {
        runs: Vec::new(),
        origin: Point::new(x, y),
        shifts: Shifts::new(&ink.text, ink.spacing, map.s),
    };
    spacing::shape(&ink.font.fonts.shaper, &ink.text, &f, ink.spacing, &mut out);
    out.runs
}

struct Collect<'t> {
    runs: Vec<Run>,
    origin: Point,
    shifts: Option<Shifts<'t>>,
}

impl RunHandler for Collect<'_> {
    fn begin_line(&mut self) {}
    fn run_info(&mut self, _: &RunInfo) {}
    fn commit_run_info(&mut self) {}
    fn run_buffer(&mut self, info: &RunInfo) -> Buffer<'_> {
        let n = info.glyph_count;
        self.runs.push(Run {
            font: info.font.clone(),
            glyphs: vec![0; n],
            positions: vec![Point::default(); n],
            clusters: vec![0; n],
            range: info.utf8_range.clone(),
        });
        let r = self.runs.last_mut().expect("прогон добавлен");
        let mut b = Buffer::new(&mut r.glyphs, &mut r.positions, self.origin);
        b.clusters = Some(&mut r.clusters);
        b
    }
    fn commit_run_buffer(&mut self, info: &RunInfo) {
        let r = self.runs.last_mut().expect("прогон добавлен");
        let added = self.shifts.as_ref().map_or(0.0, |s| s.apply(info, &r.clusters, &mut r.positions));
        self.origin.x += info.advance.x + added;
    }
    fn commit_line(&mut self) {}
}

/// Прогоны отрезков, под которыми только что прошла линия.
#[derive(Default)]
pub(super) struct Shaped<'f> {
    ink: Option<Rc<[Ink<'f>]>>,
    runs: Vec<Vec<Run>>,
    /// Отрезков уже отдано на отрисовку: они идут командами в том же порядке.
    taken: usize,
}

impl<'f> Shaped<'f> {
    /// Прогоны отрезков `ink`; у линий одного текста список общий.
    pub fn of(&mut self, ink: &Rc<[Ink<'f>]>, map: Map) -> &[Vec<Run>] {
        if self.taken > 0 || !self.ink.as_ref().is_some_and(|i| Rc::ptr_eq(i, ink)) {
            self.runs = ink.iter().map(|i| shape(i, map)).collect();
            self.ink = Some(ink.clone());
            self.taken = 0;
        }
        &self.runs
    }

    /// Прогоны очередного отрезка, если рисуется он.
    pub fn take(&mut self, font: &Font<'_>, text: &str, at: (f32, f32), spacing: Spacing) -> Option<Vec<Run>> {
        let next = self.ink.as_ref()?.get(self.taken)?;
        let same = next.text == text
            && (next.x, next.baseline) == at
            && next.spacing == spacing
            && std::ptr::eq(next.font.fonts, font.fonts)
            && next.font.font == font.font;
        if !same {
            return None;
        }
        self.taken += 1;
        Some(std::mem::take(&mut self.runs[self.taken - 1]))
    }
}

/// Блоб прогонов; `text` — исходный текст отрезка для извлекаемого текста PDF.
pub(super) fn blob(runs: &[Run], text: Option<&str>) -> Option<sk::TextBlob> {
    let mut builder = TextBlobBuilder::new();
    for r in runs {
        let n = r.glyphs.len();
        let (glyphs, positions) = match text {
            None => builder.alloc_run_pos(&r.font, n, None),
            Some(text) => {
                let text = text.as_bytes().get(r.range.clone()).unwrap_or_default();
                let (g, p, t, c) = builder.alloc_run_text_pos(&r.font, n, text.len(), None);
                t.copy_from_slice(text);
                let last = text.len().saturating_sub(1);
                for (to, from) in c.iter_mut().zip(&r.clusters) {
                    *to = (*from as usize).saturating_sub(r.range.start).min(last) as u32;
                }
                (g, p)
            }
        };
        glyphs.copy_from_slice(&r.glyphs);
        positions.copy_from_slice(&r.positions);
    }
    builder.make()
}

#[cfg(test)]
mod tests {
    use super::super::tests::SHAPED;
    use super::super::{Decoration, DisplayList, Item, LineKind, LineSpec, Pixels, Rect, Rgba, Shadow, ShadowLayer, rasterize};
    use super::*;

    const WHITE: Rgba = Rgba::new(255, 255, 255, 255);

    /// Отрезки с буквами ниже базовой линии, интервалами и дробным началом.
    fn texts<'f>(font: &Font<'f>) -> Vec<Ink<'f>> {
        let ink = |text: &str, x| Ink {
            font: font.clone(),
            text: text.into(),
            x,
            baseline: 30.0,
            spacing: Spacing::new(1.5, 0.0),
        };
        vec![ink("gypq", 5.3), ink("Office/jg", 60.7)]
    }

    fn glyphs<'f>(ink: &[Ink<'f>]) -> Vec<Item<'f>> {
        ink.iter()
            .map(|i| Item::Text {
                font: i.font.clone(),
                text: i.text.clone(),
                x: i.x,
                baseline: i.baseline,
                color: Rgba::new(0, 0, 0, 255),
                spacing: i.spacing,
            })
            .collect()
    }

    fn line<'f>(kind: LineKind, ink: &Rc<[Ink<'f>]>, alpha: u8) -> Box<Decoration<'f>> {
        let font = &ink[0].font;
        Box::new(Decoration {
            kind,
            spec: LineSpec::default(),
            color: Rgba::new(0, 0, 0, alpha),
            x: 5.0..150.0,
            joined: [false; 2],
            baseline: 30.0,
            text_font: font.clone(),
            box_left: 5.0,
            box_baseline: 30.0,
            font: font.clone(),
            antialias: false,
            ink: ink.clone(),
            skips: |_| true,
        })
    }

    /// Пиксели команд и сколько раз при этом формовался текст.
    fn draw(items: Vec<Item<'_>>, scale: f32) -> (Pixels, usize) {
        SHAPED.set(0);
        let p = rasterize(&DisplayList { items }, Rect::new(0.0, 0.0, 170.0, 50.0), scale, Some(WHITE)).unwrap();
        (p, SHAPED.get())
    }

    #[test]
    fn lines_do_not_shape_again() {
        crate::testfonts::setup();
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json");
        let fonts = crate::Fonts::new(&untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap().fonts).unwrap();
        let q = crate::FontQuery { families: &["DejaVu Sans"], size_px: 20.0, weight: 400, italic: false };
        let ink: Rc<[Ink<'_>]> = texts(&fonts.font(&q).unwrap()).into();
        for scale in [1.0, 1.5] {
            let (plain, shaped) = draw(glyphs(&ink), scale);
            assert_eq!(shaped, 2);
            // Прозрачные линии глифы не меняют, и формований столько же, сколько без них.
            let mut items: Vec<_> =
                [LineKind::Underline, LineKind::Overline].map(|k| Item::Decoration(line(k, &ink, 0))).into();
            items.extend(glyphs(&ink));
            items.push(Item::Decoration(line(LineKind::LineThrough, &ink, 0)));
            let (lined, shaped) = draw(items.clone(), scale);
            assert_eq!(shaped, 2, "масштаб {scale}");
            assert!(lined == plain, "глифы сдвинулись, масштаб {scale}");
            // Тень линий берёт те же прогоны.
            let layer = ShadowLayer { x: 2.0, y: 2.0, color: [1.0, 0.0, 0.0, 1.0], ..ShadowLayer::default() };
            let lines = vec![*line(LineKind::Underline, &ink, 255)];
            items.insert(0, Item::Shadow(Shadow::Lines { lines, layers: vec![layer] }));
            assert_eq!(draw(items, scale).1, 2, "масштаб {scale}");
        }
    }
}
