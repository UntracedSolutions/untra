// Copyright 2012 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file of Chromium.
//
// Перенесено из Chromium 157.0.8103.78, third_party/blink/renderer/:
//   platform/image-decoders/image_decoder.cc (`SetSize`, `ExtractDensityCorrectedSize`,
//   `ApplyExifMetadata`), png/, gif/, jpeg/jpeg_image_decoder.cc, webp/webp_image_decoder.cc,
//   bmp/bmp_image_reader.cc (`ReadInfoHeader`, `IsInfoHeaderValid`), ico/ico_image_decoder.cc
//   (`ReadDirectoryEntry`, `CompareEntries`), core/svg/graphics/svg_image.cc
//   (`GetNaturalDimensions`), core/layout/layout_image.cc (`UpdateNaturalSizeIfNeeded`),
//   core/layout/layout_image_resource.cc (`GetNaturalDimensions`).

//! Собственные размеры изображений (Blink `ImageResourceContent::IntrinsicSize`,
//! `LayoutImageResource::GetNaturalDimensions`): только заголовки, пиксели не декодируются.
//! Растр — размер холста формата с поправкой EXIF (плотность и ориентация `image-orientation:
//! from-image`); SVG — `width`/`height`/`viewBox` корня документа изображения.
//!
//! Не перенесено (долг `SPEC.md`): AVIF (`ispe`/`irot`/`clap` — размер недоступен, 0×0),
//! JPEG XL, `image-orientation: none` (ориентация EXIF применяется всегда), заголовок
//! `Content-DPR`, проверка тела SVG на корректность XML после корня.

use crate::node::Node;
use crate::subresources::content_type;
use untra_js::{Gc, Scope};
use untra_layout::NaturalSize;

/// Размер изображения, известный по заголовку (Blink `Image::Size` с ориентацией или
/// `SVGImage::GetNaturalDimensions`), в пикселях изображения.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ImageSize {
    /// Растровое: ширина и высота после поправок EXIF.
    Raster { width: u32, height: u32 },
    /// SVG: собственные размеры корня (каждый может отсутствовать).
    Svg(NaturalSize),
}

thread_local! {
    /// Счётчик смен состояния изображений: часть ключа раскладки (`style.rs`), версию дерева не двигает.
    static EPOCH: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Сменилось состояние изображения документа окна `w`.
pub(crate) fn bump_epoch<'s>(cx: &Scope<'s, '_>, w: Option<Gc<'s, crate::Window>>) {
    EPOCH.with(|e| e.set(e.get().wrapping_add(1)));
    if let Some(w) = w {
        crate::frame_view::images_changed(cx, w);
    }
}

pub(crate) fn epoch() -> u64 {
    EPOCH.with(std::cell::Cell::get)
}

/// Изображение элемента (Blink `ImageLoader::image_content_` и его состояние).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Content {
    /// Источника нет (`ImageLoader::ClearImage`).
    #[default]
    Empty,
    /// Загрузка идёт или отложена (`loading=lazy`): размер недоступен.
    Pending,
    /// Загружено и декодируется; `None` — размер по заголовку не получен.
    Loaded(Option<ImageSize>),
    /// Ошибка загрузки или декодирования (`ErrorOccurred`).
    Error,
}

/// Тело с узнанной сигнатурой растра не декодируется (нулевая сторона, переполнение, битый
/// заголовок): Blink `ImageDecoder::SetSize`/`SetFailed` — ошибка загрузки (`error`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Undecodable;

/// `sniff` для `data:`: все байты приходят сразу, и обрезанный WebP — ошибка.
pub(crate) fn sniff_data(mime: &str, body: &[u8]) -> Result<Option<ImageSize>, Undecodable> {
    let size = sniff(Some(mime), body)?;
    let raster = matches!(size, Some(ImageSize::Raster { .. }));
    if raster && is_webp(body) && !untra_gfx::Image::webp_opens(body, true) { Err(Undecodable) } else { Ok(size) }
}

fn is_webp(b: &[u8]) -> bool {
    b.starts_with(b"RIFF") && b.get(8..14) == Some(b"WEBPVP")
}

/// Размер изображения по телу: тип `image/svg+xml` — SVG, иначе растровый формат по сигнатуре
/// (как `subresources::image_decodes`); `None` — размер недоступен.
pub(crate) fn sniff(content_type_header: Option<&str>, body: &[u8]) -> Result<Option<ImageSize>, Undecodable> {
    let svg = content_type_header.is_some_and(|t| content_type(t).eq_ignore_ascii_case("image/svg+xml"));
    if svg {
        return Ok(svg_size(body).map(ImageSize::Svg));
    }
    // AVIF: сигнатура узнана, размер по заголовку не читается (долг `SPEC.md`).
    if body.get(4..8) == Some(b"ftyp") && matches!(body.get(8..12), Some(b"avif" | b"avis")) {
        return Ok(None);
    }
    let (w, h) = raster_size(body).ok_or(Undecodable)?;
    // Битые блоки (кадр анимации вне холста, повторный `VP8X`) — ошибка и при верном заголовке.
    if is_webp(body) && !untra_gfx::Image::webp_opens(body, false) {
        return Err(Undecodable);
    }
    // `ImageDecoder::SetSize` → `SizeCalculationMayOverflow`: w·h·4 — в `int32_t`.
    let bytes = u64::from(w) * u64::from(h) * 4;
    if bytes <= i32::MAX as u64 { Ok(Some(ImageSize::Raster { width: w, height: h })) } else { Err(Undecodable) }
}

/// Собственные размеры `img` (Blink `LayoutImage::GetNaturalDimensions`): размер недоступен
/// (нет изображения, загрузка, ошибка) — 0×0 («represents nothing»); иначе размер изображения,
/// умноженный на `image_device_pixel_ratio_` (1 / плотность кандидата `srcset`).
pub(crate) fn natural_of<'s>(cx: &mut Scope<'s, '_>, img: Gc<'s, Node>) -> NaturalSize {
    let (content, dpr) = img.rare(cx).map_or((Content::Empty, 1.0), |r| r.image.with(cx, |s| (s.content, s.device_pixel_ratio.unwrap_or(1.0))));
    match content {
        Content::Loaded(Some(size)) => natural(size, dpr),
        _ => NaturalSize::fixed(0.0, 0.0),
    }
}

/// Запасное содержимое `img` или `input type=image` (Blink `HTMLImageLoader::NoImageResourceToLoad`,
/// `HTMLImageElement::ResetLayoutDisposition`): `None` — основное содержимое. У `img`: нет
/// ресурса для загрузки (`Empty`) — запасное, только если `AltText()` непуст; ошибка загрузки —
/// всегда; загрузка идёт или завершена — основное. У `input` изображение не загружается (долг
/// `SPEC.md`): без `src` — запасное при непустом `AltText()`, с `src` — основное.
pub(crate) fn fallback_of<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, input: bool) -> Option<untra_layout::ImageFallback> {
    // Обновление в микрозадаче (`pending_task_`): изображение ещё «грузится» — основное содержимое.
    if el.rare(cx).is_some_and(|r| r.image.with(cx, |s| s.updating)) {
        return None;
    }
    let attr = |cx: &mut Scope<'s, '_>, n: &str| el.attribute(cx, n);
    let (alt, title, src) = (attr(cx, "alt"), attr(cx, "title"), attr(cx, "src"));
    let alt_text = if input {
        // `HTMLInputElement::AltText`; «Submit» — `IDS_FORM_INPUT_ALT` (en-US).
        Some(alt.clone().or(title).or_else(|| attr(cx, "value")).unwrap_or_else(|| "Submit".into()))
    } else {
        alt.clone().or(title)
    };
    let src_set = src.as_deref().is_some_and(|s| !s.is_empty());
    let no_resource = if input {
        !src_set
    } else {
        match content_of(cx, el) {
            Content::Empty => true,
            Content::Error => return Some(untra_layout::ImageFallback { input, alt_text, alt_attr_empty: alt.as_deref().is_none_or(str::is_empty), src_set }),
            Content::Pending | Content::Loaded(_) => return None,
        }
    };
    (no_resource && alt_text.as_deref().is_some_and(|t| !t.is_empty()))
        .then(|| untra_layout::ImageFallback { input, alt_text, alt_attr_empty: alt.as_deref().is_none_or(str::is_empty), src_set })
}

/// Изображение `img` и его состояние (Blink `ImageLoader::GetContent`, `ErrorOccurred`).
pub(crate) fn content_of<'s>(cx: &mut Scope<'s, '_>, img: Gc<'s, Node>) -> Content {
    img.rare(cx).map_or(Content::Empty, |r| r.image.with(cx, |s| s.content))
}

/// Blink `ImageLoader::ImageComplete` (`HTMLImageElement::complete`, `image_complete_`): ложь, пока
/// загрузка идёт или отложена, и пока ждёт микрозадача обновления непустого источника
/// (`UpdateFromElement`: `image_complete_ = false`; пустой источник — `true`).
pub(crate) fn image_complete<'s>(cx: &mut Scope<'s, '_>, img: Gc<'s, Node>) -> bool {
    let Some(rare) = img.rare(cx) else { return true };
    let (content, waiting) = rare.image.with(cx, |s| (s.content, s.updating && s.best.as_deref().is_some_and(|b| !b.is_empty())));
    !waiting && !matches!(content, Content::Pending)
}

/// Blink `HTMLImageElement::DensityCorrectedIntrinsicDimensions` (`naturalWidth`/`naturalHeight`)
/// → `ImageLoader::DensityCorrectedNaturalSize`: `None` — изображения нет, оно грузится, ошибка
/// или размер недоступен (Blink 0×0). Растр — размер × `1 / плотность` в `LayoutUnit` с
/// отбрасыванием дробной части; SVG — `ConcreteObjectSize` с умолчанием 300×150, пол до
/// `LayoutUnit` и округление. `inverse` — обратная плотность; `None` — выбранного кандидата
/// (`image_device_pixel_ratio_`).
pub(crate) fn natural_dimensions<'s>(cx: &mut Scope<'s, '_>, img: Gc<'s, Node>, inverse: Option<f32>) -> Option<(u32, u32)> {
    let (content, own) = img.rare(cx).map_or((Content::Empty, 1.0), |r| r.image.with(cx, |s| (s.content, s.device_pixel_ratio.unwrap_or(1.0))));
    let inverse = inverse.unwrap_or(own);
    let Content::Loaded(Some(size)) = content else { return None };
    // `LayoutUnit(float)`: ×64 с отбрасыванием дробной части и насыщением.
    let lu = |v: f32| (v * 64.0) as i32;
    Some(match size {
        ImageSize::Raster { width, height } => {
            // `PhysicalSize::Scale` → `LayoutUnit::ToInt`.
            let side = |n: u32| (lu(n as f32 * inverse) / 64).max(0) as u32;
            (side(width), side(height))
        }
        ImageSize::Svg(n) => {
            let n = NaturalSize { width: n.width.map(|w| w * inverse), height: n.height.map(|h| h * inverse), ratio: n.ratio };
            let (w, h) = concrete_object_size(n, (300.0, 150.0));
            // `PhysicalSize::FromSizeFFloor` → `ToRoundedSize`.
            let side = |v: f32| ((v * 64.0).floor().clamp(0.0, i32::MAX as f32) / 64.0).round() as u32;
            (side(w), side(h))
        }
    })
}

/// Blink `ConcreteObjectSize` (natural_sizing_info.cc:56): недостающая сторона — по соотношению,
/// без соотношения — из умолчания; без сторон — наибольший прямоугольник соотношения в умолчании.
pub(crate) fn concrete_object_size(n: NaturalSize, default: (f32, f32)) -> (f32, f32) {
    match (n.width, n.height, n.ratio) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, r) => (w, r.map_or(default.1, |r| w / r)),
        (None, Some(h), r) => (r.map_or(default.0, |r| h * r), h),
        (None, None, Some(r)) => {
            let w = default.1 * r;
            if w <= default.0 { (w, default.1) } else { (default.0, default.0 / r) }
        }
        (None, None, None) => default,
    }
}

/// `LayoutImageResource::GetNaturalDimensions`: размер масштабируется на `dpr`, соотношение —
/// нет.
pub(crate) fn natural(size: ImageSize, dpr: f32) -> NaturalSize {
    match size {
        ImageSize::Raster { width, height } => NaturalSize::fixed(width as f32 * dpr, height as f32 * dpr),
        ImageSize::Svg(n) => NaturalSize { width: n.width.map(|w| w * dpr), height: n.height.map(|h| h * dpr), ratio: n.ratio },
    }
}

// --- SVG (Blink `SVGImage::DataChanged`, `GetNaturalDimensions`) ---

const SVG_NS: &str = "http://www.w3.org/2000/svg";

/// Корень документа SVG-изображения: нет корня `svg` в пространстве SVG — размер недоступен
/// (`SVGImage::IsSizeAvailable`). Иначе `LayoutSVGRoot::UnscaledNaturalSizingInfo` (абсолютные
/// `width`/`height`, соотношение по ним или `viewBox`); при недостающей стороне и
/// `preserveAspectRatio="none"` — нет размеров (флаг `SvgSizingWithPreserveAspectRatioNone` в
/// Chrome 157 выключен).
fn svg_size(body: &[u8]) -> Option<NaturalSize> {
    let text = String::from_utf8_lossy(body);
    let mut root = None;
    let _ = crate::xml_parse::parse(&text, &mut |ev| {
        if let crate::xml_parse::Event::Start { local, ns, attrs, .. } = ev {
            root = Some((local, ns, attrs));
            return Err(String::new());
        }
        Ok(())
    });
    let (local, ns, attrs) = root?;
    if local != "svg" || ns.as_deref() != Some(SVG_NS) {
        return None;
    }
    let attr = |name: &str| attrs.iter().find(|a| a.ns.is_none() && a.local == name).map(|a| a.value.as_str());
    let w = crate::style::svg_length(attr("width"));
    let h = crate::style::svg_length(attr("height"));
    let ratio = match (w, h) {
        (Some(w), Some(h)) if w > 0.0 && h > 0.0 => Some(w / h),
        _ => crate::style::view_box_ratio(attr("viewBox")),
    };
    if (w.is_none() || h.is_none())
        && attr("preserveAspectRatio").and_then(|v| v.split_ascii_whitespace().next()) == Some("none")
    {
        return Some(NaturalSize::NONE);
    }
    Some(NaturalSize { width: w, height: h, ratio })
}

// --- растр ---

fn be16(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from(u16::from_be_bytes(b.get(i..i + 2)?.try_into().ok()?)))
}
fn le16(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?)))
}
fn be32(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?))
}
fn le32(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}
fn le24(b: &[u8], i: usize) -> Option<u32> {
    let s = b.get(i..i + 3)?;
    Some(u32::from(s[0]) | u32::from(s[1]) << 8 | u32::from(s[2]) << 16)
}

/// Размер растра по сигнатуре (`ImageDecoder::SniffMimeType`).
fn raster_size(b: &[u8]) -> Option<(u32, u32)> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        png(b)
    } else if b.starts_with(b"\xff\xd8\xff") {
        jpeg(b)
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        gif(b)
    } else if is_webp(b) {
        webp(b)
    } else if b.starts_with(b"\x00\x00\x01\x00") || b.starts_with(b"\x00\x00\x02\x00") {
        ico(b)
    } else if b.starts_with(b"BM") {
        bmp(b)
    } else {
        None
    }
}

/// PNG: первый блок — `IHDR` с шириной и высотой 1..2³¹−1 (PNG §11.2.2; APNG — тот же холст).
fn png(b: &[u8]) -> Option<(u32, u32)> {
    if b.get(12..16) != Some(b"IHDR") {
        return None;
    }
    let (w, h) = (be32(b, 16)?, be32(b, 20)?);
    let ok = |v: u32| (1..=i32::MAX as u32).contains(&v);
    (ok(w) && ok(h)).then_some((w, h))
}

/// GIF: логический экран; холст расширяется до границ первого кадра (Wuffs `decode_id_part0`
/// в `gif/decoder`: холст = max(логический экран, кадр) без `QUIRK_IMAGE_BOUNDS_ARE_STRICT`;
/// исходника Wuffs в справочниках нет — сверка с эталоном в долге `SPEC.md`).
fn gif(b: &[u8]) -> Option<(u32, u32)> {
    let (mut w, mut h) = (le16(b, 6)?, le16(b, 8)?);
    let flags = *b.get(10)?;
    let mut i = 13;
    if flags & 0x80 != 0 {
        i += 3 << ((flags & 7) + 1);
    }
    loop {
        match *b.get(i)? {
            // Расширение: метка и подблоки до нулевого.
            0x21 => {
                i += 2;
                loop {
                    let n = usize::from(*b.get(i)?);
                    i += 1 + n;
                    if n == 0 {
                        break;
                    }
                }
            }
            // Описатель кадра: x, y, ширина, высота.
            0x2c => {
                let (x, y, fw, fh) = (le16(b, i + 1)?, le16(b, i + 3)?, le16(b, i + 5)?, le16(b, i + 7)?);
                w = w.max(x + fw);
                h = h.max(y + fh);
                break;
            }
            _ => break,
        }
    }
    (w > 0 && h > 0).then_some((w, h))
}

/// JPEG (libjpeg `jpeg_read_header`): маркеры до `SOS`; размер — из первого `SOFn`, первый
/// `APP1` с `Exif\0\0` — метаданные EXIF (`SkJpegMetadataDecoder::getExifMetadata`), в том числе
/// стоящий после `SOF`: маркеры дочитываются до `SOS`.
fn jpeg(b: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2;
    let mut exif: Option<&[u8]> = None;
    let mut dims: Option<(u32, u32)> = None;
    while let Some(m) = next_marker(b, &mut i) {
        if matches!(m, 0x01 | 0xd0..=0xd7) {
            continue;
        }
        if m == 0xd9 || m == 0xda {
            break;
        }
        let Some(len) = be16(b, i).map(|l| l as usize).filter(|&l| l >= 2) else { break };
        let seg = b.get(i + 2..i + len).unwrap_or(&b[(i + 2).min(b.len())..]);
        match m {
            0xe1 if exif.is_none() && seg.starts_with(b"Exif\0\0") => exif = Some(&seg[6..]),
            0xc0..=0xcf if dims.is_none() && !matches!(m, 0xc4 | 0xc8 | 0xcc) => {
                let (h, w) = (be16(seg, 1)?, be16(seg, 3)?);
                if w == 0 || h == 0 {
                    return None;
                }
                dims = Some((w, h));
            }
            _ => {}
        }
        i += len;
    }
    dims.map(|d| exif.map_or(d, |e| apply_exif(e, d)))
}

/// Следующий маркер JPEG: байты до `0xFF`, заполняющие `0xFF`, код маркера.
fn next_marker(b: &[u8], i: &mut usize) -> Option<u8> {
    while *b.get(*i)? != 0xff {
        *i += 1;
    }
    while *b.get(*i)? == 0xff {
        *i += 1;
    }
    let m = *b.get(*i)?;
    *i += 1;
    Some(m)
}

/// Метаданные EXIF (`SkExif::Parse`): ориентация, разрешение и размер в пикселях.
#[derive(Default)]
struct Exif {
    origin: Option<u32>,
    x_res: Option<f32>,
    y_res: Option<f32>,
    res_unit: Option<u32>,
    pixel_x: Option<u32>,
    pixel_y: Option<u32>,
}

/// TIFF-заголовок EXIF: IFD0 (ориентация 0x0112, разрешение 0x011A/0x011B, единица 0x0128,
/// указатель Exif IFD 0x8769) и Exif IFD (`PixelXDimension` 0xA002, `PixelYDimension` 0xA003).
fn parse_exif(t: &[u8]) -> Exif {
    let mut e = Exif::default();
    let le = match t.get(..4) {
        Some(b"II*\0") => true,
        Some(b"MM\0*") => false,
        _ => return e,
    };
    let u16_at = |i: usize| if le { le16(t, i) } else { be16(t, i) };
    let u32_at = |i: usize| if le { le32(t, i) } else { be32(t, i) };
    // Значение тега: SHORT или LONG в поле; RATIONAL — по смещению.
    let int = |entry: usize| -> Option<u32> {
        match u16_at(entry + 2)? {
            3 => u16_at(entry + 8),
            4 => u32_at(entry + 8),
            _ => None,
        }
    };
    let rational = |entry: usize| -> Option<f32> {
        if u16_at(entry + 2)? != 5 {
            return None;
        }
        let off = u32_at(entry + 8)? as usize;
        let (n, d) = (u32_at(off)?, u32_at(off + 4)?);
        (d != 0).then(|| n as f32 / d as f32)
    };
    let mut ifds = vec![(u32_at(4).unwrap_or(0) as usize, true)];
    // Указатель Exif IFD берётся из первого тега 0x8769: иначе вражеский IFD0 из тысяч таких
    // тегов даёт квадратичный проход.
    let mut sub_seen = false;
    while let Some((off, ifd0)) = ifds.pop() {
        let Some(n) = u16_at(off) else { continue };
        for k in 0..n as usize {
            let entry = off + 2 + 12 * k;
            let Some(tag) = u16_at(entry) else { break };
            match tag {
                0x0112 if ifd0 => e.origin = int(entry),
                0x011a if ifd0 => e.x_res = rational(entry),
                0x011b if ifd0 => e.y_res = rational(entry),
                0x0128 if ifd0 => e.res_unit = int(entry),
                0x8769 if ifd0 && !sub_seen => {
                    sub_seen = true;
                    if let Some(sub) = int(entry).or_else(|| u32_at(entry + 8)) {
                        ifds.push((sub as usize, false));
                    }
                }
                0xa002 if !ifd0 => e.pixel_x = int(entry),
                0xa003 if !ifd0 => e.pixel_y = int(entry),
                _ => {}
            }
        }
    }
    e
}

/// `ImageDecoder::ApplyExifMetadata`: размер с поправкой плотности
/// (`ExtractDensityCorrectedSize`: разрешение в DPI относительно 72 совпало с
/// `PixelX/YDimension`), затем ориентация 5–8 меняет стороны местами
/// (`ImageOrientation::UsesWidthAsHeight`).
fn apply_exif(tiff: &[u8], physical: (u32, u32)) -> (u32, u32) {
    const DEFAULT_RESOLUTION: f32 = 72.0;
    const RESOLUTION_UNIT_DPI: u32 = 2;
    let e = parse_exif(tiff);
    let (xr, yr) = (e.x_res.unwrap_or(0.0), e.y_res.unwrap_or(0.0));
    let (px, py) = (e.pixel_x.unwrap_or(0), e.pixel_y.unwrap_or(0));
    let mut size = physical;
    if e.res_unit == Some(RESOLUTION_UNIT_DPI) && xr > 0.0 && yr > 0.0 && px > 0 && py > 0 {
        let from_res = (
            (physical.0 as f32 * DEFAULT_RESOLUTION / xr).round() as u32,
            (physical.1 as f32 * DEFAULT_RESOLUTION / yr).round() as u32,
        );
        if from_res == (px, py) {
            size = (px, py);
        }
    }
    match e.origin {
        Some(5..=8) => (size.1, size.0),
        _ => size,
    }
}

/// WebP (libwebp `WebPDemux`: `WEBP_FF_CANVAS_WIDTH/HEIGHT`): `VP8X` — холст 24-битными
/// полями (+1); `VP8 ` — кадр с кодом начала `9d 01 2a`, 14 бит; `VP8L` — подпись `0x2f`,
/// 14 бит (+1).
fn webp(b: &[u8]) -> Option<(u32, u32)> {
    let size = match b.get(12..16)? {
        b"VP8X" => (le24(b, 24)? + 1, le24(b, 27)? + 1),
        b"VP8 " => {
            if b.get(23..26)? != b"\x9d\x01\x2a" {
                return None;
            }
            (le16(b, 26)? & 0x3fff, le16(b, 28)? & 0x3fff)
        }
        b"VP8L" => {
            if *b.get(20)? != 0x2f {
                return None;
            }
            let v = le32(b, 21)?;
            ((v & 0x3fff) + 1, ((v >> 14) & 0x3fff) + 1)
        }
        _ => return None,
    };
    (size.0 > 0 && size.1 > 0).then_some(size)
}

/// ICO/CUR: каталог; размер — у лучшей записи (`CompareEntries`: большая площадь, затем
/// большая глубина цвета); 0 в поле — 256.
fn ico(b: &[u8]) -> Option<(u32, u32)> {
    let cursor = b.get(2) == Some(&2);
    let n = le16(b, 4)? as usize;
    if n == 0 {
        return None;
    }
    let dir_end = 6 + 16 * n;
    let mut best: Option<(u32, u32, u32)> = None;
    for k in 0..n {
        let e = 6 + 16 * k;
        let side = |v: u8| if v == 0 { 256 } else { u32::from(v) };
        let (w, h) = (side(*b.get(e)?), side(*b.get(e + 1)?));
        let mut bits = if cursor { 0 } else { le16(b, e + 6)? };
        if bits == 0 {
            // Глубина по числу цветов (`ReadDirectoryEntry`).
            let colors = match *b.get(e + 2)? {
                0 => 256,
                c => u32::from(c),
            };
            bits = 0;
            while (1u32 << bits) < colors {
                bits += 1;
            }
        }
        if (le32(b, e + 12)? as usize) < dir_end {
            return None;
        }
        let better = best.is_none_or(|(bw, bh, bb)| {
            let (a, ba) = (w * h, bw * bh);
            if a == ba { bits > bb } else { a > ba }
        });
        if better {
            best = Some((w, h, bits));
        }
    }
    best.map(|(w, h, _)| (w, h))
}

/// BMP (`BMPImageReader::ReadInfoHeader`, `IsInfoHeaderValid`): заголовок 12 байт (OS/2 1.x) —
/// 16-битные поля; 40, с масками (52, 56, 108, 124) или OS/2 2.x (16–64 кратно 4, 42, 46) —
/// 32-битные со знаком, отрицательная высота — строки сверху вниз (не у OS/2). Ширина > 0,
/// высота ≠ 0, обе < 2¹⁶.
fn bmp(b: &[u8]) -> Option<(u32, u32)> {
    let size = le32(b, 14)?;
    let os22x = size != 40 && !matches!(size, 52 | 56 | 108 | 124) && (16..=64).contains(&size) && (size % 4 == 0 || size == 42 || size == 46);
    let (w, h, top_down) = if size == 12 {
        (i64::from(le16(b, 18)?), i64::from(le16(b, 20)?), false)
    } else if size == 40 || matches!(size, 52 | 56 | 108 | 124) || os22x {
        let w = i64::from(le32(b, 18)? as i32);
        let h = i64::from(le32(b, 22)? as i32);
        if h == i64::from(i32::MIN) {
            return None;
        }
        (w, h.abs(), h < 0)
    } else {
        return None;
    };
    if w <= 0 || h == 0 || (top_down && (size == 12 || os22x)) || w >= 1 << 16 || h >= 1 << 16 {
        return None;
    }
    Some((w as u32, h as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raster(b: &[u8]) -> Option<ImageSize> {
        sniff(None, b).ok().flatten()
    }

    #[test]
    fn concrete_object_size_fills_missing_sides() {
        let d = (300.0, 150.0);
        let n = |width, height, ratio| NaturalSize { width, height, ratio };
        assert_eq!(concrete_object_size(n(Some(40.0), Some(20.0), None), d), (40.0, 20.0));
        assert_eq!(concrete_object_size(n(Some(40.0), None, Some(2.0)), d), (40.0, 20.0));
        assert_eq!(concrete_object_size(n(Some(40.0), None, None), d), (40.0, 150.0));
        assert_eq!(concrete_object_size(n(None, Some(30.0), Some(0.5)), d), (15.0, 30.0));
        assert_eq!(concrete_object_size(n(None, None, Some(1.0)), d), (150.0, 150.0));
        assert_eq!(concrete_object_size(n(None, None, Some(4.0)), d), (300.0, 75.0));
        assert_eq!(concrete_object_size(NaturalSize::NONE, d), d);
    }


    #[test]
    fn recognised_raster_without_size_is_undecodable() {
        let png = |w: u32, h: u32| {
            let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
            b.extend_from_slice(&w.to_be_bytes());
            b.extend_from_slice(&h.to_be_bytes());
            b.extend_from_slice(&[8, 6, 0, 0, 0]);
            b
        };
        // Ширина 0 в IHDR.
        assert_eq!(sniff(None, &png(0, 10)), Err(Undecodable));
        // w·h·4 не помещается в int32.
        assert_eq!(sniff(None, &png(40000, 40000)), Err(Undecodable));
        assert!(sniff(None, &png(10, 10)).is_ok());
        // Битый SOF (ширина 0) и обрыв до SOF.
        assert_eq!(sniff(None, &[0xff, 0xd8, 0xff, 0xc0, 0, 11, 8, 0, 30, 0, 0, 1, 1, 0x11, 0]), Err(Undecodable));
        assert_eq!(sniff(None, &[0xff, 0xd8, 0xff]), Err(Undecodable));
        // AVIF: сигнатура узнана, размер недоступен — не ошибка.
        assert_eq!(sniff(None, b"\0\0\0\x1cftypavif\0\0\0\0"), Ok(None));
    }

    #[test]
    fn exif_takes_only_the_first_subifd_pointer() {
        // IFD0 из двух тегов 0x8769: первый — пустой IFD, второй — IFD с PixelXDimension.
        let mut t = b"II*\0\x08\0\0\0".to_vec();
        t.extend_from_slice(&[2, 0]);
        t.extend_from_slice(&[0x69, 0x87, 4, 0, 1, 0, 0, 0, 38, 0, 0, 0]);
        t.extend_from_slice(&[0x69, 0x87, 4, 0, 1, 0, 0, 0, 44, 0, 0, 0]);
        t.extend_from_slice(&[0, 0, 0, 0]);
        // 38: пустой IFD (6 байт); 44: один тег 0xA002 = 77.
        t.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        t.extend_from_slice(&[1, 0, 0x02, 0xa0, 4, 0, 1, 0, 0, 0, 77, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(parse_exif(&t).pixel_x, None);
    }

    #[test]
    fn jpeg_exif_after_sof() {
        let mut tiff = b"II*\0\x08\0\0\0".to_vec();
        tiff.extend_from_slice(&[1, 0, 0x12, 0x01, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0]);
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend_from_slice(&tiff);
        let mut b = vec![0xff, 0xd8, 0xff, 0xc0, 0, 11, 8, 0, 30, 0, 80, 1, 1, 0x11, 0, 0xff, 0xe1];
        b.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
        b.extend_from_slice(&app1);
        b.extend_from_slice(&[0xff, 0xda, 0, 2]);
        assert_eq!(raster(&b), Some(ImageSize::Raster { width: 30, height: 80 }));
    }

    #[test]
    fn png_ihdr() {
        let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        assert_eq!(raster(&b), None);
        b.extend_from_slice(&[0, 0, 0, 64, 0, 0, 0, 48, 8, 6, 0, 0, 0]);
        assert_eq!(raster(&b), Some(ImageSize::Raster { width: 64, height: 48 }));
    }

    #[test]
    fn gif_screen_and_frame() {
        // 1×1 GIF из страницы 17-replaced.
        let gif = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x01D\x00;";
        assert_eq!(raster(gif), Some(ImageSize::Raster { width: 1, height: 1 }));
    }

    #[test]
    fn jpeg_sof_and_exif_orientation() {
        let mut b = vec![0xff, 0xd8];
        // APP1 Exif, порядок II, IFD0 с одним тегом ориентации 6.
        let mut tiff = b"II*\0\x08\0\0\0".to_vec();
        tiff.extend_from_slice(&[1, 0, 0x12, 0x01, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0]);
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend_from_slice(&tiff);
        b.extend_from_slice(&[0xff, 0xe1]);
        b.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
        b.extend_from_slice(&app1);
        // SOF0: точность 8, высота 30, ширина 80.
        b.extend_from_slice(&[0xff, 0xc0, 0, 11, 8, 0, 30, 0, 80, 1, 1, 0x11, 0]);
        assert_eq!(raster(&b), Some(ImageSize::Raster { width: 30, height: 80 }));
    }

    #[test]
    fn webp_variants() {
        let mut lossy = b"RIFF\0\0\0\0WEBPVP8 \0\0\0\0".to_vec();
        lossy.extend_from_slice(&[0, 0, 0, 0x9d, 0x01, 0x2a, 100, 0, 50, 0]);
        assert_eq!(webp(&lossy), Some((100, 50)));
        let mut lossless = b"RIFF\0\0\0\0WEBPVP8L\0\0\0\0\x2f".to_vec();
        // ширина 10 (9), высота 20 (19 << 14).
        lossless.extend_from_slice(&(9u32 | (19 << 14)).to_le_bytes());
        assert_eq!(webp(&lossless), Some((10, 20)));
    }

    #[test]
    fn bmp_and_ico() {
        let mut bmp = b"BM".to_vec();
        bmp.extend_from_slice(&[0; 12]);
        bmp.extend_from_slice(&40u32.to_le_bytes());
        bmp.extend_from_slice(&7i32.to_le_bytes());
        bmp.extend_from_slice(&(-3i32).to_le_bytes());
        assert_eq!(raster(&bmp), Some(ImageSize::Raster { width: 7, height: 3 }));
        let mut ico = vec![0, 0, 1, 0, 2, 0];
        ico.extend_from_slice(&[16, 16, 0, 0, 1, 0, 32, 0, 0, 0, 0, 0, 38, 0, 0, 0]);
        ico.extend_from_slice(&[0, 0, 0, 0, 1, 0, 32, 0, 0, 0, 0, 0, 38, 0, 0, 0]);
        assert_eq!(raster(&ico), Some(ImageSize::Raster { width: 256, height: 256 }));
    }

    #[test]
    fn svg_root() {
        let t = Some("image/svg+xml");
        let s = |src: &str| sniff(t, src.as_bytes()).ok().flatten();
        let fixed = NaturalSize { width: Some(64.0), height: Some(48.0), ratio: Some(64.0 / 48.0) };
        assert_eq!(s("<svg xmlns='http://www.w3.org/2000/svg' width='64' height='48'/>"), Some(ImageSize::Svg(fixed)));
        let vb = NaturalSize { width: None, height: None, ratio: Some(2.0) };
        assert_eq!(s("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 10 5'/>"), Some(ImageSize::Svg(vb)));
        assert_eq!(
            s("<svg xmlns='http://www.w3.org/2000/svg' width='10' viewBox='0 0 10 5' preserveAspectRatio='none'/>"),
            Some(ImageSize::Svg(NaturalSize::NONE))
        );
        assert_eq!(s("<html xmlns='http://www.w3.org/1999/xhtml'/>"), None);
        assert_eq!(s("<svg width='10' height='10'/>"), None);
    }
}
