//! WebP (`SkWebpEncoder`, libwebp) для `Page.captureScreenshot`: Chromium `ui/gfx/codec/webp_codec.cc`.

use skia_safe as sk;
use skia_safe::webp_encoder::{Compression, Options};

use crate::{Pixels, RasterError};

/// Наибольшее качество WebP; с ним сжатие без потерь (`kUseLosslessWebPCompression`, включён по умолчанию).
pub const MAX_WEBP_QUALITY: u8 = 100;

/// WebP снимка: качество `0..=MAX_WEBP_QUALITY`. Растр снимка у Chrome с цветовым пространством
/// (`copy_output_result.cc:75`), поэтому профиль sRGB пишется в файл (`ICCP`); кроме кадра, обрезанного по дробному
/// `clip` (`skbitmap_operations.cc:532`), — долг в SPEC.
pub fn encode_webp(p: &Pixels, quality: u8) -> Result<Vec<u8>, RasterError> {
    if quality > MAX_WEBP_QUALITY {
        return Err(RasterError::BadQuality);
    }
    let compression = if quality == MAX_WEBP_QUALITY { Compression::Lossless } else { Compression::Lossy };
    let size = (p.width() as i32, p.height() as i32);
    let info = sk::ImageInfo::new(size, sk::ColorType::RGBA8888, sk::AlphaType::Unpremul, sk::ColorSpace::new_srgb());
    // `Pixmap` skia-safe требует изменяемый буфер, хотя кодировщик только читает.
    let mut data = p.data().to_vec();
    let pixmap = sk::Pixmap::new(&info, &mut data, p.width() as usize * 4).ok_or(RasterError::Encode)?;
    let mut out = Vec::new();
    if !sk::webp_encoder::encode(&pixmap, &mut out, &Options { compression, quality: f32::from(quality) }) {
        return Err(RasterError::Encode);
    }
    Ok(out)
}
