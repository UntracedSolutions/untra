//! Преобразования `createImageBitmap` (Blink `StaticBitmapImageTransform`,
//! platform/graphics/static_bitmap_image_transform.cc) и строгое декодирование исходных байтов
//! (`ImageBitmap::GetSkImageFromDecoder`): кадр целиком или ничего.

use skia_safe as sk;
use sk::{AlphaType, ColorType, EncodedOrigin, ImageInfo};

use crate::image::{self, Image};
use crate::raster::Pixels;

/// Качество растягивания (`cc::PaintFlags::FilterQuality`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Filter {
    #[default]
    Nearest,
    Low,
    Medium,
    High,
}

impl Filter {
    /// `PaintFlags::FilterQualityToSkSamplingOptions` (cc/paint/paint_flags.cc:178).
    pub(crate) fn sampling(self) -> sk::SamplingOptions {
        use sk::{CubicResampler, FilterMode, MipmapMode, SamplingOptions};
        match self {
            Filter::Nearest => SamplingOptions::default(),
            Filter::Low => SamplingOptions::new(FilterMode::Linear, MipmapMode::None),
            Filter::Medium => SamplingOptions::new(FilterMode::Linear, MipmapMode::Nearest),
            Filter::High => SamplingOptions::from(CubicResampler::catmull_rom()),
        }
    }
}

/// Прямоугольник в пикселях; стороны не отрицательны.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl IntRect {
    /// `gfx::IntersectRects`; без общей части — пустой.
    pub fn intersect(self, w: i32, h: i32) -> IntRect {
        let end = |at: i32, len: i32, max: i32| (i64::from(at) + i64::from(len)).min(i64::from(max)) as i32;
        let (x, y) = (self.x.max(0), self.y.max(0));
        let (x1, y1) = (end(self.x, self.w, w), end(self.y, self.h, h));
        if x1 <= x || y1 <= y { IntRect { x: 0, y: 0, w: 0, h: 0 } } else { IntRect { x, y, w: x1 - x, h: y1 - y } }
    }
}

/// Ориентация EXIF (`ImageOrientationEnum`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Orientation(EncodedOrigin);

impl Default for Orientation {
    fn default() -> Self {
        Orientation(EncodedOrigin::TopLeft)
    }
}

impl Orientation {
    /// Номер EXIF, 1–8.
    pub fn exif(self) -> u8 {
        self.0 as u8
    }

    pub fn from_exif(v: u8) -> Option<Orientation> {
        use EncodedOrigin::*;
        [TopLeft, TopRight, BottomRight, BottomLeft, LeftTop, RightTop, RightBottom, LeftBottom]
            .into_iter()
            .find(|o| *o as u8 == v)
            .map(Orientation)
    }

    /// `ImageOrientation::UsesWidthAsHeight`.
    pub fn swaps(self) -> bool {
        self.exif() >= EncodedOrigin::LeftTop as u8
    }

    /// Место пикселя растра `w`×`h` в повёрнутой картинке (прямое отображение `SkEncodedOriginToMatrix`).
    fn place(self, (x, y): (usize, usize), (w, h): (usize, usize)) -> (usize, usize) {
        match self.0 {
            EncodedOrigin::TopLeft => (x, y),
            EncodedOrigin::TopRight => (w - 1 - x, y),
            EncodedOrigin::BottomRight => (w - 1 - x, h - 1 - y),
            EncodedOrigin::BottomLeft => (x, h - 1 - y),
            EncodedOrigin::LeftTop => (y, x),
            EncodedOrigin::RightTop => (h - 1 - y, x),
            EncodedOrigin::RightBottom => (h - 1 - y, w - 1 - x),
            EncodedOrigin::LeftBottom => (y, w - 1 - x),
        }
    }
}

/// Растровая картинка и её ориентация (`StaticBitmapImage`); копия дешёвая.
#[derive(Clone)]
pub struct BitmapImage {
    image: sk::Image,
    origin: EncodedOrigin,
}

impl PartialEq for BitmapImage {
    fn eq(&self, other: &Self) -> bool {
        self.image.unique_id() == other.image.unique_id() && self.origin == other.origin
    }
}

impl std::fmt::Debug for BitmapImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "BitmapImage({}x{}, {:?})", self.image.width(), self.image.height(), self.origin)
    }
}

fn info(w: i32, h: i32, alpha: AlphaType, space: Option<sk::ColorSpace>) -> ImageInfo {
    ImageInfo::new((w, h), ColorType::RGBA8888, alpha, space)
}

/// Буфер растра нулей; `None` — пустой или больше `i32::MAX` байт (`SkSurfaceValidateRasterInfo`).
fn buffer(w: i32, h: i32) -> Option<Vec<u8>> {
    let bytes = i64::from(w) * i64::from(h) * 4;
    (w > 0 && h > 0 && bytes <= i64::from(i32::MAX)).then(|| vec![0u8; bytes as usize])
}

impl BitmapImage {
    /// Пиксели без премультипликации; `premultiplied` — тип альфы исходной картинки: у умноженной
    /// фильтруется цвет, умноженный на альфу.
    pub fn from_pixels(px: &Pixels, premultiplied: bool) -> Option<BitmapImage> {
        crate::skia_init::ensure();
        let (w, h) = (i32::try_from(px.width()).ok()?, i32::try_from(px.height()).ok()?);
        let own = info(w, h, AlphaType::Unpremul, Some(sk::ColorSpace::new_srgb()));
        let row = w as usize * 4;
        let mut image = sk::images::raster_from_data(&own, sk::Data::new_copy(px.data()), row)?;
        if premultiplied {
            let premul = own.with_alpha_type(AlphaType::Premul);
            let mut data = buffer(w, h)?;
            if !image.read_pixels(&premul, &mut data, row, (0, 0), sk::image::CachingHint::Disallow) {
                return None;
            }
            image = sk::images::raster_from_data(&premul, sk::Data::new_copy(&data), row)?;
        }
        Some(BitmapImage { image, origin: EncodedOrigin::TopLeft })
    }

    /// Уже повёрнутые пиксели картинки с ориентацией: растр — до поворота, как его хранит Blink
    /// (`StaticBitmapImage::Orientation` остаётся у `ImageBitmap`), вырезка идёт через `unorient`.
    pub fn from_oriented(px: &Pixels, premultiplied: bool, orientation: Orientation) -> Option<BitmapImage> {
        if orientation == Orientation::default() {
            return BitmapImage::from_pixels(px, premultiplied);
        }
        let (ow, oh) = (px.width() as usize, px.height() as usize);
        let (w, h) = if orientation.swaps() { (oh, ow) } else { (ow, oh) };
        let mut raw = vec![0u8; px.data().len()];
        let (from, _) = px.data().as_chunks::<4>();
        for (i, p) in raw.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = orientation.place((i % w, i / w), (w, h));
            *p = from[y * ow + x];
        }
        let raw = Pixels::new(w as u32, h as u32, raw).ok()?;
        Some(BitmapImage { origin: orientation.0, ..BitmapImage::from_pixels(&raw, premultiplied)? })
    }

    /// Растр загруженной картинки: sRGB, ориентация уже применена. У SVG и градиента — `None`.
    /// Непрозрачная тоже `kPremul`, как у cc (`PaintShader::CreateDecodedImage`, paint_shader.cc:437); на узоре
    /// разницы байтов с `kOpaque` замером не нашлось. `createImageBitmap` декодирует файл заново
    /// ([`BitmapImage::decode`]), и там она `kOpaque`.
    pub fn from_image(image: &Image) -> Option<BitmapImage> {
        Some(BitmapImage { image: image.raster()?.clone(), origin: EncodedOrigin::TopLeft })
    }

    /// Первый кадр закодированной картинки (`ImageDecoder::Create` со всеми данными): формат — по
    /// сигнатуре, недочитанный кадр — ошибка (`kFrameComplete`). `premultiply` — `AlphaOption`,
    /// `color` — `ColorBehavior::kTag`; без него числа пикселей считаются sRGB (`kIgnore`).
    pub fn decode(bytes: &[u8], premultiply: bool, color: bool) -> Option<BitmapImage> {
        crate::skia_init::ensure();
        if !sniff(bytes) {
            return None;
        }
        let webp = bytes.starts_with(b"RIFF");
        if webp && image::webp_truncated(bytes) != Some(false) {
            return None;
        }
        let data = if color { sk::Data::new_copy(&image::png_colors(bytes)) } else { sk::Data::new_copy(bytes) };
        let mut codec = sk::Codec::from_data(data)?;
        let own = codec.info();
        // `VP8X`: анимация — без профиля, кадр с альфой без её флага цвет на альфу не умножает
        // (`WEBPImageDecoder`, как в `Image::decode`).
        let flags = if webp && bytes.get(12..16) == Some(b"VP8X") { bytes.get(20).copied() } else { None };
        let animated = flags.is_some_and(|f| f & image::WEBP_ANIMATION != 0);
        let raw = flags.is_some_and(|f| f & image::WEBP_ALPHA == 0);
        // Blink `SizeCalculationMayOverflow`: предел проверяется до выделения памяти.
        let mut out = buffer(own.width(), own.height())?;
        let row = own.width() as usize * 4;
        let stored_alpha = match (own.is_opaque(), premultiply) {
            (true, _) => AlphaType::Opaque,
            (false, true) => AlphaType::Premul,
            (false, false) => AlphaType::Unpremul,
        };
        let space = if color && !animated { own.color_space() } else { None };
        let read_alpha = if raw && stored_alpha == AlphaType::Premul { AlphaType::Unpremul } else { stored_alpha };
        let read = info(own.width(), own.height(), read_alpha, space.clone());
        if codec.get_pixels_with_options(&read, &mut out, row, None) != sk::codec::Result::Success {
            return None;
        }
        // Ориентацию WebP декодер Blink не читает.
        let origin = if webp { EncodedOrigin::TopLeft } else { codec.origin() };
        let stored = read.with_alpha_type(stored_alpha).with_color_space(space.unwrap_or_else(sk::ColorSpace::new_srgb));
        let image = sk::images::raster_from_data(&stored, sk::Data::new_copy(&out), row)?;
        Some(BitmapImage { image, origin })
    }

    pub(crate) fn sk(&self) -> &sk::Image {
        &self.image
    }

    /// Размер до поворота (`StaticBitmapImage::GetSize`).
    pub fn raw_size(&self) -> (i32, i32) {
        (self.image.width(), self.image.height())
    }

    /// Размер после поворота.
    pub fn size(&self) -> (i32, i32) {
        let (w, h) = self.raw_size();
        if self.swaps() { (h, w) } else { (w, h) }
    }

    pub fn orientation(&self) -> Orientation {
        Orientation(self.origin)
    }

    fn swaps(&self) -> bool {
        self.orientation().swaps()
    }

    /// `ComputeSubsetParameters` (static_bitmap_image_transform.cc:111): прямоугольник повёрнутой
    /// картинки → растр. Матрица — `TransformFromDefault(unoriented_source_size)`
    /// (image_orientation.cc:35), как у Blink: для 6 и 8 это не обратный поворот, и несимметричная
    /// вырезка попадает на противоположную сторону картинки.
    fn unorient(&self, r: IntRect) -> Option<IntRect> {
        let (w, h) = (i64::from(self.image.width()), i64::from(self.image.height()));
        let (x, y, rw, rh) = (i64::from(r.x), i64::from(r.y), i64::from(r.w), i64::from(r.h));
        let (x, y, rw, rh) = match self.origin {
            EncodedOrigin::TopLeft => (x, y, rw, rh),
            EncodedOrigin::TopRight => (w - x - rw, y, rw, rh),
            EncodedOrigin::BottomRight => (w - x - rw, h - y - rh, rw, rh),
            EncodedOrigin::BottomLeft => (x, h - y - rh, rw, rh),
            EncodedOrigin::LeftTop => (y, x, rh, rw),
            EncodedOrigin::RightTop => (w - y - rh, x, rh, rw),
            EncodedOrigin::RightBottom => (w - y - rh, h - x - rw, rh, rw),
            EncodedOrigin::LeftBottom => (y, h - x - rw, rh, rw),
        };
        let int = |v: i64| i32::try_from(v).ok();
        Some(IntRect { x: int(x)?, y: int(y)?, w: int(rw)?, h: int(rh)? })
    }

    /// `StaticBitmapImageTransform::Apply`: часть `source` (в повёрнутой картинке, вне её —
    /// прозрачный чёрный) в размер `dest`, `flip_y` — отражение сверху вниз. Итог — sRGB без
    /// премультипликации, уже повёрнутый. `None` — пусто или растр не выделяется.
    pub fn transform(&self, source: IntRect, dest: (i32, i32), flip_y: bool, premultiply: bool, filter: Filter) -> Option<Pixels> {
        if source.w <= 0 || source.h <= 0 || dest.0 <= 0 || dest.1 <= 0 {
            return None;
        }
        let (ow, oh) = self.size();
        let valid = self.unorient(source.intersect(ow, oh))?;
        let source = self.unorient(source)?;
        let (w, h) = if self.swaps() { (dest.1, dest.0) } else { dest };
        let space = self.image.color_space().unwrap_or_else(sk::ColorSpace::new_srgb);
        let out = if premultiply {
            self.blit(source, (w, h), flip_y, space, filter)?
        } else {
            self.scale(source, valid, (w, h), flip_y, space, filter)?
        };
        self.orient(w, h, out)
    }

    /// `ApplyWithBlit`: премультиплицированный растр, `kSrc`.
    fn blit(&self, src: IntRect, (w, h): (i32, i32), flip_y: bool, space: sk::ColorSpace, filter: Filter) -> Option<Vec<u8>> {
        let mut out = buffer(w, h)?;
        let mut surface = sk::surfaces::raster(&info(w, h, AlphaType::Premul, Some(space)), None, None)?;
        let canvas = surface.canvas();
        if flip_y && self.swaps() {
            canvas.translate((w as f32, 0.0)).scale((-1.0, 1.0));
        } else if flip_y {
            canvas.translate((0.0, h as f32)).scale((1.0, -1.0));
        }
        let mut paint = sk::Paint::default();
        paint.set_blend_mode(sk::BlendMode::Src);
        let from = sk::Rect::from_irect(sk::IRect::from_xywh(src.x, src.y, src.w, src.h));
        let to = sk::Rect::from_iwh(w, h);
        let strict = sk::canvas::SrcRectConstraint::Strict;
        canvas.draw_image_rect_with_sampling_options(&self.image, Some((&from, strict)), to, filter.sampling(), &paint);
        let srgb = info(w, h, AlphaType::Unpremul, Some(sk::ColorSpace::new_srgb()));
        surface.read_pixels(&srgb, &mut out, w as usize * 4, (0, 0)).then_some(out)
    }

    /// `ApplyUsingPixmap`: чтение без премультипликации, `scalePixels`, `FlipSkPixmapInPlace`.
    fn scale(
        &self,
        src: IntRect,
        valid: IntRect,
        (w, h): (i32, i32),
        flip_y: bool,
        space: sk::ColorSpace,
        filter: Filter,
    ) -> Option<Vec<u8>> {
        let alpha = if self.image.is_opaque() { AlphaType::Opaque } else { AlphaType::Unpremul };
        let mut px = buffer(src.w, src.h)?;
        let row = src.w as usize * 4;
        if valid.w > 0 && valid.h > 0 {
            let at = (valid.y - src.y) as usize * row + (valid.x - src.x) as usize * 4;
            let part = info(valid.w, valid.h, alpha, Some(space.clone()));
            if !self.image.read_pixels(&part, &mut px[at..], row, (valid.x, valid.y), sk::image::CachingHint::Disallow) {
                return None;
            }
        }
        if (src.w, src.h) != (w, h) {
            let mut scaled = buffer(w, h)?;
            let from = sk::Pixmap::new(&info(src.w, src.h, alpha, Some(space.clone())), &mut px, row)?;
            let mut to = sk::Pixmap::new(&info(w, h, alpha, Some(space.clone())), &mut scaled, w as usize * 4)?;
            from.scale_pixels(&mut to, filter.sampling());
            drop(to);
            px = scaled;
        }
        let row = w as usize * 4;
        if flip_y && self.swaps() {
            // Последнюю строку `FlipSkPixmapInPlace` (static_bitmap_image_transform.cc:39) не отражает.
            for line in px.chunks_exact_mut(row).take(h as usize - 1) {
                line.as_chunks_mut::<4>().0.reverse();
            }
        } else if flip_y {
            let mut lines: Vec<&mut [u8]> = px.chunks_exact_mut(row).collect();
            let half = lines.len() / 2;
            let (top, bottom) = lines.split_at_mut(half);
            for (a, b) in top.iter_mut().zip(bottom.iter_mut().rev()) {
                a.swap_with_slice(b);
            }
        }
        if space.is_srgb() {
            return Some(px);
        }
        let image = sk::images::raster_from_data(&info(w, h, alpha, Some(space)), sk::Data::new_copy(&px), row)?;
        let srgb = info(w, h, alpha, Some(sk::ColorSpace::new_srgb()));
        image.read_pixels(&srgb, &mut px, row, (0, 0), sk::image::CachingHint::Disallow).then_some(px)
    }

    /// Растр `w`×`h` в повёрнутый вид.
    fn orient(&self, w: i32, h: i32, px: Vec<u8>) -> Option<Pixels> {
        let (w, h) = (w as usize, h as usize);
        if self.origin == EncodedOrigin::TopLeft {
            return Pixels::new(w as u32, h as u32, px).ok();
        }
        let (ow, oh) = if self.swaps() { (h, w) } else { (w, h) };
        let mut out = vec![0u8; px.len()];
        let (from, _) = px.as_chunks::<4>();
        let (to, _) = out.as_chunks_mut::<4>();
        for (i, p) in from.iter().enumerate() {
            let (ox, oy) = self.orientation().place((i % w, i / w), (w, h));
            to[oy * ow + ox] = *p;
        }
        Pixels::new(ow as u32, oh as u32, out).ok()
    }
}

/// Сигнатуры `ImageDecoder::SniffMimeTypeInternal` (platform/image-decoders/image_decoder.cc:130)
/// тех форматов, что есть в сборке Skia: остальное, что узнаёт `SkCodec` (WBMP), — не картинка.
fn sniff(b: &[u8]) -> bool {
    const HEADS: [&[u8]; 8] =
        [b"\xff\xd8\xff", b"\x89PNG\r\n\x1a\n", b"GIF87a", b"GIF89a", b"\0\0\x01\0", b"\0\0\x02\0", b"BM", b"BA"];
    HEADS.iter().any(|h| b.starts_with(h)) || (b.starts_with(b"RIFF") && b.get(8..14) == Some(b"WEBPVP"))
}
