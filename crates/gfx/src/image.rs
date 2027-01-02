//! Картинки для списка отображения: растровые (кодеки Skia), SVG (`svg::SvgDocument`,
//! ADR 121) и градиенты.

use std::borrow::Cow;
use std::sync::Arc;

use skia_safe as sk;

use crate::gradient::GradientImage;
use crate::svg::{SvgDocument, Natural};

enum Kind {
    Raster(sk::Image),
    Svg(Box<SvgDocument>),
    Gradient(GradientImage),
}

/// Картинка; копия дешёвая (общий указатель).
#[derive(Clone)]
pub struct Image(Arc<Kind>);

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(g) = self.gradient() {
            return g.fmt(f);
        }
        let n = self.natural();
        write!(f, "Image({}, {:?}x{:?})", if self.is_svg() { "svg" } else { "raster" }, n.width, n.height)
    }
}

impl Image {
    /// Растровая картинка из закодированных байтов (`SkCodec`: PNG, JPEG, GIF — первый кадр,
    /// BMP, ICO, WBMP; WebP — `decode_webp`). Не распознано, не декодируется или слишком велико — `None`.
    pub fn decode(bytes: &[u8]) -> Option<Image> {
        crate::skia_init::ensure();
        if bytes.starts_with(b"RIFF") && bytes.get(8..14) == Some(b"WEBPVP") {
            return decode_webp(bytes).and_then(as_premul).map(|i| Image(Arc::new(Kind::Raster(i))));
        }
        // Ленивая картинка: размеры — из заголовка (`SkCodec::getInfo`), пиксели ещё не декодированы.
        let img = sk::Image::from_encoded(sk::Data::new_copy(&png_colors(bytes)))?;
        // Blink `ImageDecoder::SetSize` → `SizeCalculationMayOverflow` (image_decoder.h:593):
        // ш·в·4 байта (декодирование в N32) должно помещаться в `int32_t`, иначе `SetFailed`.
        // `max_decoded_bytes` на настольных платформах — `kNoDecodedImageByteLimit`
        // (content/child/blink_platform_impl.cc:234), так что другого предела нет.
        let size = u64::from(img.width().unsigned_abs()) * u64::from(img.height().unsigned_abs()) * 4;
        if size > i32::MAX as u64 {
            return None;
        }
        // Ленивая картинка: ошибка декодера видна только при растеризации.
        let raster = |i: sk::Image| i.make_raster_image(None, sk::image::CachingHint::Allow);
        // Профиль ICC, `gAMA`+`cHRM`: у холста пространства цвета нет, картинка переводится в sRGB здесь.
        // Неточный профиль (Skia вместо него отдаёт sRGB) переводит кодек при растеризации.
        let img = if img.color_space().is_none_or(|c| c.is_srgb()) {
            raster(img)?
        } else {
            use sk::codec::Result::{ErrorInInput, IncompleteInput, Success};
            // Недочитанное ленивая картинка тоже рисует (`SkCodecImageGenerator::onGetPixels`).
            let read = |r| matches!(r, Success | IncompleteInput | ErrorInInput);
            let mut codec = sk::Codec::from_data(sk::Data::new_copy(&png_colors(bytes)))?;
            // Непрозрачной порядок не важен, а повёрнутую (EXIF) разворачивает только ленивая картинка.
            if img.is_opaque() || codec.origin() != sk::EncodedOrigin::TopLeft {
                raster(img)?.make_color_space(None, sk::ColorSpace::new_srgb(), Default::default())?
            } else {
                tagged_to_srgb(&mut codec, read)?
            }
        };
        Some(Image(Arc::new(Kind::Raster(as_premul(img)?))))
    }

    /// Узнаёт ли декодер Blink картинку в файле WebP (`WEBPImageDecoder::UpdateDemuxer`): разбор блоков
    /// без ошибок и с кадром, пиксели не декодируются. `whole` — все байты пришли сразу (`data:`): тогда
    /// и обрезанный файл — ошибка; из сети размер известен по первой порции, и обрыв ошибкой не станет.
    pub fn webp_opens(bytes: &[u8], whole: bool) -> bool {
        !(whole && webp_truncated(bytes) != Some(false)) && sk::Codec::from_data(sk::Data::new_copy(bytes)).is_some()
    }

    pub fn from_svg(doc: SvgDocument) -> Image {
        Image(Arc::new(Kind::Svg(Box::new(doc))))
    }

    /// Градиент: собственных размеров нет, рисуется плиткой (`Item::ImageTiled`).
    pub fn from_gradient(g: GradientImage) -> Image {
        Image(Arc::new(Kind::Gradient(g)))
    }

    pub fn is_svg(&self) -> bool {
        matches!(*self.0, Kind::Svg(_))
    }

    /// Натуральные размеры в CSS px: у растровой — пиксели картинки.
    pub fn natural(&self) -> Natural {
        match &*self.0 {
            Kind::Raster(i) => {
                let (w, h) = (i.width() as f32, i.height() as f32);
                Natural { width: Some(w), height: Some(h), ratio: (w > 0.0 && h > 0.0).then_some(w / h) }
            }
            Kind::Svg(d) => d.natural(),
            Kind::Gradient(_) => Natural { width: None, height: None, ratio: None },
        }
    }

    pub(crate) fn raster(&self) -> Option<&sk::Image> {
        match &*self.0 {
            Kind::Raster(i) => Some(i),
            Kind::Svg(_) | Kind::Gradient(_) => None,
        }
    }

    pub(crate) fn svg(&self) -> Option<&SvgDocument> {
        match &*self.0 {
            Kind::Raster(_) | Kind::Gradient(_) => None,
            Kind::Svg(d) => Some(d.as_ref()),
        }
    }

    pub(crate) fn gradient(&self) -> Option<&GradientImage> {
        match &*self.0 {
            Kind::Gradient(g) => Some(g),
            Kind::Raster(_) | Kind::Svg(_) => None,
        }
    }
}

/// Непрозрачная картинка тоже `kPremul`, как декодирует cc (`SoftwareImageDecodeCacheUtils::DoDecodeImage`,
/// software_image_decode_cache_utils.cc:126): Skia не сводит `kSrcOver` к `kSrc`, и край смешивается иначе.
fn as_premul(img: sk::Image) -> Option<sk::Image> {
    if img.alpha_type() != sk::AlphaType::Opaque {
        return Some(img);
    }
    let row = img.peek_pixels()?.row_bytes();
    let info = img.image_info().with_alpha_type(sk::AlphaType::Premul);
    sk::images::raster_from_data(&info, sk::Data::new_with_owner(Shared(img)), row)
}

/// Пиксели растровой картинки без копии.
struct Shared(sk::Image);

impl AsRef<[u8]> for Shared {
    fn as_ref(&self) -> &[u8] {
        self.0.peek_pixels().and_then(|p| p.bytes()).unwrap_or_default()
    }
}

/// Флаги блока `VP8X` (WebP).
pub(crate) const WEBP_ANIMATION: u8 = 0x02;
pub(crate) const WEBP_ALPHA: u8 = 0x10;

/// PNG без пометок цвета, которые Chrome не учитывает, а кодек на libpng учёл бы (`CreateColorProfile`
/// в SkPngRustCodec.cpp): `cHRM` без `gAMA` и `gAMA` ≈ 1/2.2 без `cHRM`. При `iCCP` и `sRGB` оба кодека
/// на них не смотрят. Из повторных пометок оба берут первую, поэтому снимаются все.
pub(crate) fn png_colors(bytes: &[u8]) -> Cow<'_, [u8]> {
    const HEAD: usize = 8;
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Cow::Borrowed(bytes);
    }
    let (mut at, mut gama, mut marks) = (HEAD, None, Vec::new());
    while let Some((len, tag)) = bytes.get(at..at + 8).and_then(|h| h.split_first_chunk::<4>()) {
        let end = at.saturating_add(u32::from_be_bytes(*len) as usize).saturating_add(12);
        match tag {
            b"IDAT" | b"iCCP" | b"sRGB" => break,
            b"gAMA" | b"cHRM" => {
                if tag == b"gAMA" && gama.is_none() {
                    gama = bytes.get(at + 8..at + 12).and_then(|v| v.try_into().ok()).map(u32::from_be_bytes);
                }
                marks.push((tag, at..end));
            }
            _ => {}
        }
        at = end;
    }
    let neutral = |g: u32| (0.95..1.05).contains(&(g as f32 / 100_000.0 * 2.2));
    let drop = match (gama.filter(|g| *g > 0), marks.iter().any(|(t, _)| *t == b"cHRM")) {
        (None, true) => b"cHRM",
        (Some(g), false) if neutral(g) => b"gAMA",
        _ => return Cow::Borrowed(bytes),
    };
    let (mut out, mut from) = (Vec::with_capacity(bytes.len()), 0);
    for (_, r) in marks.iter().filter(|(t, _)| *t == drop) {
        out.extend_from_slice(&bytes[from..r.start]);
        from = r.end.min(bytes.len());
    }
    out.extend_from_slice(&bytes[from..]);
    Cow::Owned(out)
}

/// Перевод в sRGB картинки с точным профилем (Blink `DecodingImageGenerator::GetPixels`): пиксели — в
/// своём пространстве и не умноженные на альфу, перевод и умножение — одним `readPixels`.
fn tagged_to_srgb(codec: &mut sk::Codec, read: impl Fn(sk::codec::Result) -> bool) -> Option<sk::Image> {
    let own = codec.info().with_color_type(sk::ColorType::N32);
    let own = if own.is_opaque() { own } else { own.with_alpha_type(sk::AlphaType::Unpremul) };
    let srgb = own.with_color_space(sk::ColorSpace::new_srgb());
    let srgb = if srgb.is_opaque() { srgb } else { srgb.with_alpha_type(sk::AlphaType::Premul) };
    let (mut src, mut dst) = (sk::Bitmap::new(), sk::Bitmap::new());
    if !src.try_alloc_pixels_info(&own, None) || !dst.try_alloc_pixels_info(&srgb, None) {
        return None;
    }
    let row_bytes = src.row_bytes();
    let result = codec.get_pixels_with_options(&own, src.peek_pixels()?.bytes_mut()?, row_bytes, None);
    if !read(result) || !src.peek_pixels()?.read_pixels_to_pixmap(&mut dst.peek_pixels()?, (0, 0)) {
        return None;
    }
    dst.set_immutable();
    Some(dst.as_image())
}

/// WebP по правилам Blink (`WEBPImageDecoder`, webp_image_decoder.cc): первый кадр декодирует
/// `SkWebpCodec` тем же libwebp, а отличия самого кодека от Blink сняты здесь.
/// - Обрезанный файл — не картинка (`UpdateDemuxer`: `truncated_file` → `SetFailed`), как и кадр,
///   которому не хватило данных (`DecodeSingleFrame`: `VP8_STATUS_SUSPENDED`).
/// - Ориентация EXIF не применяется: декодер Blink её не читает (потому не `Codec::get_image`).
/// - Профиль ICC у анимации не действует (`format_flags_ &= ~ICCP_FLAG`).
/// - `VP8X` без флага альфы, но с альфой в кадре (и анимация): `RGBOutputMode` не умножает цвет на
///   альфу, и Chrome смешивает его как уже умноженный. Умножает перевод цвета (`tagged_to_srgb`).
fn decode_webp(bytes: &[u8]) -> Option<sk::Image> {
    if webp_truncated(bytes)? {
        return None;
    }
    let extended = if bytes.get(12..16)? == b"VP8X" { Some(*bytes.get(20)?) } else { None };
    let animated = extended.is_some_and(|f| f & WEBP_ANIMATION != 0);
    // Предел размера (ш·в·4 в `int32_t`) проверяет сам `SkWebpCodec::MakeFromStream`.
    let mut codec = sk::Codec::from_data(sk::Data::new_copy(bytes))?;
    let info = codec.info();
    let is_srgb = info.color_space().is_none_or(|c| c.is_srgb());
    if !animated && !is_srgb {
        return tagged_to_srgb(&mut codec, |r| r == sk::codec::Result::Success);
    }
    let raw = extended.is_some_and(|f| f & WEBP_ALPHA == 0);
    let srgb = info.with_color_space(sk::ColorSpace::new_srgb());
    let info = match srgb.alpha_type() {
        sk::AlphaType::Unpremul if !raw => srgb.with_alpha_type(sk::AlphaType::Premul),
        _ => srgb,
    };
    // Неточный профиль переводит кодек, как и Blink (`NeedsDecodeTimeColorTransform`). Хранится умноженное (или
    // непрозрачное) sRGB. Без пространства у приёмника кодек цвета не переводит.
    let stored = if info.is_opaque() { info.clone() } else { info.with_alpha_type(sk::AlphaType::Premul) };
    let info = if animated { info.with_color_space(None) } else { info };
    let mut bitmap = sk::Bitmap::new();
    if !bitmap.try_alloc_pixels_info(&stored, None) {
        return None;
    }
    let row_bytes = bitmap.row_bytes();
    let result = codec.get_pixels_with_options(&info, bitmap.peek_pixels()?.bytes_mut()?, row_bytes, None);
    if result != sk::codec::Result::Success {
        return None;
    }
    // Неизменяемые пиксели картинка разделяет, а не копирует.
    bitmap.set_immutable();
    Some(bitmap.as_image())
}

/// Не весь ли файл: `WebPDemuxPartial` (libwebp demux.c) остановился не в `WEBP_DEMUX_DONE`,
/// потому что данные кончились раньше `RIFF`. Прочие ошибки разбора находит сам кодек.
/// `None` — нет и заголовка.
pub(crate) fn webp_truncated(b: &[u8]) -> Option<bool> {
    let le32 = |at: usize| Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize);
    if b.len() >= le32(4)?.checked_add(8)? {
        return Some(false);
    }
    // `ParseVP8XChunks` доходит до конца `RIFF` или требует ещё данных.
    if b.get(12..16)? == b"VP8X" {
        return Some(true);
    }
    // `StoreFrame`: по одному блоку `ALPH` и кадра; на первом лишнем блоке разбор закончен.
    let (mut at, mut alpha, mut image) = (12, false, false);
    while b.len() - at >= 8 {
        let size = le32(at + 4)?;
        let padded = size.checked_add(size & 1)?;
        let short = padded > b.len() - at - 8;
        let seen = match b.get(at..at + 4)? {
            b"ALPH" => &mut alpha,
            b"VP8 " | b"VP8L" => &mut image,
            _ => return Some(short),
        };
        if short || std::mem::replace(seen, true) {
            return Some(short);
        }
        at += 8 + padded;
    }
    Some(true)
}

#[cfg(test)]
mod tests {
    use super::Image;

    /// PNG 4×2 (как в page/tests/it/paint_images.rs), сплошной `rgb(0, 128, 255)`.
    const PNG_4X2: [u8; 72] = [
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00,
        0x04, 0x00, 0x00, 0x00, 0x02, 0x08, 0x02, 0x00, 0x00, 0x00, 0xf0, 0xca, 0xea, 0x34, 0x00, 0x00, 0x00, 0x0f, 0x49,
        0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x60, 0x68, 0xf8, 0x8f, 0x40, 0xc8, 0x1c, 0x00, 0x93, 0xba, 0x0b, 0xf9, 0x11,
        0xd6, 0xb8, 0x28, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    fn crc32(data: &[u8]) -> u32 {
        let mut c = !0u32;
        for &b in data {
            c ^= u32::from(b);
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }

    /// Тот же PNG с размерами `w`×`h` в IHDR (CRC пересчитан, данные — прежние).
    fn png_with_size(w: u32, h: u32) -> Vec<u8> {
        let mut p = PNG_4X2.to_vec();
        p[16..20].copy_from_slice(&w.to_be_bytes());
        p[20..24].copy_from_slice(&h.to_be_bytes());
        let crc = crc32(&p[12..29]);
        p[29..33].copy_from_slice(&crc.to_be_bytes());
        p
    }

    #[test]
    fn small_png_decodes() {
        let n = Image::decode(&png_with_size(4, 2)).expect("PNG 4×2").natural();
        assert_eq!((n.width, n.height), (Some(4.0), Some(2.0)));
    }

    /// Blink `SizeCalculationMayOverflow`: 23171² · 4 > `i32::MAX` — отказ до декодирования
    /// (иначе запрос ~2 ГБ и ~3,6 ГБ для 30000²).
    #[test]
    fn oversized_header_rejected_before_decode() {
        assert!(Image::decode(&png_with_size(23171, 23171)).is_none());
        assert!(Image::decode(&png_with_size(30000, 30000)).is_none());
    }
}
