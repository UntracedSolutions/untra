//! Рисование окна `--show`: кадр страницы на всё окно, поверх — отметки (`show_marks.rs`),
//! в одну непрозрачную картинку BGRA8. Вызывает зритель `cli` на своём потоке; страница об этом не знает.

use std::cell::OnceCell;

use skia_safe as sk;
use sk::{AlphaType, ColorType, ImageInfo, Paint};

use crate::raster::page_color;
use crate::{MAX_PIXELS, MAX_SIDE, RasterError};

#[path = "show_marks.rs"]
mod marks;
pub use marks::{Held, Marks, Ring, RingButton};

/// Картинка BGRA8: строки сверху вниз, шаг `width * 4`, непрозрачная.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Кадр страницы, записанный командами рисования: поток страницы платит за запись, пиксели считает
/// зритель. Неизменяем, на страницу не ссылается: картинки, маски глифов и гарнитуры — в записи.
#[derive(Clone)]
pub struct Recorded {
    picture: sk::Picture,
    width: u32,
    height: u32,
}

const _: () = {
    const fn sent<T: Send + Sync>() {}
    sent::<Recorded>();
};

impl std::fmt::Debug for Recorded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Recorded({}x{})", self.width, self.height)
    }
}

impl Recorded {
    /// Размер — в пределах растра снимков (`raster::device_size`).
    pub(crate) fn new(picture: sk::Picture, width: u32, height: u32) -> Recorded {
        Recorded { picture, width, height }
    }

    /// Размер кадра в пикселях.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Пиксели кадра. Дорого: зовёт зритель на своём потоке, один раз на кадр. Формат поверхности —
    /// тот же, что у снимка: в другом Skia округляет градиенты и полупрозрачное иначе (±1).
    pub fn raster(&self) -> Result<RawFrame, RasterError> {
        crate::skia_init::ensure();
        let info = crate::raster::surface_info(self.width as i32, self.height as i32);
        let row = self.width as usize * 4;
        let mut bgra = vec![0u8; row * self.height as usize];
        let mut surface = sk::surfaces::wrap_pixels(&info, &mut bgra, row, None).ok_or(RasterError::Surface)?;
        self.picture.playback(surface.canvas());
        drop(surface);
        swap_page_order(&mut bgra);
        Ok(RawFrame { width: self.width, height: self.height, bgra })
    }
}

/// Что нарисовать; координаты — CSS px `viewport`.
#[derive(Debug, Clone, Copy)]
pub struct Scene<'a> {
    /// Последний кадр окна просмотра; `None` — кадра ещё не было.
    pub page: Option<&'a RawFrame>,
    pub viewport: (f32, f32),
    /// `None` — мыши ещё не было.
    pub cursor: Option<(f32, f32)>,
    /// Настоящие точки пути: x, y, возраст 0..1 (1 — погас); старшие первыми.
    pub trail: &'a [(f32, f32, f32)],
    pub rings: &'a [Ring],
    /// Что делает агент: переход и загрузка, набор, прокрутка, удержание кнопки.
    pub marks: Marks<'a>,
    /// Номер кадра `page`: сменился кадр — сменился номер. По нему [`Painter`] держит страницу в размере окна.
    pub page_id: u64,
    /// DPI окна / 96: размер отметок; на размер страницы не влияет.
    pub scale: f32,
}

/// Окно без кадра страницы (BGRA).
const BACKDROP: [u8; 4] = [0x18, 0x16, 0x15, 0xff];

/// Рисует картинку окна; живёт на потоке зрителя.
#[derive(Default)]
pub struct Painter {
    fitted: Option<Fitted>,
    /// Шрифт плашек: ищется при первой из них.
    letters: OnceCell<Option<marks::Letters>>,
}

/// Страница в размере окна: наложение перерисовывается чаще, чем приходят кадры.
struct Fitted {
    /// `page_id`, размер кадра.
    key: (u64, u32, u32),
    image: RawFrame,
}

impl RawFrame {
    /// PNG для `UNTRA_SHOW_DUMP`.
    pub fn encode_png(&self) -> Result<Vec<u8>, RasterError> {
        if self.width == 0 || self.height == 0 {
            return Err(RasterError::Empty);
        }
        if !self.is_whole() {
            return Err(RasterError::Encode);
        }
        let mut data = self.bgra.clone();
        swap_page_order(&mut data);
        let pixmap = sk::Pixmap::new(&info(self.width, self.height), &mut data, self.width as usize * 4).ok_or(RasterError::Encode)?;
        let mut out = Vec::new();
        if !sk::png_encoder::encode(&pixmap, &mut out, &sk::png_encoder::Options::default()) {
            return Err(RasterError::Encode);
        }
        Ok(out)
    }

    /// Непустая картинка в пределах растра, длина буфера — по размеру.
    fn is_whole(&self) -> bool {
        fits(self.width, self.height) && self.bgra.len() == self.width as usize * self.height as usize * 4
    }
}

/// Непустой размер в пределах растра снимков.
fn fits(w: u32, h: u32) -> bool {
    w > 0 && h > 0 && w <= MAX_SIDE && h <= MAX_SIDE && u64::from(w) * u64::from(h) <= MAX_PIXELS
}

fn info(w: u32, h: u32) -> ImageInfo {
    ImageInfo::new((w as i32, h as i32), page_color(), AlphaType::Opaque, None)
}

/// BGRA кадра ↔ порядок каналов [`page_color`]: расходятся только на Mac (N32 — RGBA).
fn swap_page_order(px: &mut [u8]) {
    if page_color() == ColorType::RGBA8888 {
        px.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p.swap(0, 2));
    }
}

impl Painter {
    pub fn new() -> Painter {
        Painter::default()
    }

    /// Картинка окна ровно `width` x `height`, страница занимает её целиком: пропорции держит окно, здесь
    /// они не проверяются. Нулевая сторона — без пикселей; больше `MAX_SIDE`/`MAX_PIXELS` — пустая 0 x 0.
    pub fn compose(&mut self, scene: &Scene<'_>, width: u32, height: u32) -> RawFrame {
        if width == 0 || height == 0 {
            return RawFrame { width, height, bgra: Vec::new() };
        }
        if !fits(width, height) {
            return RawFrame::default();
        }
        crate::skia_init::ensure();
        let mut out = match scene.page.filter(|p| p.is_whole()) {
            Some(p) if (p.width, p.height) == (width, height) => p.clone(),
            Some(p) => self.fit_page(p, scene.page_id, width, height).clone(),
            None => backdrop(width, height),
        };
        swap_page_order(&mut out.bgra);
        if let Some(mut surface) = sk::surfaces::wrap_pixels(&info(width, height), &mut out.bgra, None, None) {
            marks::draw(surface.canvas(), scene, (width as f32, height as f32), &self.letters);
        }
        swap_page_order(&mut out.bgra);
        out
    }

    /// Страница в размере окна; тот же кадр в том же размере второй раз не растягивается.
    fn fit_page(&mut self, page: &RawFrame, id: u64, w: u32, h: u32) -> &RawFrame {
        let key = (id, page.width, page.height);
        let hit = self.fitted.take().filter(|f| f.key == key && (f.image.width, f.image.height) == (w, h));
        let fitted = hit.unwrap_or_else(|| Fitted { key, image: resize(page, w, h) });
        &self.fitted.insert(fitted).image
    }
}

fn backdrop(width: u32, height: u32) -> RawFrame {
    RawFrame { width, height, bgra: BACKDROP.repeat(width as usize * height as usize) }
}

/// Кадр, растянутый ровно на `w` x `h`; линейная выборка, за краем кадра — его крайние пиксели.
fn resize(page: &RawFrame, w: u32, h: u32) -> RawFrame {
    let mut out = backdrop(w, h);
    swap_page_order(&mut out.bgra);
    let (from, row) = (info(page.width, page.height), page.width as usize * 4);
    let image = if page_color() == ColorType::BGRA8888 {
        sk::images::raster_from_data(&from, sk::Data::new_copy(&page.bgra), row)
    } else {
        // Перестановка каналов — вместе с той же одной копией кадра.
        sk::surfaces::raster(&from, None, None).and_then(|mut s| {
            let bgra = from.with_color_type(ColorType::BGRA8888);
            s.canvas().write_pixels(&bgra, &page.bgra, row, (0, 0)).then(|| s.image_snapshot())
        })
    };
    let surface = sk::surfaces::wrap_pixels(&info(w, h), &mut out.bgra, None, None);
    if let (Some(image), Some(mut surface)) = (image, surface) {
        let sampling = sk::SamplingOptions::new(sk::FilterMode::Linear, sk::MipmapMode::None);
        let place = sk::Rect::from_wh(w as f32, h as f32);
        surface.canvas().draw_image_rect_with_sampling_options(&image, None, place, sampling, &Paint::default());
    }
    swap_page_order(&mut out.bgra);
    out
}
