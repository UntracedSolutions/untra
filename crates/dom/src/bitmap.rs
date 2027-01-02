//! `ImageBitmap`, `ImageBitmapRenderingContext` и `createImageBitmap` (Blink `core/imagebitmap`,
//! `modules/canvas/imagebitmap`). Пиксели — `untra_gfx::Pixels` (RGBA без премультипликации),
//! отсоединённый (`close()`, передача в контекст) `ImageBitmap` их не держит (`IsNeutered`).
//! Растр кадра контекста не копируется в растр холста: холст отдаёт его как исходник
//! (`toDataURL`, `drawImage`), как `GetImage()` у Blink.

use std::sync::Arc;
use std::time::Duration;

use crate::Dom;
use crate::canvas::{self, Context2D};
use crate::image_size::{self, Content, ImageSize};
use crate::node::{Node, dom_err};
use crate::offscreen_canvas::{self, Host, HostSlot};
use crate::paint_images;
use untra_bindings::{
    ColorSpaceConversion, ImageBitmapMethods, ImageBitmapOptions, ImageBitmapRenderingContextMethods, ImageOrientation, PremultiplyAlpha, ResizeQuality,
};
use untra_gfx as gfx;
use untra_js::event_loop::{TaskSource, post_delayed_task, post_task, queue_native_microtask};
use untra_js::{Error, Fallible, Gc, GcCell, JsPromise, JsValue, Member, Root, Scope, Serialized, Trace, TracedPromise, Wrappable, WrapperSlot};
use untra_layout::NaturalSize;

pub(crate) type Image = Arc<gfx::Pixels>;

#[derive(Trace)]
pub struct ImageBitmap {
    wrapper: WrapperSlot,
    /// `None` — отсоединён.
    #[no_trace]
    px: GcCell<Option<Image>>,
    /// Размер до отсоединения: `width`/`height` после `close()` — 0 (Blink `ImageBitmap::width`).
    #[no_trace]
    size: (u32, u32),
    /// Blink `StaticBitmapImage::OriginClean`: `false` — пиксели чужой картинки.
    #[no_trace]
    origin_clean: bool,
    /// Тип альфы картинки — `kPremul_SkAlphaType` (Blink `StaticBitmapImage::GetAlphaType`): `false` у
    /// `premultiplyAlpha: 'none'`. Пиксели хранятся без премультипликации; признак смотрит загрузка
    /// текстур WebGL.
    #[no_trace]
    premultiplied: bool,
    /// Ориентация EXIF источника (Blink `StaticBitmapImage::Orientation`). Пиксели уже повёрнуты; признак
    /// нужен повторному `createImageBitmap`: вырезку Blink снова ведёт через неё.
    #[no_trace]
    orientation: gfx::Orientation,
}

impl Wrappable for ImageBitmap {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "ImageBitmap"
    }
}

impl ImageBitmap {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, px: Image, origin_clean: bool, premultiplied: bool) -> Gc<'s, ImageBitmap> {
        ImageBitmap::oriented(cx, px, origin_clean, premultiplied, gfx::Orientation::default())
    }

    fn oriented<'s>(cx: &mut Scope<'s, '_>, px: Image, origin_clean: bool, premultiplied: bool, orientation: gfx::Orientation) -> Gc<'s, ImageBitmap> {
        let size = (px.width(), px.height());
        Gc::new(cx, ImageBitmap { wrapper: WrapperSlot::new(), px: GcCell::new(Some(px)), size, origin_clean, premultiplied, orientation })
    }

    pub(crate) fn origin_clean(&self) -> bool {
        self.origin_clean
    }

    pub(crate) fn premultiplied(&self) -> bool {
        self.premultiplied
    }

    /// Пиксели (`None` — отсоединён).
    pub(crate) fn image(&self, cx: &mut Scope<'_, '_>) -> Option<Image> {
        self.px.with(cx, |p| p.clone())
    }
}

impl ImageBitmapMethods<Dom> for ImageBitmap {
    fn width<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        if this.image(cx).is_some() { this.size.0 } else { 0 }
    }
    fn height<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        if this.image(cx).is_some() { this.size.1 } else { 0 }
    }
    fn close<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        this.px.set(cx, None);
    }
    /// HTML «serialization steps»: ширина, высота, байт типа альфы (бит 0) и ориентации (номер EXIF − 1),
    /// RGBA; отсоединённый и с чужой картинкой — отказ (Blink `V8ScriptValueSerializer::WriteDOMObject`).
    fn serialization_steps<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<u8> {
        let Some(px) = this.image(cx) else {
            Serialized::refuse_object("An ImageBitmap is detached and could not be cloned.");
            return Vec::new();
        };
        if !this.origin_clean {
            Serialized::refuse_object("Non-origin-clean ImageBitmap cannot be cloned.");
            return Vec::new();
        }
        let mut out = Vec::with_capacity(9 + px.data().len());
        out.extend_from_slice(&px.width().to_le_bytes());
        out.extend_from_slice(&px.height().to_le_bytes());
        out.push(u8::from(this.premultiplied) | ((this.orientation.exif() - 1) << 1));
        out.extend_from_slice(px.data());
        out
    }
    fn deserialization_steps<'s>(cx: &mut Scope<'s, '_>, data: &[u8]) -> Option<Gc<'s, Self>> {
        let (head, rest) = data.split_at_checked(9)?;
        let w = u32::from_le_bytes(head[..4].try_into().ok()?);
        let h = u32::from_le_bytes(head[4..8].try_into().ok()?);
        let px = gfx::Pixels::new(w, h, rest.to_vec()).ok()?;
        let orientation = gfx::Orientation::from_exif((head[8] >> 1) + 1)?;
        Some(ImageBitmap::oriented(cx, Arc::new(px), true, head[8] & 1 != 0, orientation))
    }
}

/// `ImageBitmapRenderingContext`: кадр холста — последний переданный `ImageBitmap`.
#[derive(Trace)]
pub struct Renderer {
    wrapper: WrapperSlot,
    host: HostSlot,
    /// Кадр (`image_` Blink) и его `OriginClean`; `None` — холст не рисуется (`IsPaintable`).
    #[no_trace]
    image: GcCell<Option<(Image, bool)>>,
    /// `origin_clean_` холста: чужой кадр снимает навсегда — ни следующий кадр, ни размер не вернут.
    #[no_trace]
    origin_clean: GcCell<bool>,
}

impl Wrappable for Renderer {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "ImageBitmapRenderingContext"
    }
}

impl Renderer {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, host: Host<'s>) -> Gc<'s, Renderer> {
        let r = Gc::new(cx, Renderer { wrapper: WrapperSlot::new(), host: HostSlot::empty_for(host), image: GcCell::new(None), origin_clean: GcCell::new(true) });
        r.host.set(cx, host);
        r
    }

    /// Кадр холста.
    pub(crate) fn image(&self, cx: &mut Scope<'_, '_>) -> Option<Image> {
        self.image.with(cx, |i| i.as_ref().map(|(px, _)| px.clone()))
    }

    /// Blink `CanvasRenderingContextHost::OriginClean`.
    pub(crate) fn origin_clean(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.origin_clean.get(cx)
    }

    /// Blink `GetImageAndResetInternal`: кадр уходит, вместо него — прозрачный того же размера.
    pub(crate) fn take_image(&self, cx: &mut Scope<'_, '_>) -> Option<(Image, bool)> {
        let (px, clean) = self.image.with(cx, |i| i.clone())?;
        let clear = gfx::Pixels::new(px.width(), px.height(), vec![0u8; px.data().len()]).ok()?;
        self.image.set(cx, Some((Arc::new(clear), true)));
        Some((px, clean))
    }
}

impl ImageBitmapRenderingContextMethods<Dom> for Renderer {
    fn canvas<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> RendererCanvas<'s> {
        match this.host.get(cx) {
            Host::Element(el) => RendererCanvas::HTMLCanvasElement(el),
            Host::Offscreen(c) => RendererCanvas::OffscreenCanvas(c),
        }
    }

    /// Blink `ImageBitmapRenderingContext::transferFromImageBitmap`: отсоединённый — `InvalidStateError`;
    /// `null` — прозрачный кадр размера холста; иначе кадр — пиксели `bitmap`, который отсоединяется.
    fn transfer_from_image_bitmap<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, bitmap: Option<Gc<'s, ImageBitmap>>) -> Fallible<()> {
        let frame = match bitmap {
            Some(b) => {
                let px = b.image(cx).ok_or_else(|| dom_err("InvalidStateError", "The input ImageBitmap has been detached"))?;
                b.px.set(cx, None);
                if !b.origin_clean {
                    this.origin_clean.set(cx, false);
                }
                (px, b.origin_clean)
            }
            None => {
                let size = this.host.get(cx).size(cx);
                // Blink `ResetInternalBitmapToBlackTransparent`: растр 0×0 и больше предела Skia не
                // выделяется — прежний кадр остаётся.
                let Some(px) = transparent(size) else { return Ok(()) };
                (Arc::new(px), true)
            }
        };
        this.image.set(cx, Some(frame));
        if let Host::Element(el) = this.host.get(cx) {
            crate::frame_view::canvas_changed(cx, el);
        }
        Ok(())
    }
}

/// Прозрачный кадр растра Skia (`SkSurfaces::Raster`); `None` — нулевая сторона или больше
/// `i32::MAX` байт (`SkSurfaceValidateRasterInfo`): предел проверяется до выделения памяти.
pub(crate) fn transparent((w, h): (u32, u32)) -> Option<gfx::Pixels> {
    let bytes = u64::from(w) * u64::from(h) * 4;
    if bytes == 0 || bytes > i32::MAX as u64 {
        return None;
    }
    gfx::Pixels::new(w, h, vec![0u8; bytes as usize]).ok()
}

/// Прозрачный кадр холста `size` (Blink `CanvasRenderingContextHost::CreateTransparentImage`):
/// размер вне `IsValidImageSize` — нет кадра.
pub(crate) fn transparent_canvas(size: (u32, u32)) -> Option<gfx::Pixels> {
    if offscreen_canvas::valid_image_size(size) { transparent(size) } else { None }
}

/// Исходник `ImageBitmapSource`/`CanvasImageSource` холста: пиксели кадра (`None` — не рисуется).
pub(crate) fn canvas_image<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Image> {
    if let Some(r) = el.rare(cx).and_then(|r| r.bitmap_context.get(cx)) {
        return r.image(cx);
    }
    if let Some(g) = el.rare(cx).and_then(|r| r.webgl_context.get(cx)) {
        // Blink `GetSourceImageForCanvas`: `PaintRenderingResultsToSnapshot(kBackBuffer)`,
        // потерянный контекст — прозрачная картинка.
        let px = g.snapshot().or_else(|| transparent_canvas(canvas::canvas_size(cx, &el)));
        return px.map(Arc::new);
    }
    let ctx: Option<Gc<'s, Context2D>> = el.rare(cx).and_then(|r| r.canvas_context.get(cx));
    // Blink `HTMLCanvasElement::GetSourceImageForCanvas`: без кадра контекста — прозрачный кадр.
    let px = ctx.and_then(|c| c.snapshot(cx)).or_else(|| transparent_canvas(canvas::canvas_size(cx, &el)));
    px.map(Arc::new)
}

/// Картинка холста на странице (Blink `HTMLCanvasPainter::PaintReplaced`) и её собственный размер — размер
/// холста; `None` — рисовать нечего: нет контекста (`IsPaintable`), растра или контекст потерян.
/// Состояния контекста не меняет.
pub(crate) fn canvas_content<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<(gfx::Image, NaturalSize)> {
    let rare = el.rare(cx)?;
    let px = if let Some(r) = rare.bitmap_context.get(cx) {
        r.image(cx)?
    } else if let Some(g) = rare.webgl_context.get(cx) {
        Arc::new(g.displayed()?)
    } else {
        Arc::new(rare.canvas_context.get(cx)?.snapshot(cx)?)
    };
    let (w, h) = canvas::canvas_size(cx, &el);
    Some((drawable(&px)?, NaturalSize::fixed(w as f32, h as f32)))
}

/// Пиксели — картинкой для отрисовки: несжатый BMP (`BITMAPV4HEADER`, `BI_BITFIELDS`, sRGB, строки сверху
/// вниз), который `gfx::Image` читает без потерь.
fn drawable(px: &gfx::Pixels) -> Option<gfx::Image> {
    const HEAD: u32 = 14 + 108;
    let len = u32::try_from(px.data().len()).ok()?;
    let mut b = Vec::with_capacity(HEAD as usize + px.data().len());
    b.extend_from_slice(b"BM");
    for v in [HEAD.checked_add(len)?, 0, HEAD, 108, px.width(), px.height().wrapping_neg(), 1 | 32 << 16, 3, len, 0, 0, 0, 0] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    for v in [0x0000_00ff, 0x0000_ff00, 0x00ff_0000, 0xff00_0000, 0x7352_4742_u32] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b.resize(HEAD as usize, 0);
    b.extend_from_slice(px.data());
    gfx::Image::decode(&b)
}

/// Blink `HTMLCanvasElement::GetSourceImageForCanvas`: и `bitmaprenderer` без картинки — прозрачный кадр
/// размера холста. В `drawImage` он не рисуется: его `ElementSize` — 0×0, там — [`canvas_image`].
pub(crate) fn canvas_frame<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Image> {
    canvas_image(cx, el).or_else(|| transparent_canvas(canvas::canvas_size(cx, &el)).map(Arc::new))
}

/// `ImageBitmap` без картинки (Blink `ImageBitmapSource::FulfillImageBitmap`).
fn not_allocated() -> Error {
    dom_err("InvalidStateError", "The ImageBitmap could not be allocated.")
}

/// Blink `NormalizedCropRect` (image_bitmap_factories.cc:89) и `gfx::Rect`: отрицательная сторона — в
/// другую сторону, всё с насыщением `i32`.
fn normalized_crop((x, y, w, h): (i32, i32, i32, i32)) -> gfx::IntRect {
    let side = |at: i32, len: i32| {
        let (at, len) = if len < 0 { (at.saturating_add(len), 0i32.saturating_sub(len)) } else { (at, len) };
        (at, if at > 0 { len.min(i32::MAX - at) } else { len })
    };
    let ((x, w), (y, h)) = (side(x, w), side(y, h));
    gfx::IntRect { x, y, w, h }
}

/// Blink `ImageBitmap::ParsedOptions` (image_bitmap.cc:95).
struct Parsed {
    /// Вырезка; без прямоугольника — картинка до поворота EXIF, так у Blink.
    crop: gfx::IntRect,
    /// Вырезка в повёрнутой картинке.
    source: gfx::IntRect,
    /// Размер итога по `crop` и по `source`.
    resize: (i32, i32),
    dest: (i32, i32),
    flip_y: bool,
    premultiply: bool,
    filter: gfx::Filter,
}

impl Parsed {
    /// `raw` и `oriented` — размер картинки до и после поворота EXIF. `None` — итог не помещается в
    /// 32-битный размер (`DstBufferSizeHasOverflow`).
    fn new(options: &ImageBitmapOptions, rect: Option<gfx::IntRect>, raw: (i32, i32), oriented: (i32, i32)) -> Option<Parsed> {
        let whole = |(w, h)| gfx::IntRect { x: 0, y: 0, w, h };
        let (crop, source) = (rect.unwrap_or(whole(raw)), rect.unwrap_or(whole(oriented)));
        let (resize, dest) = (dst_size(options, crop), dst_size(options, source));
        let scaled = resize != (crop.w, crop.h);
        let fits = |(w, h): (i32, i32)| u64::from(w.unsigned_abs()) * u64::from(h.unsigned_abs()) * 4 <= u64::from(u32::MAX);
        if !fits((crop.w, crop.h)) || (scaled && !fits(resize)) {
            return None;
        }
        let filter = match options.resize_quality {
            _ if !scaled => gfx::Filter::Nearest,
            ResizeQuality::Pixelated => gfx::Filter::Nearest,
            ResizeQuality::Low => gfx::Filter::Low,
            ResizeQuality::Medium => gfx::Filter::Medium,
            ResizeQuality::High => gfx::Filter::High,
        };
        // `imageOrientation: 'none'` — то же, что `from-image`: `kCreateImageBitmapOrientationNone`
        // выключен.
        let flip_y = matches!(options.image_orientation, ImageOrientation::FlipY);
        Some(Parsed { crop, source, resize, dest, flip_y, premultiply: premultiply(options), filter })
    }

    fn apply(&self, image: &gfx::BitmapImage) -> Option<Image> {
        image.transform(self.source, self.dest, self.flip_y, self.premultiply, self.filter).map(Arc::new)
    }
}

/// Blink `ParseDstSize` (image_bitmap.cc:62): одна сторона — вторая по соотношению, с округлением вверх;
/// вычисления — в `float`, итог — `int`, отрицательный — 0 (`gfx::Size`).
fn dst_size(options: &ImageBitmapOptions, src: gfx::IntRect) -> (i32, i32) {
    let other = |side: u32, of: i32, to: i32| (side as f32 / of as f32 * to as f32).ceil() as u32;
    let (w, h) = match (options.resize_width, options.resize_height) {
        (None, None) => return (src.w, src.h),
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => (w, other(w, src.w, src.h)),
        (None, Some(h)) => (other(h, src.h, src.w), h),
    };
    ((w as i32).max(0), (h as i32).max(0))
}

fn premultiply(options: &ImageBitmapOptions) -> bool {
    !matches!(options.premultiply_alpha, PremultiplyAlpha::None)
}

/// `ColorBehavior::kTag`; `false` — числа пикселей считаются sRGB.
fn convert_color(options: &ImageBitmapOptions) -> bool {
    !matches!(options.color_space_conversion, ColorSpaceConversion::None)
}

/// Картинка холста, `ImageBitmap` или `ImageData` с опциями; `source_premultiplied` — тип её альфы,
/// `orientation` — ориентация, с которой пиксели уже повёрнуты.
/// Ничего не меняется — те же пиксели (`StaticBitmapImageTransform::Apply`), кроме `copy`.
fn transformed(
    px: Image,
    source_premultiplied: bool,
    orientation: gfx::Orientation,
    copy: bool,
    rect: Option<gfx::IntRect>,
    options: &ImageBitmapOptions,
) -> Option<Image> {
    let size = (i32::try_from(px.width()).ok()?, i32::try_from(px.height()).ok()?);
    let raw = if orientation.swaps() { (size.1, size.0) } else { size };
    let mut p = Parsed::new(options, rect, raw, size)?;
    let whole = gfx::IntRect { x: 0, y: 0, w: size.0, h: size.1 };
    let same = !copy && !p.flip_y && p.source == whole && p.dest == size && convert_color(options) && p.premultiply == source_premultiplied;
    if same {
        return Some(px);
    }
    // Без поворота и растягивания нужна только видимая часть вырезки: кадр целиком не копируется.
    if orientation == gfx::Orientation::default() && p.source != whole && p.dest == (p.source.w, p.source.h) {
        let seen = p.source.intersect(size.0, size.1);
        if seen.w == 0 {
            return transparent((u32::try_from(p.dest.0).ok()?, u32::try_from(p.dest.1).ok()?)).map(Arc::new);
        }
        p.source = gfx::IntRect { x: p.source.x - seen.x, y: p.source.y - seen.y, ..p.source };
        return p.apply(&gfx::BitmapImage::from_pixels(&px.part(seen)?, source_premultiplied)?);
    }
    p.apply(&gfx::BitmapImage::from_oriented(&px, source_premultiplied, orientation)?)
}

/// Проверенный источник `img`.
enum ElementImage {
    Raster(paint_images::ElementSource),
    /// Размер — Blink `SVGImage::Size` (умолчание 300×150).
    Svg(paint_images::ElementSource, (i32, i32)),
}

/// Blink `ImageElementBase::CheckUsability` и проверки `CreateImageBitmap` (image_element_base.cc:150, 183).
fn element_image<'s>(cx: &mut Scope<'s, '_>, img: Gc<'s, Node>, options: &ImageBitmapOptions) -> Fallible<ElementImage> {
    let err = |m: &str| Err(dom_err("InvalidStateError", m));
    let content = image_size::content_of(cx, img);
    let size = match content {
        _ if !image_size::image_complete(cx, img) => return err("The image source is not usable."),
        Content::Empty | Content::Pending => return err("The image source is not usable."),
        Content::Error => return err("The HTMLImageElement provided is in the 'broken' state."),
        // Размер AVIF неизвестен (долг SPEC).
        Content::Loaded(None) => return Err(not_allocated()),
        Content::Loaded(Some(size)) => size,
    };
    let (zero_w, zero_h) = match size {
        ImageSize::Raster { width, height } => (width == 0, height == 0),
        ImageSize::Svg(n) => (n.width == Some(0.0), n.height == Some(0.0)),
    };
    if zero_w {
        return err("The image source's width is 0.");
    }
    if zero_h {
        return err("The image source's height is 0.");
    }
    let src = |cx: &mut Scope<'s, '_>| paint_images::element_source(cx, img).ok_or_else(|| dom_err("InvalidStateError", "The image source is not usable."));
    match size {
        ImageSize::Raster { .. } => Ok(ElementImage::Raster(src(cx)?)),
        ImageSize::Svg(n) => {
            let resized = options.resize_width.is_some() && options.resize_height.is_some();
            if !resized && (n.width.is_none() || n.height.is_none()) {
                return err("The image element contains an SVG image without natural dimensions, and no resize options are specified.");
            }
            let (w, h) = image_size::concrete_object_size(n, (300.0, 150.0));
            Ok(ElementImage::Svg(src(cx)?, (w.round() as i32, h.round() as i32)))
        }
    }
}

/// Промис с `ImageBitmap` до микрозадачи или задачи, которая его исполнит; без картинки — отклонит.
#[derive(Trace)]
struct Pending {
    promise: TracedPromise,
    bitmap: Member<ImageBitmap>,
}

impl Pending {
    fn new<'s>(cx: &mut Scope<'s, '_>, promise: JsPromise<'s>, bitmap: Option<Gc<'s, ImageBitmap>>) -> Root<Pending> {
        let p = Gc::new(cx, Pending { promise: TracedPromise::empty(), bitmap: Member::empty() });
        p.promise.set(cx, Some(promise));
        p.bitmap.set(cx, bitmap);
        Root::new(p)
    }

    /// Без `ImageBitmap` — отклонение значением `null`.
    fn settle<'s>(&self, cx: &mut Scope<'s, '_>) -> Result<(), JsValue<'s>> {
        let promise = self.promise.get(cx).expect("промис");
        match self.bitmap.get(cx) {
            Some(b) => {
                let v = untra_js::to_js(cx, b);
                promise.resolve(cx, v.into())
            }
            None => {
                let null = JsValue::null(cx);
                promise.reject(cx, null)
            }
        }
    }
}

/// `createImageBitmap(source[, sx, sy, sw, sh][, options])` окна и воркера (Blink
/// `ImageBitmapFactories::CreateImageBitmap`, image_bitmap_factories.cc:262): прямоугольник, размер,
/// пригодность источника, картинка. Ошибка — отклонение (диспетчер генератора). Кадров `video` в dom нет
/// (долг SPEC) — как видео без кадра.
pub(crate) fn create_image_bitmap<'s>(
    cx: &mut Scope<'s, '_>,
    source: BitmapSource<'s>,
    rect: Option<(i32, i32, i32, i32)>,
    options: &ImageBitmapOptions,
) -> Fallible<JsPromise<'s>> {
    let rect = rect.map(normalized_crop);
    if rect.is_some_and(|r| r.w == 0) {
        return Err(Error::Range("The crop rect width is 0.".into()));
    }
    if rect.is_some_and(|r| r.h == 0) {
        return Err(Error::Range("The crop rect height is 0.".into()));
    }
    if options.resize_width == Some(0) || options.resize_height == Some(0) {
        return Err(dom_err("InvalidStateError", "The options's resizeWidth or resizeHeight is 0."));
    }
    let not_usable = || dom_err("InvalidStateError", "The image source is not usable.");
    let upright = gfx::Orientation::default();
    let mut orientation = upright;
    let (px, clean) = match source {
        BitmapSource::HTMLCanvasElement(el) => {
            check_canvas(canvas::canvas_size(cx, &el))?;
            let px = canvas_frame(cx, el).ok_or_else(not_allocated)?;
            (transformed(px, true, upright, false, rect, options), canvas::origin_clean(cx, el))
        }
        BitmapSource::OffscreenCanvas(c) => {
            check_canvas(offscreen_canvas::size(cx, &c))?;
            // Blink `OffscreenCanvas::GetSourceImageForCanvas`: без контекста — `kInvalidSourceImageStatus`.
            let px = if offscreen_canvas::has_context(cx, &c) { offscreen_canvas::source_image(cx, &c) } else { None };
            (transformed(px.ok_or_else(not_allocated)?, true, upright, false, rect, options), offscreen_canvas::origin_clean(cx, &c))
        }
        BitmapSource::ImageBitmap(b) => {
            let px = b.image(cx).ok_or_else(not_usable)?;
            orientation = b.orientation;
            (transformed(px, b.premultiplied, orientation, false, rect, options), b.origin_clean)
        }
        BitmapSource::ImageData(d) => {
            let px = d.pixels(cx).ok_or_else(|| dom_err("InvalidStateError", "The source data has been detached."))?;
            (transformed(Arc::new(px), false, upright, true, rect, options), true)
        }
        BitmapSource::HTMLImageElement(img) => match element_image(cx, img, options)? {
            ElementImage::Raster(src) => {
                let image = src.decode(premultiply(options), convert_color(options));
                orientation = image.as_ref().map_or(upright, gfx::BitmapImage::orientation);
                (image.and_then(|i| Parsed::new(options, rect, i.raw_size(), i.size())?.apply(&i)), src.origin_clean)
            }
            ElementImage::Svg(src, size) => return svg_bitmap(cx, &src, size, rect, options),
        },
        BitmapSource::HTMLVideoElement(_) => return Err(not_usable()),
        BitmapSource::Blob(b) => return blob_bitmap(cx, b, rect, options),
    };
    let bitmap = ImageBitmap::oriented(cx, px.ok_or_else(not_allocated)?, clean, premultiply(options), orientation);
    let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
    // `ImageBitmapSource::FulfillImageBitmap` (image_bitmap_source.cc): `EnqueueMicrotask`.
    let pending = Pending::new(cx, promise, Some(bitmap));
    queue_native_microtask(cx, move |cx| pending.get(cx).settle(cx));
    Ok(promise)
}

/// Blink `CanvasRenderingContextHost::CheckUsability`.
fn check_canvas((w, h): (u32, u32)) -> Fallible<()> {
    match (w, h) {
        (0, _) => Err(dom_err("InvalidStateError", "The image source's width is 0.")),
        (_, 0) => Err(dom_err("InvalidStateError", "The image source's height is 0.")),
        _ => Ok(()),
    }
}

/// Blink `ImageBitmap::CreateAsync` (image_bitmap.cc:594): SVG рисуется сразу в размер итога; вырезка мимо
/// картинки — прозрачный растр и уже исполненный промис. `premultiplyAlpha` не действует.
fn svg_bitmap<'s>(
    cx: &mut Scope<'s, '_>,
    src: &paint_images::ElementSource,
    size: (i32, i32),
    rect: Option<gfx::IntRect>,
    options: &ImageBitmapOptions,
) -> Fallible<JsPromise<'s>> {
    let p = Parsed::new(options, rect, size, size).ok_or_else(not_allocated)?;
    let hits = |at: i32, len: i32, side: i32| at < side && i64::from(at) + i64::from(len) > 0;
    if !hits(p.crop.x, p.crop.w, size.0) || !hits(p.crop.y, p.crop.h, size.1) {
        let px = transparent((p.resize.0 as u32, p.resize.1 as u32)).ok_or_else(not_allocated)?;
        let bitmap = ImageBitmap::new(cx, Arc::new(px), src.origin_clean, true);
        let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
        let v = untra_js::to_js(cx, bitmap);
        promise.resolve(cx, v.into()).map_err(|e| Error::value(cx, e))?;
        return Ok(promise);
    }
    let px = src.svg_part(size, p.crop, p.resize, p.flip_y);
    let bitmap = px.map(|px| ImageBitmap::new(cx, Arc::new(px), src.origin_clean, true));
    let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
    let pending = Pending::new(cx, promise, bitmap);
    // `TaskType::kInternalDefault`; растр Blink рисует в пуле потоков.
    post_task(cx, TaskSource::DomManipulation, move |cx| pending.get(cx).settle(cx));
    Ok(promise)
}

/// Задержка чтения `Blob` — как у `Blob.text()` (`untra_web`): Chrome 157 читает его через IPC.
const BLOB_READ_LATENCY: Duration = Duration::from_micros(500);

/// Промис `createImageBitmap(blob)` до чтения.
#[derive(Trace)]
struct Load {
    promise: TracedPromise,
    blob: Member<untra_web::Blob>,
}

/// Blink `ImageBitmapFactories::ImageBitmapLoader` (image_bitmap_factories.cc:330): чтение, декодирование
/// (у Blink — в пуле потоков), итог — задачей `kNetworking`. Тип `Blob` не смотрится; SVG не растр — ошибка.
fn blob_bitmap<'s>(cx: &mut Scope<'s, '_>, blob: Gc<'s, untra_web::Blob>, rect: Option<gfx::IntRect>, options: &ImageBitmapOptions) -> Fallible<JsPromise<'s>> {
    let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
    let load = Gc::new(cx, Load { promise: TracedPromise::empty(), blob: Member::empty() });
    load.promise.set(cx, Some(promise));
    load.blob.set(cx, Some(blob));
    let (load, options) = (Root::new(load), options.clone());
    post_delayed_task(cx, TaskSource::DomManipulation, BLOB_READ_LATENCY, move |cx| {
        let blob = load.get(cx).blob.get(cx).expect("Blob промиса");
        let image = blob.read().ok().and_then(|b| gfx::BitmapImage::decode(&b, premultiply(&options), convert_color(&options)));
        post_task(cx, TaskSource::Networking, move |cx| {
            let promise = load.get(cx).promise.get(cx).expect("промис");
            let made = match &image {
                None => Err(dom_err("InvalidStateError", "The source image could not be decoded.")),
                Some(i) => Parsed::new(&options, rect, i.raw_size(), i.size()).and_then(|p| p.apply(i)).map(|px| (px, i.orientation())).ok_or_else(not_allocated),
            };
            match made {
                Ok((px, orientation)) => {
                    let bitmap = ImageBitmap::oriented(cx, px, true, premultiply(&options), orientation);
                    let v = untra_js::to_js(cx, bitmap);
                    promise.resolve(cx, v.into())
                }
                Err(e) => {
                    let reason = e.into_value(cx).unwrap_or_else(|| JsValue::undefined(cx));
                    promise.reject(cx, reason)
                }
            }
        });
        Ok(())
    });
    Ok(promise)
}

/// `ImageBitmapSource` (HTML «imagebitmapsource»).
pub(crate) type BitmapSource<'s> = untra_bindings::BlobOrHTMLCanvasElementOrHTMLImageElementOrHTMLVideoElementOrImageBitmapOrImageDataOrOffscreenCanvas<'s, Dom>;

type RendererCanvas<'s> = untra_bindings::HTMLCanvasElementOrOffscreenCanvas<'s, Dom>;
