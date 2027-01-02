//! Содержимое вложенного кадра (`<iframe>`) в списке отображения родителя (`Item::Frame`).
//!
//! Blink рисует кадр в целых пикселях устройства от угла блока содержимого владельца
//! (`EmbeddedContentPainter`, `PaintLayer::SubpixelAccumulation` у кадра своя), поэтому сетка каждого
//! уровня вложенности — отдельная: дробные части родителя и кадра не складываются.
//!
//! Прокручиваемый кадр в cc — свой слой ([`Layer`]): масштаб растра — экранный, а не поверхности
//! плоскости, в которой он лежит.

use skia_safe as sk;
use sk::RoundOut;

use super::{Contour, DisplayList, Map, Outer, RasterError, Rect, contour, draw_items, surface_info, transform};

/// Место кадра на холсте родителя, пиксели устройства.
#[derive(Clone, Debug)]
pub struct FrameSlot {
    /// От угла кадра до пикселей всей картинки.
    matrix: sk::M44,
    width: i32,
    height: i32,
    scale: f32,
    outer: Outer,
}

/// Содержимое прокручиваемого кадра — слой cc внутри поверхности плоскости.
#[derive(Clone, Debug)]
struct Layer {
    image: sk::Image,
    /// Из пикселей картинки в пиксели кадра от его угла.
    at: sk::Matrix,
    /// Содержимое непрозрачно (`Layer::contents_opaque`).
    opaque: bool,
    /// То, что рисуется поверх слоя и не прокручивается ([`record_frame`]).
    over: Option<sk::Picture>,
}

#[derive(Clone, Debug)]
enum Drawn {
    Picture(sk::Picture),
    Layer(Layer),
}

impl FrameSlot {
    /// Видимая область кадра в координатах его документа при прокрутке `scroll`.
    pub fn area(&self, (x, y): (f32, f32)) -> Rect {
        Rect::new(x, y, self.width as f32 / self.scale, self.height as f32 / self.scale)
    }

    fn bounds(&self) -> sk::Rect {
        sk::Rect::from_iwh(self.width, self.height)
    }
}

/// Записанное содержимое кадра. Команды — в пикселях всей картинки, с матрицей родителей: растр
/// глифов и сглаживание зависят от неё целиком.
#[derive(Clone, Debug)]
pub struct FrameContent {
    drawn: Drawn,
    slot: FrameSlot,
}

impl FrameContent {
    /// Запись на месте `slot` совпадёт с новой до пикселя: тот же размер и масштаб, сдвиг — целый.
    pub fn fits(&self, slot: &FrameSlot) -> bool {
        let grid = |s: &FrameSlot| (s.width, s.height, s.scale, s.outer);
        let free = !slot.outer.transformed && slot.outer.screen.is_none();
        grid(&self.slot) == grid(slot) && (free || self.slot.matrix == slot.matrix)
    }

    /// `rounded` — место кадра обрезано контуром.
    fn play(&self, canvas: &sk::Canvas, slot: &FrameSlot, rounded: bool) {
        let k = slot.scale / self.slot.scale;
        let picture = match &self.drawn {
            Drawn::Picture(p) => p,
            Drawn::Layer(l) => {
                let count = canvas.save();
                canvas.scale((k, k));
                canvas.concat(&l.at);
                // Плитка слоя — билинейно (`SoftwareRenderer::DrawTileQuad`, software_renderer.cc:589).
                let linear = sk::SamplingOptions::from(sk::FilterMode::Linear);
                // Без смешивания (`DrawQuad::ShouldDrawWithBlending`, draw_quad.h:92) — `kSrc`: Skia
                // выбирает другой блиттер, он округляет выборку, а не отбрасывает дробь.
                let mut paint = sk::Paint::default();
                if l.opaque && !rounded {
                    paint.set_blend_mode(sk::BlendMode::Src);
                }
                canvas.draw_image_with_sampling_options(&l.image, (0, 0), linear, Some(&paint));
                canvas.restore_to_count(count);
                let Some(over) = &l.over else { return };
                over
            }
        };
        if self.slot.matrix == slot.matrix && self.slot.scale == slot.scale {
            canvas.reset_matrix();
        } else {
            let Some(back) = self.slot.matrix.invert() else { return };
            canvas.scale((k, k));
            canvas.concat_44(&back);
        }
        canvas.draw_picture(picture, None, None);
    }
}

/// Содержимое кадра `Item::Frame::id` для его места; `None` — рисовать нечего.
pub type Frames<'a> = dyn FnMut(u32, &FrameSlot) -> Result<Option<FrameContent>, RasterError> + 'a;

/// Для списков без кадров.
pub(crate) fn none(_: u32, _: &FrameSlot) -> Result<Option<FrameContent>, RasterError> {
    Ok(None)
}

/// Записывает кадр: `list` — его документ в координатах документа, `scroll` — прокрутка его окна.
/// `scrolled` — область прокрутки (`ScrollNode::ContentsRect`) кадра, чьё содержимое — слой cc.
/// `over` — то, что с документом не прокручивается и рисуется поверх него: полосы окна кадра.
/// Базового цвета нет: где документ прозрачен, виден родитель.
pub fn record_frame(
    list: &DisplayList<'_>,
    over: &DisplayList<'_>,
    scroll: (f32, f32),
    scrolled: Option<Rect>,
    slot: &FrameSlot,
    frames: &mut Frames<'_>,
) -> Result<FrameContent, RasterError> {
    if let Some(grid) = scrolled.and_then(|contents| Grid::new(contents, scroll, slot)) {
        let opaque = scrolled.is_some_and(|contents| list.opaque_under(contents));
        let image = grid.raster(list, slot, frames)?;
        let over = if over.items.is_empty() { None } else { Some(record(&[over], scroll, slot, frames)?) };
        let layer = Layer { image, at: grid.at, opaque, over };
        return Ok(FrameContent { drawn: Drawn::Layer(layer), slot: slot.clone() });
    }
    Ok(FrameContent { drawn: Drawn::Picture(record(&[list, over], scroll, slot, frames)?), slot: slot.clone() })
}

/// Списки `lists` кадра картинкой в пикселях всего вывода.
fn record(lists: &[&DisplayList<'_>], scroll: (f32, f32), slot: &FrameSlot, frames: &mut Frames<'_>) -> Result<sk::Picture, RasterError> {
    let (bounds, _) = slot.matrix.to_m33().map_rect(slot.bounds());
    let mut recorder = sk::PictureRecorder::new();
    let canvas = recorder.begin_recording(bounds, false);
    canvas.set_matrix(&slot.matrix);
    for list in lists {
        draw_items(canvas, list, Map { x: scroll.0, y: scroll.1, s: slot.scale }, false, slot.outer, frames)?;
    }
    canvas.restore_to_count(1);
    recorder.finish_recording_as_picture(Some(&bounds)).ok_or(RasterError::Surface)
}

/// Сетка слоя кадра: пиксели — экранного масштаба, от начала документа.
struct Grid {
    /// Пикселей слоя в пикселе кадра.
    k: (f32, f32),
    /// Растрируемая часть: видимая и по два пикселя вокруг для выборки, не дальше содержимого.
    area: sk::IRect,
    /// Из пикселей слоя в пиксели кадра от его угла.
    at: sk::Matrix,
}

impl Grid {
    /// `None` — масштаб слоя и холста один или его нет: содержимое рисуется прямо на холст.
    fn new(contents: Rect, scroll: (f32, f32), slot: &FrameSlot) -> Option<Grid> {
        let s = slot.scale;
        let local = slot.matrix.to_m33();
        let from = (-scroll.0 * s, -scroll.1 * s);
        let screen = slot.outer.screen? * local * sk::Matrix::translate(from);
        let k = scales(&screen)?;
        let own = scales(&local)?;
        let same = |a: f32, b: f32| (a - b).abs() <= b / 4096.0;
        if same(k.0, own.0) && same(k.1, own.1) {
            return None;
        }
        // cc `TransformTree::UpdateSnapping` (property_tree.cc:914): перенос узла прокрутки на экране —
        // целый, если матрица — масштаб с переносом.
        let snap = |t: f32, k: f32| (t.round() - t) / k;
        let (x, y) = if screen.is_scale_translate() {
            (from.0 + snap(screen.translate_x(), screen.scale_x()), from.1 + snap(screen.translate_y(), screen.scale_y()))
        } else {
            from
        };
        let whole = sk::Rect::from_xywh(contents.x * s * k.0, contents.y * s * k.1, contents.width * s * k.0, contents.height * s * k.1);
        let seen = sk::Rect::from_xywh(-x * k.0, -y * k.1, slot.width as f32 * k.0, slot.height as f32 * k.1);
        let (whole, seen): (sk::IRect, sk::IRect) = (whole.round_out(), seen.round_out());
        let area = sk::IRect::intersect(&whole, &seen.with_outset((2, 2)))?;
        let mut at = sk::Matrix::translate((x, y));
        at.pre_scale((1.0 / k.0, 1.0 / k.1), None);
        at.pre_translate((area.left as f32, area.top as f32));
        Some(Grid { k, area, at })
    }

    fn raster(&self, list: &DisplayList<'_>, slot: &FrameSlot, frames: &mut Frames<'_>) -> Result<sk::Image, RasterError> {
        let info = surface_info(self.area.width(), self.area.height());
        let mut surface = sk::surfaces::raster(&info, None, None).ok_or(RasterError::Surface)?;
        let canvas = surface.canvas();
        canvas.translate((-self.area.left, -self.area.top));
        canvas.scale(self.k);
        let outer = Outer { transformed: true, screen: None, ..slot.outer };
        draw_items(canvas, list, Map { x: 0.0, y: 0.0, s: slot.scale }, false, outer, frames)?;
        Ok(surface.image_snapshot())
    }
}

/// Масштаб матрицы по осям (`gfx::TryComputeTransform2dScaleComponents`, transform_util.cc:140).
fn scales(m: &sk::Matrix) -> Option<(f32, f32)> {
    let w = m[8].abs();
    let k = (m.scale_x().hypot(m.skew_y()) / w, m.skew_x().hypot(m.scale_y()) / w);
    (m[6] == 0.0 && m[7] == 0.0 && k.0.is_normal() && k.1.is_normal()).then_some(k)
}

/// Кадр `id` в блоке содержимого владельца `dest`, обрезанный им и контуром `clip`. Кадр, которого
/// на холсте не видно, не запрашивается.
pub(super) fn draw(
    canvas: &sk::Canvas,
    map: Map,
    (id, dest, clip): (u32, Rect, Option<&Contour>),
    outer: Outer,
    frames: &mut Frames<'_>,
) -> Result<(), RasterError> {
    let r = map.irect_persistent(dest).sk_irect();
    if r.is_empty() {
        return Ok(());
    }
    let count = canvas.save();
    transform::clip(canvas, r, outer.transformed);
    if let Some(c) = clip {
        contour::clip(canvas, map, c, outer.transformed);
    }
    if canvas.device_clip_bounds().is_some() {
        canvas.translate((r.left as f32, r.top as f32));
        let slot = FrameSlot { matrix: canvas.local_to_device(), width: r.width(), height: r.height(), scale: map.s, outer };
        if let Some(content) = frames(id, &slot)? {
            content.play(canvas, &slot, clip.is_some());
        }
    }
    canvas.restore_to_count(count);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::{Item, Pixels, Rgba, Surface, rasterize_with, record_with};
    use super::*;

    const RED: Rgba = Rgba::new(255, 0, 0, 255);
    const BLUE: Rgba = Rgba::new(0, 0, 255, 255);
    const WHITE: Rgba = Rgba::new(255, 255, 255, 255);
    const PAGE: Rect = Rect::new(0.0, 0.0, 100.0, 100.0);

    fn list(items: Vec<Item<'static>>) -> DisplayList<'static> {
        DisplayList { items }
    }

    fn frame(id: u32, dest: Rect) -> Item<'static> {
        Item::Frame { id, dest, clip: None }
    }

    /// Кадр 0 вкладывает кадр 1 с отступом 10,4; кадр 1 залит синим.
    fn nested(id: u32, slot: &FrameSlot) -> Result<Option<FrameContent>, RasterError> {
        let items = match id {
            0 => vec![Item::Fill { rect: Rect::new(0.0, 0.0, 500.0, 500.0), color: RED }, frame(1, Rect::new(10.4, 10.4, 20.0, 20.0))],
            _ => vec![Item::Fill { rect: Rect::new(0.0, 0.0, 500.0, 500.0), color: BLUE }],
        };
        record_frame(&list(items), &list(Vec::new()), (0.0, 0.0), None, slot, &mut nested).map(Some)
    }

    fn pixels(items: Vec<Item<'static>>, frames: &mut Frames<'_>) -> Pixels {
        rasterize_with(&list(items), PAGE, 1.0, Some(WHITE), frames).unwrap()
    }

    /// Начало кадра округляется на каждом уровне: 20,4 → 20 и ещё 10,4 → 10, то есть 30, а не 31.
    #[test]
    fn each_level_has_its_own_grid() {
        let p = pixels(vec![frame(0, Rect::new(20.4, 20.4, 50.0, 50.0))], &mut nested);
        let at = |x| p.pixel(x, 35).unwrap();
        assert_eq!([at(19), at(20), at(29), at(30), at(49), at(50), at(69), at(70)], [WHITE, RED, RED, BLUE, BLUE, RED, RED, WHITE]);
    }

    /// Кадр в поверхности сжатой вдвое грани: край места и края содержимого на полпикселя сглажены.
    #[test]
    fn frame_in_a_squeezed_surface_is_smooth() {
        let r = Rect::new(20.0, 20.0, 40.0, 20.0);
        let squeeze = [0.5, 0.0, 10.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        let surface = Surface { matrix: squeeze, scale: Some((0.5, 1.0, true)), origin: (20.0, 20.0), rect: r, reach: r, layer: false };
        let items = vec![Item::PushSurface(Box::new(surface)), frame(0, Rect::new(25.0, 22.0, 30.0, 10.0)), Item::PopSurface];
        let inner = |_: u32, slot: &FrameSlot| {
            let items = vec![
                Item::Fill { rect: Rect::new(-9.0, 0.0, 500.0, 500.0), color: RED },
                Item::Fill { rect: Rect::new(10.0, 0.0, 10.0, 500.0), color: BLUE },
            ];
            record_frame(&list(items), &list(Vec::new()), (0.0, 0.0), None, slot, &mut |_, _| Ok(None)).map(Some)
        };
        let p = pixels(items, &mut { inner });
        let row: Vec<Rgba> = (21..39).map(|x| p.pixel(x, 25).unwrap()).collect();
        let half = |c: Rgba, a: Rgba, b: Rgba| {
            let near = |c: u8, a: u8, b: u8| (i32::from(c) * 2 - i32::from(a) - i32::from(b)).abs() <= 4;
            near(c.r, a.r, b.r) && near(c.g, a.g, b.g) && near(c.b, a.b, b.b)
        };
        assert!(row[0] == WHITE && half(row[1], WHITE, RED) && row[2] == RED, "{row:?}");
        assert!(half(row[6], RED, BLUE) && row[7] == BLUE && half(row[11], RED, BLUE), "{row:?}");
        assert!(row[15] == RED && half(row[16], RED, WHITE) && row[17] == WHITE, "{row:?}");
    }

    /// Прокручиваемый кадр сжатой вдвое грани — слой в половинном масштабе с началом в целом пикселе
    /// экрана (22,5 -> 23, то есть на пиксель поверхности правее): синее 10..20 в поверхности — 16..26,
    /// края размыты растяжением вдвое и ещё раз выборкой поверхности.
    #[test]
    fn scrolled_frame_is_a_layer_at_screen_scale() {
        let r = Rect::new(20.0, 20.0, 40.0, 20.0);
        let surface = |matrix, r: Rect| Item::PushSurface(Box::new(Surface { matrix, scale: Some((1.0, 1.0, true)), origin: (r.x, r.y), rect: r, reach: r, layer: false }));
        let squeeze = [0.5, 0.0, 10.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        let shift = [1.0, 0.0, 0.5, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        let items = vec![
            surface(squeeze, r),
            frame(0, Rect::new(25.0, 22.0, 30.0, 10.0)),
            Item::PopSurface,
            surface(shift, Rect::new(70.0, 70.0, 4.0, 4.0)),
            Item::PopSurface,
        ];
        let shoot = |contents: Option<Rect>, scroll: f32| {
            let inner = move |_: u32, slot: &FrameSlot| {
                let items = vec![
                    Item::Fill { rect: Rect::new(0.0, 0.0, 70.0, 50.0), color: RED },
                    Item::Fill { rect: Rect::new(10.0 + scroll, 0.0, 10.0, 50.0), color: BLUE },
                ];
                record_frame(&list(items), &list(Vec::new()), (scroll, 0.0), contents, slot, &mut |_, _| Ok(None)).map(Some)
            };
            let p = pixels(items.clone(), &mut { inner });
            [26, 27, 28, 29, 31, 32, 33, 34].map(|x| p.pixel(x, 25).unwrap().r)
        };
        let near = |got: [u8; 8], want: [u8; 8]| assert!(got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 3), "{got:?} {want:?}");
        let contents = Some(Rect::new(0.0, 0.0, 70.0, 50.0));
        near(shoot(contents, 0.0), [255, 223, 32, 0, 0, 32, 223, 255]);
        // Прокрутка на целый пиксель экрана ничего не меняет; без слоя края целые.
        near(shoot(contents, 4.0), [255, 223, 32, 0, 0, 32, 223, 255]);
        near(shoot(None, 0.0), [255, 128, 0, 0, 0, 128, 255, 255]);
    }

    /// Полосы окна кадра не прокручиваются с его слоем и не обрезаются его содержимым (0..20, видно с 4).
    #[test]
    fn window_bars_lie_over_the_scrolled_layer() {
        let r = Rect::new(20.0, 20.0, 40.0, 20.0);
        let far = Rect::new(70.0, 70.0, 4.0, 4.0);
        let surface = |matrix, r: Rect| Item::PushSurface(Box::new(Surface { matrix, scale: Some((1.0, 1.0, true)), origin: (r.x, r.y), rect: r, reach: r, layer: false }));
        let items = vec![
            surface([0.5, 0.0, 10.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0], r),
            frame(0, Rect::new(25.0, 22.0, 30.0, 10.0)),
            Item::PopSurface,
            surface([1.0, 0.0, 0.5, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0], far),
            Item::PopSurface,
        ];
        for contents in [Some(Rect::new(0.0, 0.0, 20.0, 50.0)), None] {
            let p = pixels(items.clone(), &mut |_, slot| {
                let page = list(vec![Item::Fill { rect: Rect::new(0.0, 0.0, 20.0, 50.0), color: RED }]);
                let bars = list(vec![Item::Fill { rect: Rect::new(24.0, 0.0, 10.0, 50.0), color: BLUE }]);
                let c = record_frame(&page, &bars, (4.0, 0.0), contents, slot, &mut |_, _| Ok(None))?;
                assert_eq!(matches!(c.drawn, Drawn::Layer(_)), contents.is_some());
                Ok(Some(c))
            });
            assert_eq!([26, 35].map(|x| p.pixel(x, 25).unwrap()), [RED, BLUE], "{contents:?}");
        }
    }

    /// Непрозрачный слой кладётся без смешивания, и выборка округляется (`#c52f37` — точка 82,61 ячейки
    /// `j-frame-face-turned`, снятой в Chrome 157); прозрачный или обрезанный контуром — со смешиванием,
    /// дробь отбрасывается.
    #[test]
    fn opaque_layer_is_drawn_without_blending() {
        let r = Rect::new(20.0, 20.0, 40.0, 20.0);
        let matrix = [0.5, 0.0, 10.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        let squeeze = Surface { matrix, scale: Some((1.0, 1.0, true)), origin: (20.0, 20.0), rect: r, reach: r, layer: false };
        let shoot = |contents: Rect, radius: f32| {
            let dest = Rect::new(25.0, 22.0, 30.0, 10.0);
            let clip = (radius > 0.0).then(|| Box::new(Contour { rect: dest, radii: super::super::Radii([[radius; 2]; 4]), insets: [0.0; 4] }));
            // Вторая плоскость, сдвинутая на полпикселя, включает билинейную выборку поверхностям листа.
            let far = Rect::new(70.0, 70.0, 4.0, 4.0);
            let shift = Surface { matrix: [1.0, 0.0, 0.5, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0], origin: (70.0, 70.0), rect: far, reach: far, ..squeeze };
            let surface = |s| Item::PushSurface(Box::new(s));
            let items = vec![surface(squeeze), Item::Frame { id: 0, dest, clip }, Item::PopSurface, surface(shift), Item::PopSurface];
            let p = pixels(items, &mut |_, slot| {
                let items = vec![
                    Item::Fill { rect: Rect::new(0.0, 0.0, 70.0, 50.0), color: Rgba::new(0xdd, 0x22, 0x22, 255) },
                    Item::Fill { rect: Rect::new(10.0, 0.0, 10.0, 50.0), color: Rgba::new(0x22, 0x88, 0xcc, 255) },
                ];
                record_frame(&list(items), &list(Vec::new()), (0.0, 0.0), Some(contents), slot, &mut |_, _| Ok(None)).map(Some)
            });
            p.pixel(27, 25).unwrap()
        };
        let (rounded, cut) = (Rgba::new(0xc5, 0x2f, 0x37, 255), Rgba::new(0xc5, 0x2e, 0x37, 255));
        assert_eq!(shoot(Rect::new(0.0, 0.0, 70.0, 50.0), 0.0), rounded);
        assert_eq!(shoot(Rect::new(0.0, 0.0, 71.0, 50.0), 0.0), cut);
        assert_eq!(shoot(Rect::new(0.0, 0.0, 70.0, 50.0), 2.0), cut);
    }

    /// Фон под всей областью — одна непрозрачная заливка до первой смены свойств отрисовки.
    #[test]
    fn opaque_background_comes_before_property_changes() {
        let area = Rect::new(0.0, 0.0, 70.0, 50.0);
        let fill = |w: f32, a| Item::Fill { rect: Rect::new(0.0, 0.0, w, 50.0), color: Rgba::new(1, 2, 3, a) };
        assert!(list(vec![fill(10.0, 255), fill(70.0, 255)]).opaque_under(area));
        assert!(!list(vec![fill(70.0, 254)]).opaque_under(area));
        assert!(!list(vec![fill(69.0, 255)]).opaque_under(area));
        assert!(!list(vec![Item::PushOpacity(1.0), fill(70.0, 255), Item::PopOpacity]).opaque_under(area));
    }

    /// Размер места кадра не зависит от положения: 46,328125 CSS px при плотности 1.5 — 69,49 точки,
    /// то есть 69 и у начала в целом пикселе, и на 1/64 дальше, где края порознь дают 69,5.
    #[test]
    fn slot_size_does_not_depend_on_its_place() {
        for at in [20.0, 20.015_625] {
            let mut sizes = Vec::new();
            let items = vec![frame(0, Rect::new(at, at, 46.328_125, 46.328_125))];
            let p = rasterize_with(&list(items), PAGE, 1.5, Some(WHITE), &mut |id, slot| {
                sizes.push((slot.width, slot.height));
                nested(id, slot)
            });
            let p = p.unwrap();
            assert_eq!(sizes[0], (69, 69), "{at}");
            assert_eq!([29, 30, 98, 99].map(|x| p.pixel(x, 31).unwrap()), [WHITE, RED, RED, WHITE], "{at}");
            assert_eq!([29, 30, 98, 99].map(|y| p.pixel(31, y).unwrap()), [WHITE, RED, RED, WHITE], "{at}");
        }
    }

    /// Запись кадра окна `--show` и растр снимка дают одни пиксели, и под преобразованием.
    #[test]
    fn recorded_page_equals_raster() {
        let turn = Item::PushTransform(Box::new([0.8, -0.6, 30.0, 0.6, 0.8, -10.0, 0.0, 0.0, 1.0]), (0.0, 0.0));
        let items = || vec![turn.clone(), frame(0, Rect::new(20.4, 20.4, 50.0, 50.0)), Item::PopTransform];
        let direct = pixels(items(), &mut nested);
        let shown = record_with(&list(items()), PAGE, 1.0, WHITE, &mut nested).unwrap().raster().unwrap();
        let rgba: Vec<u8> = shown.bgra.chunks(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
        assert!(direct.data().chunks(4).any(|p| p == [0, 0, 255, 255]));
        assert_eq!(direct.data(), rgba);
    }

    /// Прежняя запись на новом месте и в новом размере: содержимое прежнее, обрезка — текущая.
    #[test]
    fn kept_content_moves_with_its_slot() {
        let mut kept = None;
        pixels(vec![frame(0, Rect::new(0.0, 0.0, 50.0, 50.0))], &mut |id, slot| {
            kept = nested(id, slot)?;
            Ok(kept.clone())
        });
        let kept = kept.unwrap();
        let mut fits = Vec::new();
        let mut shoot = |dest| {
            pixels(vec![frame(0, dest)], &mut |_, slot| {
                fits.push(kept.fits(slot));
                Ok(Some(kept.clone()))
            })
        };
        let moved = shoot(Rect::new(40.0, 0.0, 50.0, 50.0));
        assert_eq!([39, 40, 50, 69, 70, 89, 90].map(|x| moved.pixel(x, 15).unwrap()), [WHITE, RED, BLUE, BLUE, RED, RED, WHITE]);
        let cut = shoot(Rect::new(40.0, 0.0, 20.0, 50.0));
        assert_eq!([50, 59, 60].map(|x| cut.pixel(x, 15).unwrap()), [BLUE, BLUE, WHITE]);
        assert_eq!(fits, [true, false]);
    }

    /// Кадр вне холста и пустой кадр не запрашиваются.
    #[test]
    fn unseen_frames_are_not_asked() {
        let mut asked = Vec::new();
        let items = vec![frame(0, Rect::new(0.0, 200.0, 50.0, 50.0)), frame(1, Rect::new(5.0, 5.0, 0.0, 50.0)), frame(2, Rect::new(5.0, 5.0, 5.0, 5.0))];
        pixels(items, &mut |id, _| {
            asked.push(id);
            Ok(None)
        });
        assert_eq!(asked, [2]);
    }
}
